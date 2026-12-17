use std::sync::Arc;

use laravel::crypt::Encrypter;
use laravel::foundation::ApplicationBuilder;
use laravel::{Application, inertia, model};

use crate::actions;
use crate::config::github::GitHubConfig;
use crate::config::proxy::ProxyConfig;
use crate::console::{CachePrune, LogsPrune, Serve};
use crate::http::middleware::{HandleInertiaRequests, tailscale_auth};
use crate::models::User;
use crate::routes;
use crate::services::github::{GitHubClient, GitHubCredentialBroker, LiveWebhookSecret};
use crate::services::{
    BootFencer, CacheProxyHook, CacheService, DaemonRuntime, HostTelemetry, JobCancellationRegistry,
    JobContainerDriver, JobEventBroadcaster, LogService, ProxyCaService, ProxyHookChain, SlotReleaseNotifier,
};

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_migrations(migrations())
        .with_schema(laravel::db::schema!("database/schema"))
        .with_services(|app| {
            let events = JobEventBroadcaster::new();
            let slot_notifier = SlotReleaseNotifier::new();
            let proxy_ca = ProxyCaService::new();
            let runtime =
                DaemonRuntime::with_channels(events.clone(), slot_notifier.clone()).with_proxy_ca(proxy_ca.clone());
            app.instance(LiveWebhookSecret::new());
            app.instance(JobCancellationRegistry::new());
            app.instance(BootFencer::new());
            app.instance(events);
            app.instance(slot_notifier);
            app.instance(proxy_ca);
            app.instance(runtime);
            app.instance(JobContainerDriver::new());
            app.instance(HostTelemetry::new());
            app.singleton(async |app| {
                let runtime = (*app.resolve::<DaemonRuntime>().await?).clone();
                Ok(CacheService::from_config(app.config(), runtime))
            });
            app.singleton(async |app| {
                let runtime = (*app.resolve::<DaemonRuntime>().await?).clone();
                Ok(LogService::from_config(app.config(), runtime))
            });
            app.singleton(async |app| {
                Ok(crate::jobs::WorkflowContext {
                    cancellations: (*app.resolve::<JobCancellationRegistry>().await?).clone(),
                    fencer: (*app.resolve::<BootFencer>().await?).clone(),
                    runtime: (*app.resolve::<DaemonRuntime>().await?).clone(),
                    drivers: (*app.resolve::<JobContainerDriver>().await?).clone(),
                    logs: (*app.resolve::<LogService>().await?).clone(),
                })
            });
            app.singleton(async |app| {
                let cache = (*app.resolve::<CacheService>().await?).clone();
                let logs = (*app.resolve::<LogService>().await?).clone();
                Ok(ProxyHookChain::new()
                    .with_hook(Arc::new(CacheProxyHook::new(cache)))
                    .with_hook(Arc::new(logs.proxy_hook())))
            });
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
            commands.add::<CachePrune>();
            commands.add::<LogsPrune>();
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
            if let Ok(encrypter) = Encrypter::from_config(&app.config().app) {
                let proxy_config = app.config().section::<ProxyConfig>();
                let ca_dir = proxy_config.ca_dir_path(&app.config().app.base_path);
                let proxy_ca = app.resolve::<ProxyCaService>().await?;
                proxy_ca
                    .initialize(
                        &ca_dir,
                        &encrypter,
                        proxy_config.effective_leaf_cache_capacity(),
                        proxy_config.leaf_ttl(),
                    )
                    .map_err(|err| laravel::Error::msg(format!("failed to initialize local proxy Root CA: {err}")))?;
            } else {
                tracing::warn!("APP_KEY is not configured; local proxy Root CA will remain uninitialized");
            }
            actions::bootstrap_local_node_if_ready().await?;
            let live_secret = app.resolve::<LiveWebhookSecret>().await?;
            actions::reload_live_webhook_secret_if_ready(&live_secret).await
        })
}

pub fn create() -> Application {
    configure().create()
}
