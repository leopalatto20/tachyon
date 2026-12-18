//! Synthetic workflow-run read model projected from `workflow_jobs` grouped by
//! `(repository_id, github_run_id, run_attempt)`.

use std::collections::{BTreeMap, HashMap};

use laravel::db::{self, col};
use laravel::time::Timestamp;
use tachyon_shared::{
    FailedStepResponse, JobConclusion, RunJobCounts, RunJobResponse, RunListResponse, RunLookupResponse, RunResponse,
    RunStatus,
};

use super::ControlPlaneError;
use crate::models::{JobEvent, JobEventType, Repository, WorkflowJob, WorkflowJobConclusion, WorkflowJobStatus};
use crate::support::{GitHubRunId, NonEmptyString};

pub const DEFAULT_RUN_PAGE_SIZE: u64 = 20;
pub const MAX_RUN_PAGE_SIZE: u64 = 100;

/// Rollup precedence: the first conclusion present among a completed run's jobs wins.
const CONCLUSION_PRECEDENCE: [WorkflowJobConclusion; 8] = [
    WorkflowJobConclusion::Failure,
    WorkflowJobConclusion::TimedOut,
    WorkflowJobConclusion::Cancelled,
    WorkflowJobConclusion::ActionRequired,
    WorkflowJobConclusion::Stale,
    WorkflowJobConclusion::Success,
    WorkflowJobConclusion::Neutral,
    WorkflowJobConclusion::Skipped,
];

/// Repository reference accepted by `?repo=`: a local id or `owner/name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoSelector {
    Id(i64),
    FullName(String),
}

impl RepoSelector {
    pub fn parse(raw: &str) -> Result<Self, ControlPlaneError> {
        let trimmed = raw.trim();
        if let Ok(id) = trimmed.parse::<i64>() {
            return Ok(Self::Id(id));
        }
        match trimmed.split_once('/') {
            Some((owner, name)) if !owner.is_empty() && !name.is_empty() && !name.contains('/') => {
                Ok(Self::FullName(trimmed.to_owned()))
            }
            _ => Err(ControlPlaneError::Invalid(format!(
                "`repo` must be a repository id or `owner/name`, got `{trimmed}`"
            ))),
        }
    }

    pub async fn resolve(&self) -> Result<Repository, ControlPlaneError> {
        let repository = match self {
            Self::Id(id) => Repository::find(*id).await?,
            Self::FullName(full_name) => {
                Repository::query()
                    .filter(Repository::full_name.eq(full_name))
                    .first()
                    .await?
            }
        };
        repository.ok_or_else(|| ControlPlaneError::NotFound("repository not found".to_owned()))
    }
}

/// Exactly one of `sha`, `branch`, or `run_id` narrowing a repository to the runs of interest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunScope {
    Sha(NonEmptyString),
    Branch(NonEmptyString),
    RunId(GitHubRunId),
}

impl RunScope {
    pub fn parse(sha: Option<&str>, branch: Option<&str>, run_id: Option<i64>) -> Result<Self, ControlPlaneError> {
        let sha = sha.and_then(NonEmptyString::parse);
        let branch = branch.and_then(NonEmptyString::parse);
        match (sha, branch, run_id) {
            (Some(sha), None, None) => Ok(Self::Sha(sha)),
            (None, Some(branch), None) => Ok(Self::Branch(branch)),
            (None, None, Some(run_id)) => Ok(Self::RunId(GitHubRunId::new(run_id))),
            _ => Err(ControlPlaneError::Invalid(
                "specify exactly one of `sha`, `branch`, or `run_id`".to_owned(),
            )),
        }
    }
}

/// A repository plus scope whose latest run attempts are read or watched.
#[derive(Clone, Debug)]
pub struct RunTarget {
    pub repository: Repository,
    pub scope: RunScope,
}

