use laravel::inertia::{self, Props, props};
use laravel::prelude::*;

use crate::actions::control_plane::host::shared_node_status;
use crate::http::middleware::TailscaleIdentity;

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let tailscale_user = request.extension::<TailscaleIdentity>().cloned();
        let node_status = shared_node_status().await;

        Ok(props! {
            name => laravel::config().app.name.clone(),
            status => request.session().ok().and_then(|session| session.get::<String>("status")),
            tailscaleUser => tailscale_user,
            nodeStatus => node_status,
        })
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}
