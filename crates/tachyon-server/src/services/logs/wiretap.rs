use std::collections::HashMap;
use std::io::Read;

use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use http::Method;
use laravel::time::Timestamp;
use serde::Deserialize;

use crate::actions::installations::parse_github_timestamp;
use crate::services::proxy::{
    InterceptContext, InterceptDisposition, ProxyHook, WiretapDirection, WiretapEvent, WiretapHandle, WiretapKind,
};

const RESULTS_RECEIVER_HOST: &str = "results-receiver.actions.githubusercontent.com";

/// Hard upper bound on decompressed bytes per single wiretapped HTTP stream (16 MiB) to prevent zip-bomb OOM.
const MAX_DECOMPRESSED_STREAM_BYTES: usize = 16 * 1024 * 1024;

/// Maximum number of concurrent in-flight stream reassembly buffers retained in memory.
const MAX_IN_FLIGHT_STREAMS: usize = 1024;

/// [`ProxyHook`] that non-blockingly taps stock `actions/runner` log upload and timeline/step update
/// requests (`TapAndPassThrough`), registered *after* `CacheProxyHook` in `ProxyHookChain`.
#[derive(Clone)]
pub struct LogTapProxyHook {
    wiretap: WiretapHandle,
}

impl LogTapProxyHook {
    #[must_use]
    pub fn new(wiretap: WiretapHandle) -> Self {
        Self { wiretap }
    }

    #[must_use]
    pub fn wiretap(&self) -> &WiretapHandle {
        &self.wiretap
    }
}

impl ProxyHook for LogTapProxyHook {
    fn decide(&self, ctx: &InterceptContext) -> InterceptDisposition {
        if should_tap_runner_log_route(&ctx.host, &ctx.method, ctx.uri.path()) {
            InterceptDisposition::TapAndPassThrough(self.wiretap.clone())
        } else {
            InterceptDisposition::PassThrough
        }
    }
}

/// Returns `true` when `(host, method, path)` is a runner log upload, live log feed, or
/// timeline/step status update eligible for non-blocking `TapAndPassThrough`.
#[must_use]
pub fn should_tap_runner_log_route(host: &str, method: &Method, path: &str) -> bool {
    if !matches!(*method, Method::POST | Method::PATCH | Method::PUT) {
        return false;
    }

    let normalized_host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let is_runner_host = normalized_host == RESULTS_RECEIVER_HOST || is_pipelines_host(&normalized_host);
    if !is_runner_host {
        return false;
    }

    let lower_path = path.to_ascii_lowercase();
    if lower_path.contains("/timelines/") && lower_path.contains("/records") {
        return true;
    }
    if lower_path.contains("/logs/") || lower_path.ends_with("/logs") {
        return true;
    }
    if lower_path.starts_with("/twirp/github.actions.results.api.v1.workflowstepupdateservice/")
        || lower_path.starts_with("/twirp/github.actions.results.api.v1.logservice/")
        || lower_path.contains("stepsupdate")
    {
        return true;
    }

    false
}

fn is_pipelines_host(normalized_host: &str) -> bool {
    let Some(first_label) = normalized_host.strip_suffix(".actions.githubusercontent.com") else {
        return false;
    };
    !first_label.contains('.') && first_label.starts_with("pipelines")
}

/// Normalized step lifecycle state parsed from a runner timeline or `StepsUpdate` payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StepUpdateKind {
    Started,
    Completed,
    Failed,
}

/// One parsed step lifecycle update extracted from a wiretapped runner request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedStepUpdate {
    pub step_number: i64,
    pub step_name: String,
    pub kind: StepUpdateKind,
    pub conclusion: Option<String>,
    pub occurred_at: Option<Timestamp>,
    pub record_id: Option<String>,
    pub log_id: Option<i64>,
}

/// Decoded output of a single completed wiretap HTTP stream.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ParsedWiretapStream {
    pub job_id: i64,
    pub path: String,
    pub truncation_marker: Option<String>,
    pub step_updates: Vec<ParsedStepUpdate>,
    pub explicit_step_number: Option<i64>,
    pub record_id: Option<String>,
    pub log_id: Option<i64>,
    pub log_lines: Vec<String>,
}

