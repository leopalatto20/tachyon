use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use tachyon_shared::{JobLogLine, JobLogStepSummary, JobLogsResponse, LogPruneResponse, StepLogStatus};
use thiserror::Error;

/// Write a sparse sequence/byte-offset checkpoint every N lines for direct seeking on `--tail` and `Last-Event-ID`.
pub const SPARSE_CHECKPOINT_STRIDE: u64 = 32;

/// Query options for reading persisted NVMe job logs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LogReadQuery {
    pub step: Option<i64>,
    pub failed_only: bool,
    pub tail: Option<usize>,
    pub after_seq: Option<u64>,
}

/// Errors returned by NVMe log storage and sidecar index operations.
#[derive(Debug, Error)]
pub enum LogStorageError {
    #[error("log storage I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("log serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

/// Append-only records persisted in `<logs_dir>/<job_id>.idx`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum IndexRecord {
    Checkpoint {
        seq: u64,
        byte_offset: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        step_number: Option<i64>,
    },
    StepSpan {
        step_number: i64,
        step_name: String,
        start_offset: u64,
        end_offset: u64,
        first_seq: u64,
        last_seq: u64,
        line_count: u64,
    },
    StepStatus {
        step_number: i64,
        step_name: String,
        status: StepLogStatus,
    },
    Truncated {
        bytes_written: u64,
        max_bytes: u64,
    },
}

/// Byte span of a single step within `<job_id>.log`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ByteRange {
    start: u64,
    end: u64,
}

#[derive(Clone, Debug)]
struct LoadedStepIndex {
    step_number: i64,
    step_name: String,
    status: StepLogStatus,
    first_seq: u64,
    last_seq: u64,
    line_count: u64,
    spans: Vec<ByteRange>,
}

#[derive(Clone, Debug, Default)]
struct LoadedIndex {
    checkpoints: Vec<(u64, u64)>,
    steps: BTreeMap<i64, LoadedStepIndex>,
    truncated: bool,
    last_indexed_offset: u64,
    last_indexed_seq: u64,
}

#[derive(Clone, Debug)]
struct ActiveStepSpan {
    step_number: i64,
    step_name: String,
    start_offset: u64,
    end_offset: u64,
    first_seq: u64,
    last_seq: u64,
    line_count: u64,
}

/// Per-job append-only writer managing `<job_id>.log` and `<job_id>.idx` with a hard byte cap.
pub struct JobLogWriter {
    log_file: File,
    idx_file: File,
    bytes_written: u64,
    max_bytes: u64,
    truncated: bool,
    next_seq: u64,
    active_span: Option<ActiveStepSpan>,
}

impl JobLogWriter {
    /// Open or create `<logs_dir>/<job_id>.log` and `<logs_dir>/<job_id>.idx` for append-only writes.
    pub fn open(logs_dir: &Path, job_id: i64, max_bytes: u64) -> Result<Self, LogStorageError> {
        fs::create_dir_all(logs_dir)?;
        let log_path = log_file_path(logs_dir, job_id);
        let idx_path = idx_file_path(logs_dir, job_id);

        let existing_bytes = fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
        let loaded = load_index(&idx_path, existing_bytes)?;
        let next_seq = recover_last_seq(&log_path, &loaded)?.saturating_add(1);

        let log_file = OpenOptions::new().create(true).append(true).open(&log_path)?;
        let idx_file = OpenOptions::new().create(true).append(true).open(&idx_path)?;

        Ok(Self {
            log_file,
            idx_file,
            bytes_written: existing_bytes,
            max_bytes,
            truncated: loaded.truncated || existing_bytes >= max_bytes,
            next_seq,
            active_span: None,
        })
    }

    #[must_use]
    pub const fn last_seq(&self) -> u64 {
        self.next_seq.saturating_sub(1)
    }

    #[must_use]
    pub const fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    #[must_use]
    pub const fn is_truncated(&self) -> bool {
        self.truncated
    }

