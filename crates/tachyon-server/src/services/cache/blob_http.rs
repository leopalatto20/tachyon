use std::collections::HashMap;
use std::io::SeekFrom;

use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::put;
use futures_util::StreamExt;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use tachyon_shared::ApiErrorCode;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use crate::http::api::ApiError;
use crate::services::cache::capability::{BlobCapabilityError, BlobCapabilityScope};
use crate::services::cache::service::{CacheService, CacheServiceError};
use crate::services::cache::storage::{CacheStorageError, STREAM_BUFFER_BYTES, parse_single_byte_range};

/// Maximum XML `<BlockList>` payload size accepted on `PUT ?comp=blocklist` (8 MiB).
const MAX_BLOCK_LIST_XML_BYTES: usize = 8 * 1024 * 1024;

/// Build the capability-authenticated Container Ingress sub-router for NVMe blob transfers.
///
/// Mounted separately from `cache_job_token_middleware` because `@azure/storage-blob` and
/// v1 archive downloads do not send `Authorization: Bearer <CacheJobToken>`; every request
/// is authenticated instead via constant-time HMAC verification of its query capability.
pub fn build_blob_capability_router(cache: CacheService) -> Router {
    Router::new()
        .route(
            "/v1/cache/blobs/{entry_id}",
            put(put_blob_handler).get(get_blob_handler).head(head_blob_handler),
        )
        .layer(DefaultBodyLimit::disable())
        .with_state(cache)
}

async fn put_blob_handler(
    State(cache): State<CacheService>,
    Path(entry_id): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
    body: Body,
) -> Response {
    if let Err(resp) = verify_capability(&cache, entry_id, &query, BlobCapabilityScope::Write) {
        return resp;
    }

    let entry = match cache.get_pending_entry(entry_id, None).await {
        Ok(entry) => entry,
        Err(err) => return service_error_response(err),
    };

    let comp = query.get("comp").map(String::as_str);
    match comp {
        Some("block") => {
            let Some(block_id) = query.get("blockid").filter(|id| !id.is_empty()) else {
                return ApiError::new(
                    StatusCode::BAD_REQUEST,
                    ApiErrorCode::InvalidRequest,
                    "missing required `blockid` query parameter",
                )
                .into_response();
            };

            let stream = body.into_data_stream();
            match cache
                .storage()
                .write_staged_block(&entry.storage_path, block_id, stream)
                .await
            {
                Ok(_) => azure_created_response(),
                Err(err) => storage_error_response(err),
            }
        }
        Some("blocklist") => {
            let xml_bytes = match read_bounded_axum_body(body, MAX_BLOCK_LIST_XML_BYTES).await {
                Ok(bytes) => bytes,
                Err(resp) => return resp,
            };
            let Ok(xml_str) = std::str::from_utf8(&xml_bytes) else {
                return ApiError::new(
                    StatusCode::BAD_REQUEST,
                    ApiErrorCode::InvalidRequest,
                    "block list XML must be valid UTF-8",
                )
                .into_response();
            };
            match cache.storage().assemble_block_list(&entry.storage_path, xml_str).await {
                Ok(_) => azure_created_response(),
                Err(err) => storage_error_response(err),
            }
        }
        Some(other) => ApiError::new(
            StatusCode::BAD_REQUEST,
            ApiErrorCode::InvalidRequest,
            format!("unsupported blob `comp` operation `{other}`"),
        )
        .into_response(),
        None => {
            let stream = body.into_data_stream();
            match cache.storage().write_single_put(&entry.storage_path, stream).await {
                Ok(_) => azure_created_response(),
                Err(err) => storage_error_response(err),
            }
        }
    }
}

