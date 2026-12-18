use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use laravel::db;
use laravel::time::Timestamp;

use crate::config::cache::DEFAULT_CACHE_HIT_FLUSH_INTERVAL_MS;
use crate::support::write_transaction;

#[derive(Debug, Clone, Copy)]
struct PendingHit {
    delta: i64,
    last_accessed_at: Timestamp,
}

/// Coalesces concurrent cache-hit updates (`hit_count` and `last_accessed_at`) in memory and
/// flushes them in a single batched `write_transaction`, preventing SQLite single-writer lock
/// contention under parallel container restores.
#[derive(Clone, Debug)]
pub struct CacheHitCoalescer {
    pending: Arc<Mutex<HashMap<i64, PendingHit>>>,
    last_flush: Arc<Mutex<Instant>>,
    flush_interval: Duration,
}

impl Default for CacheHitCoalescer {
    fn default() -> Self {
        Self::new(Duration::from_millis(DEFAULT_CACHE_HIT_FLUSH_INTERVAL_MS))
    }
}

impl CacheHitCoalescer {
    #[must_use]
    pub fn new(flush_interval: Duration) -> Self {
        Self {
            pending: Arc::new(Mutex::new(HashMap::new())),
            last_flush: Arc::new(Mutex::new(Instant::now())),
            flush_interval,
        }
    }

    /// Record a cache hit for `entry_id`. Returns `true` if a batched DB flush is due now.
    pub fn record_hit(&self, entry_id: i64, accessed_at: Timestamp) -> bool {
        if let Ok(mut map) = self.pending.lock() {
            let entry = map.entry(entry_id).or_insert(PendingHit {
                delta: 0,
                last_accessed_at: accessed_at,
            });
            entry.delta = entry.delta.saturating_add(1);
            entry.last_accessed_at = accessed_at;
        }

        if let Ok(last) = self.last_flush.lock() {
            last.elapsed() >= self.flush_interval
        } else {
            false
        }
    }

    /// Return the total pending (unflushed) hit delta across all entries (used by stats).
    #[must_use]
    pub fn pending_hit_total(&self) -> u64 {
        self.pending
            .lock()
            .map(|map| {
                map.values().fold(0_u64, |acc, hit| {
                    acc.saturating_add(u64::try_from(hit.delta).unwrap_or(0))
                })
            })
            .unwrap_or(0)
    }

    /// Drain all coalesced hit updates and apply them in a single `write_transaction`.
    pub async fn flush(&self) -> laravel::Result<usize> {
        let batch: Vec<(i64, PendingHit)> = {
            let Ok(mut map) = self.pending.lock() else {
                return Ok(0);
            };
            if map.is_empty() {
                return Ok(0);
            }
            map.drain().collect()
        };

        if let Ok(mut last) = self.last_flush.lock() {
            *last = Instant::now();
        }

        let count = batch.len();
        let retry_batch = batch.clone();
        let result = write_transaction(async move |_| {
            for (entry_id, hit) in &batch {
                let delta = hit.delta;
                let accessed = hit.last_accessed_at;
                let id = *entry_id;
                db::query!(
                    "UPDATE cache_entries SET hit_count = hit_count + {delta}, last_accessed_at = {accessed} WHERE id = {id}"
                )
                .update()
                .await?;
            }
            Ok(())
        })
        .await;

        if result.is_err()
            && let Ok(mut map) = self.pending.lock()
        {
            for (entry_id, hit) in retry_batch {
                map.entry(entry_id)
                    .and_modify(|existing| {
                        existing.delta = existing.delta.saturating_add(hit.delta);
                        if hit.last_accessed_at > existing.last_accessed_at {
                            existing.last_accessed_at = hit.last_accessed_at;
                        }
                    })
                    .or_insert(hit);
            }
        }

        result.map(|()| count)
    }
}

/// Process-lifetime cache lookup outcomes backing the host hit-ratio gauge.
#[derive(Clone, Debug, Default)]
pub struct CacheLookupCounters {
    hits: Arc<AtomicU64>,
    misses: Arc<AtomicU64>,
}

impl CacheLookupCounters {
    pub fn record_hit(&self) {
        self.hits.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_miss(&self) {
        self.misses.fetch_add(1, Ordering::Relaxed);
    }

    #[must_use]
    pub fn hits(&self) -> u64 {
        self.hits.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn misses(&self) -> u64 {
        self.misses.load(Ordering::Relaxed)
    }
}
