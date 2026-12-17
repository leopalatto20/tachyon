use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http::{HeaderMap, HeaderName, header};

use crate::http::middleware::CacheJobTokenError;

/// Username injected into `HTTPS_PROXY=http://tachyon:<token>@host.docker.internal:<port>`.
pub const PROXY_BASIC_USERNAME: &str = "tachyon";

/// Standard RFC 9110 §7.6.1 hop-by-hop headers (plus legacy `Proxy-Connection`) that must never
/// be forwarded across a bumped proxy boundary.
const HOP_BY_HOP_HEADERS: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Extract a `CacheJobToken` from a single `Proxy-Authorization: Basic <base64(user:token)>` header.
///
/// Accepts `tachyon:<token>` (or `:<token>`), rejecting missing, duplicate, non-Basic, or malformed
/// credentials so `CONNECT` always fails closed with `407 Proxy Authentication Required`.
pub fn extract_proxy_basic_token(headers: &HeaderMap) -> Result<String, CacheJobTokenError> {
    let mut values = headers.get_all(header::PROXY_AUTHORIZATION).iter();
    let Some(first) = values.next() else {
        return Err(CacheJobTokenError::MissingCredentials);
    };
    if values.next().is_some() {
        return Err(CacheJobTokenError::MalformedHeader);
    }

    let raw = first.to_str().map_err(|_| CacheJobTokenError::MalformedHeader)?;
    let (scheme, encoded) = raw.split_once(' ').ok_or(CacheJobTokenError::MalformedHeader)?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return Err(CacheJobTokenError::MalformedHeader);
    }

    let trimmed = encoded.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(CacheJobTokenError::MalformedHeader);
    }

    let decoded_bytes = STANDARD
        .decode(trimmed.as_bytes())
        .map_err(|_| CacheJobTokenError::MalformedHeader)?;
    let decoded = String::from_utf8(decoded_bytes).map_err(|_| CacheJobTokenError::MalformedHeader)?;
    let (username, password) = decoded.split_once(':').ok_or(CacheJobTokenError::MalformedHeader)?;

    if !username.is_empty() && username != PROXY_BASIC_USERNAME {
        return Err(CacheJobTokenError::InvalidToken);
    }
    if password.is_empty() || password.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(CacheJobTokenError::MalformedHeader);
    }

    Ok(password.to_owned())
}

/// Strip RFC 9110 §7.6.1 hop-by-hop headers (including `Proxy-Authorization` and any headers named
/// in `Connection`) while preserving all end-to-end headers (including GitHub's `Authorization` JWT).
pub fn strip_hop_by_hop_headers(headers: &mut HeaderMap) {
    let connection_tokens: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|raw| raw.split(','))
        .filter_map(|token| HeaderName::from_bytes(token.trim().as_bytes()).ok())
        .collect();

    for name in connection_tokens {
        headers.remove(name);
    }

    for &name in HOP_BY_HOP_HEADERS {
        headers.remove(name);
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use http::{HeaderMap, HeaderValue, header};

    use crate::http::middleware::CacheJobTokenError;

    use super::{extract_proxy_basic_token, strip_hop_by_hop_headers};

    #[test]
    fn extracts_basic_proxy_token_and_rejects_malformed_or_wrong_user() {
        let mut headers = HeaderMap::new();
        assert_eq!(
            extract_proxy_basic_token(&headers),
            Err(CacheJobTokenError::MissingCredentials)
        );

        let valid = format!("Basic {}", STANDARD.encode("tachyon:tok.sig"));
        headers.insert(
            header::PROXY_AUTHORIZATION,
            HeaderValue::from_str(&valid).expect("header"),
        );
        assert_eq!(extract_proxy_basic_token(&headers), Ok("tok.sig".to_owned()));

        // Duplicate headers fail closed.
        headers.append(
            header::PROXY_AUTHORIZATION,
            HeaderValue::from_str(&valid).expect("header"),
        );
        assert_eq!(
            extract_proxy_basic_token(&headers),
            Err(CacheJobTokenError::MalformedHeader)
        );

        // Wrong username fails closed.
        let mut wrong_user = HeaderMap::new();
        let bad = format!("Basic {}", STANDARD.encode("mallory:tok.sig"));
        wrong_user.insert(
            header::PROXY_AUTHORIZATION,
            HeaderValue::from_str(&bad).expect("header"),
        );
        assert_eq!(
            extract_proxy_basic_token(&wrong_user),
            Err(CacheJobTokenError::InvalidToken)
        );

        // Bearer scheme rejected on Basic CONNECT auth.
        let mut bearer = HeaderMap::new();
        bearer.insert(header::PROXY_AUTHORIZATION, HeaderValue::from_static("Bearer tok.sig"));
        assert_eq!(
            extract_proxy_basic_token(&bearer),
            Err(CacheJobTokenError::MalformedHeader)
        );
    }

    #[test]
    fn strips_hop_by_hop_and_connection_nominated_headers_while_preserving_authorization_jwt() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer github-actions-jwt"),
        );
        headers.insert(
            header::PROXY_AUTHORIZATION,
            HeaderValue::from_static("Basic dGFjaHlvbjp0b2s="),
        );
        headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive, x-custom-hop"));
        headers.insert("x-custom-hop", HeaderValue::from_static("drop-me"));
        headers.insert("proxy-connection", HeaderValue::from_static("keep-alive"));
        headers.insert(header::TRANSFER_ENCODING, HeaderValue::from_static("chunked"));
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));

        strip_hop_by_hop_headers(&mut headers);

        assert_eq!(
            headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()),
            Some("Bearer github-actions-jwt")
        );
        assert_eq!(
            headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
        assert!(!headers.contains_key(header::PROXY_AUTHORIZATION));
        assert!(!headers.contains_key(header::CONNECTION));
        assert!(!headers.contains_key("x-custom-hop"));
        assert!(!headers.contains_key("proxy-connection"));
        assert!(!headers.contains_key(header::TRANSFER_ENCODING));
    }
}
