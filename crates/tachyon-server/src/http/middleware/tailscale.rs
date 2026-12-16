use std::collections::BTreeSet;
use std::net::SocketAddr;

use axum::extract::ConnectInfo;
use http::{HeaderMap, StatusCode};
use laravel::config::Section;
use laravel::http::{Next, middleware};
use laravel::prelude::*;
use tachyon_shared::{ApiErrorCode, ApiErrorResponse};

use crate::config::surfaces::SurfacesConfig;

/// Trusted IAP identity header injected by Tailscale Serve.
pub const TAILSCALE_USER_LOGIN_HEADER: &str = "tailscale-user-login";

/// Authenticated Tailscale user identity attached to Control Plane request extensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleIdentity {
    pub login: String,
    pub bypassed: bool,
}

/// Evaluation policy for `TailscaleAuth`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleAuthPolicy {
    pub allowed_logins: BTreeSet<String>,
    pub dev_bypass: bool,
    pub dev_login: String,
    pub is_production: bool,
}

impl TailscaleAuthPolicy {
    #[must_use]
    pub fn from_config(config: &SurfacesConfig, is_production: bool) -> Self {
        Self {
            allowed_logins: config.normalized_tailscale_allowlist(),
            dev_bypass: config.tailscale_dev_bypass,
            dev_login: config.normalized_dev_login(),
            is_production,
        }
    }
}

/// Failure modes for `TailscaleAuth` (all fail closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TailscaleAuthError {
    MissingHeader,
    DuplicateHeader,
    InvalidHeader,
    Forbidden,
}

impl TailscaleAuthError {
    #[must_use]
    pub fn status_and_payload(self) -> (StatusCode, ApiErrorResponse) {
        match self {
            Self::MissingHeader => (
                StatusCode::UNAUTHORIZED,
                ApiErrorResponse::new(ApiErrorCode::Unauthenticated, "missing Tailscale-User-Login header"),
            ),
            Self::DuplicateHeader => (
                StatusCode::UNAUTHORIZED,
                ApiErrorResponse::new(
                    ApiErrorCode::Unauthenticated,
                    "multiple Tailscale-User-Login headers are not allowed",
                ),
            ),
            Self::InvalidHeader => (
                StatusCode::UNAUTHORIZED,
                ApiErrorResponse::new(ApiErrorCode::Unauthenticated, "invalid Tailscale-User-Login header"),
            ),
            Self::Forbidden => (
                StatusCode::FORBIDDEN,
                ApiErrorResponse::new(ApiErrorCode::Forbidden, "Tailscale identity is not authorized"),
            ),
        }
    }
}

/// Authenticate a Control Plane request against the Tailscale IAP policy.
///
/// - Requires exactly one `Tailscale-User-Login` header matching the normalized allowlist.
/// - Empty allowlists fail closed.
/// - Explicit dev bypass is honored only when enabled in config, not in production,
///   and the peer address from `ConnectInfo<SocketAddr>` is loopback.
pub fn authenticate_tailscale_request(
    policy: &TailscaleAuthPolicy,
    headers: &HeaderMap,
    peer_addr: Option<SocketAddr>,
) -> Result<TailscaleIdentity, TailscaleAuthError> {
    let mut values = headers.get_all(TAILSCALE_USER_LOGIN_HEADER).iter();

    let Some(first) = values.next() else {
        if policy.dev_bypass
            && !policy.is_production
            && peer_addr.is_some_and(|addr| addr.ip().to_canonical().is_loopback())
            && is_loopback_host_header(headers)
        {
            return Ok(TailscaleIdentity {
                login: policy.dev_login.clone(),
                bypassed: true,
            });
        }
        return Err(TailscaleAuthError::MissingHeader);
    };

    if values.next().is_some() {
        return Err(TailscaleAuthError::DuplicateHeader);
    }

    let raw = first.to_str().map_err(|_| TailscaleAuthError::InvalidHeader)?;
    if raw.contains(',') || raw.bytes().any(|byte| byte.is_ascii_control()) {
        return Err(TailscaleAuthError::InvalidHeader);
    }

    let normalized = raw.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return Err(TailscaleAuthError::InvalidHeader);
    }

    if !policy.allowed_logins.contains(&normalized) {
        return Err(TailscaleAuthError::Forbidden);
    }

    Ok(TailscaleIdentity {
        login: normalized,
        bypassed: false,
    })
}

/// Require a local `Host` header (`localhost`, `127.0.0.1`, or `[::1]`, with optional port) for the
/// dev bypass so Tailscale Serve requests (which also connect from loopback with a tailnet `Host`)
/// and browser DNS-rebinding pages cannot trigger the bypass.
fn is_loopback_host_header(headers: &HeaderMap) -> bool {
    let mut hosts = headers.get_all(http::header::HOST).iter();
    let Some(first) = hosts.next() else {
        return false;
    };
    if hosts.next().is_some() {
        return false;
    }

    let Ok(raw) = first.to_str() else {
        return false;
    };
    let host = raw.trim();

    if let Some(rest) = host.strip_prefix("[::1]") {
        return rest.is_empty() || rest.strip_prefix(':').is_some_and(|port| port.parse::<u16>().is_ok());
    }

    let hostname = match host.rsplit_once(':') {
        Some((name, port)) if port.parse::<u16>().is_ok() => name,
        _ => host,
    };

    hostname.eq_ignore_ascii_case("localhost") || hostname == "127.0.0.1"
}

