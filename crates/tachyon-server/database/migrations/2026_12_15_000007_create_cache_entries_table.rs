use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("cache_entries", |table| {
            table.id();
            table
                .foreign_id("repository_id")
                .references("repositories")
                .cascade_on_delete();
            table.string("cache_key");
            table.string("cache_version");
            table.string("storage_path");
            table.big_integer("size_bytes").default(0);
            table.string("compression").default("zstd");
            table.string("status").default("pending");
            table.timestamp("last_accessed_at").nullable().index();
            table.timestamp("expires_at").nullable().index();
            table.timestamps();

            table.unique(["repository_id", "cache_key", "cache_version"]);
            table.index(["repository_id", "status"]);
        })
        .await
}