struct StreamAccumulator {
    job_id: i64,
    path: String,
    direction: WiretapDirection,
    content_encoding: Option<String>,
    content_type: Option<String>,
    bytes: Vec<u8>,
}

/// Reassembles streamed [`WiretapEvent`] frames keyed by `stream_id`, decompresses `Content-Encoding`,
/// and decodes runner timeline updates and log uploads on `EndOfStream`.
#[derive(Default)]
pub struct StreamReassembler {
    streams: HashMap<u64, StreamAccumulator>,
}

impl StreamReassembler {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Evict any incomplete stream buffers belonging to `job_id` once the job settles.
    pub fn evict_job(&mut self, job_id: i64) {
        self.streams.retain(|_, acc| acc.job_id != job_id);
    }

    /// Feed one [`WiretapEvent`] into the reassembler. Returns `Some(ParsedWiretapStream)` on `EndOfStream`.
    pub fn push(&mut self, event: WiretapEvent) -> Option<ParsedWiretapStream> {
        match event.kind {
            WiretapKind::Chunk(chunk) => {
                if !self.streams.contains_key(&event.stream_id) && self.streams.len() >= MAX_IN_FLIGHT_STREAMS {
                    // Evict an arbitrary stale stream to keep memory strictly bounded.
                    if let Some(&oldest_id) = self.streams.keys().min() {
                        self.streams.remove(&oldest_id);
                    }
                }
                let entry = self
                    .streams
                    .entry(event.stream_id)
                    .or_insert_with(|| StreamAccumulator {
                        job_id: event.job_id,
                        path: event.path,
                        direction: event.direction,
                        content_encoding: event.content_encoding,
                        content_type: event.content_type,
                        bytes: Vec::new(),
                    });
                let remaining = MAX_DECOMPRESSED_STREAM_BYTES.saturating_sub(entry.bytes.len());
                if remaining > 0 {
                    let take = chunk.len().min(remaining);
                    entry.bytes.extend_from_slice(&chunk[..take]);
                }
                None
            }
            WiretapKind::EndOfStream {
                dropped_chunks,
                truncated,
            } => {
                let acc = self.streams.remove(&event.stream_id).unwrap_or(StreamAccumulator {
                    job_id: event.job_id,
                    path: event.path,
                    direction: event.direction,
                    content_encoding: event.content_encoding,
                    content_type: event.content_type,
                    bytes: Vec::new(),
                });
                if acc.direction != WiretapDirection::Request {
                    return None;
                }
                Some(decode_completed_stream(acc, dropped_chunks, truncated))
            }
        }
    }
}

fn decode_completed_stream(acc: StreamAccumulator, dropped_chunks: u64, truncated: bool) -> ParsedWiretapStream {
    let mut parsed = ParsedWiretapStream {
        job_id: acc.job_id,
        path: acc.path.clone(),
        ..Default::default()
    };

    if dropped_chunks > 0 || truncated {
        parsed.truncation_marker = Some(format!(
            "[tachyon] wiretap truncated: dropped {} chunk(s) on {}",
            dropped_chunks.max(1),
            acc.path
        ));
    }

    if acc.bytes.is_empty() {
        return parsed;
    }

    let decompressed = match decompress_payload(&acc.bytes, acc.content_encoding.as_deref()) {
        Ok(bytes) => bytes,
        Err(err) => {
            tracing::debug!(
                job_id = acc.job_id,
                path = %acc.path,
                encoding = ?acc.content_encoding,
                error = %err,
                "failed to decompress wiretap payload; falling back to raw bytes"
            );
            acc.bytes
        }
    };

    let path_without_query = acc.path.split('?').next().unwrap_or(&acc.path);
    let lower_path = path_without_query.to_ascii_lowercase();
    let is_json = acc
        .content_type
        .as_deref()
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("json"));

    parsed.explicit_step_number = extract_step_number_from_path(path_without_query);
    parsed.record_id = extract_record_id_from_path(path_without_query);
    parsed.log_id = extract_log_id_from_path(path_without_query);

    let is_feed = lower_path.contains("/feed");
    let is_timeline_records = (lower_path.contains("/timelines/") && lower_path.contains("/records") && !is_feed)
        || lower_path.contains("workflowstepupdateservice")
        || lower_path.contains("stepsupdate");

    if is_timeline_records {
        parsed.step_updates = parse_step_updates(&decompressed);
        return parsed;
    }

    // Try JSON log feed/upload envelopes (`{ "value": ["line1", ...] }` or `{ "lines": [...] }`) first
    // when content-type is JSON or the path is a `/feed` / `LogService` endpoint.
    if (is_json || is_feed || lower_path.contains("logservice"))
        && let Some(lines) = parse_json_log_lines(&decompressed)
    {
        parsed.log_lines = lines;
        return parsed;
    }

    // Plain-text newline-delimited runner log upload.
    let text = String::from_utf8_lossy(&decompressed);
    parsed.log_lines = split_log_lines(&text);
    parsed
}