    /// Append a masked log line to `<job_id>.log` and update `<job_id>.idx`.
    ///
    /// Returns `Ok(Some(entry))` when persisted, or `Ok(None)` if the per-job byte cap was already reached.
    /// The first write that exceeds `max_bytes` emits a single explicit truncation marker line instead.
    pub fn append_line(
        &mut self,
        step_number: Option<i64>,
        step_name: Option<String>,
        source: tachyon_shared::LogSource,
        timestamp: String,
        line: String,
    ) -> Result<Option<JobLogLine>, LogStorageError> {
        if self.truncated {
            return Ok(None);
        }

        let seq = self.next_seq;
        let entry = JobLogLine {
            seq,
            step_number,
            step_name,
            source,
            timestamp,
            line,
        };
        let encoded = encode_ndjson(&entry)?;

        if self.bytes_written.saturating_add(encoded.len() as u64) > self.max_bytes {
            self.truncated = true;
            self.flush_active_span()?;
            let marker = JobLogLine {
                seq,
                step_number: entry.step_number,
                step_name: entry.step_name,
                source: tachyon_shared::LogSource::System,
                timestamp: entry.timestamp,
                line: format!(
                    "[tachyon] log truncated: exceeded per-job size cap of {} bytes",
                    self.max_bytes
                ),
            };
            let marker_bytes = encode_ndjson(&marker)?;
            let start_offset = self.bytes_written;
            self.log_file.write_all(&marker_bytes)?;
            self.log_file.flush()?;
            self.bytes_written = self.bytes_written.saturating_add(marker_bytes.len() as u64);
            self.next_seq = seq.saturating_add(1);
            self.write_index_record(&IndexRecord::Checkpoint {
                seq,
                byte_offset: start_offset,
                step_number: marker.step_number,
            })?;
            self.write_index_record(&IndexRecord::Truncated {
                bytes_written: self.bytes_written,
                max_bytes: self.max_bytes,
            })?;
            self.idx_file.flush()?;
            return Ok(Some(marker));
        }

        let start_offset = self.bytes_written;
        self.log_file.write_all(&encoded)?;
        self.bytes_written = self.bytes_written.saturating_add(encoded.len() as u64);
        let end_offset = self.bytes_written;
        self.next_seq = seq.saturating_add(1);

        let step_changed = match (&self.active_span, entry.step_number) {
            (Some(span), Some(num)) => span.step_number != num,
            (Some(_), None) | (None, Some(_)) => true,
            (None, None) => false,
        };

        if step_changed {
            self.flush_active_span()?;
        }

        if let Some(num) = entry.step_number {
            let name = entry.step_name.clone().unwrap_or_else(|| format!("Step {num}"));
            match &mut self.active_span {
                Some(span) if span.step_number == num => {
                    span.end_offset = end_offset;
                    span.last_seq = seq;
                    span.line_count = span.line_count.saturating_add(1);
                    if !name.is_empty() {
                        span.step_name = name;
                    }
                }
                _ => {
                    self.active_span = Some(ActiveStepSpan {
                        step_number: num,
                        step_name: name,
                        start_offset,
                        end_offset,
                        first_seq: seq,
                        last_seq: seq,
                        line_count: 1,
                    });
                }
            }
        }

        if seq == 1 || step_changed || seq.is_multiple_of(SPARSE_CHECKPOINT_STRIDE) {
            self.write_index_record(&IndexRecord::Checkpoint {
                seq,
                byte_offset: start_offset,
                step_number: entry.step_number,
            })?;
            if seq.is_multiple_of(SPARSE_CHECKPOINT_STRIDE) {
                self.flush_active_span()?;
            }
        }

        Ok(Some(entry))
    }

    /// Record a step lifecycle transition (`in_progress`, `completed`, `failed`) in the sidecar index.
    pub fn record_step_status(
        &mut self,
        step_number: i64,
        step_name: &str,
        status: StepLogStatus,
    ) -> Result<(), LogStorageError> {
        self.flush_active_span()?;
        self.write_index_record(&IndexRecord::StepStatus {
            step_number,
            step_name: step_name.to_owned(),
            status,
        })?;
        self.idx_file.flush()?;
        Ok(())
    }

