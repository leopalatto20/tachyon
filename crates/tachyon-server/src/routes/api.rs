use laravel::prelude::*;
use serde_json::json;
use tachyon_shared::HealthResponse;

use crate::http::handlers::{github_manifest, github_setup, github_status};

pub fn routes(route: &mut Router) {
    route.get("/version", async || Json(json!({ "laravel": laravel::VERSION })));
    route.get("/health", async || {
        Json(HealthResponse::ok("tachyon-server", env!("CARGO_PKG_VERSION")))
    });

    route.get("/github/status", github_status::show);
    route.post("/github/setup", github_setup::store);
    route.post("/github/manifest", github_manifest::store);
    route.get("/github/manifest/callback", github_manifest::callback_get);
    route.post("/github/manifest/callback", github_manifest::callback_post);
}
