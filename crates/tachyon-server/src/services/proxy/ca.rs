use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use laravel::crypt::Encrypter;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, SanType, date_time_ymd,
};
use rustls::ServerConfig;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use thiserror::Error;
use uuid::Uuid;

use crate::support::{AAD_PROXY_CA_PRIVATE_KEY_PEM, EnvelopeError, SecretString, decrypt_envelope, encrypt_envelope};

/// Filename of the public PEM Root CA certificate inside the CA directory.
pub const CA_CERT_FILENAME: &str = "ca.crt";

/// Filename of the `APP_KEY`-encrypted Root CA private key envelope inside the CA directory.
pub const CA_KEY_ENC_FILENAME: &str = "ca.key.enc";

/// Minimum remaining validity before a cached leaf certificate is re-minted (5 minutes).
const LEAF_REFRESH_MARGIN: Duration = Duration::from_secs(300);

/// Backdate applied to leaf certificate `not_before` to tolerate minor clock skew.
const LEAF_CLOCK_SKEW_LEEWAY: Duration = Duration::from_secs(300);

/// Errors produced while initializing Tachyon's local proxy Root CA or minting leaf certificates.
#[derive(Debug, Error)]
pub enum CaError {
    #[error("failed to read or persist proxy CA files: {0}")]
    Io(#[from] io::Error),
    #[error("failed to encrypt or decrypt proxy CA private key: {0}")]
    Envelope(#[from] EnvelopeError),
    #[error("failed to generate or sign X.509 certificate: {0}")]
    CertGen(#[from] rcgen::Error),
    #[error("failed to parse persisted proxy CA certificate PEM: {0}")]
    CertParse(String),
    #[error("failed to build TLS server config for `{host}`: {reason}")]
    TlsConfig { host: String, reason: String },
    #[error("invalid DNS hostname for leaf certificate minting: `{0}`")]
    InvalidHostname(String),
    #[error("proxy CA is not initialized (APP_KEY missing or boot failed)")]
    Uninitialized,
}

/// Normalized hostname allowlist controlling which `CONNECT` targets are TLS-bumped vs. spliced.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HostAllowlist {
    patterns: Vec<HostPattern>,
}

/// Single DNS hostname rule (exact or single-label `*` wildcard).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostPattern {
    raw: String,
    labels: Vec<String>,
}

impl HostAllowlist {
    /// Parse a comma-separated list of hostname patterns (e.g.
    /// `results-receiver.actions.githubusercontent.com,pipelines*.actions.githubusercontent.com`).
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let patterns = raw.split(',').filter_map(HostPattern::parse).collect();
        Self { patterns }
    }

    /// Construct an allowlist from an explicit iterator of pattern strings.
    #[must_use]
    pub fn from_patterns<I, S>(patterns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let parsed = patterns
            .into_iter()
            .filter_map(|p| HostPattern::parse(p.as_ref()))
            .collect();
        Self { patterns: parsed }
    }

    /// Returns `true` if `host` matches at least one configured pattern.
    #[must_use]
    pub fn matches(&self, host: &str) -> bool {
        let Some(normalized) = normalize_dns_host(host) else {
            return false;
        };
        self.patterns
            .iter()
            .any(|pattern| pattern.matches_normalized(&normalized))
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    #[must_use]
    pub fn patterns(&self) -> &[HostPattern] {
        &self.patterns
    }
}

impl HostPattern {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().trim_end_matches('.').to_ascii_lowercase();
        if trimmed.is_empty() {
            return None;
        }
        let labels: Vec<String> = trimmed.split('.').map(ToOwned::to_owned).collect();
        if labels.iter().any(|label| {
            label.is_empty()
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'*')
        }) {
            return None;
        }
        Some(Self { raw: trimmed, labels })
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    fn matches_normalized(&self, normalized_host: &str) -> bool {
        let host_labels: Vec<&str> = normalized_host.split('.').collect();
        if host_labels.len() != self.labels.len() {
            return false;
        }
        self.labels
            .iter()
            .zip(host_labels.iter())
            .all(|(pattern, actual)| label_wildcard_match(pattern, actual))
    }
}

/// Match a single DNS label against a pattern where `*` matches zero or more characters in that label.
fn label_wildcard_match(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0_usize, 0_usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0_usize;

    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(star) = star_idx {
            pi = star + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }

    pi == p.len()
}