impl RunTarget {
    /// Cheap relevance check used to filter broadcast notifications before re-querying SQLite.
    #[must_use]
    pub fn could_include(&self, job: &WorkflowJob) -> bool {
        if job.repository_id != self.repository.id {
            return false;
        }
        match &self.scope {
            RunScope::Sha(sha) => job.head_sha.as_deref() == Some(sha.as_str()),
            RunScope::Branch(branch) => job.head_branch.as_deref() == Some(branch.as_str()),
            RunScope::RunId(run_id) => job.github_run_id == run_id.get(),
        }
    }

    /// Jobs of the latest attempt of every run in scope, ordered by id.
    ///
    /// A branch resolves to its most recently seen head SHA so stale pushes never block a watch.
    pub async fn latest_attempt_jobs(&self) -> laravel::Result<Vec<WorkflowJob>> {
        let base = WorkflowJob::query().filter(WorkflowJob::repository_id.eq(self.repository.id));
        let scoped = match &self.scope {
            RunScope::Sha(sha) => base.filter(WorkflowJob::head_sha.eq(sha.as_str())),
            RunScope::RunId(run_id) => base.filter(WorkflowJob::github_run_id.eq(run_id.get())),
            RunScope::Branch(branch) => {
                let on_branch = base.filter(WorkflowJob::head_branch.eq(branch.as_str()));
                let Some(newest) = on_branch.clone().order_by(WorkflowJob::id.desc()).first().await? else {
                    return Ok(Vec::new());
                };
                match newest.head_sha {
                    Some(sha) => on_branch.filter(WorkflowJob::head_sha.eq(sha)),
                    None => on_branch.filter(WorkflowJob::github_run_id.eq(newest.github_run_id)),
                }
            }
        };

        let jobs = scoped.order_by(WorkflowJob::id.asc()).get().await?;
        Ok(match &self.scope {
            RunScope::RunId(_) => keep_latest_attempts(jobs),
            RunScope::Sha(_) | RunScope::Branch(_) => keep_latest_workflow_runs(jobs),
        })
    }
}

/// Resolve the newest run attempt in scope with its jobs and failed-step excerpts.
pub async fn lookup_run(target: &RunTarget) -> Result<RunLookupResponse, ControlPlaneError> {
    let jobs = target.latest_attempt_jobs().await?;
    let Some(newest) = group_runs(jobs).into_iter().next() else {
        return Err(ControlPlaneError::NotFound(
            "no workflow runs match the lookup".to_owned(),
        ));
    };

    let run = summarize_run(&target.repository, &newest);
    let mut failed_steps = failed_steps_by_job(&newest).await?;
    let jobs = newest
        .iter()
        .map(|job| job_response(job, failed_steps.remove(&job.id).unwrap_or_default()))
        .collect();

    Ok(RunLookupResponse { run, jobs })
}

/// Filters for the keyset-paginated run listing.
#[derive(Clone, Debug, Default)]
pub struct RunListFilters {
    pub repository: Option<Repository>,
    pub branch: Option<NonEmptyString>,
    pub sha: Option<NonEmptyString>,
    pub cursor: Option<String>,
    pub limit: Option<u64>,
}

