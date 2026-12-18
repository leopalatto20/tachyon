use laravel::db::{self, Transaction};

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE INDEX workflow_jobs_repo_head_sha_idx ON workflow_jobs (repository_id, head_sha)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX workflow_jobs_repo_head_branch_id_idx ON workflow_jobs (repository_id, head_branch, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX job_events_job_type_seq_idx ON job_events (workflow_job_id, event_type, sequence)"
    )
    .statement()
    .await?;

    Ok(())
}
