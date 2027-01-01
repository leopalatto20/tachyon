use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use url::Url;

use crate::error::CliError;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Parsed Control Plane base URL guaranteed to use `http://` or `https://`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerUrl(String);

impl ServerUrl {
    pub fn parse(raw: &str) -> Result<Self, CliError> {
        let trimmed = raw.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return Err(CliError::InvalidUrl {
                url: raw.to_owned(),
                reason: "URL cannot be empty".to_owned(),
            });
        }
        let parsed = Url::parse(trimmed).map_err(|err| CliError::InvalidUrl {
            url: raw.to_owned(),
            reason: err.to_string(),
        })?;
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(CliError::InvalidUrl {
                url: raw.to_owned(),
                reason: "expected an http:// or https:// URL".to_owned(),
            });
        }
        if parsed.host_str().is_none() {
            return Err(CliError::InvalidUrl {
                url: raw.to_owned(),
                reason: "URL must include a host".to_owned(),
            });
        }
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(CliError::InvalidUrl {
                url: raw.to_owned(),
                reason: "URL must not include a query string or fragment".to_owned(),
            });
        }
        Ok(Self(trimmed.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn endpoint(&self, path: &str) -> String {
        format!("{}{path}", self.0)
    }

    pub fn url_with_query(&self, path: &str, params: &[(&str, String)]) -> Result<String, CliError> {
        let base = self.endpoint(path);
        if params.is_empty() {
            return Ok(base);
        }
        let mut parsed = Url::parse(&base).map_err(|err| CliError::InvalidUrl {
            url: base,
            reason: err.to_string(),
        })?;
        {
            let mut pairs = parsed.query_pairs_mut();
            for (key, value) in params {
                pairs.append_pair(key, value);
            }
        }
        Ok(parsed.into())
    }
}

/// Snapshot of environment variables relevant to CLI configuration and output.
#[derive(Debug, Clone, Default)]
pub struct CliEnv {
    pub tachyon_host: Option<String>,
    pub xdg_config_home: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub no_color: Option<String>,
    pub ssh_connection: Option<String>,
    pub ssh_tty: Option<String>,
    pub display: Option<String>,
    pub wayland_display: Option<String>,
}

impl CliEnv {
    #[must_use]
    pub fn from_process() -> Self {
        Self {
            tachyon_host: std::env::var("TACHYON_HOST").ok(),
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            home: std::env::var_os("HOME").filter(|v| !v.is_empty()).map(PathBuf::from),
            no_color: std::env::var("NO_COLOR").ok(),
            ssh_connection: std::env::var("SSH_CONNECTION").ok(),
            ssh_tty: std::env::var("SSH_TTY").ok(),
            display: std::env::var("DISPLAY").ok(),
            wayland_display: std::env::var("WAYLAND_DISPLAY").ok(),
        }
    }

    /// Resolve the XDG config file path: `$XDG_CONFIG_HOME/tachyon/config.toml`
    /// or `$HOME/.config/tachyon/config.toml`.
    #[must_use]
    pub fn config_path(&self) -> Option<PathBuf> {
        if let Some(xdg) = self.xdg_config_home.as_ref() {
            return Some(xdg.join("tachyon").join("config.toml"));
        }
        self.home
            .as_ref()
            .map(|home| home.join(".config").join("tachyon").join("config.toml"))
    }

    /// Whether `NO_COLOR` is set to a non-empty value (per https://no-color.org/).
    #[must_use]
    pub fn no_color_enabled(&self) -> bool {
        self.no_color.as_deref().is_some_and(|v| !v.is_empty())
    }

    /// Whether the CLI appears to be running inside an SSH session.
    #[must_use]
    pub fn is_ssh_session(&self) -> bool {
        self.ssh_connection.as_deref().is_some_and(|v| !v.trim().is_empty())
            || self.ssh_tty.as_deref().is_some_and(|v| !v.trim().is_empty())
    }

    /// Whether launching a local desktop browser is unlikely to succeed (SSH or headless Linux).
    #[must_use]
    pub fn is_headless(&self) -> bool {
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let has_display = self.display.as_deref().is_some_and(|v| !v.trim().is_empty());
            let has_wayland = self.wayland_display.as_deref().is_some_and(|v| !v.trim().is_empty());
            self.is_ssh_session() || (!has_display && !has_wayland)
        }
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        {
            self.is_ssh_session()
        }
    }
}

/// Resolve the Tachyon host URL according to strict precedence:
/// `--host` > `TACHYON_HOST` > XDG config file (`config.toml`).
///
/// Returns `Ok(None)` when unconfigured so offline commands (`version`, `repo doctor`) work.
pub fn resolve_host(cli_host: Option<&str>, env: &CliEnv) -> Result<Option<ServerUrl>, CliError> {
    if let Some(raw) = cli_host {
        return ServerUrl::parse(raw).map(Some);
    }

    if let Some(raw) = env.tachyon_host.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return ServerUrl::parse(raw).map(Some);
    }

    let Some(path) = env.config_path() else {
        return Ok(None);
    };
    load_host_from_file(&path)
}