/// List runs newest first, keyed by each run attempt's first-seen `workflow_jobs.id`.
///
/// That key never changes once a run attempt exists, so pages stay stable while new runs arrive.
pub async fn list_runs(filters: RunListFilters) -> Result<RunListResponse, ControlPlaneError> {
    let before = filters.cursor.as_deref().map(parse_cursor).transpose()?;
    let limit = filters
        .limit
        .unwrap_or(DEFAULT_RUN_PAGE_SIZE)
        .clamp(1, MAX_RUN_PAGE_SIZE);
    let repository_id = filters.repository.as_ref().map(|repository| repository.id);

    let mut keys: Vec<(i64, i64, i32, i64)> = db::table("workflow_jobs")
        .select((
            "repository_id",
            "github_run_id",
            "run_attempt",
            db::raw!("MIN(id)").alias("first_job_id"),
        ))
        .when_some(repository_id, |query, id| query.filter(col("repository_id").eq(id)))
        .when_some(filters.branch.as_ref(), |query, branch| {
            query.filter(col("head_branch").eq(branch.as_str()))
        })
        .when_some(filters.sha.as_ref(), |query, sha| {
            query.filter(col("head_sha").eq(sha.as_str()))
        })
        .group_by(["repository_id", "github_run_id", "run_attempt"])
        .when_some(before, |query, before| query.having(db::raw!("MIN(id) < {before}")))
        .order_by(db::raw!("MIN(id)").desc())
        .limit(limit + 1)
        .get()
        .await?;

    let has_more = u64::try_from(keys.len()).unwrap_or(u64::MAX) > limit;
    keys.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    let next_cursor = has_more
        .then(|| keys.last().map(|(_, _, _, first_job_id)| first_job_id.to_string()))
        .flatten();

    if keys.is_empty() {
        return Ok(RunListResponse {
            runs: Vec::new(),
            next_cursor: None,
        });
    }

    let mut run_ids: Vec<i64> = keys.iter().map(|(_, run_id, _, _)| *run_id).collect();
    run_ids.sort_unstable();
    run_ids.dedup();
    let mut jobs_by_run: HashMap<(i64, i64, i32), Vec<WorkflowJob>> = HashMap::new();
    for job in WorkflowJob::query()
        .when_some(repository_id, |query, id| {
            query.filter(WorkflowJob::repository_id.eq(id))
        })
        .filter(WorkflowJob::github_run_id.is_in(run_ids))
        .order_by(WorkflowJob::id.asc())
        .get()
        .await?
    {
        jobs_by_run
            .entry((job.repository_id, job.github_run_id, job.run_attempt))
            .or_default()
            .push(job);
    }

    let mut repository_ids: Vec<i64> = keys.iter().map(|(repository_id, _, _, _)| *repository_id).collect();
    repository_ids.sort_unstable();
    repository_ids.dedup();
    let repositories: HashMap<i64, Repository> = Repository::query()
        .filter(Repository::id.is_in(repository_ids))
        .get()
        .await?
        .into_iter()
        .map(|repository| (repository.id, repository))
        .collect();

    let runs = keys
        .iter()
        .filter_map(|(repository_id, run_id, attempt, _)| {
            let jobs = jobs_by_run.get(&(*repository_id, *run_id, *attempt))?;
            let repository = repositories.get(repository_id)?;
            Some(summarize_run(repository, jobs))
        })
        .collect();

    Ok(RunListResponse { runs, next_cursor })
}

/// Group jobs into run attempts, newest run (highest first-seen job id) first.
#[must_use]
pub fn group_runs(jobs: Vec<WorkflowJob>) -> Vec<Vec<WorkflowJob>> {
    let mut runs: BTreeMap<(i64, i32), Vec<WorkflowJob>> = BTreeMap::new();
    for job in jobs {
        runs.entry((job.github_run_id, job.run_attempt)).or_default().push(job);
    }
    let mut grouped: Vec<Vec<WorkflowJob>> = runs.into_values().collect();
    grouped.sort_by_key(|jobs| std::cmp::Reverse(jobs.iter().map(|job| job.id).min().unwrap_or(0)));
    grouped
}