/// Normalize and validate a DNS hostname (rejecting IP literals, wildcards, and illegal characters).
#[must_use]
pub fn normalize_dns_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.len() > 253 {
        return None;
    }
    if trimmed.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    let valid = trimmed.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    });
    valid.then_some(trimmed)
}

struct CachedLeaf {
    server_config: Arc<ServerConfig>,
    expires_at: Instant,
}

struct LeafCertCache {
    capacity: usize,
    entries: HashMap<String, CachedLeaf>,
    order: VecDeque<String>,
}

impl LeafCertCache {
    fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&mut self, host: &str, now: Instant) -> Option<Arc<ServerConfig>> {
        let valid = self.entries.get(host).is_some_and(|entry| entry.expires_at > now);
        if valid {
            if let Some(pos) = self.order.iter().position(|existing| existing == host)
                && let Some(key) = self.order.remove(pos)
            {
                self.order.push_back(key);
            }
            return self.entries.get(host).map(|entry| Arc::clone(&entry.server_config));
        }
        if self.entries.remove(host).is_some() {
            self.order.retain(|existing| existing != host);
        }
        None
    }

    fn insert(&mut self, host: String, server_config: Arc<ServerConfig>, expires_at: Instant, now: Instant) {
        if self.entries.contains_key(&host) {
            self.order.retain(|existing| existing != &host);
        } else if self.entries.len() >= self.capacity {
            // Evict expired entries first; if still full, evict oldest entry.
            let expired: Vec<String> = self
                .entries
                .iter()
                .filter(|(_, v)| v.expires_at <= now)
                .map(|(k, _)| k.clone())
                .collect();
            for key in expired {
                self.entries.remove(&key);
                self.order.retain(|existing| existing != &key);
            }
            while self.entries.len() >= self.capacity {
                let Some(oldest) = self.order.pop_front() else {
                    break;
                };
                self.entries.remove(&oldest);
            }
        }
        self.order.push_back(host.clone());
        self.entries.insert(
            host,
            CachedLeaf {
                server_config,
                expires_at,
            },
        );
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Loaded Tachyon local Root CA with bounded on-the-fly SAN leaf certificate minting.
pub struct ProxyCa {
    ca_cert_path: PathBuf,
    ca_cert_pem: String,
    ca_cert_der: CertificateDer<'static>,
    issuer: Issuer<'static, KeyPair>,
    crypto_provider: Arc<rustls::crypto::CryptoProvider>,
    leaf_ttl: Duration,
    leaf_cache: Mutex<LeafCertCache>,
}

impl ProxyCa {
    /// Load an existing Root CA from `ca_dir` (`ca.crt` + `ca.key.enc`) or generate and persist
    /// a new Root CA on first boot, encrypting its private key with `encrypter` (`APP_KEY`).
    pub fn load_or_generate(
        ca_dir: &Path,
        encrypter: &Encrypter,
        leaf_cache_capacity: usize,
        leaf_ttl: Duration,
    ) -> Result<Self, CaError> {
        let cert_path = ca_dir.join(CA_CERT_FILENAME);
        let key_path = ca_dir.join(CA_KEY_ENC_FILENAME);

        if cert_path.exists() && key_path.exists() {
            return Self::load_existing(&cert_path, &key_path, encrypter, leaf_cache_capacity, leaf_ttl);
        }

        fs::create_dir_all(ca_dir)?;
        let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
        let ca_params = build_root_ca_params();
        let ca_cert = ca_params.self_signed(&key_pair)?;
        let ca_cert_pem = ca_cert.pem();
        let ca_cert_der = ca_cert.der().clone();

        let key_pem = SecretString::new(key_pair.serialize_pem());
        let encrypted_key = encrypt_envelope(encrypter, AAD_PROXY_CA_PRIVATE_KEY_PEM, &key_pem)?;

        write_file_atomic(&cert_path, ca_cert_pem.as_bytes(), false)?;
        write_file_atomic(&key_path, encrypted_key.as_bytes(), true)?;

        let issuer = Issuer::new(build_root_ca_params(), key_pair);
        let abs_cert_path = fs::canonicalize(&cert_path).unwrap_or(cert_path);

        Ok(Self {
            ca_cert_path: abs_cert_path,
            ca_cert_pem,
            ca_cert_der,
            issuer,
            crypto_provider: Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
            leaf_ttl: leaf_ttl.max(Duration::from_secs(60)),
            leaf_cache: Mutex::new(LeafCertCache::new(leaf_cache_capacity)),
        })
    }

    fn load_existing(
        cert_path: &Path,
        key_path: &Path,
        encrypter: &Encrypter,
        leaf_cache_capacity: usize,
        leaf_ttl: Duration,
    ) -> Result<Self, CaError> {
        let ca_cert_pem = fs::read_to_string(cert_path)?;
        let ca_cert_der = CertificateDer::from_pem_slice(ca_cert_pem.as_bytes())
            .map_err(|err| CaError::CertParse(err.to_string()))?;

        let encrypted_key = fs::read_to_string(key_path)?;
        let decrypted_key = decrypt_envelope(encrypter, AAD_PROXY_CA_PRIVATE_KEY_PEM, encrypted_key.trim())?;
        let key_pair = KeyPair::from_pem(decrypted_key.expose_secret())?;
        let issuer = Issuer::new(build_root_ca_params(), key_pair);
        let abs_cert_path = fs::canonicalize(cert_path).unwrap_or_else(|_| cert_path.to_path_buf());

        Ok(Self {
            ca_cert_path: abs_cert_path,
            ca_cert_pem,
            ca_cert_der,
            issuer,
            crypto_provider: Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
            leaf_ttl: leaf_ttl.max(Duration::from_secs(60)),
            leaf_cache: Mutex::new(LeafCertCache::new(leaf_cache_capacity)),
        })
    }

    /// Host filesystem path to the persisted public PEM certificate (`ca.crt`) for container bind-mounts.
    #[must_use]
    pub fn ca_cert_path(&self) -> &Path {
        &self.ca_cert_path
    }

    /// Public PEM-encoded Root CA certificate.
    #[must_use]
    pub fn ca_cert_pem(&self) -> &str {
        &self.ca_cert_pem
    }

    /// DER-encoded Root CA certificate.
    #[must_use]
    pub fn ca_cert_der(&self) -> &CertificateDer<'static> {
        &self.ca_cert_der
    }

    /// Return a cached or freshly minted `rustls::ServerConfig` for `host` with explicit `http/1.1` ALPN.
    pub fn server_config_for_host(&self, host: &str) -> Result<Arc<ServerConfig>, CaError> {
        let normalized = normalize_dns_host(host).ok_or_else(|| CaError::InvalidHostname(host.to_owned()))?;
        let now = Instant::now();

        if let Some(cached) = self
            .leaf_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&normalized, now)
        {
            return Ok(cached);
        }

        let (leaf_der, leaf_key_der) = self.mint_leaf_certificate(&normalized)?;
        let chain = vec![leaf_der, self.ca_cert_der.clone()];

        let mut config = ServerConfig::builder_with_provider(Arc::clone(&self.crypto_provider))
            .with_safe_default_protocol_versions()
            .map_err(|err| CaError::TlsConfig {
                host: normalized.clone(),
                reason: err.to_string(),
            })?
            .with_no_client_auth()
            .with_single_cert(chain, leaf_key_der)
            .map_err(|err| CaError::TlsConfig {
                host: normalized.clone(),
                reason: err.to_string(),
            })?;

        // Explicit ALPN policy: negotiate HTTP/1.1 inside bumped tunnels so L7 streaming hooks
        // operate over deterministic HTTP/1.1 framing without HTTP/2 smuggling complexity.
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let server_config = Arc::new(config);

        let refresh_margin = LEAF_REFRESH_MARGIN.min(self.leaf_ttl / 2);
        let cache_expiry = now + self.leaf_ttl.saturating_sub(refresh_margin);
        self.leaf_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(normalized, Arc::clone(&server_config), cache_expiry, now);

        Ok(server_config)
    }

    fn mint_leaf_certificate(
        &self,
        normalized_host: &str,
    ) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), CaError> {
        let leaf_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::NoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature, KeyUsagePurpose::KeyEncipherment];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];

        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, normalized_host);
        params.distinguished_name = dn;

        let ia5 = normalized_host
            .to_owned()
            .try_into()
            .map_err(|_| CaError::InvalidHostname(normalized_host.to_owned()))?;
        params.subject_alt_names = vec![SanType::DnsName(ia5)];

        let now = SystemTime::now();
        let not_before = now.checked_sub(LEAF_CLOCK_SKEW_LEEWAY).unwrap_or(UNIX_EPOCH);
        let not_after = now.checked_add(self.leaf_ttl).unwrap_or(now);
        params.not_before = not_before.into();
        params.not_after = not_after.into();

        let cert = params.signed_by(&leaf_key, &self.issuer)?;
        let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der()));
        Ok((cert.der().clone(), key_der))
    }
}

