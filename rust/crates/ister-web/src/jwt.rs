//! The login: a JWT of the OIDC provider (`spring.security.oauth2.resourceserver.jwt.issuer-uri`).
//!
//! A token is accepted when it is signed by a key of the issuer, comes from that issuer, is
//! within its lifetime and, when `app.ister.server.oidc.audience` is set, was meant for this
//! server. The roles are the `roles` claim.

use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{Duration, Instant};

use ister_config::{Config, ConfigError};
use jsonwebtoken::jwk::{Jwk, JwkSet};
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::{Principal, Role};

/// How far the clocks of the issuer and this server may be apart.
const CLOCK_SKEW_SECONDS: u64 = 60;
/// A token with a key id nobody knows makes the keys be fetched again, but not more often
/// than this: otherwise anybody could make the server hammer its issuer.
const REFETCH_INTERVAL: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Signatures a login token may carry. Never a symmetric one: the keys are public.
const ALGORITHMS: &[Algorithm] = &[
    Algorithm::RS256,
    Algorithm::RS384,
    Algorithm::RS512,
    Algorithm::PS256,
    Algorithm::PS384,
    Algorithm::PS512,
    Algorithm::ES256,
    Algorithm::ES384,
    Algorithm::EdDSA,
];

#[derive(Debug, thiserror::Error)]
pub enum JwtError {
    /// The token is not acceptable: 401.
    #[error("invalid token: {0}")]
    Invalid(String),
    /// The issuer's keys cannot be had right now.
    #[error("the keys of the issuer are unavailable: {0}")]
    KeysUnavailable(String),
}

#[derive(Debug, Deserialize)]
struct Claims {
    sub: Option<String>,
    #[serde(default)]
    roles: Roles,
    #[serde(default)]
    aud: Audience,
    azp: Option<String>,
    name: Option<String>,
    email: Option<String>,
}

/// `roles` is a list, or one string with spaces between the names.
#[derive(Debug, Default, Deserialize)]
#[serde(untagged)]
enum Roles {
    List(Vec<String>),
    Text(String),
    #[default]
    None,
}

