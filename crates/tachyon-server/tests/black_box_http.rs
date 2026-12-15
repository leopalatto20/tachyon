mod common;

use tachyon_shared::{HealthResponse, HealthStatus};

#[tokio::test]
async fn health_endpoint_returns_shared_dto_over_http() {
    let server = common::spawn_app().await;

    let response = server
        .client
        .get(server.url("/api/health"))
        .send()
        .await
        .expect("HTTP request to /api/health failed");

    assert_eq!(response.status(), reqwest::StatusCode::OK);

    let payload: HealthResponse = response.json().await.expect("failed to decode HealthResponse JSON");
    assert_eq!(payload.status, HealthStatus::Ok);
    assert_eq!(payload.service, "tachyon-server");
    assert_eq!(payload.version, env!("CARGO_PKG_VERSION"));
}

#[tokio::test]
async fn version_and_up_endpoints_respond_over_http() {
    let server = common::spawn_app().await;

    let version = server
        .client
        .get(server.url("/api/version"))
        .send()
        .await
        .expect("HTTP request to /api/version failed");
    assert_eq!(version.status(), reqwest::StatusCode::OK);
    let body: serde_json::Value = version.json().await.expect("failed to decode version JSON");
    assert_eq!(body["laravel"], serde_json::json!(laravel::VERSION));

    let up = server
        .client
        .get(server.url("/up"))
        .send()
        .await
        .expect("HTTP request to /up failed");
    assert_eq!(up.status(), reqwest::StatusCode::OK);
}

#[tokio::test]
async fn spawn_app_supports_parallel_instances_on_distinct_ephemeral_ports() {
    let (first, second) = tokio::join!(common::spawn_app(), common::spawn_app());
    assert_ne!(first.addr.port(), second.addr.port());

    let (r1, r2) = tokio::join!(
        first.client.get(first.url("/api/health")).send(),
        second.client.get(second.url("/api/health")).send(),
    );

    assert_eq!(r1.expect("first request failed").status(), reqwest::StatusCode::OK);
    assert_eq!(r2.expect("second request failed").status(), reqwest::StatusCode::OK);
}
