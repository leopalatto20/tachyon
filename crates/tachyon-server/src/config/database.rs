use laravel::config::database::{ConnectionConfig, Database};
use laravel::config::{self, Env};

const DEFAULT_SQLITE_URL: &str =
    "sqlite://storage/app/tachyon.sqlite?mode=rwc&journal_mode=wal&synchronous=normal&busy_timeout=5000";

#[config::section]
fn database(env: &Env) -> Database {
    let mut database = Database::from_env(env);
    database.default = env.get("DB_CONNECTION").unwrap_or_else(|| "sqlite".into());

    database
        .add_connection(
            "sqlite",
            ConnectionConfig::new(DEFAULT_SQLITE_URL).initialize("PRAGMA foreign_keys = ON"),
        )
        .apply_env(env);

    database
}
