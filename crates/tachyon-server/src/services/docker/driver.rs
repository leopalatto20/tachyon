use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use bollard::container::LogOutput;
use bollard::errors::Error as BollardError;
use bollard::models::{ContainerCreateBody, ContainerSummary, HostConfig};
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, KillContainerOptionsBuilder, ListContainersOptionsBuilder, LogsOptionsBuilder,
    RemoveContainerOptionsBuilder,
};
use bollard::{API_DEFAULT_VERSION, Docker};
use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::config::docker::DockerConfig;
use crate::services::JobCancellationRegistry;
use crate::services::docker::fencing::{LABEL_MANAGED_BY, MANAGED_BY_VALUE, ParsedContainerLabels};
use crate::services::docker::spec::{ContainerExit, ContainerId, ContainerSpec, ContainerState, ManagedContainer};

/// Short wait bound after issuing `SIGKILL` so the daemon finishes reaping the container process.
const POST_SIGKILL_SETTLE_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum time to drain remaining container `StdOut`/`StdErr` log lines after the container exits.
const CONTAINER_LOG_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

/// Demultiplexed Docker container output stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContainerLogStream {
    Stdout,
    Stderr,
}

/// One demultiplexed chunk of container `StdOut` or `StdErr` bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContainerLogChunk {
    pub stream: ContainerLogStream,
    pub bytes: Bytes,
}

/// Errors returned by [`ContainerDriver`] operations.
#[derive(Debug, Error)]
pub enum DockerDriverError {
    #[error("failed to connect to Docker daemon: {0}")]
    Connect(String),

    #[error("failed to prepare host warm-cache directories: {0}")]
    CacheDirSetup(#[from] std::io::Error),

    #[error("Docker API error during {operation}: {message}")]
    DockerApi { operation: &'static str, message: String },

    #[error("Docker returned an empty or invalid container ID: {0:?}")]
    InvalidContainerId(String),

    #[error("Docker container wait stream ended without an exit status")]
    WaitStreamEnded,
}

impl DockerDriverError {
    fn api(operation: &'static str, err: BollardError) -> Self {
        Self::DockerApi {
            operation,
            message: err.to_string(),
        }
    }
}

/// How [`ContainerDriver::stop`] terminated the container.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StopOutcome {
    /// Container had already exited or been removed before `SIGTERM` was delivered.
    AlreadyStopped,
    /// Container exited cleanly after `SIGTERM` within the configured grace period.
    Graceful,
    /// Container ignored `SIGTERM` past the grace period and was terminated with `SIGKILL`.
    ForcedSigkill,
}

/// Terminal outcome of [`run_ephemeral_container`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ContainerRunOutcome {
    /// Container ran to completion and exited on its own.
    Exited(ContainerExit),
    /// Execution was cancelled via [`CancellationToken`] / [`JobCancellationRegistry`].
    Cancelled { stop: StopOutcome },
    /// Execution exceeded [`ContainerSpec::timeout`].
    TimedOut { stop: StopOutcome },
}

/// Narrow, `bollard`-free interface for managing ephemeral Tachyon CI job containers.
pub trait ContainerDriver: Send + Sync {
    /// Create a container from `spec` without starting it.
    fn create(&self, spec: &ContainerSpec) -> impl Future<Output = Result<ContainerId, DockerDriverError>> + Send;

    /// Start a previously created container.
    fn start(&self, id: &ContainerId) -> impl Future<Output = Result<(), DockerDriverError>> + Send;

    /// Wait for a container to exit and return its exit status.
    fn wait(&self, id: &ContainerId) -> impl Future<Output = Result<ContainerExit, DockerDriverError>> + Send;

    /// Stop a container by sending `SIGTERM`, waiting up to `grace_period`, and escalating to `SIGKILL`.
    fn stop(
        &self,
        id: &ContainerId,
        grace_period: Duration,
    ) -> impl Future<Output = Result<StopOutcome, DockerDriverError>> + Send;

    /// Idempotently force-remove a container and its anonymous volumes (`force=true, v=true`).
    ///
    /// Treats Docker `404 Not Found` as success.
    fn remove(&self, id: &ContainerId) -> impl Future<Output = Result<(), DockerDriverError>> + Send;

