//! Minimal shared kernel for Tachyon API and error DTOs.
//!
//! Boundary rule: `tachyon-shared` MUST remain a pure data/contract crate with
//! no web framework, database, or async runtime dependencies.

mod cache;
mod error;
mod github;
mod health;
mod logs;
mod repository;

pub use cache::{CachePruneRequest, CachePruneResponse, CacheStatsResponse};
pub use error::{ApiErrorCode, ApiErrorResponse};
pub use github::{
    GithubAppConfiguredVia, GithubAppManifest, GithubAppSetupRequest, GithubAppStatusResponse,
    GithubManifestCallbackRequest, GithubManifestHookAttributes, GithubManifestStartRequest,
    GithubManifestStartResponse,
};
pub use health::{HealthResponse, HealthStatus};
pub use logs::{
    JobLogLine, JobLogStepSummary, JobLogStreamComplete, JobLogsResponse, LogPruneResponse, LogSource, StepLogStatus,
};
pub use repository::{AvailableRepositoryResponse, RegisterRepositoryRequest, RepositoryResponse};
