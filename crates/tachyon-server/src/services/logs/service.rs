use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use laravel::Application;
use laravel::time::Timestamp;
use tachyon_shared::{JobLogLine, JobLogStreamComplete, JobLogsResponse, LogPruneResponse, LogSource, StepLogStatus};
use tokio::sync::mpsc;

use crate::actions::job_events::{PendingJobEvent, record_dedup_job_event};
use crate::config::logs::LogsConfig;
use crate::services::docker::{ContainerLogChunk, ContainerLogStream};
use crate::services::logs::hub::{DEFAULT_JOB_LOG_HUB_CAPACITY, JobLogHub, JobLogSubscription};
use crate::services::logs::masker::SecretMasker;
use crate::services::logs::storage::{
    JobLogWriter, LogReadQuery, LogStorageError, prune_expired_logs, read_job_logs, read_job_logs_after_seq,
};
use crate::services::logs::wiretap::{LogTapProxyHook, ParsedStepUpdate, StepUpdateKind, StreamReassembler};
use crate::services::proxy::{WiretapEvent, WiretapHandle};
use crate::services::{DaemonRuntime, JobEventNotification};
use crate::support::write_transaction_with_attempts;

/// Maximum lines retained per step in the in-memory sliding error-tail ring buffer.
pub const STEP_ERROR_TAIL_CAPACITY: usize = 60;

/// Capacity of the bounded non-blocking wiretap channel feeding `LogService`.
const WIRETAP_CHANNEL_CAPACITY: usize = 2048;

/// Capacity of each per-container demultiplexed `StdOut`/`StdErr` fallback log channel.
const CONTAINER_LOG_CHANNEL_CAPACITY: usize = 512;

/// Maximum retry attempts for short transactional outbox commits.
const OUTBOX_TX_ATTEMPTS: u32 = 3;

/// Maximum completed job IDs retained as tombstones so trailing async wiretap/container events
/// cannot recreate `JobLogState` with an empty `SecretMasker` after `complete_job`.
const MAX_COMPLETED_JOB_TOMBSTONES: usize = 4096;

#[derive(Default)]
struct JobLogRegistry {
    active: HashMap<i64, JobLogState>,
    completed: HashSet<i64>,
    completed_order: VecDeque<i64>,
}

impl JobLogRegistry {
    fn mark_completed(&mut self, job_id: i64) {
        if self.completed.insert(job_id) {
            self.completed_order.push_back(job_id);
            while self.completed_order.len() > MAX_COMPLETED_JOB_TOMBSTONES {
                if let Some(oldest) = self.completed_order.pop_front() {
                    self.completed.remove(&oldest);
                }
            }
        }
    }
}

struct StepRingState {
    name: String,
    tail: VecDeque<String>,
    started_emitted: bool,
    terminal_emitted: bool,
}

impl StepRingState {
    fn new(name: String) -> Self {
        Self {
            name,
            tail: VecDeque::with_capacity(STEP_ERROR_TAIL_CAPACITY),
            started_emitted: false,
            terminal_emitted: false,
        }
    }

    fn push_line(&mut self, line: &str) {
        if self.tail.len() >= STEP_ERROR_TAIL_CAPACITY {
            self.tail.pop_front();
        }
        self.tail.push_back(line.to_owned());
    }

    fn trimmed_error_tail(&self) -> Vec<String> {
        let mut lines: Vec<String> = self.tail.iter().map(|line| line.trim_end().to_owned()).collect();
        while lines.first().is_some_and(|l| l.trim().is_empty()) {
            lines.remove(0);
        }
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        lines
    }
}

struct JobLogState {
    masker: SecretMasker,
    writer: JobLogWriter,
    steps: HashMap<i64, StepRingState>,
    record_to_step: HashMap<String, (i64, String)>,
    log_id_to_step: HashMap<i64, (i64, String)>,
    active_step: Option<(i64, String)>,
    stdout_partial: String,
    stderr_partial: String,
}

