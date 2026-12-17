use laravel::Application;
use laravel::foundation::ApplicationBuilder;

/// Create a fresh application for tests, reading `.env.testing` or `.env` with the overrides below.
pub fn create() -> Application {
    configure().create()
}

pub fn configure() -> ApplicationBuilder {
    configure_without_refresh().refresh_database()
}

pub fn configure_without_refresh() -> ApplicationBuilder {
    let proxy_ca_dir = std::env::temp_dir()
        .join(format!("tachyon-testing-ca-{}", uuid::Uuid::new_v4()))
        .display()
        .to_string();

    crate::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_ENV", "testing"),
            ("APP_DEBUG", "true"),
            ("BCRYPT_ROUNDS", "4"),
            ("BROADCAST_CONNECTION", "discard"),
            ("CACHE_STORE", "memory"),
            ("DB_CONNECTION", "sqlite"),
            (
                "DATABASE_URL",
                "sqlite://storage/app/testing.sqlite?mode=rwc&journal_mode=wal&synchronous=normal&busy_timeout=5000",
            ),
            ("FEATURE_STORE", "memory"),
            ("INERTIA_SSR", "false"),
            ("MAIL_MAILER", "log"),
            ("OTEL_SDK_DISABLED", "true"),
            ("QUEUE_CONNECTION", "sync"),
            ("SEARCH_ENGINE", "database"),
            ("SESSION_DRIVER", "memory"),
            ("SMS_SENDER", "log"),
            ("WORKFLOW_STORE", "memory"),
        ])
        .with_env("TACHYON_PROXY_CA_DIR", proxy_ca_dir)
}
