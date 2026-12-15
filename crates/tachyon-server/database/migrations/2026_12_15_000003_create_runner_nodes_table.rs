use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("runner_nodes", |table| {
            table.id();
            table.string("node_key").unique();
            table.string("name");
            table.string("hostname");
            table.boolean("is_local").default(false);
            table.string("status").default("online");
            table.string("os");
            table.string("arch");
            table.integer("cpu_cores");
            table.big_integer("total_memory_bytes");
            table.integer("max_slots").default(1);
            table.json("labels_json").default("[]");
            table.timestamp("last_heartbeat_at").nullable();
            table.timestamps();

            table.index(["is_local", "status"]);
            table.index("status");
        })
        .await
}
