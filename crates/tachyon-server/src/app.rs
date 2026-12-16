use laravel::foundation::ApplicationBuilder;
use laravel::{Application, inertia, model};

use crate::actions;
use crate::console::Serve;
use crate::http::middleware::{HandleInertiaRequests, tailscale_auth};
use crate::models::User;
use crate::routes;

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_migrations(migrations())
        .with_schema(laravel::db::schema!("database/schema"))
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
        .booted(|_| async { actions::bootstrap_local_node_if_ready().await })
}

pub fn create() -> Application {
    configure().create()
}
