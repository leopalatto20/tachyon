use std::io::Write;

use clap::Subcommand;
use tachyon_shared::{CachePruneRequest, CachePruneResponse, CacheStatsResponse};

use crate::client::TachyonClient;
use crate::error::CliError;
use crate::output::{OutputStyle, format_bytes, write_json};

#[derive(Debug, Subcommand)]
pub enum CacheCommand {
    /// Inspect NVMe cache utilization, entry counts, and hit totals.
    List,
    /// Manually trigger pending-lease expiry, LRU eviction, and orphan sweep.
    Prune {
        /// Optional temporary maximum cache size ceiling in bytes for this prune pass.
        #[arg(long)]
        max_bytes: Option<u64>,
    },
}

pub async fn run(
    cmd: CacheCommand,
    client: &TachyonClient,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    match cmd {
        CacheCommand::List => {
            let stats: CacheStatsResponse = client.get_json("/api/v1/cache", &[]).await?;
            render_stats(&stats, style, out)
        }
        CacheCommand::Prune { max_bytes } => {
            let resp: CachePruneResponse = client
                .post_json(
                    "/api/v1/cache/prune",
                    &CachePruneRequest {
                        max_bytes_override: max_bytes,
                    },
                )
                .await?;
            render_prune(&resp, style, out)
        }
    }
}

fn render_stats(stats: &CacheStatsResponse, style: OutputStyle, out: &mut impl Write) -> Result<(), CliError> {
    if style.json {
        return write_json(out, stats);
    }

    writeln!(
        out,
        "Cache usage: {} / {} (target {})",
        format_bytes(stats.total_bytes),
        format_bytes(stats.max_bytes),
        format_bytes(stats.target_bytes)
    )?;
    writeln!(
        out,
        "  Entries:   {} committed, {} pending, {} evicted",
        stats.committed_entries, stats.pending_entries, stats.evicted_entries
    )?;
    writeln!(out, "  Hits:      {}", stats.total_hits)?;
    if let Some(oldest) = &stats.oldest_entry_at {
        writeln!(out, "  Oldest:    {oldest}")?;
    }
    if let Some(newest) = &stats.newest_entry_at {
        writeln!(out, "  Newest:    {newest}")?;
    }
    Ok(())
}

fn render_prune(resp: &CachePruneResponse, style: OutputStyle, out: &mut impl Write) -> Result<(), CliError> {
    if style.json {
        return write_json(out, resp);
    }

    writeln!(
        out,
        "Pruned cache: evicted {} entries ({}), expired {} pending, removed {} orphan files / {} orphan dirs, cleaned {} missing-file entries",
        resp.evicted_entries,
        format_bytes(resp.evicted_bytes),
        resp.expired_pending_entries,
        resp.orphan_files_removed,
        resp.orphan_dirs_removed,
        resp.missing_file_entries_cleaned
    )?;
    writeln!(
        out,
        "  Remaining: {} committed entries ({})",
        resp.remaining_committed_entries,
        format_bytes(resp.remaining_committed_bytes)
    )?;
    Ok(())
}