impl JobLogState {
    fn new(logs_dir: &std::path::Path, job_id: i64, max_bytes: u64) -> Result<Self, LogStorageError> {
        Ok(Self {
            masker: SecretMasker::new(),
            writer: JobLogWriter::open(logs_dir, job_id, max_bytes)?,
            steps: HashMap::new(),
            record_to_step: HashMap::new(),
            log_id_to_step: HashMap::new(),
            active_step: None,
            stdout_partial: String::new(),
            stderr_partial: String::new(),
        })
    }

    fn resolve_step(
        &self,
        explicit_step: Option<i64>,
        record_id: Option<&str>,
        log_id: Option<i64>,
    ) -> Option<(i64, String)> {
        if let Some(step_num) = explicit_step {
            let name = self
                .steps
                .get(&step_num)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| format!("Step {step_num}"));
            return Some((step_num, name));
        }
        if let Some(rec_id) = record_id
            && let Some(mapped) = self.record_to_step.get(rec_id)
        {
            return Some(mapped.clone());
        }
        if let Some(lid) = log_id
            && let Some(mapped) = self.log_id_to_step.get(&lid)
        {
            return Some(mapped.clone());
        }
        self.active_step.clone()
    }

    fn append_masked_line(
        &mut self,
        step: Option<(i64, String)>,
        source: LogSource,
        raw_line: &str,
    ) -> Result<Option<JobLogLine>, LogStorageError> {
        let masked = self.masker.mask_line(raw_line);
        let (step_number, step_name) = match step {
            Some((num, name)) => {
                let entry = self
                    .steps
                    .entry(num)
                    .or_insert_with(|| StepRingState::new(name.clone()));
                if !name.is_empty() {
                    entry.name = name.clone();
                }
                entry.push_line(&masked);
                (Some(num), Some(entry.name.clone()))
            }
            None => (None, None),
        };

        let timestamp = format_timestamp_iso(current_utc_timestamp());
        self.writer
            .append_line(step_number, step_name, source, timestamp, masked)
    }
}

struct LogServiceInner {
    logs_dir: PathBuf,
    max_bytes_per_job: u64,
    retention: Duration,
    runtime: DaemonRuntime,
    app: RwLock<Option<Application>>,
    hub: JobLogHub,
    wiretap: WiretapHandle,
    reassembler: Mutex<StreamReassembler>,
    jobs: Mutex<JobLogRegistry>,
}

/// Core log-projection service managing the non-blocking proxy Wire Tap consumer, container
/// `StdOut`/`StdErr` fallback ingestion, masked NVMe storage + sparse index, sliding 60-line
/// error-tail outbox projection, and per-job resumable SSE hub.
#[derive(Clone)]
pub struct LogService {
    inner: Arc<LogServiceInner>,
}

impl LogService {
    /// Construct a `LogService` from application `LogsConfig` and `DaemonRuntime`, spawning its
    /// background non-blocking wiretap consumer task.
    #[must_use]
    pub fn from_config(config: &laravel::config::Config, runtime: DaemonRuntime) -> Self {
        let logs_cfg = config.section::<LogsConfig>();
        let logs_dir = logs_cfg.logs_dir_path(&config.app.base_path);
        Self::new(
            logs_dir,
            logs_cfg.effective_max_bytes_per_job(),
            logs_cfg.retention_duration(),
            runtime,
            DEFAULT_JOB_LOG_HUB_CAPACITY,
        )
    }

    /// Construct a `LogService` with explicit storage bounds and SSE hub capacity (used in production and tests).
    #[must_use]
    pub fn new(
        logs_dir: PathBuf,
        max_bytes_per_job: u64,
        retention: Duration,
        runtime: DaemonRuntime,
        hub_capacity: usize,
    ) -> Self {
        let (tx, rx) = mpsc::channel(WIRETAP_CHANNEL_CAPACITY);
        let wiretap = WiretapHandle::new(tx).with_directions(true, false);

        let service = Self {
            inner: Arc::new(LogServiceInner {
                logs_dir,
                max_bytes_per_job,
                retention,
                runtime,
                app: RwLock::new(None),
                hub: JobLogHub::new(hub_capacity),
                wiretap,
                reassembler: Mutex::new(StreamReassembler::new()),
                jobs: Mutex::new(JobLogRegistry::default()),
            }),
        };

        // Spawn the non-blocking wiretap consumer when running inside a Tokio runtime.
        // Hold a `Weak` reference so the task terminates once all `LogService` handles drop.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let weak_inner = Arc::downgrade(&service.inner);
            handle.spawn(async move {
                Self::run_wiretap_consumer(weak_inner, rx).await;
            });
        }

