use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_util::Stream;
use http::{Method, Request, Response, StatusCode, header};
use http_body::Body as HttpBody;
use http_body_util::BodyExt;
use hyper::body::Incoming;
use serde::{Deserialize, Deserializer, Serialize};
use url::form_urlencoded;

use crate::services::cache::service::{CacheService, CacheServiceError, ReserveOutcome};
use crate::services::cache::storage::{CacheStorageError, parse_content_range};
use crate::services::proxy::{
    InterceptContext, InterceptDisposition, LocalResponder, ProxyBody, ProxyHook, empty_body, full_body,
};

const RESULTS_RECEIVER_HOST: &str = "results-receiver.actions.githubusercontent.com";
const TWIRP_CREATE_PATH: &str = "/twirp/github.actions.results.api.v1.CacheService/CreateCacheEntry";
const TWIRP_FINALIZE_PATH: &str = "/twirp/github.actions.results.api.v1.CacheService/FinalizeCacheEntryUpload";
const TWIRP_DOWNLOAD_PATH: &str = "/twirp/github.actions.results.api.v1.CacheService/GetCacheEntryDownloadURL";

const V1_CACHES_PATH: &str = "/_apis/artifactcache/caches";
const V1_CACHES_PREFIX: &str = "/_apis/artifactcache/caches/";
const V1_CACHE_LOOKUP_PATH: &str = "/_apis/artifactcache/cache";

/// Maximum JSON control-plane request payload size accepted inside the proxy cache hook (1 MiB).
const MAX_CONTROL_JSON_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy)]
enum CacheRoute {
    TwirpCreate,
    TwirpFinalize,
    TwirpGetDownloadUrl,
    V1Reserve,
    V1UploadChunk(i64),
    V1Commit(i64),
    V1Lookup,
}

/// [`ProxyHook`] intercepting GitHub Actions cache v2 Twirp and v1 REST requests inside bumped
/// HTTPS tunnels and returning `PassThrough` for every other path (preserving T-11 compatibility).
#[derive(Clone)]
pub struct CacheProxyHook {
    cache: CacheService,
}

impl CacheProxyHook {
    #[must_use]
    pub fn new(cache: CacheService) -> Self {
        Self { cache }
    }
}

impl ProxyHook for CacheProxyHook {
    fn decide(&self, ctx: &InterceptContext) -> InterceptDisposition {
        let Some(route) = classify_cache_route(&ctx.host, &ctx.method, ctx.uri.path()) else {
            return InterceptDisposition::PassThrough;
        };

        let cache = self.cache.clone();
        let job_id = ctx.job_id;
        InterceptDisposition::RespondLocal(LocalResponder::handler(move |req| async move {
            dispatch_cache_route(cache, job_id, route, req).await
        }))
    }
}

fn classify_cache_route(host: &str, method: &Method, path: &str) -> Option<CacheRoute> {
    let normalized_host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let is_results_receiver = normalized_host == RESULTS_RECEIVER_HOST;
    let is_pipelines = is_pipelines_host(&normalized_host);

    if is_results_receiver && *method == Method::POST {
        match path {
            TWIRP_CREATE_PATH => return Some(CacheRoute::TwirpCreate),
            TWIRP_FINALIZE_PATH => return Some(CacheRoute::TwirpFinalize),
            TWIRP_DOWNLOAD_PATH => return Some(CacheRoute::TwirpGetDownloadUrl),
            _ => {}
        }
    }

    if is_results_receiver || is_pipelines {
        if *method == Method::POST && path == V1_CACHES_PATH {
            return Some(CacheRoute::V1Reserve);
        }
        if *method == Method::GET && path == V1_CACHE_LOOKUP_PATH {
            return Some(CacheRoute::V1Lookup);
        }
        if let Some(id_str) = path.strip_prefix(V1_CACHES_PREFIX)
            && !id_str.contains('/')
            && let Ok(entry_id) = id_str.parse::<i64>()
            && entry_id > 0
        {
            if *method == Method::PATCH {
                return Some(CacheRoute::V1UploadChunk(entry_id));
            }
            if *method == Method::POST {
                return Some(CacheRoute::V1Commit(entry_id));
            }
        }
    }

    None
}

fn is_pipelines_host(normalized_host: &str) -> bool {
    let Some(first_label) = normalized_host.strip_suffix(".actions.githubusercontent.com") else {
        return false;
    };
    !first_label.contains('.') && first_label.starts_with("pipelines")
}

