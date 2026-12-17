use laravel::prelude::*;
use serde_json::json;
use tachyon_shared::HealthResponse;

use crate::http::handlers::{
    cache, github_manifest, github_setup, github_status, host_drains, host_resumes, host_status, job_cancellations,
    job_logs, poll, repositories, repository_pauses, repository_resumes, run_lookups, run_reruns, runs,
};

pub fn routes(route: &mut Router) {
    route.get("/version", async || Json(json!({ "laravel": laravel::VERSION })));
    route.get("/health", async || {
        Json(HealthResponse::ok("tachyon-server", env!("CARGO_PKG_VERSION")))
    });

    route.get("/github/status", github_status::show);
    route.post("/github/setup", github_setup::store);
    route.post("/github/manifest", github_manifest::store);
    route.get("/github/manifest/{state}/form", github_manifest::form);
    route.get("/github/manifest/callback", github_manifest::callback_get);
    route.post("/github/manifest/callback", github_manifest::callback_post);

    route.get("/repos", repositories::index);
    route.post("/repos", repositories::store);
    route.patch("/repos/{id}", repositories::update);
    route.delete("/repos/{id}", repositories::destroy);
    route.post("/repos/{id}/pause", repository_pauses::store);
    route.post("/repos/{id}/resume", repository_resumes::store);

    route.get("/cache", cache::show);
    route.post("/cache/prune", cache::prune);

    route.get("/jobs/{id}/logs", job_logs::show);
    route.get("/jobs/{id}/logs/stream", job_logs::stream);
    route.post("/jobs/{id}/cancel", job_cancellations::store);

    route.get("/poll", poll::show);
    route.get("/runs", runs::index);
    route.get("/runs/lookup", run_lookups::show);
    route.post("/runs/{id}/rerun", run_reruns::store);

    route.get("/host/status", host_status::show);
    route.post("/host/drain", host_drains::store);
    route.post("/host/resume", host_resumes::store);
}
