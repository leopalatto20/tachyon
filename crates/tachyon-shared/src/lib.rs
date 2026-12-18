//! Minimal shared kernel for Tachyon API and error DTOs.
//!
//! Boundary rule: `tachyon-shared` MUST remain a pure data/contract crate with
//! no web framework, database, or async runtime dependencies.

mod cache;
pub mod doctor;
mod error;
mod github;
mod health;
mod host;
mod labels;
mod logs;
mod repository;
mod runs;

pub use cache::{CachePruneRequest, CachePruneResponse, CacheStatsResponse, RepoCacheStatsResponse};
pub use doctor::{
    DiagnosticCode, DiagnosticSeverity, DoctorReport, DoctorSummary, FileDiff, FixApplicability, LabelSource,
    SourceSpan, SuggestedFix, TextEdit, WorkflowDiagnostic,
};
pub use error::{ApiErrorCode, ApiErrorResponse};
pub use github::{
    GithubAppConfiguredVia, GithubAppManifest, GithubAppSetupRequest, GithubAppStatusResponse,
    GithubManifestCallbackRequest, GithubManifestHookAttributes, GithubManifestStartRequest,
    GithubManifestStartResponse,
};
pub use health::{HealthResponse, HealthStatus};
pub use host::{
    HostAdmissionResponse, HostCacheRatio, HostNodeResponse, HostRunnerSlot, HostSaturation, HostStatusResponse,
    HostUtilization, NodeStatus, RunnerSlotState,
};
pub use labels::{canonical_label, labels_satisfied};
pub use logs::{
    JobLogLine, JobLogStepSummary, JobLogStreamComplete, JobLogsResponse, LogPruneResponse, LogSource, StepLogStatus,
};
pub use repository::{AvailableRepositoryResponse, RegisterRepositoryRequest, RepositoryResponse};
pub use runs::{
    CancelOutcome, FailedStepResponse, JobCancelResponse, JobConclusion, JobEventKind, JobEventLevel, JobStatus,
    PollEvent, PollOutcome, PollResponse, PollSummary, RerunOutcome, RunJobCounts, RunJobResponse, RunListResponse,
    RunLookupResponse, RunRerunRequest, RunRerunResponse, RunResponse, RunStatus,
};
