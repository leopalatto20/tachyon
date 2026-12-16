use laravel::queue::{Queueable, job};

use crate::models::WorkflowJob;

/// Run one admitted GitHub Actions workflow job on a local runner slot.
///
/// Enqueued transactionally by Webhook Ingress when a `workflow_job` is first admitted in the
/// `queued` state. Slot leasing, JIT runner minting, and container execution land in `T-08`.
#[derive(Queueable)]
pub struct RunJobWorkflow {
    pub workflow_job_id: i64,
}

#[job(name = "tachyon.run_job_workflow")]
impl RunJobWorkflow {
    async fn handle(self) -> laravel::Result<()> {
        let Some(workflow_job) = WorkflowJob::find(self.workflow_job_id).await? else {
            tracing::info!(
                workflow_job_id = self.workflow_job_id,
                "workflow job no longer exists; skipping"
            );
            return Ok(());
        };

        if workflow_job.status.is_terminal() {
            tracing::info!(
                workflow_job_id = workflow_job.id,
                status = ?workflow_job.status,
                "workflow job already finished; skipping execution"
            );
            return Ok(());
        }

        tracing::info!(
            workflow_job_id = workflow_job.id,
            github_job_id = workflow_job.github_job_id,
            "workflow job admitted; execution is pending runner slot leasing"
        );
        Ok(())
    }
}