async fn dispatch_cache_route(
    cache: CacheService,
    job_id: i64,
    route: CacheRoute,
    req: Request<Incoming>,
) -> Response<ProxyBody> {
    let scope = match cache.resolve_job_scope(job_id).await {
        Ok(scope) => scope,
        Err(CacheServiceError::JobNotFound(_)) => {
            return json_response(
                StatusCode::FORBIDDEN,
                &serde_json::json!({ "error": "job not found for cache scope" }),
            );
        }
        Err(err) => {
            tracing::warn!(job_id, error = %err, "failed to resolve job scope for cache request");
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &serde_json::json!({ "error": err.to_string() }),
            );
        }
    };

    match route {
        CacheRoute::TwirpCreate => handle_twirp_create(cache, scope.repository_id, req).await,
        CacheRoute::TwirpFinalize => handle_twirp_finalize(cache, scope.repository_id, req).await,
        CacheRoute::TwirpGetDownloadUrl => handle_twirp_get_download_url(cache, scope, req).await,
        CacheRoute::V1Reserve => handle_v1_reserve(cache, scope.repository_id, req).await,
        CacheRoute::V1UploadChunk(entry_id) => handle_v1_upload_chunk(cache, scope.repository_id, entry_id, req).await,
        CacheRoute::V1Commit(entry_id) => handle_v1_commit(cache, scope.repository_id, entry_id, req).await,
        CacheRoute::V1Lookup => handle_v1_lookup(cache, scope, req).await,
    }
}

// ---------------------------------------------------------------------------
// v2 Twirp DTOs & Handlers
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct TwirpCreateRequest {
    key: String,
    version: String,
}

#[derive(Debug, Serialize)]
struct TwirpCreateResponse {
    ok: bool,
    signed_upload_url: String,
}

#[derive(Debug, Deserialize)]
struct TwirpFinalizeRequest {
    key: String,
    version: String,
    #[serde(default, deserialize_with = "deserialize_optional_u64_or_string")]
    size_bytes: Option<u64>,
}

#[derive(Debug, Serialize)]
struct TwirpFinalizeResponse {
    ok: bool,
    entry_id: String,
}

#[derive(Debug, Deserialize)]
struct TwirpGetDownloadUrlRequest {
    key: String,
    #[serde(default)]
    restore_keys: Vec<String>,
    version: String,
}

#[derive(Debug, Serialize)]
struct TwirpGetDownloadUrlResponse {
    ok: bool,
    signed_download_url: String,
    matched_key: String,
}

async fn handle_twirp_create(cache: CacheService, repository_id: i64, req: Request<Incoming>) -> Response<ProxyBody> {
    let payload: TwirpCreateRequest = match read_json_body(req.into_body()).await {
        Ok(parsed) => parsed,
        Err(resp) => return resp,
    };

    match cache.reserve_entry(repository_id, &payload.key, &payload.version).await {
        Ok(ReserveOutcome::Reserved { signed_upload_url, .. }) => json_response(
            StatusCode::OK,
            &TwirpCreateResponse {
                ok: true,
                signed_upload_url,
            },
        ),
        Ok(ReserveOutcome::Conflict) => json_response(
            StatusCode::OK,
            &TwirpCreateResponse {
                ok: false,
                signed_upload_url: String::new(),
            },
        ),
        Err(CacheServiceError::InvalidRequest(msg)) => {
            twirp_error_response(StatusCode::BAD_REQUEST, "invalid_argument", &msg)
        }
        Err(err) => twirp_error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string()),
    }
}

async fn handle_twirp_finalize(cache: CacheService, repository_id: i64, req: Request<Incoming>) -> Response<ProxyBody> {
    let payload: TwirpFinalizeRequest = match read_json_body(req.into_body()).await {
        Ok(parsed) => parsed,
        Err(resp) => return resp,
    };

    match cache
        .finalize_by_key(repository_id, &payload.key, &payload.version, payload.size_bytes)
        .await
    {
        Ok(result) => json_response(
            StatusCode::OK,
            &TwirpFinalizeResponse {
                ok: true,
                entry_id: result.entry_id.to_string(),
            },
        ),
        Err(CacheServiceError::EntryNotFound(_) | CacheServiceError::EntryNotPending(_)) => json_response(
            StatusCode::OK,
            &TwirpFinalizeResponse {
                ok: false,
                entry_id: String::new(),
            },
        ),
        Err(CacheServiceError::SizeMismatch { expected, actual }) => twirp_error_response(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            &format!("cache size mismatch: expected {expected}, got {actual}"),
        ),
        Err(CacheServiceError::Storage(CacheStorageError::MissingStagedUpload)) => twirp_error_response(
            StatusCode::BAD_REQUEST,
            "failed_precondition",
            "no uploaded blob found for cache entry",
        ),
        Err(err) => twirp_error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string()),
    }
}