    /// List all `managed-by=tachyon` containers (`all: true`, including `created`, `exited`, and `dead`).
    fn list_managed(&self) -> impl Future<Output = Result<Vec<ManagedContainer>, DockerDriverError>> + Send;

    /// Stream demultiplexed `StdOut`/`StdErr` log chunks from a running container until the container
    /// exits, the stream terminates, or `cancel` is triggered.
    fn stream_logs(
        &self,
        id: &ContainerId,
        tx: mpsc::Sender<ContainerLogChunk>,
        cancel: CancellationToken,
    ) -> impl Future<Output = Result<(), DockerDriverError>> + Send {
        let _ = (id, tx, cancel);
        async { Ok(()) }
    }
}

/// Object-safe adapter over [`ContainerDriver`] enabling runtime dependency injection in
/// `RunJobWorkflow`, `OrphanReaper`, and black-box daemon tests without a live Docker daemon.
pub trait DynContainerDriver: Send + Sync {
    fn dyn_create<'a>(&'a self, spec: &'a ContainerSpec) -> BoxFuture<'a, Result<ContainerId, DockerDriverError>>;
    fn dyn_start<'a>(&'a self, id: &'a ContainerId) -> BoxFuture<'a, Result<(), DockerDriverError>>;
    fn dyn_wait<'a>(&'a self, id: &'a ContainerId) -> BoxFuture<'a, Result<ContainerExit, DockerDriverError>>;
    fn dyn_stop<'a>(
        &'a self,
        id: &'a ContainerId,
        grace_period: Duration,
    ) -> BoxFuture<'a, Result<StopOutcome, DockerDriverError>>;
    fn dyn_remove<'a>(&'a self, id: &'a ContainerId) -> BoxFuture<'a, Result<(), DockerDriverError>>;
    fn dyn_list_managed(&self) -> BoxFuture<'_, Result<Vec<ManagedContainer>, DockerDriverError>>;
    fn dyn_stream_logs<'a>(
        &'a self,
        id: &'a ContainerId,
        tx: mpsc::Sender<ContainerLogChunk>,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<(), DockerDriverError>>;
}

impl<D: ContainerDriver + 'static> DynContainerDriver for D {
    fn dyn_create<'a>(&'a self, spec: &'a ContainerSpec) -> BoxFuture<'a, Result<ContainerId, DockerDriverError>> {
        Box::pin(ContainerDriver::create(self, spec))
    }

    fn dyn_start<'a>(&'a self, id: &'a ContainerId) -> BoxFuture<'a, Result<(), DockerDriverError>> {
        Box::pin(ContainerDriver::start(self, id))
    }

    fn dyn_wait<'a>(&'a self, id: &'a ContainerId) -> BoxFuture<'a, Result<ContainerExit, DockerDriverError>> {
        Box::pin(ContainerDriver::wait(self, id))
    }

    fn dyn_stop<'a>(
        &'a self,
        id: &'a ContainerId,
        grace_period: Duration,
    ) -> BoxFuture<'a, Result<StopOutcome, DockerDriverError>> {
        Box::pin(ContainerDriver::stop(self, id, grace_period))
    }

    fn dyn_remove<'a>(&'a self, id: &'a ContainerId) -> BoxFuture<'a, Result<(), DockerDriverError>> {
        Box::pin(ContainerDriver::remove(self, id))
    }

    fn dyn_list_managed(&self) -> BoxFuture<'_, Result<Vec<ManagedContainer>, DockerDriverError>> {
        Box::pin(ContainerDriver::list_managed(self))
    }

    fn dyn_stream_logs<'a>(
        &'a self,
        id: &'a ContainerId,
        tx: mpsc::Sender<ContainerLogChunk>,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<(), DockerDriverError>> {
        Box::pin(ContainerDriver::stream_logs(self, id, tx, cancel))
    }
}

/// Cloneable, type-erased [`ContainerDriver`] handle.
#[derive(Clone)]
pub struct SharedContainerDriver {
    inner: Arc<dyn DynContainerDriver>,
}

impl SharedContainerDriver {
    #[must_use]
    pub fn new<D: ContainerDriver + 'static>(driver: D) -> Self {
        Self {
            inner: Arc::new(driver),
        }
    }
}

