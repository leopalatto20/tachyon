use laravel::inertia::{self, Page};

/// `GET /` — Live overview page.
pub async fn live() -> Page {
    inertia::render("Live", ())
}

/// `GET /runs` — Workflow runs page.
pub async fn runs() -> Page {
    inertia::render("Runs", ())
}

/// `GET /repos` — Repositories page.
pub async fn repos() -> Page {
    inertia::render("Repos", ())
}

/// `GET /host` — Host telemetry and admission control page.
pub async fn host() -> Page {
    inertia::render("Host", ())
}
