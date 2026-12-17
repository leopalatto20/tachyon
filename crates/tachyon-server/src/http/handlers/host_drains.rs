use axum::Json;
use tachyon_shared::HostAdmissionResponse;

use crate::actions::control_plane::ControlPlaneError;
use crate::actions::control_plane::host::drain_host;

/// `POST /api/v1/host/drain` — cordon the local node so no new jobs are admitted or leased.
pub async fn store() -> Result<Json<HostAdmissionResponse>, ControlPlaneError> {
    Ok(Json(drain_host().await?))
}
