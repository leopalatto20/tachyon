use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sysinfo::{Disks, MINIMUM_CPU_UPDATE_INTERVAL, System};
use tokio::sync::Mutex;

/// CPU deltas older than this are discarded so the gauge stays point-in-time rather than a long average.
const CPU_SAMPLE_MAX_AGE: Duration = Duration::from_secs(5);

/// Point-in-time host resource readings.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HostSample {
    pub cpu_percent: f64,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub disk_used_bytes: u64,
    pub disk_total_bytes: u64,
}

/// Shared host sampler keeping one `sysinfo::System` alive so CPU usage is a delta between refreshes.
#[derive(Clone, Default)]
pub struct HostTelemetry {
    sampler: Arc<Mutex<CpuSampler>>,
}

#[derive(Default)]
struct CpuSampler {
    system: Option<System>,
    refreshed_at: Option<Instant>,
}

impl HostTelemetry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sample CPU, memory, and the filesystem holding `disk_path`.
    ///
    /// The first call (or one after a long idle gap) waits `MINIMUM_CPU_UPDATE_INTERVAL` to take a CPU delta.
    pub async fn sample(&self, disk_path: &Path) -> HostSample {
        let mut sampler = self.sampler.lock().await;
        let (memory_used_bytes, memory_total_bytes, cpu_percent) = sampler.refresh().await;
        drop(sampler);

        let disk_path = disk_path.to_path_buf();
        let (disk_used_bytes, disk_total_bytes) = tokio::task::spawn_blocking(move || filesystem_usage(&disk_path))
            .await
            .unwrap_or((0, 0));
        HostSample {
            cpu_percent,
            memory_used_bytes,
            memory_total_bytes,
            disk_used_bytes,
            disk_total_bytes,
        }
    }
}

impl CpuSampler {
    async fn refresh(&mut self) -> (u64, u64, f64) {
        if self.system.is_none() {
            self.system = System::new().ok();
            self.refreshed_at = None;
        }
        let Some(system) = self.system.as_mut() else {
            return (0, 0, 0.0);
        };

        let stale = self.refreshed_at.is_none_or(|at| at.elapsed() > CPU_SAMPLE_MAX_AGE);
        if stale {
            system.refresh_cpu_usage();
            tokio::time::sleep(MINIMUM_CPU_UPDATE_INTERVAL).await;
            system.refresh_cpu_usage();
            self.refreshed_at = Some(Instant::now());
        } else if self
            .refreshed_at
            .is_some_and(|at| at.elapsed() >= MINIMUM_CPU_UPDATE_INTERVAL)
        {
            system.refresh_cpu_usage();
            self.refreshed_at = Some(Instant::now());
        }
        system.refresh_memory();

        (
            system.used_memory(),
            system.total_memory(),
            f64::from(system.global_cpu_usage()).clamp(0.0, 100.0),
        )
    }
}

/// `(used, total)` bytes of the mounted filesystem containing `path` (or its nearest existing ancestor).
fn filesystem_usage(path: &Path) -> (u64, u64) {
    let Some(resolved) = path.ancestors().find_map(|candidate| candidate.canonicalize().ok()) else {
        return (0, 0);
    };
    let Ok(disks) = Disks::new_with_refreshed_list() else {
        return (0, 0);
    };

    disks
        .iter()
        .filter(|disk| resolved.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
        .map_or((0, 0), |disk| {
            let total = disk.total_space();
            (total.saturating_sub(disk.available_space()), total)
        })
}

/// `part / whole` as a percentage rounded to two decimals; `0.0` when `whole` is zero.
#[must_use]
pub fn percent(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        return 0.0;
    }
    // Byte and slot counts stay far below 2^53, so the float conversion is exact...
    let ratio = part as f64 / whole as f64 * 100.0;
    (ratio * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_rounds_and_handles_zero_denominator() {
        assert!((percent(1, 3) - 33.33).abs() < f64::EPSILON);
        assert!((percent(5, 0)).abs() < f64::EPSILON);
        assert!((percent(2, 2) - 100.0).abs() < f64::EPSILON);
    }

    #[tokio::test]
    async fn sample_reports_memory_and_disk_for_existing_path() {
        let telemetry = HostTelemetry::new();
        let sample = telemetry
            .sample(&std::env::temp_dir().join("tachyon-missing-child"))
            .await;
        assert!(sample.memory_total_bytes > 0);
        assert!(sample.memory_used_bytes <= sample.memory_total_bytes);
        assert!(sample.disk_total_bytes > 0);
        assert!(sample.disk_used_bytes <= sample.disk_total_bytes);
        assert!((0.0..=100.0).contains(&sample.cpu_percent));
    }
}
