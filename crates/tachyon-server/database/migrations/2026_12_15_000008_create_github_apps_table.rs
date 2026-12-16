use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("github_apps", |table| {
            table.id();
            table.integer("singleton_key").unique().default(1);
            table.big_integer("app_id");
            table.string("slug");
            table.string("name").nullable();
            table.string("html_url").nullable();
            table.string("webhook_url");
            table.text("private_key_pem_enc");
            table.text("webhook_secret_enc");
            table.string("client_id").nullable();
            table.string("configured_via").default("manual");
            table.timestamps();
        })
        .await
}
