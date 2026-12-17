use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use uuid::Uuid;

use crate::support::{NonEmptyString, RunnerSlotId, WorkflowJobId, trim_non_empty};

/// Docker label marking containers created and owned by Tachyon.
pub const LABEL_MANAGED_BY: &str = "managed-by";
/// Expected value for [`LABEL_MANAGED_BY`].
pub const MANAGED_BY_VALUE: &str = "tachyon";
/// Docker label recording the local `runner_slots.id` leased for the container.
pub const LABEL_SLOT_ID: &str = "slot-id";
/// Docker label recording the local `workflow_jobs.id` executed by the container.
pub const LABEL_JOB_ID: &str = "job-id";
/// Docker label recording the per-boot/per-lease fencing token.
pub const LABEL_FENCING_TOKEN: &str = "fencing-token";
/// Docker label scoping the container to the owning local node key (`RunnerConfig::local_node_key`).
pub const LABEL_NODE_KEY: &str = "tachyon.node-key";

/// Per-boot, per-lease fencing token (`<boot_id>:<lease_seq>`) attached to managed containers.
///
/// Prevents stale reapers or delayed container exits from killing or releasing a slot that has
/// already been re-leased to a newer job or server boot.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct FencingToken(String);

impl FencingToken {
    /// Construct a fencing token from a boot identifier and monotonically increasing lease sequence.
    #[must_use]
    pub fn new(boot_id: &str, lease_seq: u64) -> Self {
        Self(format!("{boot_id}:{lease_seq}"))
    }

    /// Parse a fencing token string read back from Docker container labels.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let (boot_id, seq_str) = trimmed.split_once(':')?;
        if boot_id.is_empty() || seq_str.parse::<u64>().is_err() {
            return None;
        }
        Some(Self(trimmed.to_owned()))
    }

    /// Return the boot identifier prefix before `:`.
    #[must_use]
    pub fn boot_id(&self) -> &str {
        self.0.split_once(':').map_or(self.0.as_str(), |(boot, _)| boot)
    }

    /// Return the lease sequence number after `:`.
    #[must_use]
    pub fn lease_seq(&self) -> Option<u64> {
        self.0.split_once(':').and_then(|(_, seq)| seq.parse::<u64>().ok())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for FencingToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Active lease tracked in-process for a single `runner_slots.id`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActiveLease {
    pub slot_id: RunnerSlotId,
    pub job_id: WorkflowJobId,
    pub fencing_token: FencingToken,
}

#[derive(Debug)]
struct BootFencerInner {
    boot_id: String,
    next_lease_seq: AtomicU64,
    active_leases: Mutex<HashMap<RunnerSlotId, ActiveLease>>,
}

/// Per-process fencing coordinator shared across container execution and the Orphan Reaper.
#[derive(Clone, Debug)]
pub struct BootFencer {
    inner: Arc<BootFencerInner>,
}

impl Default for BootFencer {
    fn default() -> Self {
        Self::new()
    }
}

impl BootFencer {
    /// Generate a fresh per-boot fencing coordinator with a random boot identifier.
    #[must_use]
    pub fn new() -> Self {
        Self::with_boot_id(Uuid::new_v4().simple().to_string())
    }

    /// Construct a fencing coordinator with an explicit boot identifier (useful for deterministic tests).
    #[must_use]
    pub fn with_boot_id(boot_id: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(BootFencerInner {
                boot_id: boot_id.into(),
                next_lease_seq: AtomicU64::new(1),
                active_leases: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Return this server boot's unique identifier.
    #[must_use]
    pub fn boot_id(&self) -> &str {
        &self.inner.boot_id
    }

    /// Issue a new monotonically increasing fencing token for a slot lease in this boot.
    #[must_use]
    pub fn issue_lease_token(&self) -> FencingToken {
        let seq = self.inner.next_lease_seq.fetch_add(1, Ordering::Relaxed);
        FencingToken::new(&self.inner.boot_id, seq)
    }

    /// Returns `true` when `token` was issued by this server boot.
    #[must_use]
    pub fn belongs_to_current_boot(&self, token: &FencingToken) -> bool {
        token.boot_id() == self.inner.boot_id
    }

    /// Record an active in-process lease for `slot_id`.
    pub fn register_lease(&self, slot_id: RunnerSlotId, job_id: WorkflowJobId, fencing_token: FencingToken) {
        self.inner
            .active_leases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                slot_id,
                ActiveLease {
                    slot_id,
                    job_id,
                    fencing_token,
                },
            );
    }

    /// Release `slot_id` only if its active in-process fencing token matches `expected`.
    ///
    /// Returns `true` if the lease matched and was removed; returns `false` if the slot was
    /// already released or re-leased under a newer fencing token.
    pub fn release_lease_if_matches(&self, slot_id: RunnerSlotId, expected: &FencingToken) -> bool {
        let mut guard = self.inner.active_leases.lock().unwrap_or_else(PoisonError::into_inner);
        match guard.get(&slot_id) {
            Some(active) if &active.fencing_token == expected => {
                guard.remove(&slot_id);
                true
            }
            _ => false,
        }
    }

    /// Return the currently registered in-process lease for `slot_id`, if any.
    #[must_use]
    pub fn active_lease(&self, slot_id: RunnerSlotId) -> Option<ActiveLease> {
        self.inner
            .active_leases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&slot_id)
            .cloned()
    }

    /// Returns `true` when `slot_id` has an in-process lease with the exact `token`.
    #[must_use]
    pub fn matches_active_lease(&self, slot_id: RunnerSlotId, token: &FencingToken) -> bool {
        self.inner
            .active_leases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&slot_id)
            .is_some_and(|lease| &lease.fencing_token == token)
    }

    /// Returns `true` when `slot_id` has a conflicting active lease under a DIFFERENT fencing token.
    #[must_use]
    pub fn has_conflicting_lease(&self, slot_id: RunnerSlotId, token: &FencingToken) -> bool {
        self.inner
            .active_leases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&slot_id)
            .is_some_and(|lease| &lease.fencing_token != token)
    }
}

