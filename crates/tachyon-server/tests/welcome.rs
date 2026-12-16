use laravel::testing::prelude::*;

#[laravel::test]
async fn the_welcome_page_renders() {
    let app = app::testing::configure()
        .with_envs([("TACHYON_TAILSCALE_ALLOWED_LOGINS", "alice@example.com")])
        .create();

    app.get("/")
        .header("Tailscale-User-Login", "alice@example.com")
        .await
        .assert_ok();
}