async fn handle_twirp_get_download_url(
    cache: CacheService,
    scope: crate::services::cache::service::JobScope,
    req: Request<Incoming>,
) -> Response<ProxyBody> {
    let payload: TwirpGetDownloadUrlRequest = match read_json_body(req.into_body()).await {
        Ok(parsed) => parsed,
        Err(resp) => return resp,
    };

    match cache
        .lookup_entry(&scope, &payload.key, &payload.restore_keys, &payload.version)
        .await
    {
        Ok(Some(hit)) => json_response(
            StatusCode::OK,
            &TwirpGetDownloadUrlResponse {
                ok: true,
                signed_download_url: hit.signed_download_url,
                matched_key: hit.matched_key,
            },
        ),
        Ok(None) => json_response(
            StatusCode::OK,
            &TwirpGetDownloadUrlResponse {
                ok: false,
                signed_download_url: String::new(),
                matched_key: String::new(),
            },
        ),
        Err(err) => twirp_error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string()),
    }
}

// ---------------------------------------------------------------------------
// v1 REST DTOs & Handlers
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct V1ReserveRequest {
    key: String,
    version: String,
}

#[derive(Debug, Serialize)]
struct V1ReserveResponse {
    #[serde(rename = "cacheId")]
    cache_id: i64,
}

#[derive(Debug, Default, Deserialize)]
struct V1CommitRequest {
    #[serde(default, deserialize_with = "deserialize_optional_u64_or_string")]
    size: Option<u64>,
}

#[derive(Debug, Serialize)]
struct V1LookupResponse {
    #[serde(rename = "cacheKey")]
    cache_key: String,
    scope: String,
    #[serde(rename = "archiveLocation")]
    archive_location: String,
}

async fn handle_v1_reserve(cache: CacheService, repository_id: i64, req: Request<Incoming>) -> Response<ProxyBody> {
    let payload: V1ReserveRequest = match read_json_body(req.into_body()).await {
        Ok(parsed) => parsed,
        Err(resp) => return resp,
    };

    match cache.reserve_entry(repository_id, &payload.key, &payload.version).await {
        Ok(ReserveOutcome::Reserved { entry_id, .. }) => {
            json_response(StatusCode::CREATED, &V1ReserveResponse { cache_id: entry_id })
        }
        Ok(ReserveOutcome::Conflict) => json_response(
            StatusCode::CONFLICT,
            &serde_json::json!({ "message": "Cache entry already exists" }),
        ),
        Err(CacheServiceError::InvalidRequest(msg)) => {
            json_response(StatusCode::BAD_REQUEST, &serde_json::json!({ "message": msg }))
        }
        Err(err) => json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &serde_json::json!({ "message": err.to_string() }),
        ),
    }
}

async fn handle_v1_upload_chunk(
    cache: CacheService,
    repository_id: i64,
    entry_id: i64,
    req: Request<Incoming>,
) -> Response<ProxyBody> {
    let content_range_raw = match req
        .headers()
        .get(header::CONTENT_RANGE)
        .and_then(|val| val.to_str().ok())
    {
        Some(raw) => raw.to_owned(),
        None => {
            return json_response(
                StatusCode::BAD_REQUEST,
                &serde_json::json!({ "message": "missing Content-Range header" }),
            );
        }
    };

    let range = match parse_content_range(&content_range_raw) {
        Ok(range) => range,
        Err(err) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                &serde_json::json!({ "message": err.to_string() }),
            );
        }
    };

    let entry = match cache.get_pending_entry(entry_id, Some(repository_id)).await {
        Ok(entry) => entry,
        Err(CacheServiceError::EntryNotFound(_)) => {
            return json_response(
                StatusCode::NOT_FOUND,
                &serde_json::json!({ "message": "cache entry not found" }),
            );
        }
        Err(CacheServiceError::EntryNotPending(_)) => {
            return json_response(
                StatusCode::CONFLICT,
                &serde_json::json!({ "message": "cache entry is not pending" }),
            );
        }
        Err(err) => {
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &serde_json::json!({ "message": err.to_string() }),
            );
        }
    };

    let stream = IncomingDataStream(req.into_body());
    match cache.storage().write_v1_chunk(&entry.storage_path, range, stream).await {
        Ok(written) => {
            if written != range.expected_length() {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    &serde_json::json!({
                        "message": format!(
                            "chunk length mismatch: Content-Range expects {} bytes, received {} bytes",
                            range.expected_length(),
                            written
                        )
                    }),
                );
            }
            empty_status_response(StatusCode::NO_CONTENT)
        }
        Err(err) => json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &serde_json::json!({ "message": err.to_string() }),
        ),
    }
}

