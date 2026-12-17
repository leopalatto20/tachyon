use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::prelude::Enum;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use tachyon_shared::{JobEventKind, JobEventLevel as SharedJobEventLevel};

use crate::models::WorkflowJob;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum JobEventType {
    JobQueued,
    JobStarted,
    JobCompleted,
    StatusChanged,
    SlotAssigned,
    LogChunk,
    StepStarted,
    StepCompleted,
    StepFailed,
    Error,
    Metric,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum JobEventLevel {
    Debug,
    Info,
    Warn,
    Error,
}

impl From<JobEventType> for JobEventKind {
    fn from(value: JobEventType) -> Self {
        match value {
            JobEventType::JobQueued => Self::JobQueued,
            JobEventType::JobStarted => Self::JobStarted,
            JobEventType::JobCompleted => Self::JobCompleted,
            JobEventType::StatusChanged => Self::StatusChanged,
            JobEventType::SlotAssigned => Self::SlotAssigned,
            JobEventType::LogChunk => Self::LogChunk,
            JobEventType::StepStarted => Self::StepStarted,
            JobEventType::StepCompleted => Self::StepCompleted,
            JobEventType::StepFailed => Self::StepFailed,
            JobEventType::Error => Self::Error,
            JobEventType::Metric => Self::Metric,
        }
    }
}

impl From<JobEventLevel> for SharedJobEventLevel {
    fn from(value: JobEventLevel) -> Self {
        match value {
            JobEventLevel::Debug => Self::Debug,
            JobEventLevel::Info => Self::Info,
            JobEventLevel::Warn => Self::Warn,
            JobEventLevel::Error => Self::Error,
        }
    }
}

#[model]
pub struct JobEvent {
    pub id: i64,
    pub workflow_job_id: i64,
    pub sequence: i64,
    pub event_type: JobEventType,
    #[default]
    pub level: JobEventLevel,
    pub message: String,
    pub payload_json: Option<serde_json::Value>,
    pub occurred_at: Timestamp,
    pub dedup_key: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub workflow_job: BelongsTo<WorkflowJob>,
}

#[factory(JobEvent)]
pub struct JobEventFactory;

impl JobEventFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<JobEvent> {
        create!(JobEvent {
            workflow_job: WorkflowJob::factory(),
            sequence: fake.unique().number(1_i64..=9_999_999_i64),
            event_type: JobEventType::StatusChanged,
            message: fake.sentence(),
            occurred_at: laravel::now(),
        })
    }

    pub fn error(self) -> Self {
        self.state(|event, _| event.event_type(JobEventType::Error).level(JobEventLevel::Error))
    }
}