fn decompress_payload(raw: &[u8], encoding: Option<&str>) -> Result<Vec<u8>, std::io::Error> {
    let Some(enc) = encoding.map(|e| e.trim().to_ascii_lowercase()) else {
        return Ok(raw.to_vec());
    };
    if enc.is_empty() || enc == "identity" {
        return Ok(raw.to_vec());
    }
    if enc.contains("gzip") {
        let mut decoder = GzDecoder::new(raw).take(MAX_DECOMPRESSED_STREAM_BYTES as u64);
        let mut out = Vec::new();
        decoder.read_to_end(&mut out)?;
        return Ok(out);
    }
    if enc.contains("deflate") {
        let mut zlib = ZlibDecoder::new(raw).take(MAX_DECOMPRESSED_STREAM_BYTES as u64);
        let mut out = Vec::new();
        if zlib.read_to_end(&mut out).is_ok() {
            return Ok(out);
        }
        let mut deflate = DeflateDecoder::new(raw).take(MAX_DECOMPRESSED_STREAM_BYTES as u64);
        let mut fallback = Vec::new();
        deflate.read_to_end(&mut fallback)?;
        return Ok(fallback);
    }
    Ok(raw.to_vec())
}

#[derive(Deserialize)]
struct TimelineEnvelope {
    #[serde(default)]
    value: Vec<TimelineRecord>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimelineRecord {
    #[serde(default)]
    id: Option<String>,
    #[serde(rename = "type", default)]
    record_type: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    order: Option<i64>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    start_time: Option<String>,
    #[serde(default)]
    finish_time: Option<String>,
    #[serde(default)]
    log: Option<TimelineLogRef>,
}

#[derive(Deserialize)]
struct TimelineLogRef {
    id: i64,
}

#[derive(Deserialize)]
struct StepsUpdateEnvelope {
    #[serde(default)]
    steps: Vec<ResultsStepItem>,
}

#[derive(Deserialize)]
struct ResultsStepItem {
    #[serde(default)]
    number: Option<i64>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    started_at: Option<String>,
    #[serde(default)]
    completed_at: Option<String>,
    #[serde(default)]
    external_id: Option<String>,
}

fn parse_step_updates(payload: &[u8]) -> Vec<ParsedStepUpdate> {
    if let Ok(env) = serde_json::from_slice::<TimelineEnvelope>(payload)
        && !env.value.is_empty()
    {
        return env.value.into_iter().filter_map(map_timeline_record).collect();
    }

    if let Ok(env) = serde_json::from_slice::<StepsUpdateEnvelope>(payload)
        && !env.steps.is_empty()
    {
        return env.steps.into_iter().filter_map(map_results_step).collect();
    }

    if let Ok(single) = serde_json::from_slice::<TimelineRecord>(payload)
        && let Some(update) = map_timeline_record(single)
    {
        return vec![update];
    }

    Vec::new()
}

fn map_timeline_record(rec: TimelineRecord) -> Option<ParsedStepUpdate> {
    if let Some(ref ty) = rec.record_type
        && !ty.eq_ignore_ascii_case("task")
        && !ty.eq_ignore_ascii_case("step")
    {
        return None;
    }
    let step_number = rec.order.filter(|&n| n > 0)?;
    let step_name = rec
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Step")
        .to_owned();

    let state = rec.state.as_deref().unwrap_or("").to_ascii_lowercase();
    let raw_result = rec.result.as_deref().map(str::to_ascii_lowercase);
    let (kind, conclusion) = classify_step_state(&state, raw_result.as_deref())?;

    let occurred_at = match kind {
        StepUpdateKind::Started => rec.start_time.as_deref().and_then(parse_github_timestamp),
        StepUpdateKind::Completed | StepUpdateKind::Failed => rec
            .finish_time
            .as_deref()
            .and_then(parse_github_timestamp)
            .or_else(|| rec.start_time.as_deref().and_then(parse_github_timestamp)),
    };

    Some(ParsedStepUpdate {
        step_number,
        step_name,
        kind,
        conclusion,
        occurred_at,
        record_id: rec.id,
        log_id: rec.log.map(|l| l.id),
    })
}

fn map_results_step(step: ResultsStepItem) -> Option<ParsedStepUpdate> {
    let step_number = step.number.filter(|&n| n > 0)?;
    let step_name = step
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Step")
        .to_owned();
    let status = step.status.as_deref().unwrap_or("").to_ascii_lowercase();
    let raw_conclusion = step.conclusion.as_deref().map(str::to_ascii_lowercase);
    let (kind, conclusion) = classify_step_state(&status, raw_conclusion.as_deref())?;
    let occurred_at = match kind {
        StepUpdateKind::Started => step.started_at.as_deref().and_then(parse_github_timestamp),
        StepUpdateKind::Completed | StepUpdateKind::Failed => step
            .completed_at
            .as_deref()
            .and_then(parse_github_timestamp)
            .or_else(|| step.started_at.as_deref().and_then(parse_github_timestamp)),
    };

    Some(ParsedStepUpdate {
        step_number,
        step_name,
        kind,
        conclusion,
        occurred_at,
        record_id: step.external_id,
        log_id: None,
    })
}

fn classify_step_state(state: &str, result: Option<&str>) -> Option<(StepUpdateKind, Option<String>)> {
    match state {
        "inprogress" | "in_progress" | "running" => Some((StepUpdateKind::Started, None)),
        "completed" | "finished" => {
            let normalized = normalize_step_conclusion(result.unwrap_or("success"));
            if matches!(normalized.as_str(), "failure" | "timed_out") {
                Some((StepUpdateKind::Failed, Some(normalized)))
            } else {
                Some((StepUpdateKind::Completed, Some(normalized)))
            }
        }
        _ => None,
    }
}

fn normalize_step_conclusion(raw: &str) -> String {
    match raw {
        "succeeded" | "succeededwithissues" | "success" => "success".to_owned(),
        "failed" | "failure" | "abandoned" => "failure".to_owned(),
        "canceled" | "cancelled" => "cancelled".to_owned(),
        "timedout" | "timed_out" => "timed_out".to_owned(),
        "skipped" => "skipped".to_owned(),
        "neutral" => "neutral".to_owned(),
        other => other.to_owned(),
    }
}

#[derive(Deserialize)]
struct LogFeedEnvelope {
    #[serde(default)]
    value: Option<Vec<String>>,
    #[serde(default)]
    lines: Option<Vec<String>>,
}

fn parse_json_log_lines(payload: &[u8]) -> Option<Vec<String>> {
    let env = serde_json::from_slice::<LogFeedEnvelope>(payload).ok()?;
    let raw_lines = env.value.or(env.lines)?;
    let mut out = Vec::with_capacity(raw_lines.len());
    for item in raw_lines {
        out.extend(split_log_lines(&item));
    }
    Some(out)
}

fn split_log_lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

fn extract_step_number_from_path(path: &str) -> Option<i64> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    for pair in segments.windows(2) {
        if pair[0].eq_ignore_ascii_case("steps")
            && let Ok(num) = pair[1].parse::<i64>()
            && num > 0
        {
            return Some(num);
        }
    }
    None
}

