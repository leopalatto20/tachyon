use axum::Json;
use http::StatusCode;
use laravel::prelude::*;
use tachyon_shared::{ApiErrorCode, CachePruneRequest, CachePruneResponse, CacheStatsResponse};
use thiserror::Error;

use crate::http::api::{ApiError, OptionalApiJson};
use crate::services::cache::{CacheService, CacheServiceError};

/// Domain error mapping [`CacheServiceError`] to Tachyon's Golden Path [`ApiError`].
#[derive(Debug, Error)]
#[error(transparent)]
pub struct CacheHttpError(#[from] pub CacheServiceError);

impl laravel::http::IntoResponse for CacheHttpError {
    fn into_response(self) -> laravel::http::Response {
        let api_error = match &self.0 {
            CacheServiceError::InvalidRequest(msg) => {
                ApiError::new(StatusCode::BAD_REQUEST, ApiErrorCode::InvalidRequest, msg.clone())
            }
            CacheServiceError::EntryNotFound(_) | CacheServiceError::JobNotFound(_) => {
                ApiError::new(StatusCode::NOT_FOUND, ApiErrorCode::NotFound, self.0.to_string())
            }
            CacheServiceError::EntryNotPending(_) => {
                ApiError::new(StatusCode::CONFLICT, ApiErrorCode::Conflict, self.0.to_string())
            }
            CacheServiceError::SizeMismatch { .. } => ApiError::new(
                StatusCode::BAD_REQUEST,
                ApiErrorCode::InvalidRequest,
                self.0.to_string(),
            ),
            CacheServiceError::Capability(_) | CacheServiceError::Storage(_) | CacheServiceError::Database(_) => {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ApiErrorCode::Internal,
                    self.0.to_string(),
                )
            }
        };
        laravel::http::IntoResponse::into_response(api_error)
    }
}

/// `GET /api/v1/cache` — NVMe cache utilization, entry counts by status, hit totals, and bounds.
pub async fn show(cache: Inject<CacheService>) -> Result<Json<CacheStatsResponse>, CacheHttpError> {
    Ok(Json(cache.stats().await?))
}

/// `POST /api/v1/cache/prune` — manually trigger pending-lease expiry, LRU eviction, and orphan sweep.
pub async fn prune(
    cache: Inject<CacheService>,
    OptionalApiJson(input): OptionalApiJson<CachePruneRequest>,
) -> Result<Json<CachePruneResponse>, CacheHttpError> {
    Ok(Json(cache.run_eviction_and_sweep(input).await?))
}