impl ContainerDriver for SharedContainerDriver {
    async fn create(&self, spec: &ContainerSpec) -> Result<ContainerId, DockerDriverError> {
        self.inner.dyn_create(spec).await
    }

    async fn start(&self, id: &ContainerId) -> Result<(), DockerDriverError> {
        self.inner.dyn_start(id).await
    }

    async fn wait(&self, id: &ContainerId) -> Result<ContainerExit, DockerDriverError> {
        self.inner.dyn_wait(id).await
    }

    async fn stop(&self, id: &ContainerId, grace_period: Duration) -> Result<StopOutcome, DockerDriverError> {
        self.inner.dyn_stop(id, grace_period).await
    }

    async fn remove(&self, id: &ContainerId) -> Result<(), DockerDriverError> {
        self.inner.dyn_remove(id).await
    }

    async fn list_managed(&self) -> Result<Vec<ManagedContainer>, DockerDriverError> {
        self.inner.dyn_list_managed().await
    }

    async fn stream_logs(
        &self,
        id: &ContainerId,
        tx: mpsc::Sender<ContainerLogChunk>,
        cancel: CancellationToken,
    ) -> Result<(), DockerDriverError> {
        self.inner.dyn_stream_logs(id, tx, cancel).await
    }
}

/// Container-driver registry held in the DI container so `RunJobWorkflow` and `OrphanReaper`
/// share either the live [`BollardContainerDriver`] or an injected test double.
#[derive(Clone, Default)]
pub struct JobContainerDriver {
    driver: Arc<RwLock<Option<SharedContainerDriver>>>,
}

