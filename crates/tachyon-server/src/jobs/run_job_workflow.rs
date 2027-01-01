use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use laravel::container::Inject;
use laravel::db;
use laravel::model::update;
use laravel::queue::{Attempt, Queueable, job};
use laravel::time::Timestamp;
use tokio_util::sync::CancellationToken;

use crate::actions::job_events::{PendingJobEvent, conclusion_label, record_dedup_job_event};
use crate::config::docker::DockerConfig;
use crate::config::runner::RunnerConfig;
use crate::config::surfaces::SurfacesConfig;
use crate::http::surfaces::cache_job_token_verifier_from_config;
use crate::models::{
    GithubInstallation, Repository, RunnerNode, RunnerNodeStatus, RunnerSlot, RunnerSlotStatus, WorkflowJob,
    WorkflowJobConclusion, WorkflowJobStatus,
};
use crate::services::docker::{
    BootFencer, ContainerLabels, ContainerRunOutcome, ContainerSpec, DockerCapability, FencingToken,
    JobContainerDriver, ProxyInjection, ResourceLimits, TargetPlatform, WarmCacheLayout,
    run_ephemeral_container_with_logs,
};
use crate::services::github::{GenerateJitConfigRequest, GitHubCredentialBroker, GitHubError};
use crate::services::{DaemonRuntime, JobCancellationRegistry, JobEventBroadcaster, JobEventNotification, LogService};
use crate::support::{
    GitHubInstallationId, NonEmptyString, RunnerSlotId, SecretString, WorkflowJobId, write_transaction,
    write_transaction_with_attempts,
};

/// Extra validity buffer added to per-job proxy/cache tokens beyond the hard job deadline (5 minutes).
const PROXY_TOKEN_TTL_GRACE: Duration = Duration::from_secs(300);

/// Default GitHub runner group ID used when minting repo-level JIT runner configs.
const DEFAULT_RUNNER_GROUP_ID: i64 = 1;

/// Maximum retry attempts for the short atomic lease/teardown write transactions.
const DB_TX_ATTEMPTS: u32 = 3;

/// Run one admitted GitHub Actions workflow job on a local runner slot.
///
/// Enqueued transactionally by Webhook Ingress when a `workflow_job` is first admitted in the
/// `queued` state. Acts as a non-replayable, lease-backed execution boundary:
/// 1. Atomically leases an `idle` `runner_slots` row only when the node is `online` and the repo
///    is below `max_concurrency`, attaching a `BootFencer` lease token.
/// 2. Registers with `JobCancellationRegistry` *before* re-checking terminal job status to close
///    the lost-wakeup race, and threads cooperative cancellation + deadline through JIT minting
///    and ephemeral container execution.
/// 3. Always removes the container first, then in one `write_transaction` persists terminal
///    `workflow_jobs` status/conclusion/`duration_ms`, appends a deduplicated `job_completed`
///    `job_events` row, and resets the fenced `runner_slots` row to `idle` — broadcasting to SSE
///    and slot-release waiters only after commit.
#[derive(Queueable)]
pub struct RunJobWorkflow {
    pub workflow_job_id: i64,
}

/// Disposition returned by [`RunJobWorkflow::execute`] so both the embedded daemon worker pool
/// and standalone `queue:work` settle the queued job identically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowDisposition {
    /// Job completed, cancelled, timed out, or was already terminal; delete from queue.
    Settled,
    /// Capacity is busy or daemon is draining; release back to queue after `delay`.
    Release(Duration),
    /// Non-retryable failure after terminal state & slot cleanup committed; fail fast.
    FailPermanent(String),
}

/// Resolved application services needed to execute a single [`RunJobWorkflow`] attempt.
pub struct WorkflowServices<'a> {
    pub broker: &'a GitHubCredentialBroker,
    pub cancellations: &'a JobCancellationRegistry,
    pub fencer: &'a BootFencer,
    pub runtime: &'a DaemonRuntime,
    pub drivers: &'a JobContainerDriver,
    pub logs: Option<&'a LogService>,
}

impl RunJobWorkflow {
    /// Execute one attempt of `RunJobWorkflow` against the resolved application services.
    pub async fn execute(
        workflow_job_id: i64,
        attempt_number: u32,
        broker: &GitHubCredentialBroker,
        cancellations: &JobCancellationRegistry,
        fencer: &BootFencer,
        runtime: &DaemonRuntime,
        drivers: &JobContainerDriver,
    ) -> laravel::Result<WorkflowDisposition> {
        Self::execute_with_services(
            workflow_job_id,
            attempt_number,
            WorkflowServices {
                broker,
                cancellations,
                fencer,
                runtime,
                drivers,
                logs: None,
            },
        )
        .await
    }

