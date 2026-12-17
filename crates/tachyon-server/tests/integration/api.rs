use laravel::testing::prelude::*;

#[laravel::test]
async fn the_api_reports_laravels_version() {
    let app = app::testing::configure()
        .with_envs([("TACHYON_TAILSCALE_ALLOWED_LOGINS", "alice@example.com")])
        .create();

    app.get("/api/v1/version")
        .header("Tailscale-User-Login", "alice@example.com")
        .await
        .assert_ok()
        .assert_json(json!({ "laravel": laravel::VERSION }));
}
