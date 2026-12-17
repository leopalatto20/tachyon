use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use thiserror::Error;

type HmacSha256 = Hmac<Sha256>;

const CAPABILITY_KEY_CONTEXT: &[u8] = b"tachyon-cache-blob-capability-key-v1";
const CAPABILITY_DOMAIN_SEPARATOR: &[u8] = b"tachyon-cache-blob-capability-v1:";

/// Operation scope encoded into an HMAC-signed single-entry blob capability URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobCapabilityScope {
    Read,
    Write,
}

impl BlobCapabilityScope {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            _ => None,
        }
    }
}

/// Failure modes for blob capability URL minting and verification (all fail closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum BlobCapabilityError {
    #[error("cache capability signing key is not configured")]
    SigningKeyUnavailable,
    #[error("invalid capability parameters")]
    InvalidParameters,
    #[error("invalid capability signature")]
    InvalidSignature,
    #[error("capability URL has expired")]
    Expired,
    #[error("capability URL scope does not permit this operation")]
    WrongScope,
}

/// HMAC-SHA256 signer and constant-time verifier for short-lived, single-entry blob capability URLs.
#[derive(Clone)]
pub struct BlobCapabilitySigner {
    signing_key: Option<Arc<[u8; 32]>>,
}

impl BlobCapabilitySigner {
    /// Build a signer from raw secret material (`TACHYON_CACHE_TOKEN_SECRET` or `APP_KEY`).
    /// Fails closed when `secret` is `None` or empty.
    #[must_use]
    pub fn from_secret_material(secret: Option<&[u8]>) -> Self {
        let signing_key = secret
            .filter(|bytes| !bytes.is_empty())
            .and_then(derive_capability_key)
            .map(Arc::new);
        Self { signing_key }
    }

    /// Mint a signed capability URL targeting `http://<host>:<port>/v1/cache/blobs/<entry_id>?scope=...&exp=...&sig=...`.
    pub fn mint_url(
        &self,
        host: &str,
        port: u16,
        entry_id: i64,
        scope: BlobCapabilityScope,
        ttl: Duration,
    ) -> Result<String, BlobCapabilityError> {
        self.mint_url_at(host, port, entry_id, scope, SystemTime::now(), ttl)
    }

    /// Mint a signed capability URL using an explicit timestamp `now` (for deterministic tests).
    pub fn mint_url_at(
        &self,
        host: &str,
        port: u16,
        entry_id: i64,
        scope: BlobCapabilityScope,
        now: SystemTime,
        ttl: Duration,
    ) -> Result<String, BlobCapabilityError> {
        let (exp, sig) = self.sign_at(entry_id, scope, now, ttl)?;
        Ok(format!(
            "http://{host}:{port}/v1/cache/blobs/{entry_id}?scope={}&exp={exp}&sig={sig}",
            scope.as_str()
        ))
    }

    /// Produce `(expires_at_unix, base64url_signature)` for `(entry_id, scope)`.
    pub fn sign_at(
        &self,
        entry_id: i64,
        scope: BlobCapabilityScope,
        now: SystemTime,
        ttl: Duration,
    ) -> Result<(i64, String), BlobCapabilityError> {
        if entry_id <= 0 || ttl.is_zero() {
            return Err(BlobCapabilityError::InvalidParameters);
        }
        let key = self
            .signing_key
            .as_deref()
            .ok_or(BlobCapabilityError::SigningKeyUnavailable)?;
        let now_unix = system_time_to_unix(now)?;
        let ttl_secs = i64::try_from(ttl.as_secs()).map_err(|_| BlobCapabilityError::InvalidParameters)?;
        let exp = now_unix
            .checked_add(ttl_secs)
            .ok_or(BlobCapabilityError::InvalidParameters)?;

        let mac = compute_mac(key, entry_id, scope, exp)?;
        Ok((exp, URL_SAFE_NO_PAD.encode(mac)))
    }

    /// Verify capability parameters against the current wall-clock time and required `expected_scope`.
    pub fn verify(
        &self,
        entry_id: i64,
        raw_scope: &str,
        exp: i64,
        raw_sig: &str,
        expected_scope: BlobCapabilityScope,
    ) -> Result<(), BlobCapabilityError> {
        self.verify_at(entry_id, raw_scope, exp, raw_sig, expected_scope, SystemTime::now())
    }

