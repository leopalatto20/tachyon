#![allow(clippy::expect_used, clippy::unwrap_used)]

use app::actions::{bootstrap_local_node, control_plane::host::drain_host};
use app::models::RunnerNode;
use laravel::testing::prelude::*;

use crate::common::unique_sqlite_url;

const SHELL_ROUTES: [(&str, &str); 4] = [("/", "Live"), ("/runs", "Runs"), ("/repos", "Repos"), ("/host", "Host")];

#[laravel::test]
async fn shell_routes_enforce_fail_closed_tailscale_auth() {
    let app = app::testing::configure()
        .with_envs([
            ("TACHYON_TAILSCALE_ALLOWED_LOGINS", "alice@example.com"),
            ("TACHYON_TAILSCALE_DEV_BYPASS", "false"),
        ])
        .create();

    for (path, _component) in SHELL_ROUTES {
        app.get(path)
            .await
            .assert_unauthorized()
            .assert_json_path("code", "unauthenticated");

        app.get(path)
            .header("Tailscale-User-Login", "mallory@example.com")
            .await
            .assert_forbidden()
            .assert_json_path("code", "forbidden");
    }
}

#[laravel::test]
async fn shell_routes_share_tailscale_user_and_offline_node_status_when_unbootstrapped() {
    let (db_url, db_path) = unique_sqlite_url("inertia-shell-unbootstrapped");
    let app = app::testing::configure()
        .with_envs([
            ("DATABASE_URL", db_url.as_str()),
            ("TACHYON_TAILSCALE_ALLOWED_LOGINS", "alice@example.com"),
            ("TACHYON_TAILSCALE_DEV_BYPASS", "false"),
        ])
        .create();

    app.command("migrate").await.assert_successful();
    app.boot().await.expect("boot isolated test app");
    app.scope(async || RunnerNode::query().delete().await)
        .await
        .expect("clear runner nodes to simulate unbootstrapped host");

    for (path, expected_component) in SHELL_ROUTES {
        app.get(path)
            .header("Tailscale-User-Login", "  Alice@Example.COM ")
            .await
            .assert_ok()
            .assert_inertia()
            .component(expected_component)
            .scope("tailscaleUser", |user| {
                user.equals("login", "alice@example.com").equals("bypassed", false)
            })
            .scope("nodeStatus", |node| {
                node.equals("status", "offline")
                    .equals("bootstrapped", false)
                    .equals("node_key", serde_json::Value::Null)
                    .equals("name", serde_json::Value::Null)
                    .equals("hostname", serde_json::Value::Null)
                    .equals("max_slots", 0)
                    .equals("slots_busy", 0)
                    .equals("slots_total", 0)
            });
    }

    let _ = std::fs::remove_file(db_path);
}

#[laravel::test]
async fn shell_routes_share_bootstrapped_and_draining_node_status() {
    let (db_url, db_path) = unique_sqlite_url("inertia-shell-bootstrapped");
    let app = app::testing::configure()
        .with_envs([
            ("DATABASE_URL", db_url.as_str()),
            ("TACHYON_TAILSCALE_ALLOWED_LOGINS", "alice@example.com"),
            ("TACHYON_TAILSCALE_DEV_BYPASS", "false"),
            ("TACHYON_LOCAL_NODE_KEY", "local-test-node"),
            ("TACHYON_LOCAL_NODE_NAME", "Mac Studio"),
            ("TACHYON_MAX_SLOTS", "2"),
        ])
        .create();

    app.command("migrate").await.assert_successful();
    let report = app
        .scope(bootstrap_local_node)
        .await
        .expect("bootstrap local runner node");

    for (path, expected_component) in SHELL_ROUTES {
        app.get(path)
            .header("Tailscale-User-Login", "alice@example.com")
            .await
            .assert_ok()
            .assert_inertia()
            .component(expected_component)
            .scope("tailscaleUser", |user| {
                user.equals("login", "alice@example.com").equals("bypassed", false)
            })
            .scope("nodeStatus", |node| {
                node.equals("status", "online")
                    .equals("bootstrapped", true)
                    .equals("node_key", "local-test-node")
                    .equals("name", "Mac Studio")
                    .equals("hostname", report.node.hostname.as_str())
                    .equals("max_slots", 2)
                    .equals("slots_busy", 0)
                    .equals("slots_total", 2)
            });
    }

    app.scope(drain_host).await.expect("drain local runner node");

    app.get("/host")
        .header("Tailscale-User-Login", "alice@example.com")
        .await
        .assert_ok()
        .assert_inertia()
        .component("Host")
        .equals("nodeStatus.status", "draining")
        .equals("nodeStatus.bootstrapped", true);

    let _ = std::fs::remove_file(db_path);
}

#[laravel::test]
async fn web_panel_links_and_serves_tachyon_favicon() {
    let app = app::testing::configure()
        .with_envs([
            ("TACHYON_TAILSCALE_ALLOWED_LOGINS", "alice@example.com"),
            ("TACHYON_TAILSCALE_DEV_BYPASS", "false"),
        ])
        .create();

    app.get("/")
        .header("Tailscale-User-Login", "alice@example.com")
        .await
        .assert_ok()
        .assert_see_html(r#"<link rel="icon" href="/favicon.svg" type="image/svg+xml">"#)
        .assert_see_html(r#"<link rel="icon" href="/favicon.ico" sizes="any">"#);

    app.get("/favicon.svg")
        .await
        .assert_ok()
        .assert_header_contains("content-type", "image/svg+xml")
        .assert_see("#10B981");

    app.get("/favicon.ico")
        .await
        .assert_ok()
        .assert_header_contains("content-type", "image/");
}
