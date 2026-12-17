use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use laravel::crypt::Encrypter;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::Zeroizing;

/// Envelope AAD binding for the paired GitHub App's PEM private key.
pub const AAD_GITHUB_PRIVATE_KEY_PEM: &str = "tachyon.github_app.private_key_pem.v1";

/// Envelope AAD binding for the paired GitHub App's webhook secret.
pub const AAD_GITHUB_WEBHOOK_SECRET: &str = "tachyon.github_app.webhook_secret.v1";

/// Envelope AAD binding for Tachyon's local HTTPS proxy Root CA private key PEM.
pub const AAD_PROXY_CA_PRIVATE_KEY_PEM: &str = "tachyon.proxy_ca.private_key_pem.v1";

const ENVELOPE_VERSION: u8 = 1;
const ENVELOPE_ALG: &str = "aes-256-gcm";
const DEK_LEN: usize = 32;

/// Redacting, zeroize-on-drop wrapper for decrypted key material, webhook secrets,
/// bearer tokens, and JIT runner configs.
///
/// Intentionally does not implement `Serialize` so secret values cannot accidentally
/// be emitted in API responses or logs.
#[derive(Clone)]
pub struct SecretString(Zeroizing<String>);

impl SecretString {
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    #[must_use]
    pub fn expose_secret(&self) -> &str {
        self.0.as_str()
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Errors produced during envelope encryption or decryption.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum EnvelopeError {
    #[error("failed to generate cryptographic randomness")]
    RandomGeneration,
    #[error("failed to wrap or unwrap data encryption key with APP_KEY")]
    KeyWrap,
    #[error("malformed encrypted envelope")]
    MalformedEnvelope,
    #[error("envelope version or algorithm is unsupported")]
    UnsupportedEnvelope,
    #[error("envelope context mismatch")]
    ContextMismatch,
    #[error("envelope authentication or decryption failed")]
    DecryptionFailed,
    #[error("decrypted secret is not valid UTF-8")]
    InvalidUtf8,
}

#[derive(Serialize, Deserialize)]
struct EncryptedEnvelope {
    v: u8,
    alg: String,
    aad: String,
    wrapped_dek: String,
    nonce: String,
    ciphertext: String,
}

/// Envelope-encrypt `plaintext` with a fresh random 256-bit AES-GCM data encryption key (DEK)
/// whose key material is wrapped by `APP_KEY` via Laravel's `Encrypter` and bound to `aad_context`.
pub fn encrypt_envelope(
    encrypter: &Encrypter,
    aad_context: &str,
    plaintext: &SecretString,
) -> Result<String, EnvelopeError> {
    let rng = SystemRandom::new();

    let mut dek = Zeroizing::new([0_u8; DEK_LEN]);
    rng.fill(dek.as_mut()).map_err(|_| EnvelopeError::RandomGeneration)?;

    let mut nonce_bytes = [0_u8; NONCE_LEN];
    rng.fill(&mut nonce_bytes)
        .map_err(|_| EnvelopeError::RandomGeneration)?;

    let unbound = UnboundKey::new(&AES_256_GCM, dek.as_ref()).map_err(|_| EnvelopeError::DecryptionFailed)?;
    let key = LessSafeKey::new(unbound);

    let mut buffer = Zeroizing::new(plaintext.as_bytes().to_vec());
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_bytes),
        Aad::from(aad_context.as_bytes()),
        &mut *buffer,
    )
    .map_err(|_| EnvelopeError::DecryptionFailed)?;

    let dek_b64 = Zeroizing::new(STANDARD.encode(dek.as_ref()));
    let wrapped_dek = encrypter
        .encrypt_string(dek_b64.as_str())
        .map_err(|_| EnvelopeError::KeyWrap)?;

    let envelope = EncryptedEnvelope {
        v: ENVELOPE_VERSION,
        alg: ENVELOPE_ALG.to_owned(),
        aad: aad_context.to_owned(),
        wrapped_dek,
        nonce: STANDARD.encode(nonce_bytes),
        ciphertext: STANDARD.encode(buffer.as_slice()),
    };

    serde_json::to_string(&envelope).map_err(|_| EnvelopeError::MalformedEnvelope)
}

