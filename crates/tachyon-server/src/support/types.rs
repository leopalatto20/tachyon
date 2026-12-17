use std::fmt;

use thiserror::Error;
use url::Url;

/// Return `Some(trimmed)` when `raw` contains at least one non-whitespace character.
#[must_use]
pub fn trim_non_empty(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|value| !value.is_empty())
}

/// A trimmed, guaranteed non-empty owned string.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NonEmptyString(String);

impl NonEmptyString {
    /// Trim `raw` and construct a `NonEmptyString`, returning `None` if blank.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| Self(trimmed.to_owned()))
    }

    /// Trim an optional string and construct a `NonEmptyString` if present and non-blank.
    #[must_use]
    pub fn parse_optional(raw: Option<&str>) -> Option<Self> {
        trim_non_empty(raw).map(|value| Self(value.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for NonEmptyString {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for NonEmptyString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Failure modes when parsing an [`HttpUrl`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidHttpUrl {
    #[error("must be a valid URL: {0}")]
    Malformed(String),
    #[error("must use http or https scheme")]
    UnsupportedScheme,
}

/// A parsed URL guaranteed to use the `http` or `https` scheme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpUrl(Url);

impl HttpUrl {
    /// Trim and parse `raw` as an `http://` or `https://` URL.
    pub fn parse(raw: &str) -> Result<Self, InvalidHttpUrl> {
        let parsed = Url::parse(raw.trim()).map_err(|err| InvalidHttpUrl::Malformed(err.to_string()))?;
        if parsed.scheme() != "https" && parsed.scheme() != "http" {
            return Err(InvalidHttpUrl::UnsupportedScheme);
        }
        Ok(Self(parsed))
    }

    #[must_use]
    pub fn as_url(&self) -> &Url {
        &self.0
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    #[must_use]
    pub fn origin(&self) -> String {
        self.0.origin().ascii_serialization()
    }

    #[must_use]
    pub fn into_string(self) -> String {
        self.0.into()
    }
}

impl fmt::Display for HttpUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::{HttpUrl, InvalidHttpUrl, NonEmptyString, trim_non_empty};

    #[test]
    fn non_empty_string_trims_and_rejects_blank() {
        assert_eq!(NonEmptyString::parse(""), None);
        assert_eq!(NonEmptyString::parse("   \t\n "), None);
        assert_eq!(
            NonEmptyString::parse("  tachyon-ci  ").map(NonEmptyString::into_inner),
            Some("tachyon-ci".to_owned())
        );
        assert_eq!(trim_non_empty(Some("  ")), None);
        assert_eq!(trim_non_empty(Some(" ok ")), Some("ok"));
    }

    #[test]
    fn http_url_accepts_http_and_https_only() {
        let https = HttpUrl::parse("  https://tachyon.tailnet.ts.net/webhooks/github ").expect("valid https");
        assert_eq!(https.origin(), "https://tachyon.tailnet.ts.net");
        assert_eq!(https.as_str(), "https://tachyon.tailnet.ts.net/webhooks/github");

        let http = HttpUrl::parse("http://127.0.0.1:8000/api/v1/health").expect("valid http");
        assert_eq!(http.origin(), "http://127.0.0.1:8000");

        assert_eq!(
            HttpUrl::parse("ftp://example.com/file"),
            Err(InvalidHttpUrl::UnsupportedScheme)
        );
        assert!(matches!(HttpUrl::parse("not a url"), Err(InvalidHttpUrl::Malformed(_))));
    }
}
