use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};

use laravel::time::Timestamp;
use serde::Serialize;
use tokio::sync::{Notify, broadcast};
use tokio_util::sync::CancellationToken;

use crate::models::{JobEventLevel, JobEventType};
use crate::services::proxy::ProxyCaService;

/// Capacity of the in-process SSE event fan-out broadcast channel.
const JOB_EVENT_CHANNEL_CAPACITY: usize = 1024;

/// Committed `job_events` record fanned out over the in-process SSE broadcast channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct JobEventNotification {
    pub workflow_job_id: i64,
    pub sequence: i64,
    pub event_type: JobEventType,
    pub level: JobEventLevel,
    pub message: String,
    pub payload: serde_json::Value,
    pub occurred_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dedup_key: Option<String>,
}

/// Shared in-process broadcast hub for SSE fan-out of committed `job_events`.
///
/// Publishers must only call [`publish`](Self::publish) *after* the database transaction commits
/// so subscribers never observe rolled-back events.
#[derive(Clone, Debug)]
pub struct JobEventBroadcaster {
    tx: broadcast::Sender<JobEventNotification>,
}

impl Default for JobEventBroadcaster {
    fn default() -> Self {
        Self::new()
    }
}

impl JobEventBroadcaster {
    #[must_use]
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(JOB_EVENT_CHANNEL_CAPACITY);
        Self { tx }
    }

    /// Subscribe to subsequent committed job events.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<JobEventNotification> {
        self.tx.subscribe()
    }

    /// Broadcast a committed event to all active SSE subscribers.
    pub fn publish(&self, event: JobEventNotification) {
        let _ = self.tx.send(event);
    }

    /// Broadcast a batch of committed events in order.
    pub fn publish_all(&self, events: impl IntoIterator<Item = JobEventNotification>) {
        for event in events {
            self.publish(event);
        }
    }

    #[must_use]
    pub fn receiver_count(&self) -> usize {
        self.tx.receiver_count()
    }
}

/// Shared in-process wake-up primitive notified whenever a runner slot transitions back to `idle`.
///
/// Embedded queue workers wait on this `Notify` to wake delayed/busy jobs early without tight
/// SQLite polling loops.
#[derive(Clone, Debug, Default)]
pub struct SlotReleaseNotifier {
    notify: Arc<Notify>,
    epoch: Arc<AtomicU64>,
}

impl SlotReleaseNotifier {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Wake all embedded queue workers waiting for a runner slot to become available.
    pub fn notify_slot_released(&self) {
        self.epoch.fetch_add(1, Ordering::Release);
        self.notify.notify_waiters();
    }

    /// Monotonically increasing count of slot-release notifications, used to prevent missed wakeups.
    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// Return the underlying `Arc<Notify>` for `tokio::select!` wait loops.
    #[must_use]
    pub fn notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.notify)
    }
}

/// Shared process-level supervision state coordinating admission draining, embedded daemon mode,
/// and cooperative cancellation of in-flight jobs across `serve`, HTTP surfaces, queue workers,
/// scheduler, and `OrphanReaper`.
#[derive(Clone)]
pub struct DaemonRuntime {
    embedded_daemon: Arc<AtomicBool>,
    draining: Arc<AtomicBool>,
    container_ingress_port: Arc<AtomicU16>,
    drain_token: CancellationToken,
    job_shutdown_token: CancellationToken,
    events: JobEventBroadcaster,
    slot_notifier: SlotReleaseNotifier,
    proxy_ca: ProxyCaService,
}

impl std::fmt::Debug for DaemonRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonRuntime")
            .field("embedded_daemon", &self.is_embedded_daemon())
            .field("draining", &self.is_draining())
            .field("container_ingress_port", &self.container_ingress_port())
            .finish()
    }
}

impl Default for DaemonRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl DaemonRuntime {
    #[must_use]
    pub fn new() -> Self {
        Self::with_channels(JobEventBroadcaster::new(), SlotReleaseNotifier::new())
    }

    #[must_use]
    pub fn with_channels(events: JobEventBroadcaster, slot_notifier: SlotReleaseNotifier) -> Self {
        Self {
            embedded_daemon: Arc::new(AtomicBool::new(false)),
            draining: Arc::new(AtomicBool::new(false)),
            container_ingress_port: Arc::new(AtomicU16::new(0)),
            drain_token: CancellationToken::new(),
            job_shutdown_token: CancellationToken::new(),
            events,
            slot_notifier,
            proxy_ca: ProxyCaService::new(),
        }
    }

