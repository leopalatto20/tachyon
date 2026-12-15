use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("runner_slots", |table| {
            table.id();
            table
                .foreign_id("runner_node_id")
                .references("runner_nodes")
                .cascade_on_delete();
            table.integer("slot_index");
            table.string("name");
            table.string("status").default("idle");
            table.timestamp("last_active_at").nullable();
            table.timestamps();

            table.unique(["runner_node_id", "slot_index"]);
            table.index(["runner_node_id", "status"]);
        })
        .await
}
