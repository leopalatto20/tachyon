// Integration test helper module (compiled only for `tests/*`).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::net::SocketAddr;

use tokio::net::TcpListener;
use tokio::sync::oneshot;

/// Parallel-safe black-box HTTP test server bound to an ephemeral loopback port.
pub struct TestApp {
    pub addr: SocketAddr,
    pub base_url: String,
    pub client: reqwest::Client,
    shutdown: Option<oneshot::Sender<()>>,
}

impl TestApp {
    #[must_use]
    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }
}

impl Drop for TestApp {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

/// Boot an isolated `tachyon-server` instance on `127.0.0.1:0`.
pub async fn spawn_app() -> TestApp {
    let application = app::testing::create();
    application
        .boot()
        .await
        .expect("tachyon-server test application failed to boot");

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("failed to bind ephemeral loopback port");
    let addr = listener.local_addr().expect("failed to read bound ephemeral address");

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let router = application.into_router();

    tokio::spawn(async move {
        let server = axum::serve(listener, router).with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
        });
        let _ = server.await;
    });

    TestApp {
        addr,
        base_url: format!("http://{addr}"),
        client: reqwest::Client::new(),
        shutdown: Some(shutdown_tx),
    }
}