    /// Execute one attempt of `RunJobWorkflow` with full [`WorkflowServices`] (including optional
    /// [`LogService`] secret masking, container `StdOut`/`StdErr` fallback ingestion, and SSE hub eviction).
    pub async fn execute_with_services(
        workflow_job_id: i64,
        attempt_number: u32,
        services: WorkflowServices<'_>,
    ) -> laravel::Result<WorkflowDisposition> {
        let WorkflowServices {
            broker,
            cancellations,
            fencer,
            runtime,
            drivers,
            logs,
        } = services;
        let app_config = laravel::config();
        let runner_config = app_config.section::<RunnerConfig>();
        let docker_config = app_config.section::<DockerConfig>();
        let events = runtime.events();

        if !runtime.is_embedded_daemon() {
            tracing::warn!(
                workflow_job_id,
                "running RunJobWorkflow outside supervised `serve` daemon; using DB cancellation fallback and fenced DB slot ownership"
            );
        }

        if runtime.is_draining() {
            let delay = compute_busy_backoff(
                attempt_number,
                workflow_job_id,
                runner_config.slot_busy_backoff_base(),
                runner_config.slot_busy_backoff_max(),
            );
            tracing::info!(
                workflow_job_id,
                delay_ms = delay.as_millis(),
                "daemon is draining; releasing queued workflow job without leasing a slot"
            );
            return Ok(WorkflowDisposition::Release(delay));
        }

        let leased = match try_acquire_slot_lease(workflow_job_id, fencer, runner_config).await? {
            LeaseAttempt::SkipTerminal => {
                tracing::info!(
                    workflow_job_id,
                    "workflow job missing or already terminal; skipping execution"
                );
                return Ok(WorkflowDisposition::Settled);
            }
            LeaseAttempt::Busy(reason) => {
                let delay = compute_busy_backoff(
                    attempt_number,
                    workflow_job_id,
                    runner_config.slot_busy_backoff_base(),
                    runner_config.slot_busy_backoff_max(),
                );
                tracing::debug!(
                    workflow_job_id,
                    reason = reason.as_str(),
                    attempt = attempt_number,
                    delay_ms = delay.as_millis(),
                    "runner capacity busy; releasing job with jittered backoff"
                );
                return Ok(WorkflowDisposition::Release(delay));
            }
            LeaseAttempt::NonRetryable(reason) => {
                tracing::error!(
                    workflow_job_id,
                    reason = %reason,
                    "non-retryable pre-lease error; failing workflow job fast"
                );
                fail_unleased_job(workflow_job_id, &reason, events).await?;
                if let Some(log_service) = logs {
                    log_service.complete_job(workflow_job_id, "failed", Some("failure"));
                }
                return Ok(WorkflowDisposition::FailPermanent(reason));
            }
            LeaseAttempt::Leased(leased) => leased,
        };

        // Immediately record in-process fenced lease and broadcast committed `slot_assigned` event.
        fencer.register_lease(leased.slot_id, leased.job_id, leased.fencing_token.clone());
        if let Some(slot_event) = leased.slot_event.clone() {
            events.publish(slot_event);
        }

        // Register with JobCancellationRegistry *before* re-checking terminal status to close the
        // lost-wakeup race if a `workflow_job` `cancelled` webhook arrived during slot acquisition.
        let job_cancel = cancellations.token(workflow_job_id);
        let _release_cancel = CancellationReleaseGuard {
            cancellations: cancellations.clone(),
            workflow_job_id,
        };

        let started_instant = Instant::now();
        let execution = execute_leased_job(
            &leased,
            job_cancel,
            WorkflowServices {
                broker,
                cancellations,
                fencer,
                runtime,
                drivers,
                logs,
            },
            runner_config,
            docker_config,
            &app_config.app.base_path,
        )
        .await;

        let elapsed_ms = i64::try_from(started_instant.elapsed().as_millis()).unwrap_or(i64::MAX);
        let fallback_status = execution.status;
        let fallback_conclusion = execution.conclusion;
        match finalize_leased_job(&leased, execution, elapsed_ms, fencer, runtime).await {
            Ok(outcome) => {
                if let Some(log_service) = logs {
                    let final_status = workflow_status_label(outcome.committed_status);
                    let final_conclusion = outcome.committed_conclusion.map(conclusion_label);
                    log_service.complete_job(leased.job.id, final_status, final_conclusion);
                }

                Ok(match outcome.non_retryable_error {
                    Some(fatal_error) => WorkflowDisposition::FailPermanent(fatal_error),
                    None => WorkflowDisposition::Settled,
                })
            }
            Err(err) => {
                // Ensure in-process lease and log state are never leaked when DB finalization fails.
                if fencer.release_lease_if_matches(leased.slot_id, &leased.fencing_token) {
                    runtime.slot_notifier().notify_slot_released();
                }
                if let Some(log_service) = logs {
                    log_service.complete_job(
                        leased.job.id,
                        workflow_status_label(fallback_status),
                        Some(conclusion_label(fallback_conclusion)),
                    );
                }
                Err(err)
            }
        }
    }
}

