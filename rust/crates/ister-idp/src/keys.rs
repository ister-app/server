//! The key the server signs its tokens with: made once, kept in a file only the server reads.

use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::SigningKey;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use sha2::{Digest, Sha256};

/// What comes before the 32 bytes of an Ed25519 key in PKCS#8.
const PKCS8_PREFIX: [u8; 16] =
    [0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20];

pub struct SigningKeys {
    key_id: String,
    encoding: EncodingKey,
    public: String,
}

impl SigningKeys {
    /// The key in `file`, which is made when it is not there.
    pub fn load_or_create(file: &Path) -> anyhow::Result<Self> {
        match std::fs::read(file) {
            Ok(bytes) => {
                let seed: [u8; 32] = bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("{} is not a signing key of this server", file.display()))?;
                Ok(Self::from_seed(&seed))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let seed = Self::random_seed()?;
                if let Some(directory) = file.parent() {
                    std::fs::create_dir_all(directory)?;
                }
                write_private(file, &seed)?;
                tracing::info!("Made the key this server signs its logins with: {}", file.display());
                Ok(Self::from_seed(&seed))
            }
            Err(error) => Err(anyhow::Error::from(error).context(format!("reading {}", file.display()))),
        }
    }

    pub fn random_seed() -> anyhow::Result<[u8; 32]> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|error| anyhow::anyhow!("no random numbers: {error}"))?;
        Ok(seed)
    }

    pub fn from_seed(seed: &[u8; 32]) -> Self {
        let public = SigningKey::from_bytes(seed).verifying_key().to_bytes();
        let mut der = PKCS8_PREFIX.to_vec();
        der.extend_from_slice(seed);
        // The id follows from the key, so a new key is a new id and old tokens name one nobody has.
        let key_id = URL_SAFE_NO_PAD.encode(&Sha256::digest(public)[..8]);
        Self { key_id, encoding: EncodingKey::from_ed_der(&der), public: URL_SAFE_NO_PAD.encode(public) }
    }

    /// The public half, as the issuer publishes it.
    pub fn jwks(&self) -> serde_json::Value {
        serde_json::json!({"keys": [{
            "kty": "OKP", "crv": "Ed25519", "use": "sig", "alg": "EdDSA", "kid": self.key_id, "x": self.public
        }]})
    }

    pub fn jwk_set(&self) -> JwkSet {
        serde_json::from_value(self.jwks()).expect("the key set this server makes is one it reads")
    }

    pub fn sign(&self, claims: &serde_json::Value) -> anyhow::Result<String> {
        let mut header = Header::new(Algorithm::EdDSA);
        header.kid = Some(self.key_id.clone());
        Ok(jsonwebtoken::encode(&header, claims, &self.encoding)?)
    }
}

fn write_private(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(file)?.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_web::Role;
    use ister_web::jwt::JwtVerifier;

    #[tokio::test]
    async fn what_the_key_signs_the_server_accepts() {
        let keys = SigningKeys::from_seed(&[7; 32]);
        let now = chrono::Utc::now().timestamp();
        let token = keys
            .sign(&serde_json::json!({"iss": "http://me/idp", "sub": "a", "roles": ["user", "admin"], "exp": now + 60}))
            .unwrap();

        let verifier = JwtVerifier::with_keys("http://me/idp", None, keys.jwk_set());
        let principal = verifier.verify(&token).await.unwrap();
        assert_eq!(principal.subject, "a");
        assert!(principal.has(Role::Admin));

        let other = JwtVerifier::with_keys("http://me/idp", None, SigningKeys::from_seed(&[8; 32]).jwk_set());
        assert!(other.verify(&token).await.is_err());
    }

    #[test]
    fn the_key_is_made_once() {
        let file = std::env::temp_dir().join(format!("ister-idp-key-{}", uuid::Uuid::new_v4()));
        let first = SigningKeys::load_or_create(&file).unwrap();
        let second = SigningKeys::load_or_create(&file).unwrap();
        assert_eq!(first.jwks(), second.jwks());
        std::fs::remove_file(&file).unwrap();
    }
}
