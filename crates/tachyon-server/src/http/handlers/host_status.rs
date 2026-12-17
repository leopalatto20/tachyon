use axum::Json;
use laravel::prelude::*;
use tachyon_shared::HostStatusResponse;

use crate::actions::control_plane::ControlPlaneError;
use crate::actions::control_plane::host::host_status;
use crate::services::{CacheService, HostTelemetry};

/// `GET /api/v1/host/status` — USE telemetry, cache hit ratio, and capability labels of the local node.
pub async fn show(
    telemetry: Inject<HostTelemetry>,
    cache: Inject<CacheService>,
) -> Result<Json<HostStatusResponse>, ControlPlaneError> {
    let cache_dir = cache.cache_config().cache_dir_path(&laravel::config().app.base_path);
    Ok(Json(host_status(&telemetry, &cache_dir, cache.lookups()).await?))
}
