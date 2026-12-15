use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("workflow_jobs", |table| {
            table.id();
            table
                .foreign_id("repository_id")
                .references("repositories")
                .cascade_on_delete();
            table
                .foreign_id("runner_slot_id")
                .nullable()
                .references("runner_slots")
                .null_on_delete();
            table.big_integer("github_job_id").unique();
            table.big_integer("github_run_id").index();
            table.integer("run_attempt").default(1);
            table.string("workflow_name").nullable();
            table.string("job_name");
            table.string("head_sha").nullable();
            table.string("head_branch").nullable();
            table.string("status").default("queued");
            table.string("conclusion").nullable();
            table.json("labels_json").default("[]");
            table.timestamp("queued_at").nullable();
            table.timestamp("started_at").nullable();
            table.timestamp("completed_at").nullable();
            table.timestamps();

            table.index(["repository_id", "status"]);
            table.index(["status", "queued_at"]);
            table.index("runner_slot_id");
        })
        .await
}