    /// Verify capability parameters against an explicit timestamp `now`.
    pub fn verify_at(
        &self,
        entry_id: i64,
        raw_scope: &str,
        exp: i64,
        raw_sig: &str,
        expected_scope: BlobCapabilityScope,
        now: SystemTime,
    ) -> Result<(), BlobCapabilityError> {
        let key = self
            .signing_key
            .as_deref()
            .ok_or(BlobCapabilityError::SigningKeyUnavailable)?;
        if entry_id <= 0 || exp <= 0 || raw_sig.is_empty() {
            return Err(BlobCapabilityError::InvalidParameters);
        }

        let scope = BlobCapabilityScope::parse(raw_scope).ok_or(BlobCapabilityError::InvalidParameters)?;

        let provided_sig = URL_SAFE_NO_PAD
            .decode(raw_sig.as_bytes())
            .map_err(|_| BlobCapabilityError::InvalidSignature)?;
        let expected_mac = compute_mac(key, entry_id, scope, exp)?;

        if !bool::from(expected_mac.as_slice().ct_eq(provided_sig.as_slice())) {
            return Err(BlobCapabilityError::InvalidSignature);
        }

        if scope != expected_scope {
            return Err(BlobCapabilityError::WrongScope);
        }

        let now_unix = system_time_to_unix(now)?;
        if now_unix >= exp {
            return Err(BlobCapabilityError::Expired);
        }

        Ok(())
    }
}

fn derive_capability_key(material: &[u8]) -> Option<[u8; 32]> {
    let mut mac = HmacSha256::new_from_slice(CAPABILITY_KEY_CONTEXT).ok()?;
    mac.update(material);
    let output = mac.finalize().into_bytes();
    let mut key = [0_u8; 32];
    key.copy_from_slice(output.as_slice());
    Some(key)
}

fn compute_mac(
    key: &[u8; 32],
    entry_id: i64,
    scope: BlobCapabilityScope,
    exp: i64,
) -> Result<[u8; 32], BlobCapabilityError> {
    let mut mac = HmacSha256::new_from_slice(key).map_err(|_| BlobCapabilityError::SigningKeyUnavailable)?;
    mac.update(CAPABILITY_DOMAIN_SEPARATOR);
    mac.update(format!("{entry_id}:{}:{exp}", scope.as_str()).as_bytes());
    let output = mac.finalize().into_bytes();
    let mut tag = [0_u8; 32];
    tag.copy_from_slice(output.as_slice());
    Ok(tag)
}

fn system_time_to_unix(time: SystemTime) -> Result<i64, BlobCapabilityError> {
    let dur = time
        .duration_since(UNIX_EPOCH)
        .map_err(|_| BlobCapabilityError::InvalidParameters)?;
    i64::try_from(dur.as_secs()).map_err(|_| BlobCapabilityError::InvalidParameters)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::{BlobCapabilityError, BlobCapabilityScope, BlobCapabilitySigner};

    #[test]
    fn mints_verifies_and_enforces_scope_expiry_and_tampering() {
        let signer = BlobCapabilitySigner::from_secret_material(Some(b"test-secret"));
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let (exp, sig) = signer
            .sign_at(99, BlobCapabilityScope::Write, now, Duration::from_secs(120))
            .expect("sign");

        assert_eq!(
            signer.verify_at(
                99,
                "write",
                exp,
                &sig,
                BlobCapabilityScope::Write,
                now + Duration::from_secs(10)
            ),
            Ok(())
        );

        // Wrong scope rejected.
        assert_eq!(
            signer.verify_at(
                99,
                "write",
                exp,
                &sig,
                BlobCapabilityScope::Read,
                now + Duration::from_secs(10)
            ),
            Err(BlobCapabilityError::WrongScope)
        );

        // Tampered entry_id rejected.
        assert_eq!(
            signer.verify_at(
                100,
                "write",
                exp,
                &sig,
                BlobCapabilityScope::Write,
                now + Duration::from_secs(10)
            ),
            Err(BlobCapabilityError::InvalidSignature)
        );

        // Expired rejected.
        assert_eq!(
            signer.verify_at(
                99,
                "write",
                exp,
                &sig,
                BlobCapabilityScope::Write,
                now + Duration::from_secs(120)
            ),
            Err(BlobCapabilityError::Expired)
        );

        // Unconfigured signer fails closed.
        let unconfigured = BlobCapabilitySigner::from_secret_material(None);
        assert_eq!(
            unconfigured.verify_at(99, "write", exp, &sig, BlobCapabilityScope::Write, now),
            Err(BlobCapabilityError::SigningKeyUnavailable)
        );
    }
}
