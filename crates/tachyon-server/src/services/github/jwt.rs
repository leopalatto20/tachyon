use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::rand::SystemRandom;
use ring::rsa::KeyPair;
use ring::signature::RSA_PKCS1_SHA256;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::Zeroizing;

use crate::support::SecretString;

/// Backdate `iat` by 60 seconds to absorb clock drift between Tachyon and GitHub.
pub const JWT_CLOCK_DRIFT_BACKDATE_SECS: i64 = 60;

/// Set `exp` 9 minutes ahead of `now` (10 minutes from `iat`, within GitHub's 10-minute maximum).
pub const JWT_EXPIRY_LEAD_SECS: i64 = 540;

const PKCS1_BEGIN: &str = "-----BEGIN RSA PRIVATE KEY-----";
const PKCS1_END: &str = "-----END RSA PRIVATE KEY-----";
const PKCS8_BEGIN: &str = "-----BEGIN PRIVATE KEY-----";
const PKCS8_END: &str = "-----END PRIVATE KEY-----";

/// Errors returned when parsing a GitHub App private key or signing an RS256 App JWT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum JwtError {
    #[error("private key PEM must be a valid PKCS#1 or PKCS#8 RSA private key")]
    InvalidPem,
    #[error("failed to parse RSA private key material")]
    InvalidRsaKey,
    #[error("failed to serialize JWT claims")]
    Serialization,
    #[error("failed to sign RS256 JWT")]
    SigningFailed,
}

#[derive(Debug, Serialize, Deserialize)]
struct JwtHeader<'a> {
    alg: &'a str,
    typ: &'a str,
}

/// Claims embedded in a GitHub App RS256 JWT.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppJwtClaims {
    pub iat: i64,
    pub exp: i64,
    pub iss: String,
}

/// A validated PKCS#1 or PKCS#8 RSA private key PEM wrapped in a zeroizing, redacting secret.
#[derive(Clone, Debug)]
pub struct ValidatedRsaPrivateKeyPem(SecretString);

impl ValidatedRsaPrivateKeyPem {
    /// Parse and validate that `pem` is a usable PKCS#1 or PKCS#8 RSA private key.
    pub fn parse(pem: SecretString) -> Result<Self, JwtError> {
        parse_rsa_key_pair(pem.expose_secret())?;
        Ok(Self(pem))
    }

    #[must_use]
    pub fn as_secret(&self) -> &SecretString {
        &self.0
    }
}

/// Validate that a PEM string parses as a usable PKCS#1 or PKCS#8 RSA private key.
pub fn validate_rsa_private_key_pem(pem: &str) -> Result<(), JwtError> {
    parse_rsa_key_pair(pem).map(|_| ())
}

/// Sign a GitHub App RS256 JWT for `app_id` at `now_unix_secs` with 60-second clock drift backdating.
pub fn sign_app_jwt(app_id: i64, private_key_pem: &SecretString, now_unix_secs: i64) -> Result<SecretString, JwtError> {
    let key_pair = parse_rsa_key_pair(private_key_pem.expose_secret())?;

    let header = JwtHeader {
        alg: "RS256",
        typ: "JWT",
    };
    let claims = AppJwtClaims {
        iat: now_unix_secs - JWT_CLOCK_DRIFT_BACKDATE_SECS,
        exp: now_unix_secs + JWT_EXPIRY_LEAD_SECS,
        iss: app_id.to_string(),
    };

    let header_json = serde_json::to_vec(&header).map_err(|_| JwtError::Serialization)?;
    let claims_json = serde_json::to_vec(&claims).map_err(|_| JwtError::Serialization)?;

    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header_json),
        URL_SAFE_NO_PAD.encode(claims_json)
    );

    let rng = SystemRandom::new();
    let mut signature = vec![0_u8; key_pair.public().modulus_len()];
    key_pair
        .sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut signature)
        .map_err(|_| JwtError::SigningFailed)?;

    let encoded_sig = URL_SAFE_NO_PAD.encode(&signature);
    Ok(SecretString::new(format!("{signing_input}.{encoded_sig}")))
}