    /// Flush buffered log and sidecar index data to the OS page cache.
    pub fn flush(&mut self) -> Result<(), LogStorageError> {
        self.flush_active_span()?;
        self.log_file.flush()?;
        self.idx_file.flush()?;
        Ok(())
    }

    fn flush_active_span(&mut self) -> Result<(), LogStorageError> {
        if let Some(span) = self.active_span.take() {
            self.write_index_record(&IndexRecord::StepSpan {
                step_number: span.step_number,
                step_name: span.step_name,
                start_offset: span.start_offset,
                end_offset: span.end_offset,
                first_seq: span.first_seq,
                last_seq: span.last_seq,
                line_count: span.line_count,
            })?;
        }
        Ok(())
    }

    fn write_index_record(&mut self, record: &IndexRecord) -> Result<(), LogStorageError> {
        let bytes = encode_ndjson(record)?;
        self.idx_file.write_all(&bytes)?;
        Ok(())
    }
}

/// Read persisted job logs from `<logs_dir>/<job_id>.log` using `<job_id>.idx` to seek directly
/// to matching step byte spans or sparse sequence checkpoints.
pub fn read_job_logs(logs_dir: &Path, job_id: i64, query: LogReadQuery) -> Result<JobLogsResponse, LogStorageError> {
    let log_path = log_file_path(logs_dir, job_id);
    let idx_path = idx_file_path(logs_dir, job_id);

    if !log_path.exists() {
        return Ok(JobLogsResponse {
            job_id,
            total_lines: 0,
            truncated: false,
            steps: Vec::new(),
            lines: Vec::new(),
        });
    }

    let file_len = fs::metadata(&log_path)?.len();
    let loaded = load_index(&idx_path, file_len)?;
    let mut file = File::open(&log_path)?;

    let mut steps_map = loaded.steps.clone();
    let mut tail_unindexed_lines: Vec<(u64, u64, JobLogLine)> = Vec::new();
    if loaded.last_indexed_offset < file_len {
        file.seek(SeekFrom::Start(loaded.last_indexed_offset))?;
        let mut reader = BufReader::new(&file);
        let mut cursor = loaded.last_indexed_offset;
        let mut buf = String::new();
        loop {
            buf.clear();
            let n = reader.read_line(&mut buf)?;
            if n == 0 {
                break;
            }
            let next_cursor = cursor.saturating_add(n as u64);
            if let Ok(entry) = serde_json::from_str::<JobLogLine>(buf.trim_end()) {
                if let Some(step_num) = entry.step_number {
                    let step_name = entry.step_name.clone().unwrap_or_else(|| format!("Step {step_num}"));
                    let item = steps_map.entry(step_num).or_insert_with(|| LoadedStepIndex {
                        step_number: step_num,
                        step_name: step_name.clone(),
                        status: StepLogStatus::InProgress,
                        first_seq: entry.seq,
                        last_seq: entry.seq,
                        line_count: 0,
                        spans: Vec::new(),
                    });
                    if item.first_seq == 0 || entry.seq < item.first_seq {
                        item.first_seq = entry.seq;
                    }
                    if entry.seq > item.last_seq {
                        item.last_seq = entry.seq;
                    }
                    item.line_count = item.line_count.saturating_add(1);
                    if !step_name.is_empty() {
                        item.step_name = step_name;
                    }
                    append_byte_range(
                        &mut item.spans,
                        ByteRange {
                            start: cursor,
                            end: next_cursor,
                        },
                    );
                }
                tail_unindexed_lines.push((cursor, next_cursor, entry));
            }
            cursor = next_cursor;
        }
    }

    let total_lines = tail_unindexed_lines
        .last()
        .map(|(_, _, entry)| entry.seq)
        .unwrap_or(loaded.last_indexed_seq);

    let step_summaries: Vec<JobLogStepSummary> = steps_map
        .values()
        .map(|step| JobLogStepSummary {
            step_number: step.step_number,
            step_name: step.step_name.clone(),
            status: step.status,
            line_count: step.line_count,
            first_seq: step.first_seq,
            last_seq: step.last_seq,
        })
        .collect();

    let lines = if query.step.is_some() || query.failed_only {
        let selected_steps: Vec<&LoadedStepIndex> = steps_map
            .values()
            .filter(|step| {
                if let Some(target_step) = query.step
                    && step.step_number != target_step
                {
                    return false;
                }
                !(query.failed_only && step.status != StepLogStatus::Failed)
            })
            .collect();

        let mut ranges: Vec<ByteRange> = selected_steps
            .iter()
            .flat_map(|step| step.spans.iter().copied())
            .collect();
        ranges.sort_by_key(|r| (r.start, r.end));
        let merged = merge_byte_ranges(ranges);
        let allowed_steps: HashSet<i64> = selected_steps.iter().map(|s| s.step_number).collect();

        let mut matched = Vec::new();
        for range in merged {
            read_range_entries(&mut file, range, &mut matched, |entry| {
                let step_ok = entry.step_number.is_some_and(|n| allowed_steps.contains(&n));
                let seq_ok = query.after_seq.is_none_or(|after| entry.seq > after);
                step_ok && seq_ok
            })?;
        }
        apply_tail(matched, query.tail)
    } else if let Some(after_seq) = query.after_seq {
        let start_offset = seek_offset_for_seq(&loaded.checkpoints, after_seq.saturating_add(1));
        let mut matched = Vec::new();
        read_range_entries(
            &mut file,
            ByteRange {
                start: start_offset,
                end: file_len,
            },
            &mut matched,
            |entry| entry.seq > after_seq,
        )?;
        apply_tail(matched, query.tail)
    } else if let Some(tail_count) = query.tail {
        if tail_count == 0 {
            Vec::new()
        } else {
            let target_seq = total_lines
                .saturating_sub(u64::try_from(tail_count).unwrap_or(u64::MAX))
                .saturating_add(1);
            let start_offset = seek_offset_for_seq(&loaded.checkpoints, target_seq);
            let mut matched = Vec::new();
            read_range_entries(
                &mut file,
                ByteRange {
                    start: start_offset,
                    end: file_len,
                },
                &mut matched,
                |_| true,
            )?;
            apply_tail(matched, Some(tail_count))
        }
    } else {
        let mut matched = Vec::new();
        read_range_entries(
            &mut file,
            ByteRange {
                start: 0,
                end: file_len,
            },
            &mut matched,
            |_| true,
        )?;
        matched
    };

    Ok(JobLogsResponse {
        job_id,
        total_lines,
        truncated: loaded.truncated,
        steps: step_summaries,
        lines,
    })
}

