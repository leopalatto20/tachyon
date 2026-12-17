use axum::Json;
use laravel::prelude::*;
use tachyon_shared::PollResponse;

use crate::actions::control_plane::ControlPlaneError;
use crate::actions::control_plane::poll::{PollRequest, poll_job_events};
use crate::actions::control_plane::runs::{RepoSelector, RunScope, RunTarget};
use crate::config::surfaces::SurfacesConfig;
use crate::services::JobEventBroadcaster;

/// Query parameters for `GET /api/v1/poll`; `wait` is in seconds and capped server-side.
#[laravel::query]
pub struct PollFilters {
    pub repo: String,
    pub sha: Option<String>,
    pub branch: Option<String>,
    pub run_id: Option<i64>,
    #[default]
    pub since: i64,
    #[default]
    pub wait: u64,
    #[default]
    pub fail_fast: bool,
}

/// `GET /api/v1/poll` — List-Watch blocking query over `job_events` for the latest runs of a
/// `repo` + `sha` / `branch` / `run_id`, returning as soon as events arrive, the runs finish,
/// a job fails (with `fail_fast`), or `wait` elapses.
pub async fn show(
    Query(filters): Query<PollFilters>,
    events: Inject<JobEventBroadcaster>,
) -> Result<Json<PollResponse>, ControlPlaneError> {
    // Subscribe before the first query so commits racing it still wake this watch...
    let notifications = events.subscribe();

    let scope = RunScope::parse(filters.sha.as_deref(), filters.branch.as_deref(), filters.run_id)?;
    let repository = RepoSelector::parse(&filters.repo)?.resolve().await?;
    let wait = laravel::config()
        .section::<SurfacesConfig>()
        .capped_poll_wait(filters.wait);

    let response = poll_job_events(
        PollRequest {
            target: RunTarget { repository, scope },
            since: filters.since.max(0),
            wait,
            fail_fast: filters.fail_fast,
        },
        notifications,
    )
    .await?;
    Ok(Json(response))
}
