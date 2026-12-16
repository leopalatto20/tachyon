use laravel::db::{self, Transaction};

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("job_events", |table| {
            table.string("dedup_key").nullable();
        })
        .await?;

    // Partial unique index so projected webhook events dedupe while streamed log events (no key) stay unconstrained...
    db::query!(
        tx,
        "CREATE UNIQUE INDEX job_events_workflow_job_id_dedup_key_unique ON job_events (workflow_job_id, dedup_key) WHERE dedup_key IS NOT NULL"
    )
    .statement()
    .await?;

    Ok(())
}