/// Read all persisted lines for `job_id` strictly after `after_seq`, seeking directly via the sparse index.
pub fn read_job_logs_after_seq(
    logs_dir: &Path,
    job_id: i64,
    after_seq: u64,
) -> Result<Vec<JobLogLine>, LogStorageError> {
    let log_path = log_file_path(logs_dir, job_id);
    let idx_path = idx_file_path(logs_dir, job_id);

    if !log_path.exists() {
        return Ok(Vec::new());
    }

    let file_len = fs::metadata(&log_path)?.len();
    let loaded = load_index(&idx_path, file_len)?;
    let mut file = File::open(&log_path)?;
    let start_offset = seek_offset_for_seq(&loaded.checkpoints, after_seq.saturating_add(1));
    let mut matched = Vec::new();
    read_range_entries(
        &mut file,
        ByteRange {
            start: start_offset,
            end: file_len,
        },
        &mut matched,
        |entry| entry.seq > after_seq,
    )?;
    Ok(matched)
}

/// Delete expired `<job_id>.log` and `<job_id>.idx` files older than `retention`, skipping active jobs.
pub fn prune_expired_logs(
    logs_dir: &Path,
    retention: Duration,
    active_jobs: &HashSet<i64>,
) -> Result<LogPruneResponse, LogStorageError> {
    if !logs_dir.exists() {
        return Ok(LogPruneResponse::default());
    }

    let now = SystemTime::now();
    let cutoff = now.checked_sub(retention).unwrap_or(SystemTime::UNIX_EPOCH);
    let mut report = LogPruneResponse::default();

    for entry in fs::read_dir(logs_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(job_id) = parse_job_id_from_log_artifact(&path) else {
            continue;
        };
        if active_jobs.contains(&job_id) {
            report.retained_files = report.retained_files.saturating_add(1);
            continue;
        }

        let meta = entry.metadata()?;
        let modified = meta.modified().unwrap_or(now);
        if modified <= cutoff {
            let size = meta.len();
            if fs::remove_file(&path).is_ok() {
                report.removed_files = report.removed_files.saturating_add(1);
                report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(size);
            }
        } else {
            report.retained_files = report.retained_files.saturating_add(1);
        }
    }

    Ok(report)
}