impl JobContainerDriver {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_driver<D: ContainerDriver + 'static>(driver: D) -> Self {
        Self {
            driver: Arc::new(RwLock::new(Some(SharedContainerDriver::new(driver)))),
        }
    }

    /// Replace or install the active container driver (used by `serve` and tests).
    pub fn set<D: ContainerDriver + 'static>(&self, driver: D) {
        let mut guard = self.driver.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(SharedContainerDriver::new(driver));
    }

    /// Return the installed driver, or lazily connect to the local Docker daemon via `DockerConfig`.
    pub fn resolve_or_connect(&self, config: &DockerConfig) -> Result<SharedContainerDriver, DockerDriverError> {
        if let Some(existing) = self
            .driver
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Ok(existing);
        }

        let connected = SharedContainerDriver::new(BollardContainerDriver::connect_from_config(config)?);
        let mut guard = self.driver.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.clone() {
            return Ok(existing);
        }
        *guard = Some(connected.clone());
        Ok(connected)
    }

    #[must_use]
    pub fn current(&self) -> Option<SharedContainerDriver> {
        self.driver
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Local Docker Engine task driver backed by [`bollard::Docker`].
#[derive(Clone, Debug)]
pub struct BollardContainerDriver {
    docker: Docker,
}

impl BollardContainerDriver {
    /// Connect to the local Docker daemon using [`DockerConfig`].
    pub fn connect_from_config(config: &DockerConfig) -> Result<Self, DockerDriverError> {
        let docker = match config.normalized_socket_path() {
            Some(path) => {
                let socket = path.to_string_lossy();
                Docker::connect_with_unix(&socket, 120, API_DEFAULT_VERSION)
                    .map_err(|err| DockerDriverError::Connect(err.to_string()))?
            }
            None => Docker::connect_with_local_defaults().map_err(|err| DockerDriverError::Connect(err.to_string()))?,
        };
        Ok(Self { docker })
    }

    /// Connect to the local Docker daemon using Bollard's default socket discovery.
    pub fn connect_local() -> Result<Self, DockerDriverError> {
        let docker =
            Docker::connect_with_local_defaults().map_err(|err| DockerDriverError::Connect(err.to_string()))?;
        Ok(Self { docker })
    }

    /// Wrap an existing [`bollard::Docker`] client.
    #[must_use]
    pub const fn from_client(docker: Docker) -> Self {
        Self { docker }
    }

    /// Access the underlying [`bollard::Docker`] client (for diagnostics/inspection in tests).
    #[must_use]
    pub const fn client(&self) -> &Docker {
        &self.docker
    }

    /// Verify connectivity to the Docker daemon via `/_ping`.
    pub async fn ping(&self) -> Result<(), DockerDriverError> {
        self.docker
            .ping()
            .await
            .map(|_| ())
            .map_err(|err| DockerDriverError::api("ping", err))
    }

    async fn send_signal(&self, id: &ContainerId, signal: &str) -> Result<SignalDelivery, DockerDriverError> {
        let options = KillContainerOptionsBuilder::default().signal(signal).build();
        match self.docker.kill_container(id.as_str(), Some(options)).await {
            Ok(()) => Ok(SignalDelivery::Sent),
            Err(err) if is_not_found(&err) || is_conflict(&err) => Ok(SignalDelivery::AlreadyStopped),
            Err(err) => Err(DockerDriverError::api("kill_container", err)),
        }
    }
}

enum SignalDelivery {
    Sent,
    AlreadyStopped,
}

impl ContainerDriver for BollardContainerDriver {
    async fn create(&self, spec: &ContainerSpec) -> Result<ContainerId, DockerDriverError> {
        if let Some(layout) = &spec.warm_caches {
            layout.ensure_host_dirs().await?;
        }

        let binds = spec.effective_binds();
        let host_config = HostConfig {
            // The Tachyon runner image already runs `/usr/bin/tini` as PID 1;
            // setting `init: Some(true)` would nest `tini` under `docker-init`.
            binds: (!binds.is_empty()).then_some(binds),
            extra_hosts: Some(spec.effective_extra_hosts()),
            cpu_shares: spec.resources.cpu_shares,
            memory_reservation: spec.resources.memory_reservation_bytes,
            memory: spec.resources.memory_hard_limit_bytes,
            pids_limit: spec.resources.pids_limit,
            ..Default::default()
        };

        let body = ContainerCreateBody {
            image: Some(spec.image.as_str().to_owned()),
            cmd: (!spec.cmd.is_empty()).then(|| spec.cmd.clone()),
            entrypoint: spec.entrypoint.clone(),
            working_dir: spec.working_dir.as_ref().map(|dir| dir.as_str().to_owned()),
            env: Some(spec.effective_env()),
            labels: Some(spec.labels.to_docker_labels()),
            host_config: Some(host_config),
            ..Default::default()
        };

        let options = spec
            .name
            .as_ref()
            .map(|name| CreateContainerOptionsBuilder::default().name(name.as_str()).build());

        let response = self
            .docker
            .create_container(options, body)
            .await
            .map_err(|err| DockerDriverError::api("create_container", err))?;

        ContainerId::parse(&response.id).ok_or(DockerDriverError::InvalidContainerId(response.id))
    }

    async fn start(&self, id: &ContainerId) -> Result<(), DockerDriverError> {
        self.docker
            .start_container(id.as_str(), None)
            .await
            .map(|_| ())
            .map_err(|err| DockerDriverError::api("start_container", err))
    }

    async fn wait(&self, id: &ContainerId) -> Result<ContainerExit, DockerDriverError> {
        let mut stream = self.docker.wait_container(id.as_str(), None);
        match stream.next().await {
            Some(Ok(response)) => Ok(ContainerExit {
                status_code: response.status_code,
                error: response.error.and_then(|err| err.message).filter(|m| !m.is_empty()),
            }),
            Some(Err(BollardError::DockerContainerWaitError { error, code })) => Ok(ContainerExit {
                status_code: code,
                error: (!error.is_empty()).then_some(error),
            }),
            Some(Err(err)) => Err(DockerDriverError::api("wait_container", err)),
            None => Err(DockerDriverError::WaitStreamEnded),
        }
    }

    async fn stop(&self, id: &ContainerId, grace_period: Duration) -> Result<StopOutcome, DockerDriverError> {
        match self.send_signal(id, "SIGTERM").await? {
            SignalDelivery::AlreadyStopped => return Ok(StopOutcome::AlreadyStopped),
            SignalDelivery::Sent => {}
        }

        match tokio::time::timeout(grace_period, self.wait(id)).await {
            Ok(Ok(_)) => Ok(StopOutcome::Graceful),
            Ok(Err(err)) => {
                tracing::debug!(
                    container_id = %id,
                    error = %err,
                    "wait_container errored during SIGTERM grace window; escalating to SIGKILL"
                );
                let _ = self.send_signal(id, "SIGKILL").await?;
                let _ = tokio::time::timeout(POST_SIGKILL_SETTLE_TIMEOUT, self.wait(id)).await;
                Ok(StopOutcome::ForcedSigkill)
            }
            Err(_) => {
                let _ = self.send_signal(id, "SIGKILL").await?;
                let _ = tokio::time::timeout(POST_SIGKILL_SETTLE_TIMEOUT, self.wait(id)).await;
                Ok(StopOutcome::ForcedSigkill)
            }
        }
    }

    async fn remove(&self, id: &ContainerId) -> Result<(), DockerDriverError> {
        let options = RemoveContainerOptionsBuilder::default().force(true).v(true).build();
        match self.docker.remove_container(id.as_str(), Some(options)).await {
            Ok(()) => Ok(()),
            Err(err) if is_not_found(&err) => Ok(()),
            Err(err) => Err(DockerDriverError::api("remove_container", err)),
        }
    }

    async fn list_managed(&self) -> Result<Vec<ManagedContainer>, DockerDriverError> {
        let mut filters = HashMap::new();
        filters.insert(
            "label".to_owned(),
            vec![format!("{LABEL_MANAGED_BY}={MANAGED_BY_VALUE}")],
        );
        let options = ListContainersOptionsBuilder::default()
            .all(true)
            .filters(&filters)
            .build();

        let summaries = self
            .docker
            .list_containers(Some(options))
            .await
            .map_err(|err| DockerDriverError::api("list_containers", err))?;

        Ok(summaries.into_iter().filter_map(map_container_summary).collect())
    }

    async fn stream_logs(
        &self,
        id: &ContainerId,
        tx: mpsc::Sender<ContainerLogChunk>,
        cancel: CancellationToken,
    ) -> Result<(), DockerDriverError> {
        let options = LogsOptionsBuilder::default()
            .follow(true)
            .stdout(true)
            .stderr(true)
            .timestamps(false)
            .build();
        let mut stream = self.docker.logs(id.as_str(), Some(options));

        loop {
            let next_item = tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                item = stream.next() => item,
            };

            let Some(item) = next_item else {
                break;
            };

            match item {
                Ok(output) => {
                    let chunk = match output {
                        LogOutput::StdOut { message } | LogOutput::Console { message } if !message.is_empty() => {
                            Some(ContainerLogChunk {
                                stream: ContainerLogStream::Stdout,
                                bytes: message,
                            })
                        }
                        LogOutput::StdErr { message } if !message.is_empty() => Some(ContainerLogChunk {
                            stream: ContainerLogStream::Stderr,
                            bytes: message,
                        }),
                        LogOutput::StdOut { .. }
                        | LogOutput::StdErr { .. }
                        | LogOutput::Console { .. }
                        | LogOutput::StdIn { .. } => None,
                    };
                    if let Some(chunk) = chunk
                        && let Err(err) = tx.try_send(chunk)
                    {
                        match err {
                            mpsc::error::TrySendError::Full(_) => {
                                tracing::debug!(container_id = %id, "dropping container log chunk due to backpressure");
                            }
                            mpsc::error::TrySendError::Closed(_) => break,
                        }
                    }
                }
                Err(err) if is_not_found(&err) => break,
                Err(err) => return Err(DockerDriverError::api("logs", err)),
            }
        }

        Ok(())
    }
}

