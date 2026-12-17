use laravel::db::{self, Transaction};

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("cache_entries", |table| {
            table.big_integer("hit_count").default(0);
        })
        .await?;

    db::query!(
        tx,
        "CREATE INDEX cache_entries_repo_status_created_at_idx ON cache_entries (repository_id, status, created_at DESC)"
    )
    .statement()
    .await?;

    Ok(())
}