/// Deterministic status/conclusion rollup of one run attempt's jobs.
#[must_use]
pub fn summarize_run(repository: &Repository, jobs: &[WorkflowJob]) -> RunResponse {
    let first = jobs.iter().min_by_key(|job| job.id);
    let status = rollup_status(jobs);
    let conclusion = (status == RunStatus::Completed)
        .then(|| rollup_conclusion(jobs))
        .flatten()
        .map(JobConclusion::from);
    let completed_at = (status == RunStatus::Completed)
        .then(|| jobs.iter().filter_map(|job| job.completed_at).max())
        .flatten();

    RunResponse {
        run_id: first.map_or(0, |job| job.github_run_id),
        run_attempt: first.map_or(1, |job| job.run_attempt),
        repository_id: repository.id,
        repository: repository.full_name.clone(),
        workflow_name: first.and_then(|job| job.workflow_name.clone()),
        head_sha: first.and_then(|job| job.head_sha.clone()),
        head_branch: first.and_then(|job| job.head_branch.clone()),
        status,
        conclusion,
        jobs: count_jobs(jobs),
        queued_at: format_ts(
            jobs.iter()
                .filter_map(|job| job.queued_at.or(Some(job.created_at)))
                .min(),
        ),
        started_at: format_ts(jobs.iter().filter_map(|job| job.started_at).min()),
        completed_at: format_ts(completed_at),
    }
}

#[must_use]
pub fn count_jobs(jobs: &[WorkflowJob]) -> RunJobCounts {
    let mut counts = RunJobCounts::default();
    for job in jobs {
        counts.total += 1;
        match job.status {
            WorkflowJobStatus::Queued => counts.queued += 1,
            WorkflowJobStatus::InProgress => counts.in_progress += 1,
            WorkflowJobStatus::Completed | WorkflowJobStatus::Cancelled | WorkflowJobStatus::Failed => {
                match job.effective_conclusion() {
                    Some(WorkflowJobConclusion::Success) => counts.succeeded += 1,
                    Some(WorkflowJobConclusion::Skipped | WorkflowJobConclusion::Neutral) | None => {
                        counts.skipped += 1;
                    }
                    Some(WorkflowJobConclusion::Cancelled) => counts.cancelled += 1,
                    Some(_) => counts.failed += 1,
                }
            }
        }
    }
    counts
}

/// Whether any terminal job concluded with a CI-failing conclusion.
#[must_use]
pub fn any_failed(jobs: &[WorkflowJob]) -> bool {
    jobs.iter().any(|job| {
        job.status.is_terminal()
            && job
                .effective_conclusion()
                .is_some_and(|conclusion| JobConclusion::from(conclusion).is_failing())
    })
}

fn rollup_status(jobs: &[WorkflowJob]) -> RunStatus {
    if jobs.iter().all(|job| job.status.is_terminal()) {
        RunStatus::Completed
    } else if jobs
        .iter()
        .any(|job| job.status == WorkflowJobStatus::InProgress || job.status.is_terminal())
    {
        RunStatus::InProgress
    } else {
        RunStatus::Queued
    }
}

fn rollup_conclusion(jobs: &[WorkflowJob]) -> Option<WorkflowJobConclusion> {
    let present: Vec<WorkflowJobConclusion> = jobs.iter().filter_map(WorkflowJob::effective_conclusion).collect();
    CONCLUSION_PRECEDENCE
        .into_iter()
        .find(|candidate| present.contains(candidate))
}

fn keep_latest_attempts(jobs: Vec<WorkflowJob>) -> Vec<WorkflowJob> {
    let mut latest: HashMap<i64, i32> = HashMap::new();
    for job in &jobs {
        let attempt = latest.entry(job.github_run_id).or_insert(job.run_attempt);
        *attempt = (*attempt).max(job.run_attempt);
    }
    jobs.into_iter()
        .filter(|job| latest.get(&job.github_run_id) == Some(&job.run_attempt))
        .collect()
}

/// Keep only the newest run (highest `github_run_id`) and its latest `run_attempt` per workflow
/// on a commit, so superseded or retried runs on the same SHA do not poison poll outcomes.
fn keep_latest_workflow_runs(jobs: Vec<WorkflowJob>) -> Vec<WorkflowJob> {
    let latest_attempts = keep_latest_attempts(jobs);
    let mut newest_run_by_workflow: HashMap<Option<String>, i64> = HashMap::new();
    for job in &latest_attempts {
        let entry = newest_run_by_workflow
            .entry(job.workflow_name.clone())
            .or_insert(job.github_run_id);
        *entry = (*entry).max(job.github_run_id);
    }
    latest_attempts
        .into_iter()
        .filter(|job| newest_run_by_workflow.get(&job.workflow_name) == Some(&job.github_run_id))
        .collect()
}

