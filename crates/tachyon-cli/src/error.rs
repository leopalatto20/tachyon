use std::fmt;
use std::path::PathBuf;

use tachyon_shared::{ApiErrorCode, ApiErrorResponse};
use thiserror::Error;

/// Semantic process exit codes for the Tachyon CLI.
pub const EXIT_SUCCESS: u8 = 0;
pub const EXIT_OPERATIONAL_ERROR: u8 = 1;
pub const EXIT_USAGE_OR_CONFIG_ERROR: u8 = 2;
pub const EXIT_POLL_TIMEOUT: u8 = 3;

#[derive(Debug, Error)]
pub enum CliError {
    #[error("{0}")]
    Usage(String),

    #[error("no Tachyon host configured; pass `--host <url>`, set `TACHYON_HOST`, or run `tachyon connect <url>`")]
    MissingHost,

    #[error("invalid server URL `{url}`: {reason}")]
    InvalidUrl { url: String, reason: String },

    #[error("invalid config file `{}`: {reason}", path.display())]
    InvalidConfig { path: PathBuf, reason: String },

    #[error("could not determine config directory (set `XDG_CONFIG_HOME` or `HOME`)")]
    MissingConfigDir,

    #[error("failed to read or write config `{}`: {source}", path.display())]
    ConfigIo {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("{}", format_api_error(*.code, message, details.as_deref()))]
    Api {
        status: u16,
        code: ApiErrorCode,
        message: String,
        details: Option<String>,
    },

    #[error("server returned HTTP {status} from `{url}`{}", format_body_suffix(body.as_deref()))]
    UnexpectedStatus {
        url: String,
        status: u16,
        body: Option<String>,
    },

    #[error("failed to build HTTP client: {0}")]
    HttpClient(#[source] reqwest::Error),

    #[error("request to `{url}` failed: {source}")]
    RequestFailed {
        url: String,
        #[source]
        source: reqwest::Error,
    },

    #[error("failed to decode server response from `{url}`: {source}")]
    InvalidResponse {
        url: String,
        #[source]
        source: reqwest::Error,
    },

    #[error("SSE stream error from `{url}`: {reason}")]
    StreamError { url: String, reason: String },

    #[error("failed to read file `{}`: {source}", path.display())]
    FileRead {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to write file `{}`: {source}", path.display())]
    FileWrite {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to serialize output: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("failed to write output: {0}")]
    Io(#[from] std::io::Error),
}

impl CliError {
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(_)
            | Self::MissingHost
            | Self::InvalidUrl { .. }
            | Self::InvalidConfig { .. }
            | Self::MissingConfigDir => EXIT_USAGE_OR_CONFIG_ERROR,
            Self::ConfigIo { .. }
            | Self::Api { .. }
            | Self::UnexpectedStatus { .. }
            | Self::HttpClient(_)
            | Self::RequestFailed { .. }
            | Self::InvalidResponse { .. }
            | Self::StreamError { .. }
            | Self::FileRead { .. }
            | Self::FileWrite { .. }
            | Self::Serialization(_)
            | Self::Io(_) => EXIT_OPERATIONAL_ERROR,
        }
    }

    #[must_use]
    pub fn from_api_response(status: u16, payload: ApiErrorResponse) -> Self {
        Self::Api {
            status,
            code: payload.code,
            message: payload.message,
            details: payload.details,
        }
    }
}

fn format_api_error(code: ApiErrorCode, message: &str, details: Option<&str>) -> String {
    let code_label = api_error_code_label(code);
    match details.map(str::trim).filter(|s| !s.is_empty()) {
        Some(details) => format!("{code_label}: {message} ({details})"),
        None => format!("{code_label}: {message}"),
    }
}

fn format_body_suffix(body: Option<&str>) -> String {
    match body.map(str::trim).filter(|s| !s.is_empty()) {
        Some(snippet) => format!(": {snippet}"),
        None => String::new(),
    }
}

#[must_use]
pub const fn api_error_code_label(code: ApiErrorCode) -> &'static str {
    match code {
        ApiErrorCode::InvalidRequest => "invalid_request",
        ApiErrorCode::Unauthenticated => "unauthenticated",
        ApiErrorCode::Forbidden => "forbidden",
        ApiErrorCode::NotFound => "not_found",
        ApiErrorCode::Conflict => "conflict",
        ApiErrorCode::Internal => "internal",
    }
}

/// Write a diagnostic error line to `err` (always on `stderr`).
pub fn write_error(err: &mut impl std::io::Write, error: &CliError) -> fmt::Result {
    let _ = writeln!(err, "error: {error}");
    Ok(())
}