async fn handle_v1_commit(
    cache: CacheService,
    repository_id: i64,
    entry_id: i64,
    req: Request<Incoming>,
) -> Response<ProxyBody> {
    let bytes = match read_bounded_incoming(req.into_body(), MAX_CONTROL_JSON_BYTES).await {
        Ok(bytes) => bytes,
        Err(resp) => return resp,
    };
    let payload: V1CommitRequest = if bytes.iter().all(u8::is_ascii_whitespace) {
        V1CommitRequest::default()
    } else {
        match serde_json::from_slice(&bytes) {
            Ok(parsed) => parsed,
            Err(err) => {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    &serde_json::json!({ "message": format!("invalid JSON payload: {err}") }),
                );
            }
        }
    };

    match cache.finalize_by_id(repository_id, entry_id, payload.size).await {
        Ok(_) => empty_status_response(StatusCode::NO_CONTENT),
        Err(CacheServiceError::EntryNotFound(_)) => json_response(
            StatusCode::NOT_FOUND,
            &serde_json::json!({ "message": "cache entry not found" }),
        ),
        Err(CacheServiceError::EntryNotPending(_)) => json_response(
            StatusCode::CONFLICT,
            &serde_json::json!({ "message": "cache entry already committed or evicted" }),
        ),
        Err(CacheServiceError::SizeMismatch { expected, actual }) => json_response(
            StatusCode::BAD_REQUEST,
            &serde_json::json!({ "message": format!("cache size mismatch: expected {expected}, got {actual}") }),
        ),
        Err(CacheServiceError::Storage(CacheStorageError::MissingStagedUpload)) => json_response(
            StatusCode::BAD_REQUEST,
            &serde_json::json!({ "message": "no uploaded chunks found for cache entry" }),
        ),
        Err(err) => json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &serde_json::json!({ "message": err.to_string() }),
        ),
    }
}

async fn handle_v1_lookup(
    cache: CacheService,
    scope: crate::services::cache::service::JobScope,
    req: Request<Incoming>,
) -> Response<ProxyBody> {
    let query = req.uri().query().unwrap_or("");
    let mut raw_keys = String::new();
    let mut version = String::new();
    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        if k == "keys" {
            raw_keys = v.into_owned();
        } else if k == "version" {
            version = v.into_owned();
        }
    }

    let keys: Vec<String> = raw_keys
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if keys.is_empty() || version.trim().is_empty() {
        return empty_status_response(StatusCode::NO_CONTENT);
    }

    let primary_key = &keys[0];
    let restore_keys = &keys[1..];
    match cache.lookup_entry(&scope, primary_key, restore_keys, &version).await {
        Ok(Some(hit)) => json_response(
            StatusCode::OK,
            &V1LookupResponse {
                cache_key: hit.matched_key,
                scope: hit.scope_ref,
                archive_location: hit.signed_download_url,
            },
        ),
        Ok(None) => empty_status_response(StatusCode::NO_CONTENT),
        Err(err) => json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &serde_json::json!({ "message": err.to_string() }),
        ),
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Streaming `futures_util::Stream` adapter over `hyper::body::Incoming` yielding data frames
/// in O(1) memory without buffering the entire request body.
struct IncomingDataStream(Incoming);

impl Stream for IncomingDataStream {
    type Item = Result<Bytes, hyper::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            match Pin::new(&mut self.0).poll_frame(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Ready(Some(Err(err))) => return Poll::Ready(Some(Err(err))),
                Poll::Ready(Some(Ok(frame))) => {
                    if let Ok(data) = frame.into_data() {
                        return Poll::Ready(Some(Ok(data)));
                    }
                    // Ignore trailer frames and poll for next frame.
                }
            }
        }
    }
}

async fn read_json_body<T: serde::de::DeserializeOwned>(body: Incoming) -> Result<T, Response<ProxyBody>> {
    let bytes = read_bounded_incoming(body, MAX_CONTROL_JSON_BYTES).await?;
    serde_json::from_slice(&bytes).map_err(|err| {
        json_response(
            StatusCode::BAD_REQUEST,
            &serde_json::json!({ "error": format!("invalid JSON payload: {err}") }),
        )
    })
}