async fn failed_steps_by_job(jobs: &[WorkflowJob]) -> laravel::Result<HashMap<i64, Vec<FailedStepResponse>>> {
    let job_ids: Vec<i64> = jobs.iter().map(|job| job.id).collect();
    let mut steps: HashMap<i64, Vec<FailedStepResponse>> = HashMap::new();
    if job_ids.is_empty() {
        return Ok(steps);
    }

    let events = JobEvent::query()
        .filter(JobEvent::workflow_job_id.is_in(job_ids))
        .filter(JobEvent::event_type.eq(JobEventType::StepFailed))
        .order_by(JobEvent::workflow_job_id.asc())
        .order_by(JobEvent::sequence.asc())
        .get()
        .await?;
    for event in events {
        let payload = event.payload_json.unwrap_or_default();
        steps
            .entry(event.workflow_job_id)
            .or_default()
            .push(FailedStepResponse {
                number: payload["number"].as_i64().unwrap_or_default(),
                name: payload["name"].as_str().unwrap_or_default().to_owned(),
                conclusion: payload["conclusion"].as_str().unwrap_or("failure").to_owned(),
                error_tail: string_list(&payload["error_tail"]),
            });
    }
    Ok(steps)
}

fn job_response(job: &WorkflowJob, failed_steps: Vec<FailedStepResponse>) -> RunJobResponse {
    RunJobResponse {
        id: job.id,
        github_job_id: job.github_job_id,
        name: job.job_name.clone(),
        status: job.status.into(),
        conclusion: job.effective_conclusion().map(Into::into),
        labels: job.labels_json.0.clone(),
        started_at: format_ts(job.started_at),
        completed_at: format_ts(job.completed_at),
        duration_ms: job.duration_ms,
        failed_steps,
    }
}

fn parse_cursor(raw: &str) -> Result<i64, ControlPlaneError> {
    raw.trim()
        .parse::<i64>()
        .ok()
        .filter(|cursor| *cursor > 0)
        .ok_or_else(|| ControlPlaneError::Invalid(format!("invalid run cursor `{raw}`")))
}

#[must_use]
pub fn string_list(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[must_use]
pub fn format_ts(ts: Option<Timestamp>) -> Option<String> {
    ts.map(|ts| ts.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_selector_accepts_ids_and_full_names_only() {
        assert_eq!(RepoSelector::parse("42").ok(), Some(RepoSelector::Id(42)));
        assert_eq!(
            RepoSelector::parse(" acme/tachyon ").ok(),
            Some(RepoSelector::FullName("acme/tachyon".to_owned()))
        );
        assert!(RepoSelector::parse("acme").is_err());
        assert!(RepoSelector::parse("acme/a/b").is_err());
        assert!(RepoSelector::parse("/tachyon").is_err());
    }

    #[test]
    fn run_scope_requires_exactly_one_selector() {
        assert!(matches!(RunScope::parse(Some("abc"), None, None), Ok(RunScope::Sha(_))));
        assert!(matches!(
            RunScope::parse(None, Some("main"), None),
            Ok(RunScope::Branch(_))
        ));
        assert!(matches!(RunScope::parse(None, None, Some(7)), Ok(RunScope::RunId(_))));
        assert!(RunScope::parse(None, None, None).is_err());
        assert!(RunScope::parse(Some("  "), None, None).is_err());
        assert!(RunScope::parse(Some("abc"), Some("main"), None).is_err());
    }

    #[test]
    fn cursor_must_be_a_positive_integer() {
        assert_eq!(parse_cursor("17").ok(), Some(17));
        assert!(parse_cursor("0").is_err());
        assert!(parse_cursor("abc").is_err());
    }
}
