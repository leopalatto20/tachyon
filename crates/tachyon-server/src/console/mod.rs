mod inspire;
mod serve;

use laravel::schedule::{self, Schedule};

pub use serve::Serve;

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    schedule.command("inspire").hourly();
}
