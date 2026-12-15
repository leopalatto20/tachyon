use laravel::prelude::*;
use serde_json::json;
use tachyon_shared::HealthResponse;

pub fn routes(route: &mut Router) {
    route.get("/version", async || Json(json!({ "laravel": laravel::VERSION })));
    route.get("/health", async || {
        Json(HealthResponse::ok("tachyon-server", env!("CARGO_PKG_VERSION")))
    });
}