/// Owned DI bundle injected into [`RunJobWorkflow::handle`] to keep the handler signature lean.
#[derive(Clone)]
pub struct WorkflowContext {
    pub cancellations: JobCancellationRegistry,
    pub fencer: BootFencer,
    pub runtime: DaemonRuntime,
    pub drivers: JobContainerDriver,
    pub logs: LogService,
}

#[job(
    name = "tachyon.run_job_workflow",
    timeout = 70.minutes(),
    retry_for = 24.hours(),
    max_errors = 1
)]
impl RunJobWorkflow {
    async fn handle(
        self,
        attempt: &Attempt,
        broker: Inject<GitHubCredentialBroker>,
        ctx: Inject<WorkflowContext>,
    ) -> laravel::Result<()> {
        match Self::execute_with_services(
            self.workflow_job_id,
            attempt.number(),
            WorkflowServices {
                broker: &broker,
                cancellations: &ctx.cancellations,
                fencer: &ctx.fencer,
                runtime: &ctx.runtime,
                drivers: &ctx.drivers,
                logs: Some(&ctx.logs),
            },
        )
        .await?
        {
            WorkflowDisposition::Settled => Ok(()),
            WorkflowDisposition::Release(delay) => {
                attempt.release(delay);
                Ok(())
            }
            WorkflowDisposition::FailPermanent(reason) => {
                attempt.fail(laravel::Error::msg(reason));
                Ok(())
            }
        }
    }
}

struct CancellationReleaseGuard {
    cancellations: JobCancellationRegistry,
    workflow_job_id: i64,
}

impl Drop for CancellationReleaseGuard {
    fn drop(&mut self) {
        self.cancellations.release(self.workflow_job_id);
    }
}

struct AbortTaskGuard(tokio::task::JoinHandle<()>);

impl Drop for AbortTaskGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Debug, Clone, Copy)]
enum BusyReason {
    NodeNotOnline,
    RepoAtCapacity,
    NoIdleSlot,
}

impl BusyReason {
    const fn as_str(self) -> &'static str {
        match self {
            Self::NodeNotOnline => "node_not_online",
            Self::RepoAtCapacity => "repo_at_capacity",
            Self::NoIdleSlot => "no_idle_slot",
        }
    }
}

struct LeasedSlot {
    job_id: WorkflowJobId,
    slot_id: RunnerSlotId,
    fencing_token: FencingToken,
    job: WorkflowJob,
    repository: Repository,
    installation: GithubInstallation,
    node: RunnerNode,
    slot: RunnerSlot,
    slot_event: Option<JobEventNotification>,
}

enum LeaseAttempt {
    SkipTerminal,
    Busy(BusyReason),
    NonRetryable(String),
    Leased(Box<LeasedSlot>),
}

