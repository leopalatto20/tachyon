use laravel::Application;
use laravel::console::{Console, clap};
use tachyon_shared::CachePruneRequest;

use crate::services::CacheService;

/// Expire stale pending uploads, enforce LRU high/low-water eviction, and sweep orphan NVMe cache files.
#[derive(clap::Parser)]
#[command(name = "cache:prune")]
pub struct CachePrune {
    /// Optional temporary `CACHE_MAX_BYTES` ceiling override for this prune run.
    #[arg(long, value_name = "BYTES")]
    max_bytes: Option<u64>,
}

#[laravel::console::command]
impl CachePrune {
    async fn handle(self, app: &Application, console: &mut Console) -> laravel::Result<u8> {
        app.boot().await?;
        let cache = (*app.resolve::<CacheService>().await).clone();
        cache.attach_app(app.clone());
        let report = cache
            .run_eviction_and_sweep(CachePruneRequest {
                max_bytes_override: self.max_bytes,
            })
            .await
            .map_err(|err| laravel::Error::msg(err.to_string()))?;

        console.info(format!(
            "Cache prune complete: expired_pending={}, evicted_entries={}, evicted_bytes={}, orphan_files={}, orphan_dirs={}, missing_cleaned={}, remaining_entries={}, remaining_bytes={}",
            report.expired_pending_entries,
            report.evicted_entries,
            report.evicted_bytes,
            report.orphan_files_removed,
            report.orphan_dirs_removed,
            report.missing_file_entries_cleaned,
            report.remaining_committed_entries,
            report.remaining_committed_bytes,
        ));
        Ok(0)
    }
}