/// Read `host = "..."` from a TOML config file if it exists.
pub fn load_host_from_file(path: &Path) -> Result<Option<ServerUrl>, CliError> {
    let contents = match fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(CliError::ConfigIo {
                path: path.to_path_buf(),
                source,
            });
        }
    };

    let host = parse_host_from_toml(&contents).map_err(|reason| CliError::InvalidConfig {
        path: path.to_path_buf(),
        reason,
    })?;

    match host {
        Some(raw) => ServerUrl::parse(&raw).map(Some),
        None => Ok(None),
    }
}

/// Persist `host = "<url>"` atomically via write-temp-rename with `0600` permissions on Unix.
pub fn save_host_atomically(path: &Path, server: &ServerUrl) -> Result<(), CliError> {
    let parent = path.parent().ok_or_else(|| CliError::InvalidConfig {
        path: path.to_path_buf(),
        reason: "config path has no parent directory".to_owned(),
    })?;

    fs::create_dir_all(parent).map_err(|source| CliError::ConfigIo {
        path: parent.to_path_buf(),
        source,
    })?;

    let payload = format!("host = \"{}\"\n", escape_toml_string(server.as_str()));
    let pid = std::process::id();
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".config.toml.tmp.{pid}.{seq}"));

    let write_result = write_private_file(&tmp_path, payload.as_bytes());
    if let Err(source) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(CliError::ConfigIo { path: tmp_path, source });
    }

    if let Err(source) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CliError::ConfigIo {
            path: path.to_path_buf(),
            source,
        });
    }

    Ok(())
}

fn write_private_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    let mut file = options.open(path)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }

    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn escape_toml_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            other => escaped.push(other),
        }
    }
    escaped
}

fn parse_host_from_toml(contents: &str) -> Result<Option<String>, String> {
    let mut in_root_table = true;
    let mut found_host = None;

    for (index, raw_line) in contents.lines().enumerate() {
        let line_no = index + 1;
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            if !line.ends_with(']') {
                return Err(format!("line {line_no}: unclosed table header"));
            }
            in_root_table = false;
            continue;
        }
        let Some((key, raw_value)) = line.split_once('=') else {
            return Err(format!("line {line_no}: expected `key = value`"));
        };
        let key = key.trim();
        if !in_root_table || key != "host" {
            continue;
        }
        let value = parse_toml_string(raw_value.trim()).map_err(|err| format!("line {line_no}: {err}"))?;
        found_host = Some(value);
    }

    Ok(found_host)
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;

    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            match ch {
                '\\' => escaped = true,
                '"' => in_double = false,
                _ => {}
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return &line[..idx],
                _ => {}
            }
        }
    }
    line
}

fn parse_toml_string(raw: &str) -> Result<String, String> {
    if let Some(inner) = raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        if inner.contains('\'') {
            return Err("unexpected single quote inside literal string".to_owned());
        }
        return Ok(inner.to_owned());
    }
    let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return Err("expected a quoted string value".to_owned());
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            return Err("unescaped quote inside double-quoted string".to_owned());
        }
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(other) => return Err(format!("unsupported escape `\\{other}`")),
                None => return Err("dangling escape at end of string".to_owned()),
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_precedence_prefers_cli_then_env_then_config() {
        let dir = std::env::temp_dir().join(format!("tachyon-cli-cfg-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cfg_path = dir.join("tachyon").join("config.toml");

        let from_file = ServerUrl::parse("https://file.ts.net").unwrap();
        save_host_atomically(&cfg_path, &from_file).unwrap();

        let env_with_both = CliEnv {
            tachyon_host: Some("https://env.ts.net".to_owned()),
            xdg_config_home: Some(dir.clone()),
            ..CliEnv::default()
        };

        assert_eq!(
            resolve_host(Some("https://flag.ts.net/"), &env_with_both)
                .unwrap()
                .unwrap()
                .as_str(),
            "https://flag.ts.net"
        );
        assert_eq!(
            resolve_host(None, &env_with_both).unwrap().unwrap().as_str(),
            "https://env.ts.net"
        );

        let env_file_only = CliEnv {
            xdg_config_home: Some(dir.clone()),
            ..CliEnv::default()
        };
        assert_eq!(
            resolve_host(None, &env_file_only).unwrap().unwrap().as_str(),
            "https://file.ts.net"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_host_returns_none_when_unconfigured() {
        let dir = std::env::temp_dir().join(format!("tachyon-cli-missing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let env = CliEnv {
            xdg_config_home: Some(dir),
            ..CliEnv::default()
        };
        assert_eq!(resolve_host(None, &env).unwrap(), None);
    }

    #[test]
    fn toml_parser_handles_comments_and_quotes() {
        let raw = r#"
# Tachyon CLI configuration
host = "https://tachyon.tailnet.ts.net" # inline comment
[other]
host = "https://ignored.example.com"
"#;
        assert_eq!(
            parse_host_from_toml(raw).unwrap().as_deref(),
            Some("https://tachyon.tailnet.ts.net")
        );
    }
}
