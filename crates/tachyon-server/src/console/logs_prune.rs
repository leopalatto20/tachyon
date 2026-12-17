use std::time::Duration;

use laravel::Application;
use laravel::console::{Console, clap};

use crate::services::LogService;

/// Prune expired NVMe job log files (`<job_id>.log` and `<job_id>.idx`) past the retention window.
#[derive(clap::Parser)]
#[command(name = "logs:prune")]
pub struct LogsPrune {
    /// Optional retention override in days for this prune run.
    #[arg(long, value_name = "DAYS")]
    retention_days: Option<u64>,
}

#[laravel::console::command]
impl LogsPrune {
    async fn handle(self, app: &Application, console: &mut Console) -> laravel::Result<u8> {
        app.boot().await?;
        let logs = (*app.resolve::<LogService>().await).clone();
        let override_dur = self
            .retention_days
            .map(|days| Duration::from_secs(days.saturating_mul(86_400)));
        let report = logs
            .prune_expired(override_dur)
            .map_err(|err| laravel::Error::msg(err.to_string()))?;

        console.info(format!(
            "Log prune complete: removed_files={}, reclaimed_bytes={}, retained_files={}",
            report.removed_files, report.reclaimed_bytes, report.retained_files,
        ));
        Ok(0)
    }
}
