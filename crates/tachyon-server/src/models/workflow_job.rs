use laravel::db::Json;
use laravel::model::{BelongsTo, Faker, HasMany, IntoCreate, create, factory, model};
use laravel::prelude::Enum;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use tachyon_shared::{JobConclusion, JobStatus};

use crate::models::{JobEvent, Repository, RunnerSlot};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowJobStatus {
    Queued,
    InProgress,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowJobConclusion {
    Success,
    Failure,
    Cancelled,
    TimedOut,
    Skipped,
    Neutral,
    ActionRequired,
    Stale,
}

impl WorkflowJobStatus {
    /// Forward-only lifecycle rank (`queued < in_progress < terminal`) used to reject regressions.
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::Queued => 0,
            Self::InProgress => 1,
            Self::Completed | Self::Cancelled | Self::Failed => 2,
        }
    }

    #[must_use]
    pub const fn is_terminal(self) -> bool {
        self.rank() == 2
    }

    #[must_use]
    pub const fn is_active(self) -> bool {
        !self.is_terminal()
    }
}

impl From<WorkflowJobStatus> for JobStatus {
    fn from(value: WorkflowJobStatus) -> Self {
        match value {
            WorkflowJobStatus::Queued => Self::Queued,
            WorkflowJobStatus::InProgress => Self::InProgress,
            WorkflowJobStatus::Completed => Self::Completed,
            WorkflowJobStatus::Cancelled => Self::Cancelled,
            WorkflowJobStatus::Failed => Self::Failed,
        }
    }
}

impl From<WorkflowJobConclusion> for JobConclusion {
    fn from(value: WorkflowJobConclusion) -> Self {
        match value {
            WorkflowJobConclusion::Success => Self::Success,
            WorkflowJobConclusion::Failure => Self::Failure,
            WorkflowJobConclusion::Cancelled => Self::Cancelled,
            WorkflowJobConclusion::TimedOut => Self::TimedOut,
            WorkflowJobConclusion::Skipped => Self::Skipped,
            WorkflowJobConclusion::Neutral => Self::Neutral,
            WorkflowJobConclusion::ActionRequired => Self::ActionRequired,
            WorkflowJobConclusion::Stale => Self::Stale,
        }
    }
}

#[model]
pub struct WorkflowJob {
    pub id: i64,
    pub repository_id: i64,
    pub runner_slot_id: Option<i64>,
    pub github_job_id: i64,
    pub github_run_id: i64,
    #[default]
    pub run_attempt: i32,
    pub workflow_name: Option<String>,
    pub job_name: String,
    pub head_sha: Option<String>,
    pub head_branch: Option<String>,
    #[default]
    pub status: WorkflowJobStatus,
    pub conclusion: Option<WorkflowJobConclusion>,
    #[default]
    pub labels_json: Json<Vec<String>>,
    pub queued_at: Option<Timestamp>,
    pub started_at: Option<Timestamp>,
    pub completed_at: Option<Timestamp>,
    pub duration_ms: Option<i64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub repository: BelongsTo<Repository>,
    #[belongs_to]
    pub runner_slot: BelongsTo<Option<RunnerSlot>>,
    #[has_many]
    pub job_events: HasMany<JobEvent>,
}

impl WorkflowJob {
    /// Conclusion used for rollups, inferring one from terminal status when GitHub sent none.
    #[must_use]
    pub const fn effective_conclusion(&self) -> Option<WorkflowJobConclusion> {
        match (self.conclusion, self.status) {
            (Some(conclusion), _) => Some(conclusion),
            (None, WorkflowJobStatus::Failed) => Some(WorkflowJobConclusion::Failure),
            (None, WorkflowJobStatus::Cancelled) => Some(WorkflowJobConclusion::Cancelled),
            (None, WorkflowJobStatus::Completed) => Some(WorkflowJobConclusion::Neutral),
            (None, WorkflowJobStatus::Queued | WorkflowJobStatus::InProgress) => None,
        }
    }
}

#[factory(WorkflowJob)]
pub struct WorkflowJobFactory;

impl WorkflowJobFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<WorkflowJob> {
        create!(WorkflowJob {
            repository: Repository::factory(),
            github_job_id: fake.unique().number(1_000_i64..=9_999_999_i64),
            github_run_id: fake.number(1_000_i64..=9_999_999_i64),
            workflow_name: Some("CI".to_string()),
            job_name: format!("test-{}", fake.word()),
            head_sha: Some(fake.alphanumeric(40)),
            head_branch: Some("main".to_string()),
            labels_json: Json(vec!["self-hosted".to_string()]),
            queued_at: Some(laravel::now()),
        })
    }

    pub fn in_progress(self) -> Self {
        self.state(|job, _| job.status(WorkflowJobStatus::InProgress).started_at(laravel::now()))
    }

    pub fn completed(self) -> Self {
        self.state(|job, _| {
            job.status(WorkflowJobStatus::Completed)
                .conclusion(WorkflowJobConclusion::Success)
                .completed_at(laravel::now())
        })
    }
}