async fn head_blob_handler(
    State(cache): State<CacheService>,
    Path(entry_id): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = verify_capability(&cache, entry_id, &query, BlobCapabilityScope::Read) {
        return resp;
    }

    let entry = match cache.get_committed_entry(entry_id).await {
        Ok(entry) => entry,
        Err(err) => return service_error_response(err),
    };

    let file_size = match cache.storage().blob_size(&entry.storage_path).await {
        Ok(size) => size,
        Err(err) => return storage_error_response(err),
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, file_size.to_string())
        .header(header::ACCEPT_RANGES, "bytes")
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn get_blob_handler(
    State(cache): State<CacheService>,
    Path(entry_id): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = verify_capability(&cache, entry_id, &query, BlobCapabilityScope::Read) {
        return resp;
    }

    let entry = match cache.get_committed_entry(entry_id).await {
        Ok(entry) => entry,
        Err(err) => return service_error_response(err),
    };

    let (mut file, file_size) = match cache.storage().open_blob(&entry.storage_path).await {
        Ok(opened) => opened,
        Err(err) => return storage_error_response(err),
    };

    if let Some(raw_range) = headers.get(header::RANGE) {
        let Ok(range_str) = raw_range.to_str() else {
            return range_not_satisfiable_response(file_size);
        };
        let range = match parse_single_byte_range(range_str, file_size) {
            Ok(range) => range,
            Err(_) => return range_not_satisfiable_response(file_size),
        };
        if let Err(err) = file.seek(SeekFrom::Start(range.start)).await {
            return storage_error_response(CacheStorageError::Io(err));
        }
        let len = range.length();
        let stream = ReaderStream::with_capacity(file.take(len), STREAM_BUFFER_BYTES);
        let content_range = format!("bytes {}-{}/{}", range.start, range.end, file_size);

        return Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_LENGTH, len.to_string())
            .header(header::CONTENT_RANGE, content_range)
            .header(header::ACCEPT_RANGES, "bytes")
            .body(Body::from_stream(stream))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    let stream = ReaderStream::with_capacity(file, STREAM_BUFFER_BYTES);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, file_size.to_string())
        .header(header::ACCEPT_RANGES, "bytes")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn verify_capability(
    cache: &CacheService,
    entry_id: i64,
    query: &HashMap<String, String>,
    expected_scope: BlobCapabilityScope,
) -> Result<(), Response> {
    let Some(scope) = query.get("scope").map(String::as_str) else {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ApiErrorCode::Unauthenticated,
            "missing capability `scope` parameter",
        )
        .into_response());
    };
    let Some(exp) = query.get("exp").and_then(|v| v.parse::<i64>().ok()) else {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ApiErrorCode::Unauthenticated,
            "missing or invalid capability `exp` parameter",
        )
        .into_response());
    };
    let Some(sig) = query.get("sig").map(String::as_str) else {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ApiErrorCode::Unauthenticated,
            "missing capability `sig` parameter",
        )
        .into_response());
    };

    cache
        .signer()
        .verify(entry_id, scope, exp, sig, expected_scope)
        .map_err(|err| match err {
            BlobCapabilityError::SigningKeyUnavailable => {
                ApiError::new(StatusCode::SERVICE_UNAVAILABLE, ApiErrorCode::Internal, err.to_string()).into_response()
            }
            BlobCapabilityError::WrongScope => {
                ApiError::new(StatusCode::FORBIDDEN, ApiErrorCode::Forbidden, err.to_string()).into_response()
            }
            BlobCapabilityError::InvalidParameters
            | BlobCapabilityError::InvalidSignature
            | BlobCapabilityError::Expired => {
                ApiError::new(StatusCode::UNAUTHORIZED, ApiErrorCode::Unauthenticated, err.to_string()).into_response()
            }
        })
}

fn azure_created_response() -> Response {
    let mut resp = StatusCode::CREATED.into_response();
    resp.headers_mut()
        .insert("x-ms-request-server-encrypted", HeaderValue::from_static("false"));
    resp
}

fn range_not_satisfiable_response(file_size: u64) -> Response {
    Response::builder()
        .status(StatusCode::RANGE_NOT_SATISFIABLE)
        .header(header::CONTENT_RANGE, format!("bytes */{file_size}"))
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::RANGE_NOT_SATISFIABLE.into_response())
}

fn service_error_response(err: CacheServiceError) -> Response {
    match err {
        CacheServiceError::EntryNotFound(_) | CacheServiceError::JobNotFound(_) => {
            ApiError::new(StatusCode::NOT_FOUND, ApiErrorCode::NotFound, err.to_string()).into_response()
        }
        CacheServiceError::EntryNotPending(_) => {
            ApiError::new(StatusCode::CONFLICT, ApiErrorCode::Conflict, err.to_string()).into_response()
        }
        CacheServiceError::InvalidRequest(_) | CacheServiceError::SizeMismatch { .. } => {
            ApiError::new(StatusCode::BAD_REQUEST, ApiErrorCode::InvalidRequest, err.to_string()).into_response()
        }
        CacheServiceError::Storage(storage_err) => storage_error_response(storage_err),
        CacheServiceError::Capability(_) | CacheServiceError::Database(_) => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ApiErrorCode::Internal,
            err.to_string(),
        )
        .into_response(),
    }
}

fn storage_error_response(err: CacheStorageError) -> Response {
    match err {
        CacheStorageError::BlobNotFound | CacheStorageError::MissingStagedUpload => {
            ApiError::new(StatusCode::NOT_FOUND, ApiErrorCode::NotFound, err.to_string()).into_response()
        }
        CacheStorageError::InvalidBlockList(_)
        | CacheStorageError::MissingStagedBlock(_)
        | CacheStorageError::InvalidRange(_) => {
            ApiError::new(StatusCode::BAD_REQUEST, ApiErrorCode::InvalidRequest, err.to_string()).into_response()
        }
        CacheStorageError::RangeNotSatisfiable { file_size } => range_not_satisfiable_response(file_size),
        CacheStorageError::InvalidStoragePath(_) | CacheStorageError::Stream(_) | CacheStorageError::Io(_) => {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ApiErrorCode::Internal,
                err.to_string(),
            )
            .into_response()
        }
    }
}

async fn read_bounded_axum_body(body: Body, max_bytes: usize) -> Result<Vec<u8>, Response> {
    let mut stream = body.into_data_stream();
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|err| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                ApiErrorCode::InvalidRequest,
                format!("failed to read request body: {err}"),
            )
            .into_response()
        })?;
        if buf.len().saturating_add(bytes.len()) > max_bytes {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ApiErrorCode::InvalidRequest,
                "request payload exceeds maximum allowed size",
            )
            .into_response());
        }
        buf.extend_from_slice(&bytes);
    }
    Ok(buf)
}