async fn try_acquire_slot_lease(
    workflow_job_id: i64,
    fencer: &BootFencer,
    runner_config: &RunnerConfig,
) -> laravel::Result<LeaseAttempt> {
    let fencer = fencer.clone();
    let local_node_key = runner_config.local_node_key.clone();

    write_transaction_with_attempts(DB_TX_ATTEMPTS, async move |_| {
        let Some(mut job) = WorkflowJob::find(workflow_job_id).await? else {
            return Ok(LeaseAttempt::SkipTerminal);
        };
        if job.status.is_terminal() || (job.status == WorkflowJobStatus::InProgress && job.runner_slot_id.is_some()) {
            return Ok(LeaseAttempt::SkipTerminal);
        }

        let Some(repository) = Repository::find(job.repository_id).await? else {
            return Ok(LeaseAttempt::NonRetryable(format!(
                "repository {} for workflow job {} no longer exists",
                job.repository_id, job.id
            )));
        };

        let Some(installation) = GithubInstallation::find(repository.github_installation_id).await? else {
            return Ok(LeaseAttempt::NonRetryable(format!(
                "GitHub installation {} for repository {} no longer exists",
                repository.github_installation_id, repository.full_name
            )));
        };
        if installation.suspended_at.is_some() {
            return Ok(LeaseAttempt::NonRetryable(format!(
                "GitHub installation {} is suspended",
                installation.github_installation_id
            )));
        }

        let node = match RunnerNode::query()
            .filter(RunnerNode::node_key.eq(&local_node_key))
            .first()
            .await?
        {
            Some(node) => Some(node),
            None => {
                RunnerNode::query()
                    .filter(RunnerNode::is_local.eq(true))
                    .first()
                    .await?
            }
        };
        let Some(node) = node else {
            return Ok(LeaseAttempt::Busy(BusyReason::NodeNotOnline));
        };
        if node.status != RunnerNodeStatus::Online {
            return Ok(LeaseAttempt::Busy(BusyReason::NodeNotOnline));
        }

        // Enforce per-repo max_concurrency atomically under the write lock.
        let active_repo_jobs = WorkflowJob::query()
            .filter(WorkflowJob::repository_id.eq(repository.id))
            .filter(WorkflowJob::status.eq(WorkflowJobStatus::InProgress))
            .filter(WorkflowJob::id.ne(workflow_job_id))
            .count()
            .await?;
        let max_concurrency = u64::try_from(repository.max_concurrency.max(1)).unwrap_or(1);
        if active_repo_jobs >= max_concurrency {
            return Ok(LeaseAttempt::Busy(BusyReason::RepoAtCapacity));
        }

        // Lease the lowest-index idle slot on this local node.
        let Some(mut slot) = RunnerSlot::query()
            .filter(RunnerSlot::runner_node_id.eq(node.id))
            .filter(RunnerSlot::status.eq(RunnerSlotStatus::Idle))
            .order_by(RunnerSlot::slot_index.asc())
            .first()
            .await?
        else {
            return Ok(LeaseAttempt::Busy(BusyReason::NoIdleSlot));
        };

        let now = laravel::now().timestamp();
        let fencing_token = fencer.issue_lease_token();
        let fencing_token_str = fencing_token.as_str().to_owned();

        update!(slot {
            status: RunnerSlotStatus::Busy,
            fencing_token: Some(fencing_token_str.clone()),
            last_active_at: Some(now),
        })
        .await?;

        let started_at = job.started_at.or(Some(now));
        update!(job {
            runner_slot_id: Some(slot.id),
            status: WorkflowJobStatus::InProgress,
            started_at: started_at,
        })
        .await?;

        let slot_event = record_dedup_job_event(
            job.id,
            PendingJobEvent::slot_assigned(&job, slot.id, &slot.name, &fencing_token_str),
        )
        .await?;

        Ok(LeaseAttempt::Leased(Box::new(LeasedSlot {
            job_id: WorkflowJobId::new(job.id),
            slot_id: RunnerSlotId::new(slot.id),
            fencing_token,
            job,
            repository,
            installation,
            node,
            slot,
            slot_event,
        })))
    })
    .await
}

struct ExecutionOutcome {
    status: WorkflowJobStatus,
    conclusion: WorkflowJobConclusion,
    reason: Option<String>,
    non_retryable_error: Option<String>,
}

