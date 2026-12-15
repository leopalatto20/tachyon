use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("github_installations", |table| {
            table.id();
            table.big_integer("github_installation_id").unique();
            table.string("account_login").index();
            table.string("account_type");
            table.big_integer("target_id");
            table.string("app_slug").nullable();
            table.string("access_tokens_url").nullable();
            table.json("permissions_json").default("{}");
            table.timestamp("suspended_at").nullable();
            table.timestamps();
        })
        .await
}
