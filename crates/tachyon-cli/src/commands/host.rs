use std::io::Write;

use clap::Subcommand;
use tachyon_shared::{HostAdmissionResponse, HostStatusResponse, NodeStatus};

use crate::client::TachyonClient;
use crate::error::CliError;
use crate::output::{OutputStyle, Tone, format_bytes, write_json};

#[derive(Debug, Subcommand)]
pub enum HostCommand {
    /// Inspect local runner host telemetry, utilization, saturation, and cache hit ratio.
    Status,
    /// Cordon the local runner host so no new jobs are admitted or leased.
    Drain,
    /// Uncordon a draining runner host and resume admitting jobs.
    Resume,
}

pub async fn run(
    cmd: HostCommand,
    client: &TachyonClient,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    match cmd {
        HostCommand::Status => {
            let status: HostStatusResponse = client.get_json("/api/v1/host/status", &[]).await?;
            render_status(&status, style, out)
        }
        HostCommand::Drain => {
            let resp: HostAdmissionResponse = client.post_empty("/api/v1/host/drain").await?;
            render_admission("Drain", &resp, style, out)
        }
        HostCommand::Resume => {
            let resp: HostAdmissionResponse = client.post_empty("/api/v1/host/resume").await?;
            render_admission("Resume", &resp, style, out)
        }
    }
}

fn render_status(status: &HostStatusResponse, style: OutputStyle, out: &mut impl Write) -> Result<(), CliError> {
    if style.json {
        return write_json(out, status);
    }

    let node = &status.node;
    let util = &status.utilization;
    let sat = &status.saturation;
    let cache = &status.cache;

    let state = match node.status {
        NodeStatus::Online => style.tone("online", Tone::Green),
        NodeStatus::Draining => style.tone("draining", Tone::Yellow),
        NodeStatus::Offline => style.tone("offline", Tone::Red),
    };

    writeln!(
        out,
        "Host {} ({}) — {} [{}/{}]",
        node.name, node.hostname, state, node.os, node.arch
    )?;
    writeln!(out, "  CPU:        {:.1}% ({} cores)", util.cpu_percent, node.cpu_cores)?;
    writeln!(
        out,
        "  Memory:     {:.1}% ({} / {})",
        util.memory_percent,
        format_bytes(util.memory_used_bytes),
        format_bytes(util.memory_total_bytes)
    )?;
    writeln!(
        out,
        "  Disk:       {:.1}% ({} / {})",
        util.disk_percent,
        format_bytes(util.disk_used_bytes),
        format_bytes(util.disk_total_bytes)
    )?;
    writeln!(
        out,
        "  Slots:      {}/{} ({:.1}%)",
        util.slots_busy, util.slots_total, util.slot_percent
    )?;
    writeln!(
        out,
        "  Queue:      {} queued, {} in_progress",
        sat.queued_jobs, sat.in_progress_jobs
    )?;
    let hit_ratio = match cache.hit_ratio {
        Some(ratio) => format!("{:.1}%", ratio * 100.0),
        None => "n/a".to_owned(),
    };
    writeln!(
        out,
        "  Cache:      {} hits, {} misses (hit ratio {})",
        cache.hits, cache.misses, hit_ratio
    )?;
    if !node.labels.is_empty() {
        writeln!(out, "  Labels:     {}", node.labels.join(", "))?;
    }

    Ok(())
}

fn render_admission(
    verb: &str,
    resp: &HostAdmissionResponse,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    if style.json {
        return write_json(out, resp);
    }

    let state = match resp.status {
        NodeStatus::Online => "online",
        NodeStatus::Draining => "draining",
        NodeStatus::Offline => "offline",
    };
    let note = if resp.changed { "updated" } else { "unchanged" };
    writeln!(out, "{verb} node {}: status={state} ({note})", resp.node_id)?;
    Ok(())
}