async fn execute_leased_job(
    leased: &LeasedSlot,
    job_cancel: CancellationToken,
    services: WorkflowServices<'_>,
    runner_config: &RunnerConfig,
    docker_config: &DockerConfig,
    base_path: &Path,
) -> ExecutionOutcome {
    let WorkflowServices {
        broker,
        runtime,
        drivers,
        logs,
        ..
    } = services;
    // Re-check terminal status AFTER registering with JobCancellationRegistry to close the lost-wakeup race.
    match WorkflowJob::find(leased.job.id).await {
        Ok(Some(current)) if current.status.is_terminal() => {
            let conclusion = current.conclusion.unwrap_or(match current.status {
                WorkflowJobStatus::Cancelled => WorkflowJobConclusion::Cancelled,
                WorkflowJobStatus::Failed => WorkflowJobConclusion::Failure,
                _ => WorkflowJobConclusion::Success,
            });
            return ExecutionOutcome {
                status: current.status,
                conclusion,
                reason: Some("job reached terminal state before launch".to_owned()),
                non_retryable_error: None,
            };
        }
        Ok(None) => {
            return ExecutionOutcome {
                status: WorkflowJobStatus::Cancelled,
                conclusion: WorkflowJobConclusion::Cancelled,
                reason: Some("workflow job row deleted before launch".to_owned()),
                non_retryable_error: None,
            };
        }
        Err(err) => {
            return ExecutionOutcome {
                status: WorkflowJobStatus::Failed,
                conclusion: WorkflowJobConclusion::Failure,
                reason: Some(format!("failed to re-check job status: {err}")),
                non_retryable_error: Some(err.to_string()),
            };
        }
        Ok(Some(_)) => {}
    }

    if job_cancel.is_cancelled() || runtime.job_shutdown_token().is_cancelled() {
        return ExecutionOutcome {
            status: WorkflowJobStatus::Cancelled,
            conclusion: WorkflowJobConclusion::Cancelled,
            reason: Some("cancelled before JIT runner minting".to_owned()),
            non_retryable_error: None,
        };
    }

    let effective_cancel = CancellationToken::new();
    let _cancel_bridge = spawn_cancellation_bridge(
        leased.job.id,
        job_cancel,
        runtime.job_shutdown_token(),
        effective_cancel.clone(),
        !runtime.is_embedded_daemon(),
        runner_config.standalone_cancel_poll_interval(),
    );

    let timeout = effective_job_timeout(&leased.repository, runner_config);
    let deadline = tokio::time::Instant::now() + timeout;

    let driver = match drivers.resolve_or_connect(docker_config) {
        Ok(driver) => driver,
        Err(err) => {
            let message = format!("container driver unavailable: {err}");
            return ExecutionOutcome {
                status: WorkflowJobStatus::Failed,
                conclusion: WorkflowJobConclusion::Failure,
                reason: Some(message.clone()),
                non_retryable_error: Some(message),
            };
        }
    };

    let jit_request = GenerateJitConfigRequest {
        name: format!("{}-job-{}", leased.slot.name, leased.job.github_job_id),
        runner_group_id: DEFAULT_RUNNER_GROUP_ID,
        labels: build_jit_labels(leased),
        work_folder: None,
    };

    let jit_fut = broker.generate_repo_jit_config(
        GitHubInstallationId::new(leased.installation.github_installation_id),
        Some(leased.repository.external_repo_id()),
        &leased.repository.owner,
        &leased.repository.name,
        &jit_request,
    );

    let jit_config = tokio::select! {
        biased;
        () = effective_cancel.cancelled() => {
            return ExecutionOutcome {
                status: WorkflowJobStatus::Cancelled,
                conclusion: WorkflowJobConclusion::Cancelled,
                reason: Some("cancelled during JIT runner minting".to_owned()),
                non_retryable_error: None,
            };
        }
        () = tokio::time::sleep_until(deadline) => {
            return ExecutionOutcome {
                status: WorkflowJobStatus::Completed,
                conclusion: WorkflowJobConclusion::TimedOut,
                reason: Some("timed out during JIT runner minting".to_owned()),
                non_retryable_error: None,
            };
        }
        result = jit_fut => match result {
            Ok(config) => config,
            Err(err) => {
                let message = format!("failed to mint JIT runner config: {err}");
                let non_retryable = is_non_retryable_github_error(&err).then(|| message.clone());
                return ExecutionOutcome {
                    status: WorkflowJobStatus::Failed,
                    conclusion: WorkflowJobConclusion::Failure,
                    reason: Some(message),
                    non_retryable_error: non_retryable,
                };
            }
        }
    };

    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
        return ExecutionOutcome {
            status: WorkflowJobStatus::Completed,
            conclusion: WorkflowJobConclusion::TimedOut,
            reason: Some("job deadline elapsed before container launch".to_owned()),
            non_retryable_error: None,
        };
    }

    let (spec, injected_secrets) = match build_container_spec(
        leased,
        &jit_config.encoded_jit_config,
        remaining,
        docker_config,
        base_path,
        runtime,
    ) {
        Ok(built) => built,
        Err(message) => {
            return ExecutionOutcome {
                status: WorkflowJobStatus::Failed,
                conclusion: WorkflowJobConclusion::Failure,
                reason: Some(message.clone()),
                non_retryable_error: Some(message),
            };
        }
    };

    if let Some(log_service) = logs {
        log_service.register_job_secrets(leased.job.id, injected_secrets);
    }
    let log_sink = logs.map(|log_service| log_service.container_log_sink(leased.job.id));

    match run_ephemeral_container_with_logs(&driver, &spec, effective_cancel, log_sink).await {
        Ok(ContainerRunOutcome::Exited(exit)) if exit.succeeded() => ExecutionOutcome {
            status: WorkflowJobStatus::Completed,
            conclusion: WorkflowJobConclusion::Success,
            reason: None,
            non_retryable_error: None,
        },
        Ok(ContainerRunOutcome::Exited(exit)) => ExecutionOutcome {
            status: WorkflowJobStatus::Completed,
            conclusion: WorkflowJobConclusion::Failure,
            reason: Some(match exit.error {
                Some(err) => format!("container exited with status {}: {err}", exit.status_code),
                None => format!("container exited with status {}", exit.status_code),
            }),
            non_retryable_error: None,
        },
        Ok(ContainerRunOutcome::Cancelled { .. }) => ExecutionOutcome {
            status: WorkflowJobStatus::Cancelled,
            conclusion: WorkflowJobConclusion::Cancelled,
            reason: Some("job execution cancelled".to_owned()),
            non_retryable_error: None,
        },
        Ok(ContainerRunOutcome::TimedOut { .. }) => ExecutionOutcome {
            status: WorkflowJobStatus::Completed,
            conclusion: WorkflowJobConclusion::TimedOut,
            reason: Some(format!("job execution timed out after {}s", timeout.as_secs())),
            non_retryable_error: None,
        },
        Err(err) => {
            let message = format!("ephemeral container execution failed: {err}");
            ExecutionOutcome {
                status: WorkflowJobStatus::Failed,
                conclusion: WorkflowJobConclusion::Failure,
                reason: Some(message.clone()),
                non_retryable_error: Some(message),
            }
        }
    }
}