/// Execute an ephemeral container (`create` -> `start` -> `wait`) with cooperative cancellation,
/// optional timeout escalation (`SIGTERM` -> `SIGKILL`), and a guaranteed idempotent finalizer
/// (`remove(force=true, v=true)`) on every exit path.
pub async fn run_ephemeral_container<D: ContainerDriver>(
    driver: &D,
    spec: &ContainerSpec,
    cancel_token: CancellationToken,
) -> Result<ContainerRunOutcome, DockerDriverError> {
    run_ephemeral_container_with_logs(driver, spec, cancel_token, None).await
}

/// Execute an ephemeral container while optionally streaming demultiplexed `StdOut`/`StdErr` logs
/// into `log_tx` concurrently with container execution.
pub async fn run_ephemeral_container_with_logs<D: ContainerDriver>(
    driver: &D,
    spec: &ContainerSpec,
    cancel_token: CancellationToken,
    log_tx: Option<mpsc::Sender<ContainerLogChunk>>,
) -> Result<ContainerRunOutcome, DockerDriverError> {
    let id = driver.create(spec).await?;

    if let Err(start_err) = driver.start(&id).await {
        finalize_container(driver, &id).await;
        return Err(start_err);
    }

    let outcome = match log_tx {
        Some(tx) => wait_for_outcome_with_logs(driver, &id, spec, cancel_token, tx).await,
        None => wait_for_outcome(driver, &id, spec, cancel_token).await,
    };

    match outcome {
        Ok(result) => {
            driver.remove(&id).await?;
            Ok(result)
        }
        Err(wait_err) => {
            let _ = driver.stop(&id, spec.stop_grace_period).await;
            finalize_container(driver, &id).await;
            Err(wait_err)
        }
    }
}

