use std::fs;
use std::path::{Path, PathBuf};

use laravel::config::database::{ConnectionConfig, Database, Source};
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

/// Ensure the parent directory exists for a writable, auto-created file-based SQLite default connection.
///
/// SQLite's `mode=rwc` creates the database file itself, but fails with `unable to open database file`
/// if any parent directory is missing (for example on a fresh checkout or a new data directory).
pub fn ensure_sqlite_parent_directories(database: &Database) -> laravel::Result<()> {
    let Some(connection) = database.connections.get(&database.default) else {
        return Ok(());
    };

    let Some(path) = sqlite_creatable_file_path(&connection.source) else {
        return Ok(());
    };

    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|err| {
            laravel::Error::msg(format!(
                "failed to create SQLite database directory `{}`: {err}",
                parent.display()
            ))
        })?;
    }

    Ok(())
}

fn sqlite_creatable_file_path(source: &Source) -> Option<PathBuf> {
    match source {
        Source::Sqlite(options) => {
            if options.in_memory
                || options.read_only
                || !options.create_if_missing
                || options.filename == Path::new(":memory:")
            {
                None
            } else {
                Some(options.filename.clone())
            }
        }
        Source::Url(raw) => sqlite_url_creatable_file_path(raw),
        _ => None,
    }
}

fn sqlite_url_creatable_file_path(raw: &str) -> Option<PathBuf> {
    let rest = raw.strip_prefix("sqlite:")?;
    let (path_part, query) = match rest.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (rest, None),
    };
    let path_part = path_part.strip_prefix("//").unwrap_or(path_part);
    if path_part.is_empty() || path_part == ":memory:" {
        return None;
    }

    let mut create_if_missing = false;
    let mut in_memory = false;

    if let Some(query) = query {
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            if key == "mode" {
                match value.as_ref() {
                    "rwc" => {
                        create_if_missing = true;
                        in_memory = false;
                    }
                    "ro" | "rw" => {
                        create_if_missing = false;
                        in_memory = false;
                    }
                    "memory" => {
                        create_if_missing = false;
                        in_memory = true;
                    }
                    _ => {}
                }
            }
        }
    }

    if in_memory || !create_if_missing {
        return None;
    }

    Some(PathBuf::from(path_part))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_creatable_sqlite_paths_only_when_rwc_file() {
        assert_eq!(
            sqlite_url_creatable_file_path(DEFAULT_SQLITE_URL),
            Some(PathBuf::from("storage/app/tachyon.sqlite"))
        );
        assert_eq!(
            sqlite_url_creatable_file_path("sqlite:///var/lib/tachyon/tachyon.sqlite?mode=rwc"),
            Some(PathBuf::from("/var/lib/tachyon/tachyon.sqlite"))
        );
        assert_eq!(
            sqlite_url_creatable_file_path("sqlite://storage/app/tachyon.sqlite?mode=ro"),
            None
        );
        assert_eq!(
            sqlite_url_creatable_file_path("sqlite://storage/app/tachyon.sqlite?mode=rw"),
            None
        );
        assert_eq!(sqlite_url_creatable_file_path("sqlite://:memory:?mode=rwc"), None);
        assert_eq!(
            sqlite_url_creatable_file_path("sqlite://storage/app/tachyon.sqlite?mode=memory"),
            None
        );
        assert_eq!(
            sqlite_url_creatable_file_path("postgres://postgres@127.0.0.1/tachyon"),
            None
        );
    }

    #[test]
    fn creates_missing_parent_directory_for_default_sqlite_connection() {
        let base = std::env::temp_dir().join(format!("tachyon-sqlite-dir-{}", uuid::Uuid::new_v4().simple()));
        let nested_db = base.join("nested").join("app").join("tachyon.sqlite");
        let url = format!("sqlite://{}?mode=rwc&journal_mode=wal", nested_db.display());

        let mut db = Database {
            default: "sqlite".into(),
            ..Database::default()
        };
        db.add_connection("sqlite", ConnectionConfig::new(url));

        ensure_sqlite_parent_directories(&db).expect("should create missing SQLite parent dir");
        assert!(nested_db.parent().unwrap().is_dir());

        let _ = fs::remove_dir_all(&base);
    }
}