struct FinalizeResult {
    non_retryable_error: Option<String>,
    committed_status: WorkflowJobStatus,
    committed_conclusion: Option<WorkflowJobConclusion>,
}

const fn workflow_status_label(status: WorkflowJobStatus) -> &'static str {
    match status {
        WorkflowJobStatus::Cancelled => "cancelled",
        WorkflowJobStatus::Failed => "failed",
        _ => "completed",
    }
}

async fn finalize_leased_job(
    leased: &LeasedSlot,
    execution: ExecutionOutcome,
    elapsed_ms: i64,
    fencer: &BootFencer,
    runtime: &DaemonRuntime,
) -> laravel::Result<FinalizeResult> {
    let job_id = leased.job.id;
    let slot_id = leased.slot.id;
    let fencing_token = leased.fencing_token.clone();
    let fencing_token_str = fencing_token.as_str().to_owned();
    let target_status = execution.status;
    let target_conclusion = execution.conclusion;
    let reason = execution.reason.clone();

    let (committed_event, committed_status, committed_conclusion, slot_released) =
        write_transaction_with_attempts(DB_TX_ATTEMPTS, async move |_| {
            let now = laravel::now().timestamp();
            let mut committed_event = None;
            let mut committed_status = target_status;
            let mut committed_conclusion = Some(target_conclusion);

            if let Some(mut job) = WorkflowJob::find(job_id).await? {
                let status = if target_status.rank() > job.status.rank() {
                    target_status
                } else {
                    job.status
                };
                let conclusion = job.conclusion.or(Some(target_conclusion));
                let completed_at = job.completed_at.or(Some(now));
                let duration_ms = job
                    .duration_ms
                    .or_else(|| Some(compute_duration_ms(job.started_at, completed_at, elapsed_ms)));

                update!(job {
                    status: status,
                    conclusion: conclusion,
                    completed_at: completed_at,
                    duration_ms: duration_ms,
                })
                .await?;

                committed_status = status;
                committed_conclusion = conclusion;
                committed_event =
                    record_dedup_job_event(job.id, PendingJobEvent::job_completed(&job, reason.as_deref())).await?;
            }

            // Fenced slot release: only reset to idle if our fencing_token still owns this slot.
            let idle = RunnerSlotStatus::Idle;
            let updated = db::query!(
                "UPDATE runner_slots \
                 SET status = {idle}, fencing_token = NULL, updated_at = {now} \
                 WHERE id = {slot_id} AND fencing_token = {fencing_token_str}"
            )
            .update()
            .await?;

            Ok((committed_event, committed_status, committed_conclusion, updated > 0))
        })
        .await?;

    // Only after commit: release in-process fence, fan out SSE event, and wake slot waiters.
    let in_process_released = fencer.release_lease_if_matches(leased.slot_id, &leased.fencing_token);
    if let Some(event) = committed_event {
        runtime.events().publish(event);
    }
    if slot_released || in_process_released {
        runtime.slot_notifier().notify_slot_released();
    }

    Ok(FinalizeResult {
        non_retryable_error: execution.non_retryable_error,
        committed_status,
        committed_conclusion,
    })
}

async fn fail_unleased_job(workflow_job_id: i64, reason: &str, events: &JobEventBroadcaster) -> laravel::Result<()> {
    let reason = reason.to_owned();
    let committed_event = write_transaction(async move |_| {
        let Some(mut job) = WorkflowJob::find(workflow_job_id).await? else {
            return Ok(None);
        };
        if job.status.is_terminal() {
            return Ok(None);
        }
        let now = laravel::now().timestamp();
        update!(job {
            status: WorkflowJobStatus::Failed,
            conclusion: Some(WorkflowJobConclusion::Failure),
            completed_at: Some(now),
            duration_ms: Some(0_i64),
        })
        .await?;
        record_dedup_job_event(job.id, PendingJobEvent::job_completed(&job, Some(&reason))).await
    })
    .await?;

    if let Some(event) = committed_event {
        events.publish(event);
    }
    Ok(())
}

