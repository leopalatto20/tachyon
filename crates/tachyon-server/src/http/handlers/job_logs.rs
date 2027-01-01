use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Json;
use axum::response::IntoResponse as AxumIntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::Stream;
use http::{HeaderMap, StatusCode};
use laravel::prelude::*;
use tachyon_shared::{ApiErrorCode, JobLogLine, JobLogStreamComplete, JobLogsResponse};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc};

use crate::actions::job_events::conclusion_label;
use crate::http::api::ApiError;
use crate::models::{WorkflowJob, WorkflowJobStatus};
use crate::services::LogService;
use crate::services::logs::{JobLogHubItem, JobLogSubscription, LogReadQuery, LogStorageError};

const SSE_CHANNEL_BUFFER: usize = 128;
const SSE_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(15);

/// Query filters for `GET /api/v1/jobs/{id}/logs`.
#[laravel::query]
pub struct JobLogsQuery {
    pub step: Option<i64>,
    #[default]
    pub failed_only: bool,
    pub tail: Option<usize>,
    pub after_seq: Option<u64>,
}

/// Optional query parameters for `GET /api/v1/jobs/{id}/logs/stream`.
#[laravel::query]
pub struct JobLogStreamQuery {
    pub last_event_id: Option<u64>,
}

/// Domain error mapping job log lookup and NVMe storage failures to Tachyon's Golden Path [`ApiError`].
#[derive(Debug, Error)]
pub enum JobLogsHttpError {
    #[error("workflow job {0} not found")]
    NotFound(i64),
    #[error("invalid Last-Event-ID header: {0}")]
    InvalidLastEventId(String),
    #[error("failed to read job logs: {0}")]
    Storage(#[from] LogStorageError),
    #[error("database error: {0}")]
    Database(String),
}

impl From<laravel::Error> for JobLogsHttpError {
    fn from(err: laravel::Error) -> Self {
        Self::Database(err.to_string())
    }
}

impl laravel::http::IntoResponse for JobLogsHttpError {
    fn into_response(self) -> laravel::http::Response {
        let api_error = match &self {
            Self::NotFound(_) => ApiError::new(StatusCode::NOT_FOUND, ApiErrorCode::NotFound, self.to_string()),
            Self::InvalidLastEventId(_) => {
                ApiError::new(StatusCode::BAD_REQUEST, ApiErrorCode::InvalidRequest, self.to_string())
            }
            Self::Storage(_) | Self::Database(_) => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ApiErrorCode::Internal,
                self.to_string(),
            ),
        };
        laravel::http::IntoResponse::into_response(api_error)
    }
}

/// `GET /api/v1/jobs/{id}/logs` — seek persisted NVMe job logs using the sparse step/offset index.
pub async fn show(
    Params(job_id): Params<i64>,
    Query(filters): Query<JobLogsQuery>,
    logs: Inject<LogService>,
) -> Result<Json<JobLogsResponse>, JobLogsHttpError> {
    let Some(_job) = WorkflowJob::find(job_id).await? else {
        return Err(JobLogsHttpError::NotFound(job_id));
    };

    let logs_service = (*logs).clone();
    let query = LogReadQuery {
        step: filters.step,
        failed_only: filters.failed_only,
        tail: filters.tail,
        after_seq: filters.after_seq,
    };
    let response = tokio::task::spawn_blocking(move || logs_service.read_logs(job_id, query))
        .await
        .map_err(|err| JobLogsHttpError::Database(format!("log reader task failed: {err}")))??;

    Ok(Json(response))
}

/// `GET /api/v1/jobs/{id}/logs/stream` — list-then-watch resumable SSE log stream with
/// subscribe-before-replay, `Last-Event-ID` resumption, `RecvError::Lagged` NVMe re-sync,
/// and a terminal `complete` event once the job settles.
pub async fn stream(
    Params(job_id): Params<i64>,
    Query(query): Query<JobLogStreamQuery>,
    headers: HeaderMap,
    logs: Inject<LogService>,
) -> Result<axum::response::Response, JobLogsHttpError> {
    let last_event_id = parse_last_event_id(&headers, query.last_event_id)?;

    // Subscribe *before* checking DB terminal state or replaying NVMe so neither live lines
    // nor a concurrent completion event can be missed.
    let subscribed_rx = logs.subscribe(job_id);

    let Some(job) = WorkflowJob::find(job_id).await? else {
        return Err(JobLogsHttpError::NotFound(job_id));
    };

    let is_already_terminal = job.status.is_terminal();
    let live_rx = (!is_already_terminal).then_some(subscribed_rx);

    let logs_service = (*logs).clone();
    let initial_status = status_label(job.status).to_owned();
    let initial_conclusion = job.conclusion.map(|c| conclusion_label(c).to_owned());

    let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(SSE_CHANNEL_BUFFER);
    let ctx = SseStreamContext {
        job_id,
        after_seq: last_event_id,
        is_already_terminal,
        initial_status,
        initial_conclusion,
        logs: logs_service,
        live_rx,
        tx,
    };
    laravel::task::spawn(async move {
        drive_sse_stream(ctx).await;
    });

    let sse = Sse::new(SseChannelStream { rx })
        .keep_alive(KeepAlive::new().interval(SSE_KEEP_ALIVE_INTERVAL).text("keep-alive"));

    Ok(AxumIntoResponse::into_response(sse))
}

struct SseChannelStream {
    rx: mpsc::Receiver<Result<Event, Infallible>>,
}

impl Stream for SseChannelStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

