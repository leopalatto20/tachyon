use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;
use tokio::net::TcpStream;

/// Default connect timeout when dialing a validated upstream `SocketAddr`.
pub const DEFAULT_UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Errors returned when validating or dialing an upstream `CONNECT` target.
#[derive(Debug, Error)]
pub enum EgressError {
    #[error("malformed CONNECT authority `{0}`")]
    MalformedAuthority(String),
    #[error("CONNECT port {port} is forbidden by egress policy")]
    ForbiddenPort { port: u16 },
    #[error("CONNECT target `{host}` resolved to forbidden IP `{ip}`")]
    ForbiddenIp { host: String, ip: IpAddr },
    #[error("failed to resolve CONNECT target `{host}`: {reason}")]
    DnsResolution { host: String, reason: String },
    #[error("CONNECT target `{host}` resolved to no addresses")]
    NoAddresses { host: String },
    #[error("failed to dial upstream `{host}`: {reason}")]
    ConnectFailed { host: String, reason: String },
}

/// Validated `CONNECT` target carrying the exact post-DNS `SocketAddr`s permitted to be dialed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedTarget {
    pub host: String,
    pub port: u16,
    pub addrs: Vec<SocketAddr>,
}

/// Async DNS resolver abstraction so production uses `tokio::net::lookup_host` while integration
/// tests can inject deterministic mock host mappings without touching global DNS.
pub trait UpstreamResolver: Send + Sync {
    fn resolve(
        &self,
        host: String,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = io::Result<Vec<SocketAddr>>> + Send + '_>>;
}

/// Default production resolver backed by `tokio::net::lookup_host`.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemDnsResolver;

impl UpstreamResolver for SystemDnsResolver {
    fn resolve(
        &self,
        host: String,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = io::Result<Vec<SocketAddr>>> + Send + '_>> {
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), port)).await?;
            Ok(addrs.collect())
        })
    }
}

/// Post-DNS egress SSRF ACL for `CONNECT` requests.
#[derive(Clone)]
pub struct EgressPolicy {
    allowed_ports: Vec<u16>,
    allow_non_public_ips: bool,
    connect_timeout: Duration,
    resolver: Arc<dyn UpstreamResolver>,
}

impl Default for EgressPolicy {
    fn default() -> Self {
        Self::strict()
    }
}

impl EgressPolicy {
    /// Production fail-closed egress policy: port `443` only, public routable IPs only.
    #[must_use]
    pub fn strict() -> Self {
        Self {
            allowed_ports: vec![443],
            allow_non_public_ips: false,
            connect_timeout: DEFAULT_UPSTREAM_CONNECT_TIMEOUT,
            resolver: Arc::new(SystemDnsResolver),
        }
    }

    /// Override the DNS resolver (used in tests for deterministic local mock upstreams).
    #[must_use]
    pub fn with_resolver(mut self, resolver: Arc<dyn UpstreamResolver>) -> Self {
        self.resolver = resolver;
        self
    }

    /// Override allowed destination ports (used in tests with ephemeral local mock ports).
    #[must_use]
    pub fn with_allowed_ports(mut self, ports: Vec<u16>) -> Self {
        self.allowed_ports = ports;
        self
    }

    /// Allow connecting to non-public IPs such as `127.0.0.1` (for local integration tests only).
    #[must_use]
    pub fn with_allow_non_public_ips(mut self, allow: bool) -> Self {
        self.allow_non_public_ips = allow;
        self
    }

    /// Override upstream TCP connect timeout.
    #[must_use]
    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Parse `authority` (`host:port`), enforce port ACL, resolve DNS, enforce IP ACL on every
    /// returned IP, and return the validated `SocketAddr` list to dial directly.
    pub async fn resolve_and_validate(&self, authority: &str) -> Result<ValidatedTarget, EgressError> {
        let (host, port) = parse_connect_authority(authority)?;

        if !self.allowed_ports.contains(&port) {
            return Err(EgressError::ForbiddenPort { port });
        }

        // If the host is an IP literal, validate it immediately without calling DNS.
        if let Ok(ip) = host.parse::<IpAddr>() {
            self.check_ip(&host, ip)?;
            return Ok(ValidatedTarget {
                host,
                port,
                addrs: vec![SocketAddr::new(ip, port)],
            });
        }

        let resolved = self
            .resolver
            .resolve(host.clone(), port)
            .await
            .map_err(|err| EgressError::DnsResolution {
                host: host.clone(),
                reason: err.to_string(),
            })?;

        if resolved.is_empty() {
            return Err(EgressError::NoAddresses { host });
        }

        // Fail closed if ANY resolved IP violates the egress ACL (blocks DNS rebinding / dual-homed tricks).
        for addr in &resolved {
            self.check_ip(&host, addr.ip())?;
        }

        Ok(ValidatedTarget {
            host,
            port,
            addrs: resolved,
        })
    }