async fn wait_for_outcome_with_logs<D: ContainerDriver>(
    driver: &D,
    id: &ContainerId,
    spec: &ContainerSpec,
    cancel_token: CancellationToken,
    log_tx: mpsc::Sender<ContainerLogChunk>,
) -> Result<ContainerRunOutcome, DockerDriverError> {
    let log_cancel = CancellationToken::new();
    let log_fut = driver.stream_logs(id, log_tx, log_cancel.clone());
    tokio::pin!(log_fut);

    let wait_fut = wait_for_outcome(driver, id, spec, cancel_token);
    tokio::pin!(wait_fut);

    let mut log_finished = false;
    let outcome = loop {
        tokio::select! {
            res = &mut wait_fut => break res,
            log_res = &mut log_fut, if !log_finished => {
                log_finished = true;
                if let Err(err) = log_res {
                    tracing::debug!(container_id = %id, error = %err, "container log stream ended with error");
                }
            }
        }
    };

    if !log_finished
        && tokio::time::timeout(CONTAINER_LOG_DRAIN_TIMEOUT, &mut log_fut)
            .await
            .is_err()
    {
        log_cancel.cancel();
        let _ = tokio::time::timeout(Duration::from_millis(250), &mut log_fut).await;
    }

    outcome
}

/// Convenience wrapper binding [`run_ephemeral_container`] to [`JobCancellationRegistry`].
///
/// Automatically registers the job's cancellation token before container creation and releases it
/// on every exit path.
pub async fn run_ephemeral_container_with_registry<D: ContainerDriver>(
    driver: &D,
    spec: &ContainerSpec,
    cancellations: &JobCancellationRegistry,
) -> Result<ContainerRunOutcome, DockerDriverError> {
    let job_id = spec.labels.job_id.get();
    let token = cancellations.token(job_id);
    let result = run_ephemeral_container(driver, spec, token).await;
    cancellations.release(job_id);
    result
}

async fn wait_for_outcome<D: ContainerDriver>(
    driver: &D,
    id: &ContainerId,
    spec: &ContainerSpec,
    cancel_token: CancellationToken,
) -> Result<ContainerRunOutcome, DockerDriverError> {
    let wait_fut = driver.wait(id);
    tokio::pin!(wait_fut);

    match spec.timeout {
        Some(timeout) => {
            let sleep = tokio::time::sleep(timeout);
            tokio::pin!(sleep);

            tokio::select! {
                res = &mut wait_fut => res.map(ContainerRunOutcome::Exited),
                () = cancel_token.cancelled() => {
                    let stop = driver.stop(id, spec.stop_grace_period).await?;
                    Ok(ContainerRunOutcome::Cancelled { stop })
                }
                () = &mut sleep => {
                    let stop = driver.stop(id, spec.stop_grace_period).await?;
                    Ok(ContainerRunOutcome::TimedOut { stop })
                }
            }
        }
        None => {
            tokio::select! {
                res = &mut wait_fut => res.map(ContainerRunOutcome::Exited),
                () = cancel_token.cancelled() => {
                    let stop = driver.stop(id, spec.stop_grace_period).await?;
                    Ok(ContainerRunOutcome::Cancelled { stop })
                }
            }
        }
    }
}

async fn finalize_container<D: ContainerDriver>(driver: &D, id: &ContainerId) {
    if let Err(err) = driver.remove(id).await {
        tracing::warn!(
            container_id = %id,
            error = %err,
            "failed to remove container during error finalization"
        );
    }
}

