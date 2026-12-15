use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("repositories", |table| {
            table.id();
            table
                .foreign_id("github_installation_id")
                .references("github_installations")
                .cascade_on_delete();
            table.big_integer("github_repo_id").unique();
            table.string("owner");
            table.string("name");
            table.string("full_name").unique();
            table.string("default_branch").default("main");
            table.boolean("is_private").default(false);
            table.boolean("enabled").default(true);
            table.boolean("docker_enabled").default(false);
            table.integer("timeout_seconds").default(3600);
            table.integer("max_concurrency").default(2);
            table.json("labels_json").default("[]");
            table.text("extra_env_enc").nullable();
            table.timestamps();

            table.unique(["owner", "name"]);
            table.index(["github_installation_id", "enabled"]);
        })
        .await
}
