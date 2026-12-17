use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("github_manifest_states", |table| {
            table.text("action_url").nullable();
            table.text("manifest_json").nullable();
        })
        .await
}