struct SseStreamContext {
    job_id: i64,
    after_seq: u64,
    is_already_terminal: bool,
    initial_status: String,
    initial_conclusion: Option<String>,
    logs: LogService,
    live_rx: Option<JobLogSubscription>,
    tx: mpsc::Sender<Result<Event, Infallible>>,
}

async fn drive_sse_stream(ctx: SseStreamContext) {
    let SseStreamContext {
        job_id,
        after_seq,
        is_already_terminal,
        initial_status,
        initial_conclusion,
        logs,
        mut live_rx,
        tx,
    } = ctx;
    let mut cursor = after_seq;

    // Phase 1: Replay persisted NVMe lines strictly after `Last-Event-ID`.
    if !replay_from_nvme(&logs, job_id, &mut cursor, &tx).await {
        return;
    }

    // If the job was already terminal before subscribing, emit terminal completion and close.
    if is_already_terminal {
        let complete = JobLogStreamComplete {
            job_id,
            status: initial_status,
            conclusion: initial_conclusion,
            last_seq: cursor,
        };
        let _ = send_complete_event(&tx, &complete).await;
        return;
    }

    let Some(rx) = live_rx.as_mut() else {
        return;
    };

    // Phase 2: Watch live hub items, deduplicating against `cursor` and re-syncing NVMe on lag.
    loop {
        let item = tokio::select! {
            biased;
            () = tx.closed() => return,
            item = rx.recv() => item,
        };
        match item {
            Ok(JobLogHubItem::Line(line)) => {
                if line.seq <= cursor {
                    continue;
                }
                cursor = line.seq;
                if !send_log_event(&tx, &line).await {
                    return;
                }
            }
            Ok(JobLogHubItem::Complete(done)) => {
                if done.last_seq > cursor && !replay_from_nvme(&logs, job_id, &mut cursor, &tx).await {
                    return;
                }
                let final_complete = JobLogStreamComplete {
                    last_seq: done.last_seq.max(cursor),
                    ..done
                };
                let _ = send_complete_event(&tx, &final_complete).await;
                return;
            }
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                tracing::debug!(
                    job_id,
                    skipped,
                    cursor,
                    "SSE log subscriber lagged; re-syncing missed lines from NVMe"
                );
                if !replay_from_nvme(&logs, job_id, &mut cursor, &tx).await {
                    return;
                }
            }
            Err(broadcast::error::RecvError::Closed) => {
                if !replay_from_nvme(&logs, job_id, &mut cursor, &tx).await {
                    return;
                }
                let (status, conclusion) = match WorkflowJob::find(job_id).await {
                    Ok(Some(job)) => (
                        status_label(job.status).to_owned(),
                        job.conclusion.map(|c| conclusion_label(c).to_owned()),
                    ),
                    _ => (initial_status, initial_conclusion),
                };
                let complete = JobLogStreamComplete {
                    job_id,
                    status,
                    conclusion,
                    last_seq: cursor,
                };
                let _ = send_complete_event(&tx, &complete).await;
                return;
            }
        }
    }
}

async fn replay_from_nvme(
    logs: &LogService,
    job_id: i64,
    cursor: &mut u64,
    tx: &mpsc::Sender<Result<Event, Infallible>>,
) -> bool {
    let logs_service = logs.clone();
    let after_seq = *cursor;
    let lines = match tokio::task::spawn_blocking(move || logs_service.read_logs_after_seq(job_id, after_seq)).await {
        Ok(Ok(lines)) => lines,
        Ok(Err(err)) => {
            tracing::warn!(job_id, error = %err, "failed to replay NVMe logs during SSE catch-up");
            return true;
        }
        Err(err) => {
            tracing::warn!(job_id, error = %err, "log replay task failed during SSE catch-up");
            return true;
        }
    };

    for line in lines {
        if line.seq <= *cursor {
            continue;
        }
        *cursor = line.seq;
        if !send_log_event(tx, &line).await {
            return false;
        }
    }
    true
}

async fn send_log_event(tx: &mpsc::Sender<Result<Event, Infallible>>, line: &JobLogLine) -> bool {
    let Ok(event) = Event::default().event("log").id(line.seq.to_string()).json_data(line) else {
        return true;
    };
    tx.send(Ok(event)).await.is_ok()
}

async fn send_complete_event(tx: &mpsc::Sender<Result<Event, Infallible>>, complete: &JobLogStreamComplete) -> bool {
    let Ok(event) = Event::default()
        .event("complete")
        .id(complete.last_seq.to_string())
        .json_data(complete)
    else {
        return true;
    };
    tx.send(Ok(event)).await.is_ok()
}

fn parse_last_event_id(headers: &HeaderMap, query_fallback: Option<u64>) -> Result<u64, JobLogsHttpError> {
    if let Some(value) = headers.get("last-event-id") {
        let raw = value
            .to_str()
            .map_err(|_| JobLogsHttpError::InvalidLastEventId("<non-utf8>".to_owned()))?;
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed
                .parse::<u64>()
                .map_err(|_| JobLogsHttpError::InvalidLastEventId(trimmed.to_owned()));
        }
    }
    Ok(query_fallback.unwrap_or(0))
}

const fn status_label(status: WorkflowJobStatus) -> &'static str {
    match status {
        WorkflowJobStatus::Queued => "queued",
        WorkflowJobStatus::InProgress => "in_progress",
        WorkflowJobStatus::Completed => "completed",
        WorkflowJobStatus::Cancelled => "cancelled",
        WorkflowJobStatus::Failed => "failed",
    }
}