/// Shared, boot-initialized handle to Tachyon's local proxy Root CA.
#[derive(Clone, Default)]
pub struct ProxyCaService {
    inner: Arc<RwLock<Option<Arc<ProxyCa>>>>,
}

impl ProxyCaService {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Initialize (or reload) the local proxy Root CA on disk and store it in-process.
    pub fn initialize(
        &self,
        ca_dir: &Path,
        encrypter: &Encrypter,
        leaf_cache_capacity: usize,
        leaf_ttl: Duration,
    ) -> Result<Arc<ProxyCa>, CaError> {
        let ca = Arc::new(ProxyCa::load_or_generate(
            ca_dir,
            encrypter,
            leaf_cache_capacity,
            leaf_ttl,
        )?);
        let mut guard = self.inner.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(Arc::clone(&ca));
        Ok(ca)
    }

    /// Return the loaded Root CA if initialized.
    #[must_use]
    pub fn current(&self) -> Option<Arc<ProxyCa>> {
        self.inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

fn build_root_ca_params() -> CertificateParams {
    let mut params = CertificateParams::default();
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    params.use_authority_key_identifier_extension = true;

    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "Tachyon Local Proxy CA");
    dn.push(DnType::OrganizationName, "Tachyon");
    params.distinguished_name = dn;

    params.not_before = date_time_ymd(2025, 1, 1);
    params.not_after = date_time_ymd(2040, 1, 1);
    params
}

fn write_file_atomic(target: &Path, contents: &[u8], owner_only: bool) -> io::Result<()> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let tmp_name = format!(".tmp-{}-{}", std::process::id(), Uuid::new_v4());
    let tmp_path = parent.join(tmp_name);

