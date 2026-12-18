use app::actions::{BootstrapOptions, bootstrap_local_node_with};
use app::models::{RunnerNode, RunnerNodeStatus, RunnerSlot, RunnerSlotStatus};
use app::support::canonical_label;
use laravel::model::update;
use laravel::testing::prelude::*;

#[laravel::test]
async fn server_boot_automatically_bootstraps_local_node_and_slots(_app: Application) -> laravel::Result<()> {
    let local_nodes = RunnerNode::query()
        .filter(RunnerNode::is_local.eq(true))
        .with(RunnerNode::runner_slots)
        .get()
        .await?;

    assert_eq!(local_nodes.len(), 1);
    let node = &local_nodes[0];
    assert_eq!(node.node_key, "local");
    assert_eq!(node.status, RunnerNodeStatus::Online);
    assert_eq!(node.os, "linux");
    assert_eq!(node.arch, std::env::consts::ARCH);
    assert_eq!(
        node.labels_json.0,
        vec![
            "self-hosted".to_string(),
            "tachyon".to_string(),
            "linux".to_string(),
            canonical_label(std::env::consts::ARCH),
        ]
    );
    assert!(node.cpu_cores >= 1);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    assert!(node.total_memory_bytes > 0);
    assert!(node.last_heartbeat_at.is_some());

    let mut slot_indices: Vec<i32> = node.runner_slots.iter().map(|s| s.slot_index).collect();
    slot_indices.sort_unstable();
    assert_eq!(slot_indices, vec![0, 1]);
    assert!(node.runner_slots.iter().all(|s| s.status == RunnerSlotStatus::Idle));

    Ok(())
}

#[laravel::test]
async fn bootstrap_is_idempotent_across_repeated_restarts(app: Application) -> laravel::Result<()> {
    let options = BootstrapOptions {
        node_key: "local".to_string(),
        node_name: Some("dev-workstation".to_string()),
        target_slots: 3,
    };

    let first = bootstrap_local_node_with(&options).await?;
    assert_eq!(first.node.name, "dev-workstation");
    assert_eq!(first.slots.len(), 3);
    assert_eq!(first.added_slots, 1);
    assert_eq!(first.removed_slots, 0);

    app.travel(5.seconds());

    let second = bootstrap_local_node_with(&options).await?;
    assert_eq!(second.node.id, first.node.id);
    assert_eq!(second.slots.len(), 3);
    assert_eq!(second.added_slots, 0);
    assert_eq!(second.removed_slots, 0);
    assert_eq!(second.preserved_busy_slots, 0);
    assert!(second.node.last_heartbeat_at > first.node.last_heartbeat_at);

    let total_local_nodes = RunnerNode::query()
        .filter(RunnerNode::is_local.eq(true))
        .count()
        .await?;
    assert_eq!(total_local_nodes, 1);

    Ok(())
}

#[laravel::test]
async fn bootstrap_scales_slots_up_and_down_while_preserving_busy_slots(_app: Application) -> laravel::Result<()> {
    let scale_up = BootstrapOptions {
        node_key: "local".to_string(),
        node_name: None,
        target_slots: 4,
    };

    let up_report = bootstrap_local_node_with(&scale_up).await?;
    assert_eq!(up_report.slots.len(), 4);
    assert_eq!(up_report.added_slots, 2);
    assert_eq!(up_report.removed_slots, 0);

    // Mark slot_index 3 as Busy; leave slot_index 2 Idle.
    let mut slot3 = RunnerSlot::query()
        .filter(RunnerSlot::runner_node_id.eq(up_report.node.id) & RunnerSlot::slot_index.eq(3))
        .first()
        .await?
        .expect("slot 3 should exist");
    update!(slot3 {
        status: RunnerSlotStatus::Busy
    })
    .await?;

    // Scale down to 2 slots: slot 2 (Idle) is deleted, slot 3 (Busy) is preserved.
    let scale_down = BootstrapOptions {
        node_key: "local".to_string(),
        node_name: None,
        target_slots: 2,
    };

    let down_report = bootstrap_local_node_with(&scale_down).await?;
    assert_eq!(down_report.node.id, up_report.node.id);
    assert_eq!(down_report.node.max_slots, 2);
    assert_eq!(down_report.added_slots, 0);
    assert_eq!(down_report.removed_slots, 1);
    assert_eq!(down_report.preserved_busy_slots, 1);

    let remaining_indices: Vec<i32> = down_report.slots.iter().map(|s| s.slot_index).collect();
    assert_eq!(remaining_indices, vec![0, 1, 3]);

    // Once slot 3 returns to Idle, a subsequent reconcile removes it.
    update!(slot3 {
        status: RunnerSlotStatus::Idle
    })
    .await?;
    let final_report = bootstrap_local_node_with(&scale_down).await?;
    assert_eq!(final_report.removed_slots, 1);
    assert_eq!(final_report.preserved_busy_slots, 0);
    let final_indices: Vec<i32> = final_report.slots.iter().map(|s| s.slot_index).collect();
    assert_eq!(final_indices, vec![0, 1]);

    Ok(())
}

#[tokio::test]
async fn server_boot_creates_missing_sqlite_parent_directory_for_rwc_url() {
    let base = std::env::temp_dir().join(format!("tachyon-boot-sqlite-dir-{}", uuid::Uuid::new_v4().simple()));
    let db_path = base.join("missing").join("nested").join("tachyon.sqlite");
    let db_url = format!("sqlite://{}?mode=rwc&journal_mode=wal", db_path.display());

    let proxy_ca_dir = base.join("proxy-ca");

    let app = app::testing::configure_without_refresh()
        .with_env("DB_CONNECTION", "sqlite")
        .with_env("DATABASE_URL", db_url)
        .with_env("TACHYON_PROXY_CA_DIR", proxy_ca_dir.display().to_string())
        .create();

    app.boot()
        .await
        .expect("boot should auto-create missing SQLite parent directory");
    assert!(db_path.is_file(), "SQLite database file should be created on boot");

    let _ = std::fs::remove_dir_all(&base);
}
