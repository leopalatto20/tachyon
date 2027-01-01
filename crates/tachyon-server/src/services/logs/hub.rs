use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use tachyon_shared::{JobLogLine, JobLogStreamComplete};
use tokio::sync::broadcast;

/// Default capacity of each per-job SSE broadcast channel before slow subscribers lag and re-sync from NVMe.
pub const DEFAULT_JOB_LOG_HUB_CAPACITY: usize = 512;

/// Item fanned out over a per-job live SSE channel.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JobLogHubItem {
    Line(JobLogLine),
    Complete(JobLogStreamComplete),
}

struct JobHubEntry {
    tx: broadcast::Sender<JobLogHubItem>,
}

/// RAII subscription to a job's live SSE broadcast channel.
///
/// Dropping the last active subscription for `job_id` automatically evicts the hub entry so
/// subscribing to completed or non-existent jobs never leaks broadcast channels.
pub struct JobLogSubscription {
    job_id: i64,
    jobs: Arc<RwLock<HashMap<i64, JobHubEntry>>>,
    rx: Option<broadcast::Receiver<JobLogHubItem>>,
}

impl JobLogSubscription {
    /// Receive the next live log line or terminal completion item.
    pub async fn recv(&mut self) -> Result<JobLogHubItem, broadcast::error::RecvError> {
        match self.rx.as_mut() {
            Some(rx) => rx.recv().await,
            None => Err(broadcast::error::RecvError::Closed),
        }
    }
}

impl Drop for JobLogSubscription {
    fn drop(&mut self) {
        // Drop the receiver first so `receiver_count()` reflects our departure.
        self.rx.take();
        let mut guard = self.jobs.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard
            .get(&self.job_id)
            .is_some_and(|entry| entry.tx.receiver_count() == 0)
        {
            guard.remove(&self.job_id);
        }
    }
}

/// Per-job in-memory SSE fan-out hub supporting subscribe-before-replay and eviction once a job settles.
#[derive(Clone)]
pub struct JobLogHub {
    capacity: usize,
    jobs: Arc<RwLock<HashMap<i64, JobHubEntry>>>,
}

impl Default for JobLogHub {
    fn default() -> Self {
        Self::new(DEFAULT_JOB_LOG_HUB_CAPACITY)
    }
}

impl JobLogHub {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(8),
            jobs: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Subscribe to live log lines and terminal completion for `job_id`.
    ///
    /// Callers MUST invoke `subscribe` *before* replaying persisted NVMe lines so zero events are
    /// lost in the race between disk read and live tailing.
    #[must_use]
    pub fn subscribe(&self, job_id: i64) -> JobLogSubscription {
        let mut guard = self.jobs.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.entry(job_id).or_insert_with(|| {
            let (tx, _) = broadcast::channel(self.capacity);
            JobHubEntry { tx }
        });
        JobLogSubscription {
            job_id,
            jobs: Arc::clone(&self.jobs),
            rx: Some(entry.tx.subscribe()),
        }
    }

    /// Fan out a newly persisted masked log line to active subscribers of `job_id`.
    pub fn publish_line(&self, job_id: i64, line: JobLogLine) {
        let guard = self.jobs.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.get(&job_id) {
            let _ = entry.tx.send(JobLogHubItem::Line(line));
        }
    }

    /// Emit the terminal `complete` event to all active subscribers of `job_id` and evict the hub entry.
    pub fn complete_and_evict(&self, job_id: i64, complete: JobLogStreamComplete) {
        let removed = {
            let mut guard = self.jobs.write().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.remove(&job_id)
        };
        if let Some(entry) = removed {
            let _ = entry.tx.send(JobLogHubItem::Complete(complete));
        }
    }

    /// Number of active job hubs currently held in memory (used for diagnostics and eviction tests).
    #[must_use]
    pub fn active_job_count(&self) -> usize {
        self.jobs
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Check whether a hub entry is currently resident for `job_id`.
    #[must_use]
    pub fn has_job(&self, job_id: i64) -> bool {
        self.jobs
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&job_id)
    }
}

#[cfg(test)]
mod tests {
    use tachyon_shared::LogSource;

    use super::*;

    #[tokio::test]
    async fn hub_delivers_lines_emits_terminal_complete_and_evicts_job() {
        let hub = JobLogHub::new(16);
        let mut rx = hub.subscribe(77);
        assert!(hub.has_job(77));

        let line = JobLogLine {
            seq: 1,
            step_number: Some(1),
            step_name: Some("Build".to_owned()),
            source: LogSource::Wiretap,
            timestamp: "2026-12-17T08:00:00Z".to_owned(),
            line: "compiling".to_owned(),
        };
        hub.publish_line(77, line.clone());

        let complete = JobLogStreamComplete {
            job_id: 77,
            status: "completed".to_owned(),
            conclusion: Some("success".to_owned()),
            last_seq: 1,
        };
        hub.complete_and_evict(77, complete.clone());
        assert!(!hub.has_job(77));

        assert_eq!(rx.recv().await.expect("line"), JobLogHubItem::Line(line));
        assert_eq!(rx.recv().await.expect("complete"), JobLogHubItem::Complete(complete));
        assert!(matches!(rx.recv().await, Err(broadcast::error::RecvError::Closed)));
    }

    #[test]
    fn dropping_last_subscription_evicts_unused_hub_entry() {
        let hub = JobLogHub::new(16);
        let sub_a = hub.subscribe(404);
        let sub_b = hub.subscribe(404);
        assert!(hub.has_job(404));

        drop(sub_a);
        assert!(hub.has_job(404));

        drop(sub_b);
        assert!(!hub.has_job(404));
        assert_eq!(hub.active_job_count(), 0);
    }
}