    /// Dial the validated `SocketAddr`s in order, never re-resolving DNS.
    pub async fn dial_validated(&self, target: &ValidatedTarget) -> Result<TcpStream, EgressError> {
        let mut last_error: Option<String> = None;
        for addr in &target.addrs {
            match tokio::time::timeout(self.connect_timeout, TcpStream::connect(*addr)).await {
                Ok(Ok(stream)) => {
                    let _ = stream.set_nodelay(true);
                    return Ok(stream);
                }
                Ok(Err(err)) => {
                    last_error = Some(err.to_string());
                }
                Err(_) => {
                    last_error = Some(format!("connect timed out after {}s", self.connect_timeout.as_secs()));
                }
            }
        }
        Err(EgressError::ConnectFailed {
            host: target.host.clone(),
            reason: last_error.unwrap_or_else(|| "no reachable addresses".to_owned()),
        })
    }

    fn check_ip(&self, host: &str, ip: IpAddr) -> Result<(), EgressError> {
        if self.allow_non_public_ips || is_public_routable_ip(ip) {
            Ok(())
        } else {
            Err(EgressError::ForbiddenIp {
                host: host.to_owned(),
                ip,
            })
        }
    }
}

/// Parse a `CONNECT` request-target in `authority-form` (`host:port` or `[ipv6]:port`).
pub fn parse_connect_authority(raw: &str) -> Result<(String, u16), EgressError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains('@') || trimmed.contains('?') {
        return Err(EgressError::MalformedAuthority(raw.to_owned()));
    }

    let (host_raw, port_raw) = if let Some(rest) = trimmed.strip_prefix('[') {
        let (ipv6, after_bracket) = rest
            .split_once(']')
            .ok_or_else(|| EgressError::MalformedAuthority(raw.to_owned()))?;
        let port_str = after_bracket
            .strip_prefix(':')
            .ok_or_else(|| EgressError::MalformedAuthority(raw.to_owned()))?;
        (ipv6, port_str)
    } else {
        let (host, port_str) = trimmed
            .rsplit_once(':')
            .ok_or_else(|| EgressError::MalformedAuthority(raw.to_owned()))?;
        if host.contains(':') {
            return Err(EgressError::MalformedAuthority(raw.to_owned()));
        }
        (host, port_str)
    };

    let host = host_raw.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return Err(EgressError::MalformedAuthority(raw.to_owned()));
    }
    let port: u16 = port_raw
        .parse()
        .map_err(|_| EgressError::MalformedAuthority(raw.to_owned()))?;
    if port == 0 {
        return Err(EgressError::MalformedAuthority(raw.to_owned()));
    }

    Ok((host, port))
}