#[must_use]
pub fn log_file_path(logs_dir: &Path, job_id: i64) -> PathBuf {
    logs_dir.join(format!("{job_id}.log"))
}

#[must_use]
pub fn idx_file_path(logs_dir: &Path, job_id: i64) -> PathBuf {
    logs_dir.join(format!("{job_id}.idx"))
}

fn parse_job_id_from_log_artifact(path: &Path) -> Option<i64> {
    let ext = path.extension()?.to_str()?;
    if ext != "log" && ext != "idx" {
        return None;
    }
    path.file_stem()?.to_str()?.parse::<i64>().ok()
}

fn encode_ndjson<T: Serialize>(value: &T) -> Result<Vec<u8>, LogStorageError> {
    let mut buf = serde_json::to_vec(value)?;
    buf.push(b'\n');
    Ok(buf)
}

fn load_index(idx_path: &Path, log_file_len: u64) -> Result<LoadedIndex, LogStorageError> {
    if !idx_path.exists() {
        return Ok(LoadedIndex::default());
    }

    let file = File::open(idx_path)?;
    let reader = BufReader::new(file);
    let mut loaded = LoadedIndex::default();

    for line_res in reader.lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<IndexRecord>(trimmed) else {
            // Crash-safe: ignore a partially written trailing index record.
            continue;
        };
        match record {
            IndexRecord::Checkpoint { seq, byte_offset, .. } => {
                if byte_offset <= log_file_len {
                    loaded.checkpoints.push((seq, byte_offset));
                    loaded.last_indexed_seq = loaded.last_indexed_seq.max(seq);
                }
            }
            IndexRecord::StepSpan {
                step_number,
                step_name,
                start_offset,
                end_offset,
                first_seq,
                last_seq,
                line_count,
            } => {
                let clamped_end = end_offset.min(log_file_len);
                if start_offset <= clamped_end {
                    loaded.last_indexed_offset = loaded.last_indexed_offset.max(clamped_end);
                    loaded.last_indexed_seq = loaded.last_indexed_seq.max(last_seq);
                    let entry = loaded.steps.entry(step_number).or_insert_with(|| LoadedStepIndex {
                        step_number,
                        step_name: step_name.clone(),
                        status: StepLogStatus::InProgress,
                        first_seq,
                        last_seq,
                        line_count: 0,
                        spans: Vec::new(),
                    });
                    if entry.first_seq == 0 || (first_seq > 0 && first_seq < entry.first_seq) {
                        entry.first_seq = first_seq;
                    }
                    entry.last_seq = entry.last_seq.max(last_seq);
                    entry.line_count = entry.line_count.saturating_add(line_count);
                    if !step_name.is_empty() {
                        entry.step_name = step_name;
                    }
                    append_byte_range(
                        &mut entry.spans,
                        ByteRange {
                            start: start_offset,
                            end: clamped_end,
                        },
                    );
                }
            }
            IndexRecord::StepStatus {
                step_number,
                step_name,
                status,
            } => {
                let entry = loaded.steps.entry(step_number).or_insert_with(|| LoadedStepIndex {
                    step_number,
                    step_name: step_name.clone(),
                    status,
                    first_seq: 0,
                    last_seq: 0,
                    line_count: 0,
                    spans: Vec::new(),
                });
                entry.status = status;
                if !step_name.is_empty() {
                    entry.step_name = step_name;
                }
            }
            IndexRecord::Truncated { .. } => {
                loaded.truncated = true;
            }
        }
    }

    loaded.checkpoints.sort_by_key(|(seq, _)| *seq);
    Ok(loaded)
}