/// Complete set of Tachyon labels attached to every managed container on creation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContainerLabels {
    pub slot_id: RunnerSlotId,
    pub job_id: WorkflowJobId,
    pub fencing_token: FencingToken,
    pub node_key: Option<NonEmptyString>,
}

impl ContainerLabels {
    #[must_use]
    pub fn new(slot_id: RunnerSlotId, job_id: WorkflowJobId, fencing_token: FencingToken) -> Self {
        Self {
            slot_id,
            job_id,
            fencing_token,
            node_key: None,
        }
    }

    #[must_use]
    pub fn with_node_key(mut self, node_key: NonEmptyString) -> Self {
        self.node_key = Some(node_key);
        self
    }

    /// Convert into the raw Docker label map applied to `ContainerCreateBody.labels`.
    #[must_use]
    pub fn to_docker_labels(&self) -> HashMap<String, String> {
        let mut labels = HashMap::with_capacity(5);
        labels.insert(LABEL_MANAGED_BY.to_owned(), MANAGED_BY_VALUE.to_owned());
        labels.insert(LABEL_SLOT_ID.to_owned(), self.slot_id.to_string());
        labels.insert(LABEL_JOB_ID.to_owned(), self.job_id.to_string());
        labels.insert(LABEL_FENCING_TOKEN.to_owned(), self.fencing_token.to_string());
        if let Some(node_key) = &self.node_key {
            labels.insert(LABEL_NODE_KEY.to_owned(), node_key.as_str().to_owned());
        }
        labels
    }
}

/// Lossless view of Tachyon labels parsed from an existing Docker container during reconciliation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ParsedContainerLabels {
    pub managed_by_tachyon: bool,
    pub slot_id: Option<RunnerSlotId>,
    pub job_id: Option<WorkflowJobId>,
    pub fencing_token: Option<FencingToken>,
    pub node_key: Option<String>,
}

