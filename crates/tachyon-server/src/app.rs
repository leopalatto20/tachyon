use laravel::crypt::Encrypter;
use laravel::foundation::ApplicationBuilder;
use laravel::{Application, inertia, model};

use crate::actions;
use crate::config::github::GitHubConfig;
use crate::console::Serve;
use crate::http::middleware::{HandleInertiaRequests, tailscale_auth};
use crate::models::User;
use crate::routes;
use crate::services::github::{GitHubClient, GitHubCredentialBroker, LiveWebhookSecret};
use crate::services::{
    BootFencer, DaemonRuntime, JobCancellationRegistry, JobContainerDriver, JobEventBroadcaster, SlotReleaseNotifier,
};

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_migrations(migrations())
        .with_schema(laravel::db::schema!("database/schema"))
        .with_services(|app| {
            let events = JobEventBroadcaster::new();
            let slot_notifier = SlotReleaseNotifier::new();
            let runtime = DaemonRuntime::with_channels(events.clone(), slot_notifier.clone());
            app.instance(LiveWebhookSecret::new());
            app.instance(JobCancellationRegistry::new());
            app.instance(BootFencer::new());
            app.instance(events);
            app.instance(slot_notifier);
            app.instance(runtime);
            app.instance(JobContainerDriver::new());
            app.singleton(async |app| {
                let github_config = app.config().section::<GitHubConfig>();
                let client = GitHubClient::new(
                    &github_config.normalized_api_base_url(),
                    github_config.max_rate_limit_retries,
                    github_config.max_retry_after_duration(),
                )
                .map_err(|err| laravel::Error::msg(err.to_string()))?;
                let live_secret = (*app.resolve::<LiveWebhookSecret>().await?).clone();
                let encrypter = Encrypter::from_config(&app.config().app).ok();

                Ok(GitHubCredentialBroker::new(
                    client,
                    encrypter,
                    live_secret,
                    github_config.refresh_ahead_duration(),
                ))
            });
        })
        .with_commands(|commands, _| {
            commands.add::<Serve>();
        })
        .with_auth(|auth, _| {
            auth.session::<model::Users<User>>();
        })
        .with_routing(|routing, _| {
            routing
                .web(routes::web::routes)
                .api(routes::api::routes)
                .api_prefix("/api/v1")
                .channels(routes::channels::routes)
                .health("/up");
        })
        .with_middleware(|middleware, _| {
            middleware
                .web(|web| {
                    web.prepend(tailscale_auth)
                        .append(inertia::middleware(HandleInertiaRequests));
                })
                .api(|api| {
                    api.prepend(tailscale_auth);
                });
        })
        .booted(|app| async move {
            crate::config::database::ensure_sqlite_parent_directories(&app.config().database)?;
            actions::bootstrap_local_node_if_ready().await?;
            let live_secret = app.resolve::<LiveWebhookSecret>().await?;
            actions::reload_live_webhook_secret_if_ready(&live_secret).await
        })
}

pub fn create() -> Application {
    configure().create()
}