fn recover_last_seq(log_path: &Path, loaded: &LoadedIndex) -> Result<u64, LogStorageError> {
    if !log_path.exists() {
        return Ok(0);
    }
    let file_len = fs::metadata(log_path)?.len();
    if file_len == 0 {
        return Ok(0);
    }
    let start_offset = loaded
        .checkpoints
        .last()
        .map(|(_, offset)| *offset)
        .unwrap_or(0)
        .max(loaded.last_indexed_offset)
        .min(file_len);

    let mut file = File::open(log_path)?;
    file.seek(SeekFrom::Start(start_offset))?;
    let mut last_seq = loaded.last_indexed_seq;
    for line_res in BufReader::new(file).lines() {
        let line = line_res?;
        if let Ok(entry) = serde_json::from_str::<JobLogLine>(line.trim_end()) {
            last_seq = last_seq.max(entry.seq);
        }
    }
    Ok(last_seq)
}

fn seek_offset_for_seq(checkpoints: &[(u64, u64)], target_seq: u64) -> u64 {
    if checkpoints.is_empty() {
        return 0;
    }
    match checkpoints.binary_search_by_key(&target_seq, |(seq, _)| *seq) {
        Ok(idx) => checkpoints[idx].1,
        Err(0) => 0,
        Err(idx) => checkpoints[idx - 1].1,
    }
}

fn read_range_entries<F>(
    file: &mut File,
    range: ByteRange,
    out: &mut Vec<JobLogLine>,
    mut predicate: F,
) -> Result<(), LogStorageError>
where
    F: FnMut(&JobLogLine) -> bool,
{
    if range.start >= range.end {
        return Ok(());
    }
    file.seek(SeekFrom::Start(range.start))?;
    let mut reader = BufReader::new(file);
    let mut cursor = range.start;
    let mut buf = String::new();
    while cursor < range.end {
        buf.clear();
        let n = reader.read_line(&mut buf)?;
        if n == 0 {
            break;
        }
        cursor = cursor.saturating_add(n as u64);
        if let Ok(entry) = serde_json::from_str::<JobLogLine>(buf.trim_end())
            && predicate(&entry)
        {
            out.push(entry);
        }
    }
    Ok(())
}

fn append_byte_range(spans: &mut Vec<ByteRange>, next: ByteRange) {
    if let Some(last) = spans.last_mut()
        && last.end >= next.start
    {
        last.end = last.end.max(next.end);
        return;
    }
    spans.push(next);
}

fn merge_byte_ranges(ranges: Vec<ByteRange>) -> Vec<ByteRange> {
    let mut merged: Vec<ByteRange> = Vec::with_capacity(ranges.len());
    for range in ranges {
        append_byte_range(&mut merged, range);
    }
    merged
}

fn apply_tail(mut lines: Vec<JobLogLine>, tail: Option<usize>) -> Vec<JobLogLine> {
    if let Some(limit) = tail
        && lines.len() > limit
    {
        let drop_count = lines.len() - limit;
        lines.drain(..drop_count);
    }
    lines
}

#[cfg(test)]
mod tests {
    use tachyon_shared::LogSource;
    use uuid::Uuid;