fn extract_record_id_from_path(path: &str) -> Option<String> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    for pair in segments.windows(2) {
        if pair[0].eq_ignore_ascii_case("records") && !pair[1].eq_ignore_ascii_case("feed") {
            return Some(pair[1].to_owned());
        }
    }
    None
}

fn extract_log_id_from_path(path: &str) -> Option<i64> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    for pair in segments.windows(2) {
        if pair[0].eq_ignore_ascii_case("logs")
            && let Ok(id) = pair[1].parse::<i64>()
            && id > 0
        {
            return Some(id);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use bytes::Bytes;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;

    #[test]
    fn route_matcher_taps_runner_logs_and_timelines_but_passes_artifacts() {
        assert!(should_tap_runner_log_route(
            "pipelinesghubeus1.actions.githubusercontent.com",
            &Method::PATCH,
            "/_apis/distributedtask/hubs/Actions/plans/abc/timelines/t1/records"
        ));
        assert!(should_tap_runner_log_route(
            "pipelinesghubeus1.actions.githubusercontent.com",
            &Method::POST,
            "/_apis/distributedtask/hubs/Actions/plans/abc/timelines/t1/records/rec-1/feed"
        ));
        assert!(should_tap_runner_log_route(
            "results-receiver.actions.githubusercontent.com",
            &Method::POST,
            "/twirp/github.actions.results.api.v1.WorkflowStepUpdateService/StepsUpdate"
        ));
        assert!(!should_tap_runner_log_route(
            "pipelinesghubeus1.actions.githubusercontent.com",
            &Method::POST,
            "/_apis/artifact/ArtifactService/CreateArtifact"
        ));
        assert!(!should_tap_runner_log_route(
            "api.github.com",
            &Method::POST,
            "/_apis/logs/steps/1"
        ));
    }

    #[test]
    fn reassembler_decompresses_gzip_and_surfaces_dropped_chunks_marker() {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"line one\nline two\n").expect("gzip write");
        let compressed = encoder.finish().expect("gzip finish");
        let mid = compressed.len() / 2;

        let mut reassembler = StreamReassembler::new();
        assert!(
            reassembler
                .push(WiretapEvent {
                    stream_id: 9,
                    job_id: 55,
                    host: "pipelines.actions.githubusercontent.com".to_owned(),
                    method: "POST".to_owned(),
                    path: "/_apis/logs/steps/3".to_owned(),
                    direction: WiretapDirection::Request,
                    content_encoding: Some("gzip".to_owned()),
                    content_type: Some("text/plain".to_owned()),
                    kind: WiretapKind::Chunk(Bytes::copy_from_slice(&compressed[..mid])),
                })
                .is_none()
        );
        assert!(
            reassembler
                .push(WiretapEvent {
                    stream_id: 9,
                    job_id: 55,
                    host: "pipelines.actions.githubusercontent.com".to_owned(),
                    method: "POST".to_owned(),
                    path: "/_apis/logs/steps/3".to_owned(),
                    direction: WiretapDirection::Request,
                    content_encoding: Some("gzip".to_owned()),
                    content_type: Some("text/plain".to_owned()),
                    kind: WiretapKind::Chunk(Bytes::copy_from_slice(&compressed[mid..])),
                })
                .is_none()
        );
        let completed = reassembler
            .push(WiretapEvent {
                stream_id: 9,
                job_id: 55,
                host: "pipelines.actions.githubusercontent.com".to_owned(),
                method: "POST".to_owned(),
                path: "/_apis/logs/steps/3".to_owned(),
                direction: WiretapDirection::Request,
                content_encoding: Some("gzip".to_owned()),
                content_type: Some("text/plain".to_owned()),
                kind: WiretapKind::EndOfStream {
                    dropped_chunks: 2,
                    truncated: true,
                },
            })
            .expect("completed stream");

        assert_eq!(completed.explicit_step_number, Some(3));
        assert_eq!(completed.log_lines, vec!["line one", "line two"]);
        assert!(
            completed
                .truncation_marker
                .as_deref()
                .is_some_and(|m| m.contains("dropped 2 chunk(s)"))
        );
    }
}