async fn read_bounded_incoming(mut body: Incoming, max_bytes: usize) -> Result<Vec<u8>, Response<ProxyBody>> {
    let mut buf = Vec::new();
    while let Some(frame_res) = body.frame().await {
        let frame = frame_res.map_err(|err| {
            json_response(
                StatusCode::BAD_REQUEST,
                &serde_json::json!({ "error": format!("failed to read request body: {err}") }),
            )
        })?;
        if let Ok(data) = frame.into_data() {
            if buf.len().saturating_add(data.len()) > max_bytes {
                return Err(json_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    &serde_json::json!({ "error": "request body exceeds limit" }),
                ));
            }
            buf.extend_from_slice(&data);
        }
    }
    Ok(buf)
}

fn json_response<T: Serialize>(status: StatusCode, payload: &T) -> Response<ProxyBody> {
    let body = serde_json::to_vec(payload).unwrap_or_default();
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(full_body(body))
        .unwrap_or_else(|_| Response::new(empty_body()))
}

fn twirp_error_response(status: StatusCode, code: &str, msg: &str) -> Response<ProxyBody> {
    json_response(status, &serde_json::json!({ "code": code, "msg": msg }))
}

fn empty_status_response(status: StatusCode) -> Response<ProxyBody> {
    Response::builder()
        .status(status)
        .body(empty_body())
        .unwrap_or_else(|_| Response::new(empty_body()))
}

fn deserialize_optional_u64_or_string<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StringOrU64 {
        Num(u64),
        Str(String),
    }

    let opt = Option::<StringOrU64>::deserialize(deserializer)?;
    match opt {
        None => Ok(None),
        Some(StringOrU64::Num(n)) => Ok(Some(n)),
        Some(StringOrU64::Str(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                trimmed.parse::<u64>().map(Some).map_err(serde::de::Error::custom)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use http::Method;

    use super::{CacheRoute, classify_cache_route};

    #[test]
    fn classifies_strict_v2_twirp_and_v1_rest_paths_only() {
        assert!(matches!(
            classify_cache_route(
                "results-receiver.actions.githubusercontent.com",
                &Method::POST,
                "/twirp/github.actions.results.api.v1.CacheService/CreateCacheEntry"
            ),
            Some(CacheRoute::TwirpCreate)
        ));
        assert!(matches!(
            classify_cache_route(
                "results-receiver.actions.githubusercontent.com",
                &Method::POST,
                "/twirp/github.actions.results.api.v1.CacheService/FinalizeCacheEntryUpload"
            ),
            Some(CacheRoute::TwirpFinalize)
        ));
        assert!(matches!(
            classify_cache_route(
                "results-receiver.actions.githubusercontent.com",
                &Method::POST,
                "/twirp/github.actions.results.api.v1.CacheService/GetCacheEntryDownloadURL"
            ),
            Some(CacheRoute::TwirpGetDownloadUrl)
        ));

        // v1 REST on pipelines* and results-receiver
        assert!(matches!(
            classify_cache_route(
                "pipelinesghubeus13.actions.githubusercontent.com",
                &Method::POST,
                "/_apis/artifactcache/caches"
            ),
            Some(CacheRoute::V1Reserve)
        ));
        assert!(matches!(
            classify_cache_route(
                "pipelinesghubeus13.actions.githubusercontent.com",
                &Method::PATCH,
                "/_apis/artifactcache/caches/42"
            ),
            Some(CacheRoute::V1UploadChunk(42))
        ));
        assert!(matches!(
            classify_cache_route(
                "results-receiver.actions.githubusercontent.com",
                &Method::POST,
                "/_apis/artifactcache/caches/42"
            ),
            Some(CacheRoute::V1Commit(42))
        ));
        assert!(matches!(
            classify_cache_route(
                "pipelines.actions.githubusercontent.com",
                &Method::GET,
                "/_apis/artifactcache/cache"
            ),
            Some(CacheRoute::V1Lookup)
        ));

        // Non-cache paths MUST return None (PassThrough for T-11 compatibility)
        assert!(
            classify_cache_route(
                "results-receiver.actions.githubusercontent.com",
                &Method::POST,
                "/twirp/github.actions.results.api.v1.ArtifactService/CreateArtifact"
            )
            .is_none()
        );
        assert!(
            classify_cache_route(
                "pipelines.actions.githubusercontent.com",
                &Method::POST,
                "/twirp/github.actions.results.api.v1.CacheService/CreateCacheEntry"
            )
            .is_none()
        );
        assert!(
            classify_cache_route(
                "pipelines.actions.githubusercontent.com",
                &Method::POST,
                "/_apis/distributedtask/hubs/Actions/plans/abc/logs"
            )
            .is_none()
        );
        assert!(classify_cache_route("api.github.com", &Method::GET, "/_apis/artifactcache/cache").is_none());
    }
}