        service
    }

    /// Attach the booted `Application` so background wiretap step projections can run inside `app.scope(...)`.
    pub fn attach_app(&self, app: Application) {
        let mut guard = self
            .inner
            .app
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(app);
    }

    #[must_use]
    pub fn logs_dir(&self) -> &std::path::Path {
        &self.inner.logs_dir
    }

    #[must_use]
    pub fn wiretap_handle(&self) -> WiretapHandle {
        self.inner.wiretap.clone()
    }

    /// Build the [`LogTapProxyHook`] bound to this service's non-blocking wiretap sink.
    #[must_use]
    pub fn proxy_hook(&self) -> LogTapProxyHook {
        LogTapProxyHook::new(self.inner.wiretap.clone())
    }

    #[must_use]
    pub fn hub(&self) -> &JobLogHub {
        &self.inner.hub
    }

    /// Register injected secrets (JIT config, proxy token, extra_env) so they are redacted from
    /// every persisted and streamed log line for `job_id`.
    pub fn register_job_secrets<I, S>(&self, job_id: i64, secrets: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut jobs = self
            .inner
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        jobs.completed.remove(&job_id);
        match self.ensure_job_state(&mut jobs, job_id) {
            Ok(Some(state)) => state.masker.register_secrets(secrets),
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(job_id, error = %err, "failed to initialize log state for secret registration");
            }
        }
    }

    /// Create a bounded `mpsc::Sender<ContainerLogChunk>` that funnels demultiplexed container
    /// `StdOut`/`StdErr` output into the same per-job masking, NVMe persistence, and SSE pipeline.
    #[must_use]
    pub fn container_log_sink(&self, job_id: i64) -> mpsc::Sender<ContainerLogChunk> {
        let (tx, mut rx) = mpsc::channel::<ContainerLogChunk>(CONTAINER_LOG_CHANNEL_CAPACITY);
        let service = self.clone();
        tokio::spawn(async move {
            while let Some(chunk) = rx.recv().await {
                service.ingest_container_chunk(job_id, chunk);
            }
            service.flush_container_partials(job_id);
        });
        tx
    }

    /// Ingest one demultiplexed container `StdOut`/`StdErr` chunk synchronously into the job pipeline.
    pub fn ingest_container_chunk(&self, job_id: i64, chunk: ContainerLogChunk) {
        let text = String::from_utf8_lossy(&chunk.bytes);
        let source = match chunk.stream {
            ContainerLogStream::Stdout => LogSource::ContainerStdout,
            ContainerLogStream::Stderr => LogSource::ContainerStderr,
        };

        let published = {
            let mut jobs = self
                .inner
                .jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Ok(Some(state)) = self.ensure_job_state(&mut jobs, job_id) else {
                return;
            };

            let partial = match chunk.stream {
                ContainerLogStream::Stdout => &mut state.stdout_partial,
                ContainerLogStream::Stderr => &mut state.stderr_partial,
            };
            partial.push_str(&text);

            let mut complete_lines = Vec::new();
            while let Some(pos) = partial.find('\n') {
                let mut line: String = partial.drain(..=pos).collect();
                if line.ends_with('\n') {
                    line.pop();
                }
                if line.ends_with('\r') {
                    line.pop();
                }
                if !line.is_empty() {
                    complete_lines.push(line);
                }
            }
            const MAX_PARTIAL_LINE_BYTES: usize = 64 * 1024;
            if partial.len() > MAX_PARTIAL_LINE_BYTES {
                let flushed = std::mem::take(partial);
                if !flushed.is_empty() {
                    complete_lines.push(flushed);
                }
            }

            let step = state.active_step.clone();
            let mut emitted = Vec::with_capacity(complete_lines.len());
            for line in complete_lines {
                match state.append_masked_line(step.clone(), source, &line) {
                    Ok(Some(entry)) => emitted.push(entry),
                    Ok(None) => {}
                    Err(err) => {
                        tracing::warn!(job_id, error = %err, "failed to persist container log line");
                    }
                }
            }
            if !emitted.is_empty() {
                let _ = state.writer.flush();
            }
            emitted
        };

        for entry in published {
            self.inner.hub.publish_line(job_id, entry);
        }
    }

    /// Flush any unterminated trailing `StdOut`/`StdErr` line when a container log stream closes.
    pub fn flush_container_partials(&self, job_id: i64) {
        let published = {
            let mut jobs = self
                .inner
                .jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(state) = jobs.active.get_mut(&job_id) else {
                return;
            };

            let mut emitted = Vec::new();
            let step = state.active_step.clone();
            let stdout_rem = std::mem::take(&mut state.stdout_partial);
            let trimmed_out = stdout_rem.trim_end_matches(['\r', '\n']);
            if !trimmed_out.is_empty()
                && let Ok(Some(entry)) = state.append_masked_line(step.clone(), LogSource::ContainerStdout, trimmed_out)
            {
                emitted.push(entry);
            }
            let stderr_rem = std::mem::take(&mut state.stderr_partial);
            let trimmed_err = stderr_rem.trim_end_matches(['\r', '\n']);
            if !trimmed_err.is_empty()
                && let Ok(Some(entry)) = state.append_masked_line(step, LogSource::ContainerStderr, trimmed_err)
            {
                emitted.push(entry);
            }
            let _ = state.writer.flush();
            emitted
        };

        for entry in published {
            self.inner.hub.publish_line(job_id, entry);
        }
    }

    /// Process a single [`WiretapEvent`] (reassembling by `stream_id`, decompressing, persisting masked
    /// lines, updating the 60-line error-tail ring buffer, and committing deduplicated step events).
    pub async fn ingest_wiretap_event(&self, event: WiretapEvent) {
        let parsed = {
            let mut reassembler = self
                .inner
                .reassembler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            reassembler.push(event)
        };

        let Some(stream) = parsed else {
            return;
        };

        let job_id = stream.job_id;
        let mut pending_outbox: Vec<PendingJobEvent> = Vec::new();
        let mut published_lines: Vec<JobLogLine> = Vec::new();

        {
            let mut jobs = self
                .inner
                .jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Ok(Some(state)) = self.ensure_job_state(&mut jobs, job_id) else {
                return;
            };

            if let Some(marker) = stream.truncation_marker {
                let step = state.resolve_step(stream.explicit_step_number, stream.record_id.as_deref(), stream.log_id);
                if let Ok(Some(entry)) = state.append_masked_line(step, LogSource::System, &marker) {
                    published_lines.push(entry);
                }
            }

            if !stream.log_lines.is_empty() {
                let step = state.resolve_step(stream.explicit_step_number, stream.record_id.as_deref(), stream.log_id);
                for line in &stream.log_lines {
                    match state.append_masked_line(step.clone(), LogSource::Wiretap, line) {
                        Ok(Some(entry)) => published_lines.push(entry),
                        Ok(None) => {}
                        Err(err) => {
                            tracing::warn!(job_id, error = %err, "failed to persist wiretapped log line");
                        }
                    }
                }
            }

            for update in stream.step_updates {
                apply_step_update(state, update, &mut pending_outbox);
            }

            let _ = state.writer.flush();
        }

        for entry in published_lines {
            self.inner.hub.publish_line(job_id, entry);
        }

        if !pending_outbox.is_empty() {
            self.commit_and_broadcast_step_events(job_id, pending_outbox).await;
        }
    }

    /// Flush all buffered logs for `job_id`, emit the terminal SSE `complete` event, and evict
    /// the job from the in-memory SSE hub, masker, and stream reassembler.
    pub fn complete_job(&self, job_id: i64, status: &str, conclusion: Option<&str>) {
        self.flush_container_partials(job_id);

        let last_seq = {
            let mut jobs = self
                .inner
                .jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            jobs.mark_completed(job_id);
            if let Some(mut state) = jobs.active.remove(&job_id) {
                let _ = state.writer.flush();
                state.writer.last_seq()
            } else {
                read_job_logs(&self.inner.logs_dir, job_id, LogReadQuery::default())
                    .map(|r| r.total_lines)
                    .unwrap_or(0)
            }
        };

        {
            let mut reassembler = self
                .inner
                .reassembler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            reassembler.evict_job(job_id);
        }

        self.inner.hub.complete_and_evict(
            job_id,
            JobLogStreamComplete {
                job_id,
                status: status.to_owned(),
                conclusion: conclusion.map(str::to_owned),
                last_seq,
            },
        );
    }

    /// Subscribe to live SSE log items for `job_id` (must be called *before* reading NVMe replay).
    #[must_use]
    pub fn subscribe(&self, job_id: i64) -> JobLogSubscription {
        self.inner.hub.subscribe(job_id)
    }

    /// Read persisted NVMe logs using the sparse sidecar index (`--step`, `--failed-only`, `--tail`, `after_seq`).
    pub fn read_logs(&self, job_id: i64, query: LogReadQuery) -> Result<JobLogsResponse, LogStorageError> {
        self.flush_job_writer(job_id);
        read_job_logs(&self.inner.logs_dir, job_id, query)
    }

    /// Read persisted NVMe lines strictly after `after_seq` (for SSE catch-up and lagged-subscriber re-sync).
    pub fn read_logs_after_seq(&self, job_id: i64, after_seq: u64) -> Result<Vec<JobLogLine>, LogStorageError> {
        self.flush_job_writer(job_id);
        read_job_logs_after_seq(&self.inner.logs_dir, job_id, after_seq)
    }

    /// Prune expired NVMe `<job_id>.log` / `<job_id>.idx` files older than the configured retention window.
    pub fn prune_expired(&self, retention_override: Option<Duration>) -> Result<LogPruneResponse, LogStorageError> {
        let active_jobs: HashSet<i64> = {
            let jobs = self
                .inner
                .jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            jobs.active.keys().copied().collect()
        };
        let retention = retention_override.unwrap_or(self.inner.retention);
        prune_expired_logs(&self.inner.logs_dir, retention, &active_jobs)
    }

    async fn run_wiretap_consumer(weak_inner: std::sync::Weak<LogServiceInner>, mut rx: mpsc::Receiver<WiretapEvent>) {
        while let Some(event) = rx.recv().await {
            let Some(inner) = weak_inner.upgrade() else {
                break;
            };
            Self { inner }.ingest_wiretap_event(event).await;
        }
    }

    fn flush_job_writer(&self, job_id: i64) {
        let mut jobs = self
            .inner
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(state) = jobs.active.get_mut(&job_id) {
            let _ = state.writer.flush();
        }
    }

    fn ensure_job_state<'a>(
        &self,
        jobs: &'a mut JobLogRegistry,
        job_id: i64,
    ) -> Result<Option<&'a mut JobLogState>, LogStorageError> {
        if jobs.completed.contains(&job_id) {
            return Ok(None);
        }
        match jobs.active.entry(job_id) {
            std::collections::hash_map::Entry::Occupied(entry) => Ok(Some(entry.into_mut())),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let state = JobLogState::new(&self.inner.logs_dir, job_id, self.inner.max_bytes_per_job)?;
                Ok(Some(entry.insert(state)))
            }
        }
    }

    async fn commit_and_broadcast_step_events(&self, job_id: i64, events: Vec<PendingJobEvent>) {
        let app = self
            .inner
            .app
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        let committed: laravel::Result<Vec<JobEventNotification>> = match app {
            Some(app) => {
                app.scope(async move || commit_step_events_tx(job_id, events).await)
                    .await
            }
            None => commit_step_events_tx(job_id, events).await,
        };

        match committed {
            Ok(notifications) => {
                self.inner.runtime.events().publish_all(notifications);
            }
            Err(err) => {
                tracing::warn!(job_id, error = %err, "failed to commit projected step events to outbox");
            }
        }
    }
}

