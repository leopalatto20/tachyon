use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("runner_slots", |table| {
            table.string("fencing_token").nullable();
        })
        .await?;

    tx.schema()
        .alter("workflow_jobs", |table| {
            table.big_integer("duration_ms").nullable();
        })
        .await?;

    Ok(())
}