fn spawn_cancellation_bridge(
    workflow_job_id: i64,
    job_cancel: CancellationToken,
    daemon_shutdown: CancellationToken,
    effective_cancel: CancellationToken,
    poll_database_fallback: bool,
    poll_interval: Duration,
) -> AbortTaskGuard {
    let handle = laravel::task::spawn(async move {
        if !poll_database_fallback {
            tokio::select! {
                () = job_cancel.cancelled() => effective_cancel.cancel(),
                () = daemon_shutdown.cancelled() => effective_cancel.cancel(),
                () = effective_cancel.cancelled() => {}
            }
            return;
        }

        let mut ticker = tokio::time::interval(poll_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume the immediate first tick because we already re-checked DB right before spawning.
        ticker.tick().await;

        loop {
            tokio::select! {
                () = job_cancel.cancelled() => {
                    effective_cancel.cancel();
                    break;
                }
                () = daemon_shutdown.cancelled() => {
                    effective_cancel.cancel();
                    break;
                }
                () = effective_cancel.cancelled() => break,
                _ = ticker.tick() => {
                    match WorkflowJob::find(workflow_job_id).await {
                        Ok(Some(job)) if job.status.is_terminal() => {
                            tracing::info!(
                                workflow_job_id,
                                status = ?job.status,
                                "standalone DB fallback observed terminal workflow job; cancelling execution"
                            );
                            effective_cancel.cancel();
                            break;
                        }
                        Ok(None) => {
                            effective_cancel.cancel();
                            break;
                        }
                        Ok(Some(_)) => {}
                        Err(err) => {
                            tracing::warn!(
                                workflow_job_id,
                                error = %err,
                                "standalone DB cancellation poll failed"
                            );
                        }
                    }
                }
            }
        }
    });

    AbortTaskGuard(handle)
}

fn build_container_spec(
    leased: &LeasedSlot,
    encoded_jit_config: &SecretString,
    remaining_timeout: Duration,
    docker_config: &DockerConfig,
    base_path: &Path,
    runtime: &DaemonRuntime,
) -> Result<(ContainerSpec, Vec<String>), String> {
    let image = NonEmptyString::parse(&docker_config.normalized_runner_image())
        .ok_or_else(|| "runner image configuration is empty".to_owned())?;

    let mut labels = ContainerLabels::new(leased.slot_id, leased.job_id, leased.fencing_token.clone());
    if let Some(node_key) = NonEmptyString::parse(&leased.node.node_key) {
        labels = labels.with_node_key(node_key);
    }

    let warm_caches = WarmCacheLayout::new(
        docker_config.warm_cache_root_path(base_path),
        TargetPlatform::new(&leased.node.os, &leased.node.arch),
    );
    let local_slots = u32::try_from(leased.node.max_slots.max(1)).unwrap_or(1);
    let resources = ResourceLimits::from_host_memory(leased.node.total_memory_bytes, local_slots, docker_config);
    let docker_capability = DockerCapability::from_repository(&leased.repository, docker_config);

    let mut injected_secrets = vec![encoded_jit_config.expose_secret().to_owned()];

    let mut spec = ContainerSpec::new(image, labels)
        .with_warm_caches(warm_caches)
        .with_resources(resources)
        .with_docker_capability(docker_capability)
        .with_stop_grace_period(docker_config.stop_grace_period())
        .with_timeout(remaining_timeout)
        .with_env("ACTIONS_RUNNER_INPUT_JITCONFIG", encoded_jit_config.expose_secret())
        .with_env("TACHYON_JOB_ID", leased.job.id.to_string())
        .with_env("TACHYON_SLOT_ID", leased.slot.id.to_string());

    if let Some((proxy_injection, raw_token)) = build_proxy_injection(leased.job.id, remaining_timeout, runtime) {
        injected_secrets.push(raw_token.expose_secret().to_owned());
        spec = spec.with_proxy(proxy_injection);
    }

    if let Some(extra_env) = leased.repository.extra_env_enc.as_ref() {
        for (key, value) in &**extra_env {
            injected_secrets.push(value.clone());
            spec = spec.with_env(key.clone(), value.clone());
        }
    }

    Ok((spec, injected_secrets))
}

fn build_proxy_injection(
    workflow_job_id: i64,
    remaining_timeout: Duration,
    runtime: &DaemonRuntime,
) -> Option<(ProxyInjection, SecretString)> {
    let ca = runtime.proxy_ca().current()?;
    let app_config = laravel::config();
    let surfaces = app_config.section::<SurfacesConfig>();
    let verifier = cache_job_token_verifier_from_config(&app_config);
    let ttl = remaining_timeout.saturating_add(PROXY_TOKEN_TTL_GRACE);

    let raw_token = match verifier.issue(workflow_job_id, ttl) {
        Ok(token) => SecretString::new(token),
        Err(err) => {
            tracing::warn!(
                workflow_job_id,
                error = ?err,
                "failed to mint per-job proxy token; omitting proxy injection"
            );
            return None;
        }
    };

    let ingress_port = runtime.container_ingress_port().unwrap_or(surfaces.cache_port);
    let injection = ProxyInjection::for_container_ingress(ca.ca_cert_path().to_path_buf(), ingress_port, &raw_token);
    Some((injection, raw_token))
}

fn build_jit_labels(leased: &LeasedSlot) -> Vec<String> {
    let mut labels = BTreeSet::new();
    for label in leased
        .node
        .labels_json
        .0
        .iter()
        .chain(leased.repository.labels_json.0.iter())
        .chain(leased.job.labels_json.0.iter())
    {
        let trimmed = label.trim();
        if !trimmed.is_empty() {
            labels.insert(trimmed.to_owned());
        }
    }
    if labels.is_empty() {
        labels.insert("self-hosted".to_owned());
    }
    labels.into_iter().collect()
}

fn effective_job_timeout(repository: &Repository, runner_config: &RunnerConfig) -> Duration {
    if repository.timeout_seconds > 0 {
        Duration::from_secs(u64::try_from(repository.timeout_seconds).unwrap_or(3600))
    } else {
        runner_config.default_job_timeout()
    }
}

fn is_non_retryable_github_error(err: &GitHubError) -> bool {
    matches!(
        err,
        GitHubError::AppNotConfigured
            | GitHubError::EncryptionUnavailable
            | GitHubError::Envelope(_)
            | GitHubError::Jwt(_)
            | GitHubError::InvalidApiUrl(_)
            | GitHubError::InstallationSuspended { .. }
            | GitHubError::ApiStatus { status: 400..=499, .. }
    )
}

fn compute_duration_ms(started_at: Option<Timestamp>, completed_at: Option<Timestamp>, fallback_ms: i64) -> i64 {
    match (started_at, completed_at) {
        (Some(start), Some(end)) => {
            let diff_ms = (end.as_millisecond()).saturating_sub(start.as_millisecond());
            if diff_ms > 0 { diff_ms } else { fallback_ms.max(0) }
        }
        _ => fallback_ms.max(0),
    }
}

/// Compute capped exponential backoff with deterministic+wall-clock jitter to avoid SQLite lock storms
/// when multiple queued jobs wait on busy runner slots or repo concurrency caps.
#[must_use]
pub fn compute_busy_backoff(attempt: u32, workflow_job_id: i64, base: Duration, max: Duration) -> Duration {
    let base_ms = u64::try_from(base.as_millis()).unwrap_or(1000).max(10);
    let max_ms = u64::try_from(max.as_millis()).unwrap_or(10_000).max(base_ms);
    let exp = attempt.saturating_sub(1).min(5);
    let factor = 1_u64.checked_shl(exp).unwrap_or(32);
    let ceiling_ms = base_ms.saturating_mul(factor).min(max_ms);

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| dur.subsec_nanos() as u64)
        .unwrap_or(0);
    let job_mix = workflow_job_id.unsigned_abs();
    let hash = nanos
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(job_mix.wrapping_mul(1_442_695_040_888_963_407))
        .wrapping_add(u64::from(attempt));

    // Jitter in [50%, 100%] of ceiling_ms, always >= base_ms / 2 and <= max_ms.
    let half = (ceiling_ms / 2).max(10);
    let span = ceiling_ms.saturating_sub(half).max(1);
    let jittered = half.saturating_add(hash % span).min(max_ms);
    Duration::from_millis(jittered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_backoff_is_bounded_and_capped() {
        let base = Duration::from_millis(100);
        let max = Duration::from_millis(1000);
        for attempt in 1..=12 {
            let delay = compute_busy_backoff(attempt, 42, base, max);
            assert!(delay >= Duration::from_millis(50), "delay too small: {delay:?}");
            assert!(delay <= max, "delay exceeded cap: {delay:?}");
        }
    }
}
