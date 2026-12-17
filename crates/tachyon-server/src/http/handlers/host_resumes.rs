use axum::Json;
use laravel::prelude::*;
use tachyon_shared::HostAdmissionResponse;

use crate::actions::control_plane::ControlPlaneError;
use crate::actions::control_plane::host::resume_host;
use crate::services::SlotReleaseNotifier;

/// `POST /api/v1/host/resume` — uncordon the local node and wake queued jobs waiting in backoff.
pub async fn store(
    slot_notifier: Inject<SlotReleaseNotifier>,
) -> Result<Json<HostAdmissionResponse>, ControlPlaneError> {
    Ok(Json(resume_host(&slot_notifier).await?))
}
