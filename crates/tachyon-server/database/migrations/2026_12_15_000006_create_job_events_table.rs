use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("job_events", |table| {
            table.id();
            table
                .foreign_id("workflow_job_id")
                .references("workflow_jobs")
                .cascade_on_delete();
            table.big_integer("sequence");
            table.string("event_type");
            table.string("level").default("info");
            table.text("message");
            table.json("payload_json").nullable();
            table.timestamp("occurred_at");
            table.timestamps();

            table.unique(["workflow_job_id", "sequence"]);
            table.index(["workflow_job_id", "occurred_at"]);
            table.index("event_type");
        })
        .await
}
