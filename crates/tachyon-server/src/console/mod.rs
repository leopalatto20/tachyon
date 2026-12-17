mod cache_prune;
mod inspire;
mod logs_prune;
mod serve;

use laravel::schedule::{self, Schedule};

pub use cache_prune::CachePrune;
pub use logs_prune::LogsPrune;
pub use serve::Serve;

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    schedule.command("inspire").hourly();
    schedule.command("cache:prune").every_fifteen_minutes();
    schedule.command("logs:prune").hourly();
}
