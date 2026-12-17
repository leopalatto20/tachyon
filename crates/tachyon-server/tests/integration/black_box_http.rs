use crate::common;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, SystemTime};

use app::http::middleware::{GITHUB_SIGNATURE_256_HEADER, TAILSCALE_USER_LOGIN_HEADER, sign_github_payload};
use app::http::surfaces::bind_loopback_listener;
use axum::extract::ConnectInfo;
use reqwest::StatusCode;
use reqwest::header::{AUTHORIZATION, HOST, HeaderMap, HeaderValue, ORIGIN, WWW_AUTHENTICATE};
use tachyon_shared::{ApiErrorCode, ApiErrorResponse, HealthResponse, HealthStatus};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::common::TestAppOptions;

#[tokio::test]
async fn control_plane_enforces_tailscale_auth_and_serves_health_dto() {
    let server = common::spawn_app().await;

    // Missing header fails closed with 401 ApiErrorResponse.
    let missing = server
        .client
        .get(server.control_url("/api/v1/health"))
        .send()
        .await
        .expect("request failed");
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    let err: ApiErrorResponse = missing.json().await.expect("decode ApiErrorResponse");
    assert_eq!(err.code, ApiErrorCode::Unauthenticated);

    // Unlisted login fails closed with 403 ApiErrorResponse.
    let forbidden = server
        .client
        .get(server.control_url("/api/v1/health"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "mallory@example.com")
        .send()
        .await
        .expect("request failed");
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    let err: ApiErrorResponse = forbidden.json().await.expect("decode ApiErrorResponse");
    assert_eq!(err.code, ApiErrorCode::Forbidden);

    // Duplicate headers (spoofing/smuggling) fail closed with 401.
    let mut dup_headers = HeaderMap::new();
    dup_headers.append(
        TAILSCALE_USER_LOGIN_HEADER,
        HeaderValue::from_static("alice@example.com"),
    );
    dup_headers.append(TAILSCALE_USER_LOGIN_HEADER, HeaderValue::from_static("bob@example.com"));
    let duplicate = server
        .client
        .get(server.control_url("/api/v1/health"))
        .headers(dup_headers)
        .send()
        .await
        .expect("request failed");
    assert_eq!(duplicate.status(), StatusCode::UNAUTHORIZED);

    // Valid allowlisted login (case/whitespace normalized) succeeds.
    let ok = server
        .client
        .get(server.control_url("/api/v1/health"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "  Alice@Example.COM ")
        .send()
        .await
        .expect("request failed");
    assert_eq!(ok.status(), StatusCode::OK);
    let payload: HealthResponse = ok.json().await.expect("decode HealthResponse");
    assert_eq!(payload.status, HealthStatus::Ok);
    assert_eq!(payload.service, "tachyon-server");
    assert_eq!(payload.version, env!("CARGO_PKG_VERSION"));

    // Inertia UI root also enforces Tailscale auth.
    let ui_unauth = server
        .client
        .get(server.control_url("/"))
        .send()
        .await
        .expect("request failed");
    assert_eq!(ui_unauth.status(), StatusCode::UNAUTHORIZED);

    let ui_ok = server
        .client
        .get(server.control_url("/"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .send()
        .await
        .expect("request failed");
    assert_eq!(ui_ok.status(), StatusCode::OK);
}

#[tokio::test]
async fn control_plane_empty_allowlist_fails_closed_and_dev_bypass_is_loopback_gated() {
    let closed = common::spawn_app_with(TestAppOptions {
        tailscale_allowed_logins: String::new(),
        tailscale_dev_bypass: false,
        ..TestAppOptions::default()
    })
    .await;

    let resp = closed
        .client
        .get(closed.control_url("/api/v1/health"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .send()
        .await
        .expect("request failed");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let dev = common::spawn_app_with(TestAppOptions {
        tailscale_allowed_logins: String::new(),
        tailscale_dev_bypass: true,
        ..TestAppOptions::default()
    })
    .await;

    // Loopback TCP peer with dev_bypass=true succeeds without Tailscale header.
    let ok = dev
        .client
        .get(dev.control_url("/api/v1/health"))
        .send()
        .await
        .expect("request failed");
    assert_eq!(ok.status(), StatusCode::OK);

    // Non-loopback Host header (e.g. Tailscale Serve tailnet host or DNS rebinding) fails closed even over loopback.
    let tailnet_host = dev
        .client
        .get(dev.control_url("/api/v1/health"))
        .header(HOST, "tachyon.tailnet.ts.net")
        .send()
        .await
        .expect("request failed");
    assert_eq!(tailnet_host.status(), StatusCode::UNAUTHORIZED);

    // Control Plane refuses non-loopback bind addresses.
    let non_loopback_bind = bind_loopback_listener("0.0.0.0", 0).await;
    assert!(non_loopback_bind.is_err());

    // Non-loopback ConnectInfo fails closed even when dev_bypass=true.
    let app = app::testing::configure()
        .with_envs([
            ("TACHYON_TAILSCALE_ALLOWED_LOGINS", ""),
            ("TACHYON_TAILSCALE_DEV_BYPASS", "true"),
        ])
        .create();
    app.boot().await.expect("boot");
    let router = app.into_router();
    let mut req = axum::http::Request::builder()
        .uri("/api/v1/health")
        .header(HOST, "127.0.0.1:8000")
        .body(axum::body::Body::empty())
        .expect("build request");
    req.extensions_mut().insert(ConnectInfo(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::new(10, 20, 30, 40)),
        5555,
    )));
    let response = tower::ServiceExt::oneshot(router, req).await.expect("oneshot");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn control_plane_tightens_cors_away_from_wildcard() {
    let server = common::spawn_app().await;

    let allowed = server
        .client
        .get(server.control_url("/api/v1/health"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .header(ORIGIN, "https://tachyon.tailnet.ts.net")
        .send()
        .await
        .expect("request failed");
    assert_eq!(allowed.status(), StatusCode::OK);
    assert_eq!(
        allowed
            .headers()
            .get("access-control-allow-origin")
            .and_then(|value| value.to_str().ok()),
        Some("https://tachyon.tailnet.ts.net")
    );

    let disallowed = server
        .client
        .get(server.control_url("/api/v1/health"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .header(ORIGIN, "https://evil.example")
        .send()
        .await
        .expect("request failed");
    assert_eq!(disallowed.status(), StatusCode::OK);
    assert!(disallowed.headers().get("access-control-allow-origin").is_none());
}

#[tokio::test]
async fn webhook_ingress_verifies_hmac_caps_oversized_bodies_and_fails_closed() {
    let server = common::spawn_app_with(TestAppOptions {
        webhook_max_body_bytes: 128,
        ..TestAppOptions::default()
    })
    .await;
    let secret = server.webhook_secret.as_deref().expect("webhook secret configured");
    let body = br#"{"action":"queued","workflow_job":{"id":99}}"#;
    let valid_sig = sign_github_payload(secret.as_bytes(), body).expect("sign payload");

    // Valid signature succeeds.
    let ok = server
        .client
        .post(server.webhook_url("/webhooks/github"))
        .header(GITHUB_SIGNATURE_256_HEADER, &valid_sig)
        .header("x-github-event", "ping")
        .body(body.as_slice())
        .send()
        .await
        .expect("request failed");
    assert_eq!(ok.status(), StatusCode::OK);

    // A verified delivery without an event type is rejected as malformed.
    let untyped = server
        .client
        .post(server.webhook_url("/webhooks/github"))
        .header(GITHUB_SIGNATURE_256_HEADER, &valid_sig)
        .body(body.as_slice())
        .send()
        .await
        .expect("request failed");
    assert_eq!(untyped.status(), StatusCode::BAD_REQUEST);

    // Missing signature fails closed with 401.
    let missing = server
        .client
        .post(server.webhook_url("/webhooks/github"))
        .body(body.as_slice())
        .send()
        .await
        .expect("request failed");
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    let err: ApiErrorResponse = missing.json().await.expect("decode ApiErrorResponse");
    assert_eq!(err.code, ApiErrorCode::Unauthenticated);

    // Invalid signature fails closed with 401.
    let invalid = server
        .client
        .post(server.webhook_url("/webhooks/github"))
        .header(
            GITHUB_SIGNATURE_256_HEADER,
            "sha256=0000000000000000000000000000000000000000000000000000000000000000",
        )
        .body(body.as_slice())
        .send()
        .await
        .expect("request failed");
    assert_eq!(invalid.status(), StatusCode::UNAUTHORIZED);

    // Oversized unauthenticated body is rejected with 413 ahead of HMAC verification.
    let oversized = vec![b'a'; 256];
    let too_large = server
        .client
        .post(server.webhook_url("/webhooks/github"))
        .body(oversized.clone())
        .send()
        .await
        .expect("request failed");
    assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let err: ApiErrorResponse = too_large.json().await.expect("decode ApiErrorResponse");
    assert_eq!(err.code, ApiErrorCode::InvalidRequest);

    // Oversized unauthenticated chunked body (no Content-Length) also hits DefaultBodyLimit with 413.
    let mut stream = tokio::net::TcpStream::connect(server.addrs.webhook)
        .await
        .expect("connect webhook listener");
    let chunk = "a".repeat(256);
    let raw_request = format!(
        "POST /webhooks/github HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
        chunk.len(),
        chunk
    );
    stream
        .write_all(raw_request.as_bytes())
        .await
        .expect("write chunked request");
    let mut raw_response = Vec::new();
    let _ = stream.read_to_end(&mut raw_response).await;
    let response_text = String::from_utf8_lossy(&raw_response);
    assert!(
        response_text.starts_with("HTTP/1.1 413 "),
        "expected 413 for chunked oversized body, got: {response_text}"
    );

    // Missing or corrupted webhook secret fails closed, while oversized bodies STILL hit 413 first.
    let missing_secret = common::spawn_app_with(TestAppOptions {
        webhook_secret_plaintext: None,
        webhook_max_body_bytes: 128,
        ..TestAppOptions::default()
    })
    .await;
    let no_secret_resp = missing_secret
        .client
        .post(missing_secret.webhook_url("/webhooks/github"))
        .header(GITHUB_SIGNATURE_256_HEADER, &valid_sig)
        .body(body.as_slice())
        .send()
        .await
        .expect("request failed");
    assert_eq!(no_secret_resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    let cap_before_secret = missing_secret
        .client
        .post(missing_secret.webhook_url("/webhooks/github"))
        .body(oversized)
        .send()
        .await
        .expect("request failed");
    assert_eq!(cap_before_secret.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let bad_ciphertext = common::spawn_app_with(TestAppOptions {
        webhook_secret_encrypted_override: Some("not-valid-laravel-ciphertext".to_owned()),
        ..TestAppOptions::default()
    })
    .await;
    let bad_cipher_resp = bad_ciphertext
        .client
        .post(bad_ciphertext.webhook_url("/webhooks/github"))
        .header(GITHUB_SIGNATURE_256_HEADER, &valid_sig)
        .body(body.as_slice())
        .send()
        .await
        .expect("request failed");
    assert_eq!(bad_cipher_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn container_ingress_enforces_time_bounded_job_tokens() {
    let server = common::spawn_app().await;

    // Missing token fails closed with 401 + WWW-Authenticate.
    let missing = server
        .client
        .get(server.container_url("/v1/cache/health"))
        .send()
        .await
        .expect("request failed");
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    assert!(missing.headers().contains_key(WWW_AUTHENTICATE));
    let err: ApiErrorResponse = missing.json().await.expect("decode ApiErrorResponse");
    assert_eq!(err.code, ApiErrorCode::Unauthenticated);

    // Invalid token fails closed with 401.
    let forged = server
        .client
        .get(server.container_url("/v1/cache/health"))
        .header(AUTHORIZATION, "Bearer invalid.token")
        .send()
        .await
        .expect("request failed");
    assert_eq!(forged.status(), StatusCode::UNAUTHORIZED);

    // Expired token fails closed with 401.
    let expired_at = SystemTime::now()
        .checked_sub(Duration::from_secs(120))
        .expect("past time");
    let expired_token = server
        .cache_tokens
        .issue_at(77, expired_at, Duration::from_secs(30))
        .expect("issue expired token");
    let expired = server
        .client
        .get(server.container_url("/v1/cache/health"))
        .header(AUTHORIZATION, format!("Bearer {expired_token}"))
        .send()
        .await
        .expect("request failed");
    assert_eq!(expired.status(), StatusCode::UNAUTHORIZED);

    // Valid short-lived job token succeeds and returns job_id.
    let valid_token = server
        .cache_tokens
        .issue(42, Duration::from_secs(60))
        .expect("issue valid token");
    let ok = server
        .client
        .get(server.container_url("/v1/cache/health"))
        .header(AUTHORIZATION, format!("Bearer {valid_token}"))
        .send()
        .await
        .expect("request failed");
    assert_eq!(ok.status(), StatusCode::OK);
    let body: serde_json::Value = ok.json().await.expect("decode JSON");
    assert_eq!(body["status"], "ok");
    assert_eq!(body["job_id"], 42);
}

#[tokio::test]
async fn cross_surface_paths_and_methods_return_404_by_construction() {
    let server = common::spawn_app().await;

    // Control Plane rejects webhook and container paths with 404 (even without auth).
    for (method, path) in [
        (reqwest::Method::POST, "/webhooks/github"),
        (reqwest::Method::GET, "/v1/cache/health"),
    ] {
        let resp = server
            .client
            .request(method, server.control_url(path))
            .send()
            .await
            .expect("request failed");
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "control plane path {path}");
    }

    // Webhook Ingress rejects all non-POST methods on /webhooks/github and all other paths with 404.
    for (method, path) in [
        (reqwest::Method::GET, "/webhooks/github"),
        (reqwest::Method::PUT, "/webhooks/github"),
        (reqwest::Method::GET, "/api/v1/health"),
        (reqwest::Method::GET, "/"),
        (reqwest::Method::GET, "/v1/cache/health"),
    ] {
        let resp = server
            .client
            .request(method.clone(), server.webhook_url(path))
            .send()
            .await
            .expect("request failed");
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "webhook surface {method} {path}");
    }

    // Container Ingress rejects Control Plane and Webhook paths with 404.
    for (method, path) in [
        (reqwest::Method::GET, "/api/v1/health"),
        (reqwest::Method::GET, "/"),
        (reqwest::Method::POST, "/webhooks/github"),
    ] {
        let resp = server
            .client
            .request(method.clone(), server.container_url(path))
            .send()
            .await
            .expect("request failed");
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "container surface {method} {path}"
        );
    }
}

#[tokio::test]
async fn coordinated_graceful_shutdown_stops_all_three_listeners_and_supports_parallel_instances() {
    let (first, second) = tokio::join!(common::spawn_app(), common::spawn_app());
    assert_ne!(first.addrs.control_plane.port(), second.addrs.control_plane.port());
    assert_ne!(first.addrs.webhook.port(), second.addrs.webhook.port());
    assert_ne!(first.addrs.container.port(), second.addrs.container.port());

    let addrs = first.addrs;
    first.shutdown().await.expect("coordinated shutdown should succeed");

    // All three listeners of `first` should now refuse new connections.
    for addr in [addrs.control_plane, addrs.webhook, addrs.container] {
        let connect = tokio::net::TcpStream::connect(addr).await;
        assert!(
            connect.is_err(),
            "listener at {addr} should be closed after coordinated shutdown"
        );
    }

    // `second` continues serving unaffected.
    let still_up = second
        .client
        .get(second.control_url("/api/v1/health"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .send()
        .await
        .expect("second instance should still respond");
    assert_eq!(still_up.status(), StatusCode::OK);
    second.shutdown().await.expect("second shutdown should succeed");
}