enum PemFormat {
    Pkcs1,
    Pkcs8,
}

fn parse_rsa_key_pair(pem: &str) -> Result<KeyPair, JwtError> {
    let (format, body) = extract_pem_body(pem)?;
    let compact = Zeroizing::new(body.chars().filter(|ch| !ch.is_ascii_whitespace()).collect::<String>());
    let der = Zeroizing::new(STANDARD.decode(compact.as_bytes()).map_err(|_| JwtError::InvalidPem)?);

    match format {
        PemFormat::Pkcs1 => KeyPair::from_der(der.as_slice()).map_err(|_| JwtError::InvalidRsaKey),
        PemFormat::Pkcs8 => KeyPair::from_pkcs8(der.as_slice()).map_err(|_| JwtError::InvalidRsaKey),
    }
}

fn extract_pem_body(pem: &str) -> Result<(PemFormat, &str), JwtError> {
    let trimmed = pem.trim();
    if let Some(rest) = trimmed.strip_prefix(PKCS1_BEGIN)
        && let Some(body) = rest.strip_suffix(PKCS1_END)
    {
        return Ok((PemFormat::Pkcs1, body));
    }

    if let Some(rest) = trimmed.strip_prefix(PKCS8_BEGIN)
        && let Some(body) = rest.strip_suffix(PKCS8_END)
    {
        return Ok((PemFormat::Pkcs8, body));
    }

    Err(JwtError::InvalidPem)
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use ring::signature::{RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};

    use super::{
        AppJwtClaims, JWT_CLOCK_DRIFT_BACKDATE_SECS, JWT_EXPIRY_LEAD_SECS, JwtError, parse_rsa_key_pair, sign_app_jwt,
        validate_rsa_private_key_pem,
    };
    use crate::support::SecretString;

    const TEST_RSA_PKCS1_PEM: &str = "\
-----BEGIN RSA PRIVATE KEY-----
MIIEowIBAAKCAQEAouDZjUPwfJW40abjnBXmdkFusDP4Lcmkkb+t1cv4jyOlD1XS
R70govcS62tOFWt4e/KiXikuKmAHiZOiqXpk31v2ErHxm7+OLeP2E3kd6Z87MkNU
vUotttye1Wg5vvTsR1OvtoLAMdPwufqb7R2JIs5t/wjgYqbNj1tQ0ZPa/DM92XKD
jnaOOEeQIpa7rpgpjd7mgPmTEi0/wnTLDC8/KpMDyP8flindta40pmOxeOGHDaM9
lakf/DI3Yq7zDkAxzkgjyhFW9AZiwhYhxMtsDhdKyYIC8H1T8kPJ78JJXjzJMndY
lzNvnZ99F5xsjeYbeTYKrtE5KIxbFbTEj/Qx8QIDAQABAoIBAAIo4xmZbgXo4lN9
WAVI0Q5+XZ5eggrxYopANWjhVIFpYpXqeGhVHKqshgazHIzyKN3T4M1I1IDhVxg+
6eg/ZDkF+iRTUbXT+2mmXSvy7i+b2egXtnbwFd0X3c9Mm39ptfxYIrtTzoKaodWF
ei3Rt3DLte+syXTla1JcTp0Izd2MNvdxulsVa5yGi2OViZxShHel8k34KquhBVCs
dOOgPzQrwF23eK135Heq/jQ2jrDlGphKejv3c5aN/AEQumEc03zCPPK+HX2LJSJg
7QFy/9TxLh+2S0d3T+lrdjyerQ1c14HtCq3fdnxJsBcfsYRvW0AQzEgtDr8tM++K
EP6UsAECgYEA2gbWCMRNqkqdGyhVx9osClMdCLBJcrgOTvcSFAEwJw3yjBgdCkCg
wQo2e4wAhTVupmW2f1UzW2nj1YPHdUB9oWO61tB3893M7lOcNRgs7ec/OuL+zsze
f8+1h+a9ByGgGaMiL5FjOHP+9lFK7pUxmqQ9fVsuybJHwmkt+i3mUQECgYEAvz8c
ZClg89otR93+nKwGjMTMfFSGsfC/gmmmArqIbIlYImqGDfyyFEGS3PuGjVhs12hF
jhpBdjVXWZuFjlkKj/MHWQ8V7jwKHtiC8ZJmJJz4vgkmtFtrKfCo31KxsP3lMYsL
7FytDbLbCexiY7cMYl1aQQkAujgfvUd7JO0x8PECgYEA2XAX5YZhLoRbSspfQoGD
ioh5XEDz/0Uwf/BIR0soCssOKkmiLKdnqx3UWEK4AiHXyHuIFlWScoiYgEh8k6NN
p7cejz45YyzBRK5+CzWhGWKW3NOl6/jFrhIoqPCldIdEdE0NuwL0QUjt7hoE8Qw5
/E/wQyS89MqoZmsfP3KnUAECgYApEqnLTSO4W2QcKi4zgbKKav2rug+Pia/nlz8D
GQKRpNGb2prdyCaKuSaMdSyJkLMXdBp0EWl7tKsE4KTHVJIzJjOuydGg754Qz9kX
fqSXOmsljRuV4ohaYogyJjVpWK3vfPhbk+/KoF3wfKcI2Vg8i+YFT6SrWcBfS0nE
PXjbUQKBgGob56LR8X3o5zpz0ufrHv/GoyteKA5B72rtm4HeANKj3CKPeNn904Em
L9WkQxv0Y6i+gleYvNQ/IFVHI9QaPOLN49fctAgOYRy5+ozmgyf15scw1tyC7piz
Sfnivp3MQPX4zFz/1Tz9WNzRSTAWcwTmBStSZxqeKJlHRyaLZ39I
-----END RSA PRIVATE KEY-----";

    const TEST_RSA_PKCS8_PEM: &str = "\
-----BEGIN PRIVATE KEY-----
MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQCi4NmNQ/B8lbjR
puOcFeZ2QW6wM/gtyaSRv63Vy/iPI6UPVdJHvSCi9xLra04Va3h78qJeKS4qYAeJ
k6KpemTfW/YSsfGbv44t4/YTeR3pnzsyQ1S9Si223J7VaDm+9OxHU6+2gsAx0/C5
+pvtHYkizm3/COBips2PW1DRk9r8Mz3ZcoOOdo44R5AilruumCmN3uaA+ZMSLT/C
dMsMLz8qkwPI/x+WKd21rjSmY7F44YcNoz2VqR/8MjdirvMOQDHOSCPKEVb0BmLC
FiHEy2wOF0rJggLwfVPyQ8nvwklePMkyd1iXM2+dn30XnGyN5ht5Ngqu0TkojFsV
tMSP9DHxAgMBAAECggEAAijjGZluBejiU31YBUjRDn5dnl6CCvFiikA1aOFUgWli
lep4aFUcqqyGBrMcjPIo3dPgzUjUgOFXGD7p6D9kOQX6JFNRtdP7aaZdK/LuL5vZ
6Be2dvAV3Rfdz0ybf2m1/Fgiu1POgpqh1YV6LdG3cMu176zJdOVrUlxOnQjN3Yw2
93G6WxVrnIaLY5WJnFKEd6XyTfgqq6EFUKx046A/NCvAXbd4rXfkd6r+NDaOsOUa
mEp6O/dzlo38ARC6YRzTfMI88r4dfYslImDtAXL/1PEuH7ZLR3dP6Wt2PJ6tDVzX
ge0Krd92fEmwFx+xhG9bQBDMSC0Ovy0z74oQ/pSwAQKBgQDaBtYIxE2qSp0bKFXH
2iwKUx0IsElyuA5O9xIUATAnDfKMGB0KQKDBCjZ7jACFNW6mZbZ/VTNbaePVg8d1
QH2hY7rW0Hfz3czuU5w1GCzt5z864v7OzN5/z7WH5r0HIaAZoyIvkWM4c/72UUru
lTGapD19Wy7JskfCaS36LeZRAQKBgQC/PxxkKWDz2i1H3f6crAaMxMx8VIax8L+C
aaYCuohsiVgiaoYN/LIUQZLc+4aNWGzXaEWOGkF2NVdZm4WOWQqP8wdZDxXuPAoe
2ILxkmYknPi+CSa0W2sp8KjfUrGw/eUxiwvsXK0NstsJ7GJjtwxiXVpBCQC6OB+9
R3sk7THw8QKBgQDZcBflhmEuhFtKyl9CgYOKiHlcQPP/RTB/8EhHSygKyw4qSaIs
p2erHdRYQrgCIdfIe4gWVZJyiJiASHyTo02ntx6PPjljLMFErn4LNaEZYpbc06Xr
+MWuEiio8KV0h0R0TQ27AvRBSO3uGgTxDDn8T/BDJLz0yqhmax8/cqdQAQKBgCkS
qctNI7hbZBwqLjOBsopq/au6D4+Jr+eXPwMZApGk0Zvamt3IJoq5Jox1LImQsxd0
GnQRaXu0qwTgpMdUkjMmM67J0aDvnhDP2Rd+pJc6ayWNG5XiiFpiiDImNWlYre98
+FuT78qgXfB8pwjZWDyL5gVPpKtZwF9LScQ9eNtRAoGAahvnotHxfejnOnPS5+se
/8ajK14oDkHvau2bgd4A0qPcIo942f3TgSYv1aRDG/RjqL6CV5i81D8gVUcj1Bo8
4s3j19y0CA5hHLn6jOaDJ/XmxzDW3ILumLNJ+eK+ncxA9fjMXP/VPP1Y3NFJMBZz
BOYFK1JnGp4omUdHJotnf0g=
-----END PRIVATE KEY-----";

    #[test]
    fn signs_verifiable_rs256_jwt_with_clock_drift_backdating_for_pkcs1_and_pkcs8() {
        let now = 1_750_000_000_i64;
        for pem in [TEST_RSA_PKCS1_PEM, TEST_RSA_PKCS8_PEM] {
            let secret_pem = SecretString::new(pem);
            let jwt = sign_app_jwt(987_654, &secret_pem, now).expect("sign RS256 JWT");
            assert_eq!(format!("{jwt:?}"), "[REDACTED]");

            let parts: Vec<&str> = jwt.expose_secret().split('.').collect();
            assert_eq!(parts.len(), 3);

            let header: serde_json::Value =
                serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).expect("decode header"))
                    .expect("parse header");
            assert_eq!(header["alg"], "RS256");
            assert_eq!(header["typ"], "JWT");

            let claims: AppJwtClaims =
                serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).expect("decode claims"))
                    .expect("parse claims");
            assert_eq!(claims.iat, now - JWT_CLOCK_DRIFT_BACKDATE_SECS);
            assert_eq!(claims.exp, now + JWT_EXPIRY_LEAD_SECS);
            assert_eq!(claims.exp - claims.iat, 600);
            assert_eq!(claims.iss, "987654");

            let key_pair = parse_rsa_key_pair(pem).expect("parse key pair");
            let public_key = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, key_pair.public().as_ref());
            let signing_input = format!("{}.{}", parts[0], parts[1]);
            let sig = URL_SAFE_NO_PAD.decode(parts[2]).expect("decode signature");
            public_key
                .verify(signing_input.as_bytes(), &sig)
                .expect("RS256 signature must verify");
        }
    }

    #[test]
    fn rejects_invalid_pem_material() {
        assert!(matches!(
            validate_rsa_private_key_pem("not-a-pem"),
            Err(JwtError::InvalidPem)
        ));
        assert!(matches!(
            validate_rsa_private_key_pem("-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----"),
            Err(JwtError::InvalidRsaKey)
        ));
    }
}