async fn commit_step_events_tx(
    job_id: i64,
    events: Vec<PendingJobEvent>,
) -> laravel::Result<Vec<JobEventNotification>> {
    write_transaction_with_attempts(OUTBOX_TX_ATTEMPTS, async move |_| {
        let mut committed = Vec::new();
        for event in events.clone() {
            if let Some(notification) = record_dedup_job_event(job_id, event).await? {
                committed.push(notification);
            }
        }
        Ok(committed)
    })
    .await
}

fn apply_step_update(state: &mut JobLogState, update: ParsedStepUpdate, outbox: &mut Vec<PendingJobEvent>) {
    let step_num = update.step_number;
    let step_name = update.step_name;
    let occurred_at = update.occurred_at.unwrap_or_else(current_utc_timestamp);

    if let Some(rec_id) = update.record_id {
        state.record_to_step.insert(rec_id, (step_num, step_name.clone()));
    }
    if let Some(log_id) = update.log_id {
        state.log_id_to_step.insert(log_id, (step_num, step_name.clone()));
    }

    let ring = state
        .steps
        .entry(step_num)
        .or_insert_with(|| StepRingState::new(step_name.clone()));
    if !step_name.is_empty() {
        ring.name = step_name.clone();
    }

    match update.kind {
        StepUpdateKind::Started => {
            state.active_step = Some((step_num, ring.name.clone()));
            let _ = state
                .writer
                .record_step_status(step_num, &ring.name, StepLogStatus::InProgress);
            if !ring.started_emitted {
                ring.started_emitted = true;
                outbox.push(PendingJobEvent::step_started(step_num, &ring.name, occurred_at));
            }
        }
        StepUpdateKind::Completed => {
            let conclusion = update.conclusion.as_deref().unwrap_or("success");
            let _ = state
                .writer
                .record_step_status(step_num, &ring.name, StepLogStatus::Completed);
            if !ring.started_emitted {
                ring.started_emitted = true;
                outbox.push(PendingJobEvent::step_started(step_num, &ring.name, occurred_at));
            }
            if !ring.terminal_emitted {
                ring.terminal_emitted = true;
                outbox.push(PendingJobEvent::step_completed(
                    step_num,
                    &ring.name,
                    conclusion,
                    occurred_at,
                ));
            }
            ring.tail.clear();
            if state.active_step.as_ref().is_some_and(|(n, _)| *n == step_num) {
                state.active_step = None;
            }
        }
        StepUpdateKind::Failed => {
            let conclusion = update.conclusion.as_deref().unwrap_or("failure");
            let _ = state
                .writer
                .record_step_status(step_num, &ring.name, StepLogStatus::Failed);
            if !ring.started_emitted {
                ring.started_emitted = true;
                outbox.push(PendingJobEvent::step_started(step_num, &ring.name, occurred_at));
            }
            if !ring.terminal_emitted {
                ring.terminal_emitted = true;
                let error_tail = ring.trimmed_error_tail();
                outbox.push(PendingJobEvent::step_failed(
                    step_num,
                    &ring.name,
                    conclusion,
                    error_tail,
                    occurred_at,
                ));
            }
            ring.tail.clear();
            if state.active_step.as_ref().is_some_and(|(n, _)| *n == step_num) {
                state.active_step = None;
            }
        }
    }
}

fn current_utc_timestamp() -> Timestamp {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = i64::try_from(dur.as_secs()).unwrap_or(0);
    Timestamp::from_second(secs).unwrap_or(Timestamp::UNIX_EPOCH)
}

fn format_timestamp_iso(ts: Timestamp) -> String {
    ts.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sliding_error_tail_ring_buffer_keeps_last_60_trimmed_lines() {
        let mut ring = StepRingState::new("Run tests".to_owned());
        for i in 1..=85 {
            ring.push_line(&format!("error line {i}   "));
        }
        let tail = ring.trimmed_error_tail();
        assert_eq!(tail.len(), STEP_ERROR_TAIL_CAPACITY);
        assert_eq!(tail[0], "error line 26");
        assert_eq!(tail[59], "error line 85");
    }
}
