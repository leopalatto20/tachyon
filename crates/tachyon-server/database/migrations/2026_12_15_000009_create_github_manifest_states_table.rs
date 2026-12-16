use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("github_manifest_states", |table| {
            table.id();
            table.string("state_hash").unique();
            table.string("webhook_url");
            table.timestamp("expires_at");
            table.timestamp("consumed_at").nullable();
            table.string("conversion_code_hash").nullable();
            table.big_integer("created_app_id").nullable();
            table.timestamps();
        })
        .await
}