impl ParsedContainerLabels {
    #[must_use]
    pub fn from_docker_labels(labels: &HashMap<String, String>) -> Self {
        let managed_by_tachyon = labels
            .get(LABEL_MANAGED_BY)
            .is_some_and(|value| value == MANAGED_BY_VALUE);
        let slot_id = labels
            .get(LABEL_SLOT_ID)
            .and_then(|value| value.trim().parse::<i64>().ok())
            .map(RunnerSlotId::new);
        let job_id = labels
            .get(LABEL_JOB_ID)
            .and_then(|value| value.trim().parse::<i64>().ok())
            .map(WorkflowJobId::new);
        let fencing_token = labels
            .get(LABEL_FENCING_TOKEN)
            .and_then(|value| FencingToken::parse(value));
        let node_key = trim_non_empty(labels.get(LABEL_NODE_KEY).map(String::as_str)).map(ToOwned::to_owned);

        Self {
            managed_by_tachyon,
            slot_id,
            job_id,
            fencing_token,
            node_key,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fencing_token_round_trips_and_rejects_malformed() {
        let fencer = BootFencer::with_boot_id("boot-abc");
        let first = fencer.issue_lease_token();
        let second = fencer.issue_lease_token();

        assert_eq!(first.as_str(), "boot-abc:1");
        assert_eq!(second.as_str(), "boot-abc:2");
        assert_eq!(first.boot_id(), "boot-abc");
        assert_eq!(first.lease_seq(), Some(1));
        assert!(fencer.belongs_to_current_boot(&first));
        assert_eq!(FencingToken::parse(first.as_str()), Some(first));

        assert_eq!(FencingToken::parse(""), None);
        assert_eq!(FencingToken::parse("missing-seq"), None);
        assert_eq!(FencingToken::parse(":1"), None);
        assert_eq!(FencingToken::parse("boot:not-a-num"), None);
    }

    #[test]
    fn fencer_prevents_stale_lease_from_releasing_newer_slot_owner() {
        let fencer = BootFencer::with_boot_id("boot-1");
        let slot = RunnerSlotId::new(1);
        let token_old = fencer.issue_lease_token();
        let token_new = fencer.issue_lease_token();

        fencer.register_lease(slot, WorkflowJobId::new(10), token_old.clone());
        fencer.register_lease(slot, WorkflowJobId::new(11), token_new.clone());

        assert!(fencer.has_conflicting_lease(slot, &token_old));
        assert!(!fencer.release_lease_if_matches(slot, &token_old));
        assert!(fencer.matches_active_lease(slot, &token_new));
        assert!(fencer.release_lease_if_matches(slot, &token_new));
        assert_eq!(fencer.active_lease(slot), None);
    }

    #[test]
    fn container_labels_serialize_and_parse() {
        let token = FencingToken::new("boot-xyz", 7);
        let labels = ContainerLabels::new(RunnerSlotId::new(3), WorkflowJobId::new(99), token.clone())
            .with_node_key(NonEmptyString::parse("local").expect("node key"));

        let raw = labels.to_docker_labels();
        assert_eq!(raw.get(LABEL_MANAGED_BY).map(String::as_str), Some(MANAGED_BY_VALUE));
        assert_eq!(raw.get(LABEL_SLOT_ID).map(String::as_str), Some("3"));
        assert_eq!(raw.get(LABEL_JOB_ID).map(String::as_str), Some("99"));
        assert_eq!(raw.get(LABEL_FENCING_TOKEN).map(String::as_str), Some("boot-xyz:7"));
        assert_eq!(raw.get(LABEL_NODE_KEY).map(String::as_str), Some("local"));

        let parsed = ParsedContainerLabels::from_docker_labels(&raw);
        assert!(parsed.managed_by_tachyon);
        assert_eq!(parsed.slot_id, Some(RunnerSlotId::new(3)));
        assert_eq!(parsed.job_id, Some(WorkflowJobId::new(99)));
        assert_eq!(parsed.fencing_token, Some(token));
        assert_eq!(parsed.node_key.as_deref(), Some("local"));
    }
}
