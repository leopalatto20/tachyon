use std::net::{Ipv4Addr, SocketAddr};

use laravel::Application;
use laravel::console::{Console, clap};
use tokio::net::TcpListener;

use crate::config::surfaces::SurfacesConfig;
use crate::http::surfaces::{BoundListeners, bind_container_listener, bind_loopback_listener, build_surface_routers};
use crate::services::{DaemonOptions, run_supervised_daemon};

/// Serve Tachyon's three isolated trust-zone HTTP surfaces, embedded queue worker pool,
/// scheduler, and `OrphanReaper` in a single supervised daemon process.
#[derive(clap::Parser)]
#[command(name = "serve")]
pub struct Serve {
    /// Host address for the Control Plane listener (defaults to `TACHYON_CONTROL_PLANE_HOST` / `127.0.0.1`).
    #[arg(long, value_name = "ADDRESS")]
    host: Option<String>,

    /// Port for the Control Plane listener (defaults to `PORT` / `8000`).
    #[arg(long, value_name = "PORT")]
    port: Option<u16>,

    /// Port for the Webhook Ingress listener on `127.0.0.1` (defaults to `TACHYON_WEBHOOK_PORT` / `8001`).
    #[arg(long, value_name = "PORT")]
    webhook_port: Option<u16>,

    /// Explicit bind IP for the Container Ingress listener (defaults to `TACHYON_CACHE_BIND`, Docker bridge, or `127.0.0.1`).
    #[arg(long, value_name = "ADDRESS")]
    cache_bind: Option<String>,

    /// Port for the Container Ingress listener (defaults to `TACHYON_CACHE_PORT` / `8002`).
    #[arg(long, value_name = "PORT")]
    cache_port: Option<u16>,
}

#[laravel::console::command(long_running)]
impl Serve {
    async fn handle(self, app: &Application, console: &mut Console) -> laravel::Result<u8> {
        app.boot().await?;

        let surfaces = app.config().section::<SurfacesConfig>();

        let control_host = self.host.unwrap_or_else(|| surfaces.control_plane_host.clone());
        let control_port = self.port.unwrap_or(app.config().server.port);
        let webhook_port = self.webhook_port.unwrap_or(surfaces.webhook_port);
        let cache_bind = self.cache_bind.or_else(|| surfaces.cache_bind.clone());
        let cache_port = self.cache_port.unwrap_or(surfaces.cache_port);

        let control_plane = bind_loopback_listener(&control_host, control_port).await?;
        let webhook = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, webhook_port))).await?;
        let container = bind_container_listener(cache_bind.as_deref(), cache_port).await?;

        let listeners = BoundListeners {
            control_plane,
            webhook,
            container,
        };
        let addrs = listeners.local_addrs()?;
        let routers = build_surface_routers(app).await;
        let options = DaemonOptions::from_app(app);

        console.info(format!(
            "Tachyon surfaces running: control_plane=http://{}, webhook=http://{}, container=http://{}",
            addrs.control_plane, addrs.webhook, addrs.container
        ));

        run_supervised_daemon(app, listeners, routers, os_shutdown_signal(), options).await?;
        Ok(0)
    }
}

async fn os_shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            let _ = signal.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}