impl Roles {
    fn names(&self) -> Vec<&str> {
        match self {
            Roles::List(names) => names.iter().map(String::as_str).collect(),
            Roles::Text(text) => text.split(' ').filter(|name| !name.is_empty()).collect(),
            Roles::None => Vec::new(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
    #[default]
    None,
}

impl Audience {
    fn contains(&self, expected: &str) -> bool {
        match self {
            Audience::One(value) => value == expected,
            Audience::Many(values) => values.iter().any(|value| value == expected),
            Audience::None => false,
        }
    }
}

struct Keys {
    by_id: HashMap<String, Jwk>,
    without_id: Vec<Jwk>,
    fetched_at: Option<Instant>,
}

pub struct JwtVerifier {
    issuer: String,
    audience: Option<String>,
    http: reqwest::Client,
    keys: RwLock<Keys>,
    /// One fetch at a time; the others wait for its result.
    fetching: Mutex<()>,
    jwks_uri: RwLock<Option<String>>,
    /// A fixed key set never asks the issuer.
    fixed: bool,
}

impl JwtVerifier {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let issuer = config.string("spring.security.oauth2.resourceserver.jwt.issuer-uri")?;
        let audience = config.non_empty("app.ister.server.oidc.audience")?.map(|value| value.trim().to_string());
        Ok(Self::new(issuer, audience))
    }

    /// The keys are fetched on the first token, so that a server starts without its issuer.
    pub fn new(issuer: impl Into<String>, audience: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(READ_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self {
            issuer: issuer.into(),
            audience: audience.filter(|value| !value.is_empty()),
            http,
            keys: RwLock::new(Keys { by_id: HashMap::new(), without_id: Vec::new(), fetched_at: None }),
            fetching: Mutex::new(()),
            jwks_uri: RwLock::new(None),
            fixed: false,
        }
    }

    /// With keys that are given instead of fetched.
    pub fn with_keys(issuer: impl Into<String>, audience: Option<String>, keys: JwkSet) -> Self {
        let mut verifier = Self::new(issuer, audience);
        verifier.fixed = true;
        verifier.store(keys);
        verifier
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// Who a bearer token is.
    pub async fn verify(&self, token: &str) -> Result<Principal, JwtError> {
        let header = jsonwebtoken::decode_header(token).map_err(|e| JwtError::Invalid(e.to_string()))?;
        if !ALGORITHMS.contains(&header.alg) {
            return Err(JwtError::Invalid(format!("algorithm {:?} is not accepted", header.alg)));
        }
        let candidates = self.candidates(header.kid.as_deref()).await?;
        if candidates.is_empty() {
            return Err(JwtError::Invalid("signed with a key the issuer does not publish".into()));
        }
        let mut validation = Validation::new(header.alg);
        validation.leeway = CLOCK_SKEW_SECONDS;
        validation.validate_nbf = true;
        validation.validate_aud = false;
        validation.set_issuer(&[&self.issuer]);
        validation.set_required_spec_claims(&["exp", "iss"]);

        let mut last_error = None;
        for jwk in &candidates {
            let Ok(key) = DecodingKey::from_jwk(jwk) else { continue };
            match jsonwebtoken::decode::<Claims>(token, &key, &validation) {
                Ok(data) => return self.principal(data.claims),
                Err(error) => last_error = Some(error),
            }
        }
        Err(JwtError::Invalid(last_error.map_or_else(|| "no usable key".to_string(), |e| e.to_string())))
    }

    fn principal(&self, claims: Claims) -> Result<Principal, JwtError> {
        if let Some(expected) = &self.audience
            && !claims.aud.contains(expected)
            && claims.azp.as_deref() != Some(expected.as_str())
        {
            return Err(JwtError::Invalid(format!(
                "The token is not intended for this server (expected aud or azp '{expected}')"
            )));
        }
        Ok(Principal {
            subject: claims.sub.unwrap_or_default(),
            roles: claims.roles.names().into_iter().filter_map(Role::parse).collect(),
            bearer: true,
            name: claims.name,
            email: claims.email,
        })
    }

    async fn candidates(&self, kid: Option<&str>) -> Result<Vec<Jwk>, JwtError> {
        let known = self.lookup(kid);
        if !known.is_empty() || self.fixed {
            return Ok(known);
        }
        let _one_at_a_time = self.fetching.lock().await;
        // Another request may have fetched them while this one waited.
        let known = self.lookup(kid);
        if !known.is_empty() {
            return Ok(known);
        }
        let recently = self.read_keys().fetched_at.is_some_and(|at| at.elapsed() < REFETCH_INTERVAL);
        if recently {
            return Ok(known);
        }
        match self.fetch().await {
            Ok(set) => self.store(set),
            Err(error) => {
                // With keys from before, an unknown key id is the token's problem; without
                // any, nothing can be verified and that is the server's.
                if self.read_keys().fetched_at.is_none() {
                    return Err(JwtError::KeysUnavailable(error));
                }
                tracing::warn!("Could not refresh the keys of {}: {error}", self.issuer);
            }
        }
        Ok(self.lookup(kid))
    }

    fn read_keys(&self) -> std::sync::RwLockReadGuard<'_, Keys> {
        self.keys.read().unwrap_or_else(|e| e.into_inner())
    }

    fn lookup(&self, kid: Option<&str>) -> Vec<Jwk> {
        let keys = self.read_keys();
        match kid {
            Some(kid) => keys.by_id.get(kid).cloned().into_iter().collect(),
            // A token that names no key is tried against all of them.
            None => keys.by_id.values().chain(&keys.without_id).cloned().collect(),
        }
    }

    fn store(&self, set: JwkSet) {
        let mut keys = self.keys.write().unwrap_or_else(|e| e.into_inner());
        keys.by_id.clear();
        keys.without_id.clear();
        for jwk in set.keys {
            match jwk.common.key_id.clone() {
                Some(kid) => {
                    keys.by_id.insert(kid, jwk);
                }
                None => keys.without_id.push(jwk),
            }
        }
        keys.fetched_at = Some(Instant::now());
    }

    async fn fetch(&self) -> Result<JwkSet, String> {
        let known_uri = self.jwks_uri.read().unwrap_or_else(|e| e.into_inner()).clone();
        let uri = match known_uri {
            Some(uri) => uri,
            None => {
                let uri = self.discover().await?;
                *self.jwks_uri.write().unwrap_or_else(|e| e.into_inner()) = Some(uri.clone());
                uri
            }
        };
        let response = self.http.get(&uri).send().await.map_err(|e| format!("{uri}: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("{uri} answered {}", response.status()));
        }
        response.json::<JwkSet>().await.map_err(|e| format!("{uri}: {e}"))
    }

    async fn discover(&self) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Metadata {
            issuer: Option<String>,
            jwks_uri: Option<String>,
        }
        let url = format!("{}/.well-known/openid-configuration", self.issuer.trim_end_matches('/'));
        let response = self.http.get(&url).send().await.map_err(|e| format!("{url}: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("{url} answered {}", response.status()));
        }
        let metadata: Metadata = response.json().await.map_err(|e| format!("{url}: {e}"))?;
        if metadata.issuer.as_deref() != Some(self.issuer.as_str()) {
            return Err(format!(
                "the issuer {url} names ({}) is not the configured one ({})",
                metadata.issuer.unwrap_or_default(),
                self.issuer
            ));
        }
        metadata.jwks_uri.ok_or_else(|| format!("{url} names no jwks_uri"))
    }
}

/// The token of an `Authorization: Bearer …` header.
pub fn bearer_token(authorization: Option<&str>) -> Option<&str> {
    let value = authorization?.trim();
    let (scheme, token) = value.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty()).then(|| token.trim())
}

/// Signing of tokens with a key that is no secret, for the tests of this and other crates.
#[doc(hidden)]
pub mod testing {
    use jsonwebtoken::jwk::JwkSet;
    use jsonwebtoken::{Algorithm, EncodingKey, Header};

    pub const ISSUER: &str = "http://issuer.test/realms/Ister";
    pub const KEY_ID: &str = "test-key";
    const PRIVATE_KEY_DER_BASE64: &str = include_str!("testdata/rsa-test-key.der.b64");
    const MODULUS: &str = include_str!("testdata/rsa-test-key.n");

    pub fn jwks() -> JwkSet {
        serde_json::from_value(serde_json::json!({"keys": [{
            "kty": "RSA", "kid": KEY_ID, "use": "sig", "alg": "RS256", "n": MODULUS.trim(), "e": "AQAB"
        }]}))
        .expect("a valid key set")
    }

    pub fn verifier(audience: Option<&str>) -> super::JwtVerifier {
        super::JwtVerifier::with_keys(ISSUER, audience.map(str::to_string), jwks())
    }

    /// A token of the test issuer, good for five minutes.
    pub fn token(subject: &str, roles: &[&str]) -> String {
        let now = chrono::Utc::now().timestamp();
        sign(&serde_json::json!({"iss": ISSUER, "sub": subject, "roles": roles, "exp": now + 300, "iat": now}))
    }

    pub fn sign(claims: &serde_json::Value) -> String {
        let der = base64_decode(PRIVATE_KEY_DER_BASE64.trim());
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some(KEY_ID.to_string());
        jsonwebtoken::encode(&header, claims, &EncodingKey::from_rsa_der(&der)).expect("signable")
    }

    fn base64_decode(text: &str) -> Vec<u8> {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = Vec::new();
        let (mut buffer, mut bits) = (0u32, 0);
        for byte in text.bytes().filter(|b| *b != b'=') {
            let value = ALPHABET.iter().position(|c| *c == byte).expect("base64") as u32;
            buffer = (buffer << 6) | value;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buffer >> bits) as u8);
                buffer &= (1 << bits) - 1;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use serde_json::json;

    fn now() -> i64 {
        chrono::Utc::now().timestamp()
    }

    #[tokio::test]
    async fn a_token_of_the_issuer_gives_its_subject_and_roles() {
        let principal = verifier(None).verify(&token("ext-1", &["user", "admin", "offline_access"])).await.unwrap();
        assert_eq!(principal.subject, "ext-1");
        assert!(principal.has(Role::User) && principal.has(Role::Admin) && !principal.has(Role::Node));
        assert!(principal.bearer);
    }

    #[tokio::test]
    async fn roles_may_be_one_string() {
        let token = sign(&json!({"iss": ISSUER, "sub": "n", "roles": "node user", "exp": now() + 60}));
        let principal = verifier(None).verify(&token).await.unwrap();
        assert!(principal.has(Role::Node) && principal.has(Role::User));
    }

    #[tokio::test]
    async fn an_expired_token_another_issuer_and_a_missing_expiry_are_refused() {
        let verifier = verifier(None);
        let expired = sign(&json!({"iss": ISSUER, "sub": "a", "exp": now() - 600}));
        let other = sign(&json!({"iss": "http://elsewhere", "sub": "a", "exp": now() + 60}));
        let eternal = sign(&json!({"iss": ISSUER, "sub": "a"}));
        let early = sign(&json!({"iss": ISSUER, "sub": "a", "exp": now() + 900, "nbf": now() + 600}));
        for token in [expired, other, eternal, early, "not.a.token".to_string(), String::new()] {
            assert!(matches!(verifier.verify(&token).await, Err(JwtError::Invalid(_))), "{token}");
        }
        // Within the clock skew is fine.
        let just = sign(&json!({"iss": ISSUER, "sub": "a", "exp": now() - 30}));
        assert!(verifier.verify(&just).await.is_ok());
    }

    #[tokio::test]
    async fn a_tampered_token_and_a_symmetric_signature_are_refused() {
        let verifier = verifier(None);
        let good = token("a", &["user"]);
        let mut parts: Vec<&str> = good.split('.').collect();
        let forged_payload = "eyJpc3MiOiJodHRwOi8vaXNzdWVyLnRlc3QvcmVhbG1zL0lzdGVyIiwic3ViIjoiYiIsImV4cCI6OTk5OTk5OTk5OX0";
        parts[1] = forged_payload;
        assert!(verifier.verify(&parts.join(".")).await.is_err());

        let mut header = jsonwebtoken::Header::new(Algorithm::HS256);
        header.kid = Some(KEY_ID.into());
        let hmac = jsonwebtoken::encode(
            &header,
            &json!({"iss": ISSUER, "sub": "a", "exp": now() + 60}),
            &jsonwebtoken::EncodingKey::from_secret(include_str!("testdata/rsa-test-key.n").as_bytes()).unwrap(),
        )
        .unwrap();
        assert!(matches!(verifier.verify(&hmac).await, Err(JwtError::Invalid(_))));
    }

    #[tokio::test]
    async fn with_an_audience_set_the_token_must_name_it_in_aud_or_azp() {
        let verifier = verifier(Some("ister"));
        let base = |extra: serde_json::Value| {
            let mut claims = json!({"iss": ISSUER, "sub": "a", "exp": now() + 60});
            claims.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            sign(&claims)
        };
        assert!(verifier.verify(&base(json!({"aud": "ister"}))).await.is_ok());
        assert!(verifier.verify(&base(json!({"aud": ["account", "ister"]}))).await.is_ok());
        assert!(verifier.verify(&base(json!({"aud": "account", "azp": "ister"}))).await.is_ok());
        assert!(verifier.verify(&base(json!({"aud": "account", "azp": "other"}))).await.is_err());
        assert!(verifier.verify(&base(json!({}))).await.is_err());
    }

    #[tokio::test]
    async fn an_unknown_key_id_is_refused() {
        let other = JwtVerifier::with_keys(ISSUER, None, JwkSet { keys: Vec::new() });
        assert!(matches!(other.verify(&token("a", &[])).await, Err(JwtError::Invalid(_))));
    }

    #[test]
    fn the_bearer_token_of_a_header() {
        assert_eq!(bearer_token(Some("Bearer abc")), Some("abc"));
        assert_eq!(bearer_token(Some("bearer  abc ")), Some("abc"));
        assert_eq!(bearer_token(Some("Basic abc")), None);
        assert_eq!(bearer_token(Some("Bearer ")), None);
        assert_eq!(bearer_token(None), None);
    }
}