    #[must_use]
    pub fn with_proxy_ca(mut self, proxy_ca: ProxyCaService) -> Self {
        self.proxy_ca = proxy_ca;
        self
    }

    #[must_use]
    pub fn proxy_ca(&self) -> &ProxyCaService {
        &self.proxy_ca
    }

    /// Record the actual bound Container Ingress port (including ephemeral or `--cache-port` overrides).
    pub fn set_container_ingress_port(&self, port: u16) {
        self.container_ingress_port.store(port, Ordering::Release);
    }

    /// Return the bound Container Ingress port if recorded by the daemon.
    #[must_use]
    pub fn container_ingress_port(&self) -> Option<u16> {
        let port = self.container_ingress_port.load(Ordering::Acquire);
        (port != 0).then_some(port)
    }

    #[must_use]
    pub fn events(&self) -> &JobEventBroadcaster {
        &self.events
    }

    #[must_use]
    pub fn slot_notifier(&self) -> &SlotReleaseNotifier {
        &self.slot_notifier
    }

    /// Mark this process as running inside the supervised all-in-one `serve` daemon.
    pub fn mark_embedded_daemon(&self) {
        self.embedded_daemon.store(true, Ordering::Release);
    }

    /// Returns `true` when running inside the supervised all-in-one `serve` daemon, and `false`
    /// in standalone `queue:work` / `schedule:run` processes.
    #[must_use]
    pub fn is_embedded_daemon(&self) -> bool {
        self.embedded_daemon.load(Ordering::Acquire)
    }

    /// Returns `true` once graceful drain (`SIGTERM` / shutdown) has begun.
    #[must_use]
    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::Acquire)
    }

    /// Flip admission to draining and signal listeners, queue pollers, scheduler, and reaper to stop.
    pub fn begin_drain(&self) {
        self.draining.store(true, Ordering::Release);
        self.drain_token.cancel();
    }

    /// Cooperatively cancel all in-flight jobs (e.g., when the graceful drain budget expires).
    pub fn cancel_in_flight_jobs(&self) {
        self.draining.store(true, Ordering::Release);
        self.drain_token.cancel();
        self.job_shutdown_token.cancel();
    }

    /// Token cancelled when graceful drain starts (stops accepting new work/requests).
    #[must_use]
    pub fn drain_token(&self) -> CancellationToken {
        self.drain_token.clone()
    }

    /// Token cancelled when in-flight jobs must cooperatively abort and run teardown finalizers.
    #[must_use]
    pub fn job_shutdown_token(&self) -> CancellationToken {
        self.job_shutdown_token.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_runtime_transitions_from_active_to_draining_to_cancelled() {
        let runtime = DaemonRuntime::new();
        assert!(!runtime.is_embedded_daemon());
        assert!(!runtime.is_draining());
        assert!(!runtime.drain_token().is_cancelled());
        assert!(!runtime.job_shutdown_token().is_cancelled());

        runtime.mark_embedded_daemon();
        assert!(runtime.is_embedded_daemon());

        runtime.begin_drain();
        assert!(runtime.is_draining());
        assert!(runtime.drain_token().is_cancelled());
        assert!(!runtime.job_shutdown_token().is_cancelled());

        runtime.cancel_in_flight_jobs();
        assert!(runtime.job_shutdown_token().is_cancelled());
    }

    #[tokio::test]
    async fn event_broadcaster_delivers_committed_events_to_subscribers() {
        let broadcaster = JobEventBroadcaster::new();
        let mut rx = broadcaster.subscribe();
        assert_eq!(broadcaster.receiver_count(), 1);

        let event = JobEventNotification {
            workflow_job_id: 42,
            sequence: 3,
            event_type: JobEventType::JobCompleted,
            level: JobEventLevel::Info,
            message: "Job completed".to_owned(),
            payload: serde_json::json!({ "duration_ms": 1200 }),
            occurred_at: Timestamp::from_second(1_700_000_000).expect("timestamp"),
            dedup_key: Some("job_completed".to_owned()),
        };

        broadcaster.publish(event.clone());
        let received = rx.recv().await.expect("event delivered");
        assert_eq!(received, event);
    }
}