fn map_container_summary(summary: ContainerSummary) -> Option<ManagedContainer> {
    let id = summary.id.as_deref().and_then(ContainerId::parse)?;
    let name = summary
        .names
        .as_ref()
        .and_then(|names| names.first())
        .map(|name| name.trim_start_matches('/').to_owned());
    let state = summary
        .state
        .map(|s| ContainerState::parse(s.as_ref()))
        .unwrap_or_else(|| ContainerState::Unknown("missing".to_owned()));
    let labels = summary
        .labels
        .as_ref()
        .map(ParsedContainerLabels::from_docker_labels)
        .unwrap_or_default();

    Some(ManagedContainer {
        id,
        name,
        state,
        created_at_unix: summary.created,
        labels,
    })
}

fn is_not_found(err: &BollardError) -> bool {
    matches!(err, BollardError::DockerResponseServerError { status_code: 404, .. })
}

fn is_conflict(err: &BollardError) -> bool {
    matches!(err, BollardError::DockerResponseServerError { status_code: 409, .. })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};

    use super::*;
    use crate::services::docker::fencing::{ContainerLabels, FencingToken};
    use crate::support::{NonEmptyString, RunnerSlotId, WorkflowJobId};

    #[derive(Clone, Default)]
    struct FakeDriver {
        fail_start: bool,
        wait_delay: Duration,
        removed: Arc<Mutex<Vec<ContainerId>>>,
        stopped: Arc<AtomicBool>,
    }

    impl ContainerDriver for FakeDriver {
        async fn create(&self, _spec: &ContainerSpec) -> Result<ContainerId, DockerDriverError> {
            Ok(ContainerId::parse("fake-container-1").expect("valid id"))
        }

        async fn start(&self, _id: &ContainerId) -> Result<(), DockerDriverError> {
            if self.fail_start {
                return Err(DockerDriverError::DockerApi {
                    operation: "start_container",
                    message: "simulated start failure".to_owned(),
                });
            }
            Ok(())
        }

        async fn wait(&self, _id: &ContainerId) -> Result<ContainerExit, DockerDriverError> {
            tokio::time::sleep(self.wait_delay).await;
            Ok(ContainerExit {
                status_code: 0,
                error: None,
            })
        }

        async fn stop(&self, _id: &ContainerId, _grace_period: Duration) -> Result<StopOutcome, DockerDriverError> {
            self.stopped.store(true, Ordering::SeqCst);
            Ok(StopOutcome::Graceful)
        }

        async fn remove(&self, id: &ContainerId) -> Result<(), DockerDriverError> {
            self.removed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(id.clone());
            Ok(())
        }

        async fn list_managed(&self) -> Result<Vec<ManagedContainer>, DockerDriverError> {
            Ok(Vec::new())
        }
    }

    fn test_spec() -> ContainerSpec {
        let labels = ContainerLabels::new(
            RunnerSlotId::new(1),
            WorkflowJobId::new(2),
            FencingToken::new("boot-test", 1),
        );
        ContainerSpec::new(NonEmptyString::parse("tachyon-runner:local").expect("image"), labels)
    }

    #[tokio::test]
    async fn start_failure_still_executes_idempotent_remove_finalizer() {
        let driver = FakeDriver {
            fail_start: true,
            ..Default::default()
        };

        let result = run_ephemeral_container(&driver, &test_spec(), CancellationToken::new()).await;
        assert!(result.is_err());
        let removed = driver.removed.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].as_str(), "fake-container-1");
    }

    #[tokio::test]
    async fn timeout_stops_and_removes_container() {
        let driver = FakeDriver {
            wait_delay: Duration::from_secs(30),
            ..Default::default()
        };
        let spec = test_spec().with_timeout(Duration::from_millis(50));

        let outcome = run_ephemeral_container(&driver, &spec, CancellationToken::new())
            .await
            .expect("timeout should return TimedOut outcome");
        assert_eq!(
            outcome,
            ContainerRunOutcome::TimedOut {
                stop: StopOutcome::Graceful
            }
        );
        assert!(driver.stopped.load(Ordering::SeqCst));
        let removed = driver.removed.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(removed.len(), 1);
    }
}