    fs::write(&tmp_path, contents)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if owner_only { 0o600 } else { 0o644 };
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = owner_only;

    fs::rename(&tmp_path, target)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use laravel::crypt::{Cipher, Encrypter};
    use rustls::RootCertStore;
    use rustls_pki_types::ServerName;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::{TlsAcceptor, TlsConnector};
    use uuid::Uuid;

    use super::{CA_CERT_FILENAME, CA_KEY_ENC_FILENAME, HostAllowlist, ProxyCa, normalize_dns_host};

    fn test_encrypter(byte: u8) -> Encrypter {
        Encrypter::new([byte; 32], Cipher::Aes256Cbc).expect("valid key")
    }

    fn temp_ca_dir(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("tachyon-ca-test-{label}-{}", Uuid::new_v4()))
    }

    #[test]
    fn host_allowlist_matches_exact_and_single_label_wildcards() {
        let allowlist = HostAllowlist::parse(
            "results-receiver.actions.githubusercontent.com, pipelines*.actions.githubusercontent.com",
        );

        assert!(allowlist.matches("results-receiver.actions.githubusercontent.com"));
        assert!(allowlist.matches("RESULTS-RECEIVER.ACTIONS.GITHUBUSERCONTENT.COM."));
        assert!(allowlist.matches("pipelines.actions.githubusercontent.com"));
        assert!(allowlist.matches("pipelinesghubeus1.actions.githubusercontent.com"));
        assert!(allowlist.matches("pipelines-east-2.actions.githubusercontent.com"));

        assert!(!allowlist.matches("api.github.com"));
        assert!(!allowlist.matches("evil.pipelines.actions.githubusercontent.com"));
        assert!(!allowlist.matches("pipelines.evil.com"));
        assert!(!allowlist.matches("127.0.0.1"));
        assert!(!allowlist.matches(""));
    }

    #[test]
    fn normalize_dns_host_rejects_ip_literals_and_invalid_labels() {
        assert_eq!(normalize_dns_host("API.GitHub.COM."), Some("api.github.com".to_owned()));
        assert_eq!(normalize_dns_host("127.0.0.1"), None);
        assert_eq!(normalize_dns_host("::1"), None);
        assert_eq!(normalize_dns_host("-bad.example.com"), None);
        assert_eq!(normalize_dns_host("bad..example.com"), None);
    }

    #[tokio::test]
    async fn root_ca_persists_encrypted_key_and_reloaded_ca_mints_trusted_leaves() {
        let dir = temp_ca_dir("persist");
        let encrypter = test_encrypter(0x5A);

        let first = ProxyCa::load_or_generate(&dir, &encrypter, 4, Duration::from_secs(3600)).expect("generate CA");
        assert!(dir.join(CA_CERT_FILENAME).exists());
        assert!(dir.join(CA_KEY_ENC_FILENAME).exists());

        // Encrypted key file must never contain plaintext PEM header.
        let key_file_contents = std::fs::read_to_string(dir.join(CA_KEY_ENC_FILENAME)).expect("read key file");
        assert!(!key_file_contents.contains("BEGIN PRIVATE KEY"));

        // Wrong APP_KEY must fail closed on reload.
        let wrong_encrypter = test_encrypter(0x99);
        assert!(ProxyCa::load_or_generate(&dir, &wrong_encrypter, 4, Duration::from_secs(3600)).is_err());

        // Reload with same APP_KEY preserves the exact same CA cert PEM.
        let reloaded = ProxyCa::load_or_generate(&dir, &encrypter, 4, Duration::from_secs(3600)).expect("reload CA");
        assert_eq!(first.ca_cert_pem(), reloaded.ca_cert_pem());

        // Mint a leaf cert from the reloaded CA and perform a real TLS handshake verified against first.ca_cert_der().
        let host = "results-receiver.actions.githubusercontent.com";
        let server_cfg = reloaded.server_config_for_host(host).expect("mint leaf");
        assert_eq!(server_cfg.alpn_protocols, vec![b"http/1.1".to_vec()]);

        let mut roots = RootCertStore::empty();
        roots.add(first.ca_cert_der().clone()).expect("add root CA");
        let client_cfg =
            rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
                .with_safe_default_protocol_versions()
                .expect("versions")
                .with_root_certificates(roots)
                .with_no_client_auth();

        let (client_io, server_io) = tokio::io::duplex(16 * 1024);
        let acceptor = TlsAcceptor::from(server_cfg);
        let connector = TlsConnector::from(Arc::new(client_cfg));
        let server_name = ServerName::try_from(host).expect("server name").to_owned();

        let server_task = tokio::spawn(async move {
            let mut tls = acceptor.accept(server_io).await.expect("server tls accept");
            let mut buf = [0_u8; 4];
            tls.read_exact(&mut buf).await.expect("read ping");
            assert_eq!(&buf, b"ping");
            tls.write_all(b"pong").await.expect("write pong");
            tls.shutdown().await.expect("shutdown");
        });

        let mut client_tls = connector
            .connect(server_name, client_io)
            .await
            .expect("client tls connect");
        client_tls.write_all(b"ping").await.expect("write ping");
        let mut resp = [0_u8; 4];
        client_tls.read_exact(&mut resp).await.expect("read pong");
        assert_eq!(&resp, b"pong");
        server_task.await.expect("server task");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leaf_cache_is_bounded_by_capacity() {
        let dir = temp_ca_dir("cache");
        let encrypter = test_encrypter(0x33);
        let ca = ProxyCa::load_or_generate(&dir, &encrypter, 2, Duration::from_secs(3600)).expect("generate CA");

        let a1 = ca
            .server_config_for_host("a.actions.githubusercontent.com")
            .expect("a1");
        let a2 = ca
            .server_config_for_host("a.actions.githubusercontent.com")
            .expect("a2");
        assert!(Arc::ptr_eq(&a1, &a2), "cache hit should return same Arc<ServerConfig>");

        let _ = ca.server_config_for_host("b.actions.githubusercontent.com").expect("b");
        let _ = ca.server_config_for_host("c.actions.githubusercontent.com").expect("c");

        let cache_len = ca.leaf_cache.lock().expect("lock").len();
        assert_eq!(cache_len, 2, "leaf cache must stay bounded at capacity");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