/// Decrypt an envelope produced by `encrypt_envelope`, verifying the expected `aad_context`
/// and returning a zeroizing `SecretString`.
pub fn decrypt_envelope(
    encrypter: &Encrypter,
    expected_aad_context: &str,
    raw_envelope: &str,
) -> Result<SecretString, EnvelopeError> {
    let envelope: EncryptedEnvelope =
        serde_json::from_str(raw_envelope).map_err(|_| EnvelopeError::MalformedEnvelope)?;

    if envelope.v != ENVELOPE_VERSION || envelope.alg != ENVELOPE_ALG {
        return Err(EnvelopeError::UnsupportedEnvelope);
    }

    if envelope.aad != expected_aad_context {
        return Err(EnvelopeError::ContextMismatch);
    }

    let dek_b64 = Zeroizing::new(
        encrypter
            .decrypt_string(&envelope.wrapped_dek)
            .map_err(|_| EnvelopeError::KeyWrap)?,
    );
    let dek = Zeroizing::new(
        STANDARD
            .decode(dek_b64.as_bytes())
            .map_err(|_| EnvelopeError::MalformedEnvelope)?,
    );
    if dek.len() != DEK_LEN {
        return Err(EnvelopeError::MalformedEnvelope);
    }

    let nonce_vec = STANDARD
        .decode(envelope.nonce.as_bytes())
        .map_err(|_| EnvelopeError::MalformedEnvelope)?;
    let nonce_bytes: [u8; NONCE_LEN] = nonce_vec.try_into().map_err(|_| EnvelopeError::MalformedEnvelope)?;

    let mut ciphertext = Zeroizing::new(
        STANDARD
            .decode(envelope.ciphertext.as_bytes())
            .map_err(|_| EnvelopeError::MalformedEnvelope)?,
    );

    let unbound = UnboundKey::new(&AES_256_GCM, dek.as_slice()).map_err(|_| EnvelopeError::DecryptionFailed)?;
    let key = LessSafeKey::new(unbound);

    let plaintext = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(expected_aad_context.as_bytes()),
            &mut ciphertext,
        )
        .map_err(|_| EnvelopeError::DecryptionFailed)?;

    let utf8 = String::from_utf8(plaintext.to_vec()).map_err(|_| EnvelopeError::InvalidUtf8)?;
    Ok(SecretString::new(utf8))
}

#[cfg(test)]
mod tests {
    use laravel::crypt::{Cipher, Encrypter};

    use super::{
        AAD_GITHUB_PRIVATE_KEY_PEM, AAD_GITHUB_WEBHOOK_SECRET, EnvelopeError, SecretString, decrypt_envelope,
        encrypt_envelope,
    };

    fn test_encrypter(byte: u8) -> Encrypter {
        Encrypter::new([byte; 32], Cipher::Aes256Cbc).expect("valid key")
    }

    #[test]
    fn secret_string_redacts_debug_and_display() {
        let secret = SecretString::new("ghs_super_secret_token");
        assert_eq!(format!("{secret:?}"), "[REDACTED]");
        assert_eq!(format!("{secret}"), "[REDACTED]");
        assert_eq!(secret.expose_secret(), "ghs_super_secret_token");
    }

    #[test]
    fn envelope_round_trip_and_context_binding() {
        let encrypter = test_encrypter(0x11);
        let plaintext = SecretString::new("my-webhook-secret-value");

        let envelope = encrypt_envelope(&encrypter, AAD_GITHUB_WEBHOOK_SECRET, &plaintext).expect("encrypt");
        assert!(!envelope.contains("my-webhook-secret-value"));

        let decrypted = decrypt_envelope(&encrypter, AAD_GITHUB_WEBHOOK_SECRET, &envelope).expect("decrypt");
        assert_eq!(decrypted.expose_secret(), "my-webhook-secret-value");

        // Cross-field substitution (wrong AAD) must fail closed.
        let wrong_aad = decrypt_envelope(&encrypter, AAD_GITHUB_PRIVATE_KEY_PEM, &envelope);
        assert!(matches!(wrong_aad, Err(EnvelopeError::ContextMismatch)));

        // Wrong APP_KEY must fail closed.
        let other_encrypter = test_encrypter(0x22);
        let wrong_key = decrypt_envelope(&other_encrypter, AAD_GITHUB_WEBHOOK_SECRET, &envelope);
        assert!(matches!(wrong_key, Err(EnvelopeError::KeyWrap)));
    }
}