/// Returns `true` only for globally routable public unicast IPv4/IPv6 addresses.
///
/// Denies loopback, RFC 1918 private, link-local, multicast, unspecified, broadcast, CGNAT
/// (`100.64.0.0/10`), benchmarking/documentation/reserved ranges, IPv6 ULA (`fc00::/7`), and
/// IPv4-mapped IPv6 equivalents (`::ffff:127.0.0.1`, etc.).
#[must_use]
pub fn is_public_routable_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    if ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
    {
        return false;
    }
    // 0.0.0.0/8 ("this network")
    if a == 0 {
        return false;
    }
    // 100.64.0.0/10 (Shared Address Space / CGNAT, including Tailscale 100.x.y.z!)
    if a == 100 && (64..=127).contains(&b) {
        return false;
    }
    // 192.0.0.0/24 (IETF protocol assignments)
    if a == 192 && b == 0 && c == 0 {
        return false;
    }
    // 198.18.0.0/15 (Benchmarking)
    if a == 198 && (b == 18 || b == 19) {
        return false;
    }
    // 240.0.0.0/4 (Reserved for future use)
    if a >= 240 {
        return false;
    }
    true
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    let segments = ip.segments();
    // Fail closed: only allow IANA Global Unicast (2000::/3).
    // This automatically excludes ULA (fc00::/7), link-local (fe80::/10), deprecated site-local
    // (fec0::/10), NAT64 (64:ff9b::/96, 64:ff9b:1::/48), IPv4-compatible (::/96), and discard (100::/64).
    if (segments[0] & 0xe000) != 0x2000 {
        return false;
    }
    // Documentation (2001:db8::/32)
    if segments[0] == 0x2001 && segments[1] == 0x0db8 {
        return false;
    }
    // Teredo tunneling (2001::/32)
    if segments[0] == 0x2001 && segments[1] == 0x0000 {
        return false;
    }
    // Benchmarking (2001:2::/48)
    if segments[0] == 0x2001 && segments[1] == 0x0002 && segments[2] == 0x0000 {
        return false;
    }
    // ORCHID / ORCHIDv2 (2001:10::/28, 2001:20::/28)
    if segments[0] == 0x2001 && ((segments[1] & 0xfff0) == 0x0010 || (segments[1] & 0xfff0) == 0x0020) {
        return false;
    }
    // 6to4 (2002::/16 — can embed private IPv4 addresses)
    if segments[0] == 0x2002 {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
    use std::sync::Arc;

    use super::{EgressError, EgressPolicy, UpstreamResolver, is_public_routable_ip, parse_connect_authority};

    struct StaticResolver(Vec<SocketAddr>);

    impl UpstreamResolver for StaticResolver {
        fn resolve(
            &self,
            _host: String,
            _port: u16,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<Vec<SocketAddr>>> + Send + '_>>
        {
            let addrs = self.0.clone();
            Box::pin(async move { Ok(addrs) })
        }
    }

    #[test]
    fn parses_connect_authority_for_dns_ipv4_and_ipv6() {
        assert_eq!(
            parse_connect_authority("api.github.com:443").expect("dns"),
            ("api.github.com".to_owned(), 443)
        );
        assert_eq!(
            parse_connect_authority("[::1]:443").expect("ipv6"),
            ("::1".to_owned(), 443)
        );
        assert!(parse_connect_authority("api.github.com").is_err());
        assert!(parse_connect_authority("https://api.github.com:443").is_err());
        assert!(parse_connect_authority("user@api.github.com:443").is_err());
        assert!(parse_connect_authority("api.github.com:0").is_err());
    }

    #[test]
    fn public_ip_classifier_rejects_private_loopback_link_local_multicast_and_tailscale() {
        let denied = [
            "127.0.0.1",
            "127.0.0.53",
            "10.0.0.1",
            "172.16.0.1",
            "172.17.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "224.0.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd12::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::127.0.0.1",
            "64:ff9b:1::10.0.0.1",
            "::127.0.0.1",
            "2002:7f00:0001::1",
            "2001::1",
            "fec0::1",
            "100::1",
            "2001:db8::1",
        ];
        for raw in denied {
            let ip: IpAddr = raw.parse().expect("valid ip");
            assert!(!is_public_routable_ip(ip), "expected {raw} to be denied");
        }

        let allowed = ["140.82.121.4", "1.1.1.1", "8.8.8.8", "2606:4700:4700::1111"];
        for raw in allowed {
            let ip: IpAddr = raw.parse().expect("valid ip");
            assert!(is_public_routable_ip(ip), "expected {raw} to be allowed");
        }
    }

    #[tokio::test]
    async fn strict_policy_rejects_non_443_ports_and_post_dns_private_ips() {
        let policy = EgressPolicy::strict();

        assert!(matches!(
            policy.resolve_and_validate("example.com:80").await,
            Err(EgressError::ForbiddenPort { port: 80 })
        ));
        assert!(matches!(
            policy.resolve_and_validate("127.0.0.1:443").await,
            Err(EgressError::ForbiddenIp { .. })
        ));
        assert!(matches!(
            policy.resolve_and_validate("[::1]:443").await,
            Err(EgressError::ForbiddenIp { .. })
        ));
        assert!(matches!(
            policy.resolve_and_validate("169.254.169.254:443").await,
            Err(EgressError::ForbiddenIp { .. })
        ));

        // Dual-homed DNS returning one public + one private IP must still fail closed.
        let mixed_policy = EgressPolicy::strict().with_resolver(Arc::new(StaticResolver(vec![
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(140, 82, 121, 4)), 443),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)), 443),
        ])));
        assert!(matches!(
            mixed_policy.resolve_and_validate("rebind.example.com:443").await,
            Err(EgressError::ForbiddenIp { .. })
        ));

        // Pure public DNS succeeds and returns exact validated SocketAddrs.
        let public_policy = EgressPolicy::strict().with_resolver(Arc::new(StaticResolver(vec![
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(140, 82, 121, 4)), 443),
            SocketAddr::new(
                IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111)),
                443,
            ),
        ])));
        let target = public_policy
            .resolve_and_validate("api.github.com:443")
            .await
            .expect("public target");
        assert_eq!(target.host, "api.github.com");
        assert_eq!(target.port, 443);
        assert_eq!(target.addrs.len(), 2);
    }
}