/// Fail-closed Tailscale IAP authentication middleware for the Control Plane surface.
#[middleware]
pub async fn tailscale_auth(surfaces: Section<SurfacesConfig>, mut request: Request, next: Next) -> Response {
    let is_production = laravel::config().app.env.is_production();
    let policy = TailscaleAuthPolicy::from_config(&surfaces, is_production);
    let peer_addr = request.extension::<ConnectInfo<SocketAddr>>().map(|info| info.0);

    match authenticate_tailscale_request(&policy, request.headers(), peer_addr) {
        Ok(identity) => {
            request.extensions_mut().insert(identity);
            next.run(request).await
        }
        Err(error) => {
            let (status, payload) = error.status_and_payload();
            (status, Json(payload)).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    use http::{HeaderMap, HeaderValue};

    use super::{
        TAILSCALE_USER_LOGIN_HEADER, TailscaleAuthError, TailscaleAuthPolicy, TailscaleIdentity,
        authenticate_tailscale_request,
    };

    fn loopback() -> Option<SocketAddr> {
        Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 41234))
    }

    fn remote() -> Option<SocketAddr> {
        Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)), 41234))
    }

    #[test]
    fn empty_allowlist_fails_closed() {
        let policy = TailscaleAuthPolicy {
            allowed_logins: BTreeSet::new(),
            dev_bypass: false,
            dev_login: "dev@local".to_owned(),
            is_production: false,
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            TAILSCALE_USER_LOGIN_HEADER,
            HeaderValue::from_static("alice@example.com"),
        );

        assert_eq!(
            authenticate_tailscale_request(&policy, &headers, loopback()),
            Err(TailscaleAuthError::Forbidden)
        );
    }

    #[test]
    fn normalizes_allowlist_matching_and_rejects_duplicates() {
        let policy = TailscaleAuthPolicy {
            allowed_logins: BTreeSet::from(["alice@example.com".to_owned()]),
            dev_bypass: false,
            dev_login: "dev@local".to_owned(),
            is_production: false,
        };

        let mut headers = HeaderMap::new();
        headers.insert(
            TAILSCALE_USER_LOGIN_HEADER,
            HeaderValue::from_static("  Alice@Example.COM "),
        );
        assert_eq!(
            authenticate_tailscale_request(&policy, &headers, loopback()),
            Ok(TailscaleIdentity {
                login: "alice@example.com".to_owned(),
                bypassed: false,
            })
        );

        headers.append(TAILSCALE_USER_LOGIN_HEADER, HeaderValue::from_static("bob@example.com"));
        assert_eq!(
            authenticate_tailscale_request(&policy, &headers, loopback()),
            Err(TailscaleAuthError::DuplicateHeader)
        );
    }

    #[test]
    fn rejects_comma_folded_headers() {
        let policy = TailscaleAuthPolicy {
            allowed_logins: BTreeSet::from(["alice@example.com".to_owned()]),
            dev_bypass: false,
            dev_login: "dev@local".to_owned(),
            is_production: false,
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            TAILSCALE_USER_LOGIN_HEADER,
            HeaderValue::from_static("alice@example.com, bob@example.com"),
        );

        assert_eq!(
            authenticate_tailscale_request(&policy, &headers, loopback()),
            Err(TailscaleAuthError::InvalidHeader)
        );
    }

    #[test]
    fn dev_bypass_requires_config_non_production_and_loopback_peer() {
        let policy = TailscaleAuthPolicy {
            allowed_logins: BTreeSet::new(),
            dev_bypass: true,
            dev_login: "dev@local".to_owned(),
            is_production: false,
        };
        let mut headers = HeaderMap::new();
        headers.insert(http::header::HOST, HeaderValue::from_static("127.0.0.1:8000"));

        // Loopback IPv4 with loopback Host succeeds.
        assert_eq!(
            authenticate_tailscale_request(&policy, &headers, loopback()),
            Ok(TailscaleIdentity {
                login: "dev@local".to_owned(),
                bypassed: true,
            })
        );

        // Loopback IPv6 with [::1] Host succeeds.
        let mut ipv6_headers = HeaderMap::new();
        ipv6_headers.insert(http::header::HOST, HeaderValue::from_static("[::1]:8000"));
        let ipv6_loopback = Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 41234));
        assert!(authenticate_tailscale_request(&policy, &ipv6_headers, ipv6_loopback).is_ok());

        // Missing or non-loopback Host header (e.g. Tailscale Serve tailnet Host or DNS rebinding) fails closed.
        assert_eq!(
            authenticate_tailscale_request(&policy, &HeaderMap::new(), loopback()),
            Err(TailscaleAuthError::MissingHeader)
        );
        let mut tailnet_host = HeaderMap::new();
        tailnet_host.insert(http::header::HOST, HeaderValue::from_static("tachyon.tailnet.ts.net"));
        assert_eq!(
            authenticate_tailscale_request(&policy, &tailnet_host, loopback()),
            Err(TailscaleAuthError::MissingHeader)
        );

        // Non-loopback peer fails closed even with dev_bypass=true and localhost Host.
        assert_eq!(
            authenticate_tailscale_request(&policy, &headers, remote()),
            Err(TailscaleAuthError::MissingHeader)
        );

        // Missing ConnectInfo fails closed even with dev_bypass=true.
        assert_eq!(
            authenticate_tailscale_request(&policy, &headers, None),
            Err(TailscaleAuthError::MissingHeader)
        );

        // Production environment never allows dev bypass.
        let prod_policy = TailscaleAuthPolicy {
            is_production: true,
            ..policy
        };
        assert_eq!(
            authenticate_tailscale_request(&prod_policy, &headers, loopback()),
            Err(TailscaleAuthError::MissingHeader)
        );
    }
}