    use super::*;

    #[test]
    fn sparse_index_seeks_step_failed_only_and_tail_and_enforces_size_cap() {
        let dir = std::env::temp_dir().join(format!("tachyon-log-storage-{}", Uuid::new_v4()));
        let mut writer = JobLogWriter::open(&dir, 99, 64 * 1024).expect("open writer");

        writer
            .record_step_status(1, "Checkout", StepLogStatus::InProgress)
            .expect("step 1 start");
        for i in 1..=50 {
            writer
                .append_line(
                    Some(1),
                    Some("Checkout".to_owned()),
                    LogSource::Wiretap,
                    "2026-12-17T08:00:00Z".to_owned(),
                    format!("checkout line {i}"),
                )
                .expect("append step 1");
        }
        writer
            .record_step_status(1, "Checkout", StepLogStatus::Completed)
            .expect("step 1 complete");

        writer
            .record_step_status(2, "Test", StepLogStatus::InProgress)
            .expect("step 2 start");
        for i in 1..=10 {
            writer
                .append_line(
                    Some(2),
                    Some("Test".to_owned()),
                    LogSource::Wiretap,
                    "2026-12-17T08:00:01Z".to_owned(),
                    format!("test error line {i}"),
                )
                .expect("append step 2");
        }
        writer
            .record_step_status(2, "Test", StepLogStatus::Failed)
            .expect("step 2 failed");
        writer.flush().expect("flush");

        // 1. --step 2 seeks directly to step 2 lines
        let step2 = read_job_logs(
            &dir,
            99,
            LogReadQuery {
                step: Some(2),
                ..Default::default()
            },
        )
        .expect("read step 2");
        assert_eq!(step2.lines.len(), 10);
        assert_eq!(step2.lines[0].line, "test error line 1");
        assert_eq!(step2.lines[9].line, "test error line 10");

        // 2. --failed-only returns only failed step 2
        let failed = read_job_logs(
            &dir,
            99,
            LogReadQuery {
                failed_only: true,
                ..Default::default()
            },
        )
        .expect("read failed");
        assert_eq!(failed.lines.len(), 10);
        assert!(failed.lines.iter().all(|l| l.step_number == Some(2)));

        // 3. --tail 5 returns last 5 lines across job
        let tail = read_job_logs(
            &dir,
            99,
            LogReadQuery {
                tail: Some(5),
                ..Default::default()
            },
        )
        .expect("read tail");
        assert_eq!(tail.lines.len(), 5);
        assert_eq!(tail.lines[0].seq, 56);
        assert_eq!(tail.lines[4].seq, 60);

        // 4. after_seq 55 resumes cleanly
        let resumed = read_job_logs_after_seq(&dir, 99, 55).expect("resume");
        assert_eq!(resumed.len(), 5);
        assert_eq!(resumed[0].seq, 56);

        // 5. Per-job size cap emits truncation marker and stops further writes
        let mut capped = JobLogWriter::open(&dir, 100, 512).expect("open capped");
        let mut saw_truncation = false;
        for i in 1..=20 {
            if let Some(entry) = capped
                .append_line(
                    Some(1),
                    Some("Build".to_owned()),
                    LogSource::Wiretap,
                    "2026-12-17T08:00:00Z".to_owned(),
                    format!("verbose build output line {i} padding padding padding"),
                )
                .expect("append")
                && entry.line.contains("log truncated")
            {
                saw_truncation = true;
            }
        }
        assert!(saw_truncation);
        assert!(capped.is_truncated());

        // 6. Retention pruning removes expired files while skipping active jobs
        let active: HashSet<i64> = [99].into_iter().collect();
        let report = prune_expired_logs(&dir, Duration::ZERO, &active).expect("prune");
        assert_eq!(report.removed_files, 2, "job 100 .log + .idx removed");
        assert_eq!(report.retained_files, 2, "active job 99 .log + .idx retained");

        let _ = fs::remove_dir_all(&dir);
    }
}
