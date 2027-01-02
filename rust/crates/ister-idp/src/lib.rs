//! The server's own sign-in (`app.ister.idp.enabled`): an OpenID Connect issuer inside the
//! server, with accounts and passwords in its database.
//!
//! A cluster signs in with a provider beside it. Somebody who runs Ister on their own
//! computer has none, and the players only know how to sign in with OpenID Connect. So the
//! server speaks it itself: the discovery document, the authorization code flow with PKCE
//! for a player with a browser, the device flow for one without, and refresh tokens. The
//! rest of the server cannot tell these tokens from a provider's.

pub mod accounts;
mod keys;
mod pages;
mod routes;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ister_config::Config;
use ister_web::jwt::JwtVerifier;
use sqlx::PgPool;
use uuid::Uuid;

pub use crate::accounts::{Account, AccountError, NewAccount};
pub use crate::keys::SigningKeys;
pub use crate::routes::routes;

pub const ENABLED: &str = "app.ister.idp.enabled";
pub const KEY_FILE: &str = "app.ister.idp.key-file";
pub const SETUP_SECRET: &str = "app.ister.idp.setup-secret";
pub const REDIRECT_URIS: &str = "app.ister.idp.redirect-uris";
const ISSUER_URI: &str = "spring.security.oauth2.resourceserver.jwt.issuer-uri";
const DISCOVERY_URL: &str = "springdoc.oAuthFlow.openIdConnectUrl";

/// How long a login token is good for; the player gets a new one with its refresh token.
pub const ACCESS_TOKEN_SECONDS: i64 = 600;
const CODE_LIFETIME: Duration = Duration::from_secs(120);
const DEVICE_LIFETIME: Duration = Duration::from_secs(600);
/// How often a device may ask whether somebody approved it.
const DEVICE_INTERVAL: Duration = Duration::from_secs(5);
/// After this many wrong passwords in a row a name has to wait.
const FAILURES_BEFORE_WAIT: u32 = 5;
const WAIT_AFTER_FAILURES: Duration = Duration::from_secs(30);

pub fn is_enabled(config: &Config) -> anyhow::Result<bool> {
    Ok(config.bool_or(ENABLED, false)?)
}

/// Where the issuer of this server is: under the address the server is reached at.
pub fn issuer_of(config: &Config) -> anyhow::Result<String> {
    Ok(format!("{}/idp", config.string("app.ister.server.url")?.trim_end_matches('/')))
}

/// Makes the server trust its own issuer and name it to the players.
pub fn point_at_self(config: &mut Config) -> anyhow::Result<()> {
    let issuer = issuer_of(config)?;
    config.set(DISCOVERY_URL, format!("{issuer}/.well-known/openid-configuration"));
    config.set(ISSUER_URI, issuer);
    Ok(())
}

/// A login that a player with a browser is in the middle of.
struct Code {
    account: Uuid,
    client_id: String,
    redirect_uri: String,
    challenge: String,
    expires: Instant,
}

/// A login that a player without a browser waits for.
struct Device {
    user_code: String,
    client_id: String,
    challenge: Option<String>,
    expires: Instant,
    approved: Option<Uuid>,
    last_asked: Option<Instant>,
}

#[derive(Default)]
struct Failures {
    count: u32,
    wait_until: Option<Instant>,
}

pub struct Idp {
    pool: PgPool,
    keys: SigningKeys,
    issuer: String,
    /// `""` or `/something`: what the server's paths start with.
    context_path: String,
    cluster_name: String,
    setup_secret: Option<String>,
    redirect_uris: Vec<String>,
    codes: Mutex<HashMap<String, Code>>,
    devices: Mutex<HashMap<String, Device>>,
    failures: Mutex<HashMap<String, Failures>>,
}

impl Idp {
    pub fn from_config(config: &Config, pool: PgPool, context_path: &str) -> anyhow::Result<Self> {
        let key_file = config
            .non_empty(KEY_FILE)?
            .ok_or_else(|| anyhow::anyhow!("{KEY_FILE} is not set: the server's own sign-in needs a place for its key"))?;
        let keys = SigningKeys::load_or_create(&PathBuf::from(key_file))?;
        Ok(Self::new(
            pool,
            keys,
            config.string(ISSUER_URI)?,
            context_path,
            config.string("app.ister.cluster.name")?,
            config.non_empty(SETUP_SECRET)?,
            config.strings(REDIRECT_URIS)?,
        ))
    }

    pub fn new(
        pool: PgPool,
        keys: SigningKeys,
        issuer: impl Into<String>,
        context_path: &str,
        cluster_name: impl Into<String>,
        setup_secret: Option<String>,
        redirect_uris: Vec<String>,
    ) -> Self {
        Self {
            pool,
            keys,
            issuer: issuer.into(),
            context_path: context_path.to_string(),
            cluster_name: cluster_name.into(),
            setup_secret,
            redirect_uris,
            codes: Mutex::default(),
            devices: Mutex::default(),
            failures: Mutex::default(),
        }
    }

    /// What checks the tokens this issuer signs: with the key at hand, so the server never
    /// has to ask itself for it.
    pub fn verifier(&self, audience: Option<String>) -> JwtVerifier {
        JwtVerifier::with_keys(self.issuer.clone(), audience, self.keys.jwk_set())
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// The claims of a login token for this account, as a provider would write them.
    fn claims(&self, account: &Account, client_id: &str) -> serde_json::Value {
        let now = chrono::Utc::now().timestamp();
        let roles: &[&str] = if account.admin { &["user", "admin"] } else { &["user"] };
        serde_json::json!({
            "iss": self.issuer,
            "sub": account.id.to_string(),
            "aud": client_id,
            "azp": client_id,
            "iat": now,
            "exp": now + ACCESS_TOKEN_SECONDS,
            "jti": Uuid::new_v4().to_string(),
            "roles": roles,
            "preferred_username": account.username,
            "name": account.name.clone().unwrap_or_else(|| account.username.clone()),
            "email": account.email,
        })
    }

    /// What the token endpoint answers a player that signed in. `refresh_token` is the one
    /// the player has already, or none to sign a new device in.
    pub async fn tokens(
        &self,
        account: &Account,
        client_id: &str,
        refresh_token: Option<String>,
    ) -> Result<serde_json::Value, AccountError> {
        let refresh_token = match refresh_token {
            Some(token) => token,
            None => accounts::open_session(&self.pool, account.id).await?,
        };
        let token = self
            .keys
            .sign(&self.claims(account, client_id))
            .map_err(|error| AccountError::Internal(error.to_string()))?;
        Ok(serde_json::json!({
            "access_token": token,
            "id_token": token,
            "token_type": "Bearer",
            "expires_in": ACCESS_TOKEN_SECONDS,
            "refresh_token": refresh_token,
            "scope": "openid offline_access",
        }))
    }

    /// The account of this name and password; `Err` with how long to wait after too many
    /// wrong ones in a row.
    async fn sign_in(&self, username: &str, password: &str) -> Result<Option<Account>, SignInRefusal> {
        let name = accounts::normalize(username);
        if let Some(wait) = self.failures().get(&name).and_then(|failures| failures.wait_until)
            && wait > Instant::now()
        {
            return Err(SignInRefusal::Wait);
        }
        let account = accounts::authenticate(&self.pool, &name, password).await.map_err(SignInRefusal::Failed)?;
        let mut failures = self.failures();
        match &account {
            Some(_) => {
                failures.remove(&name);
            }
            None => {
                // Names nobody has are counted too, but not without end.
                if failures.len() > 10_000 {
                    failures.clear();
                }
                let entry = failures.entry(name).or_default();
                entry.count += 1;
                if entry.count >= FAILURES_BEFORE_WAIT {
                    entry.wait_until = Some(Instant::now() + WAIT_AFTER_FAILURES);
                }
            }
        }
        Ok(account)
    }

    fn failures(&self) -> std::sync::MutexGuard<'_, HashMap<String, Failures>> {
        self.failures.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn codes(&self) -> std::sync::MutexGuard<'_, HashMap<String, Code>> {
        let mut codes = self.codes.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = Instant::now();
        codes.retain(|_, code| code.expires > now);
        codes
    }

    fn devices(&self) -> std::sync::MutexGuard<'_, HashMap<String, Device>> {
        let mut devices = self.devices.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = Instant::now();
        devices.retain(|_, device| device.expires > now);
        devices
    }

    /// Whether a login may end at this address. Always on this computer itself, which is
    /// where a desktop player listens; on the server's own address; and where the
    /// configuration says (`app.ister.idp.redirect-uris`, a `*` at the end for "starts with").
    fn redirect_allowed(&self, redirect_uri: &str, own_origin: &str) -> bool {
        let Ok(url) = url::Url::parse(redirect_uri) else { return false };
        if url.fragment().is_some() {
            return false;
        }
        let loopback = match url.host() {
            Some(url::Host::Ipv4(address)) => address.is_loopback(),
            Some(url::Host::Ipv6(address)) => address.is_loopback(),
            Some(url::Host::Domain(name)) => name == "localhost",
            None => false,
        };
        if url.scheme() == "http" && loopback {
            return true;
        }
        if redirect_uri == own_origin || redirect_uri.starts_with(&format!("{own_origin}/")) {
            return true;
        }
        self.redirect_uris.iter().any(|allowed| match allowed.strip_suffix('*') {
            Some(prefix) => !prefix.is_empty() && redirect_uri.starts_with(prefix),
            None => allowed == redirect_uri,
        })
    }
}

enum SignInRefusal {
    Wait,
    Failed(AccountError),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idp(redirect_uris: &[&str]) -> Option<Idp> {
        // No query is made: a pool that never connects will do.
        let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://nobody@127.0.0.1:1/none").ok()?;
        Some(Idp::new(
            pool,
            SigningKeys::from_seed(&[1; 32]),
            "http://127.0.0.1:8080/idp",
            "",
            "Home",
            None,
            redirect_uris.iter().map(|uri| uri.to_string()).collect(),
        ))
    }

    #[tokio::test]
    async fn a_login_ends_on_this_computer_on_the_server_or_where_it_is_told() {
        let idp = idp(&["girens://signed-in", "https://player.example.test/*"]).unwrap();
        let own = "http://192.168.1.5:8080";
        for allowed in [
            "http://127.0.0.1:43123/",
            "http://localhost:9/callback",
            "http://[::1]:5000/",
            "http://192.168.1.5:8080/web/callback",
            "girens://signed-in",
            "https://player.example.test/callback",
        ] {
            assert!(idp.redirect_allowed(allowed, own), "{allowed}");
        }
        for refused in [
            "https://evil.example.test/",
            "http://192.168.1.5:8080.evil.test/",
            "https://127.0.0.1.evil.test/",
            "girens://other",
            "http://127.0.0.1:1/#fragment",
            "not a url",
        ] {
            assert!(!idp.redirect_allowed(refused, own), "{refused}");
        }
    }

    #[test]
    fn the_server_is_its_own_issuer() {
        let env = [("APP_ISTER_SERVER_URL".to_string(), "http://127.0.0.1:9000/".to_string())];
        let mut config = Config::with_defaults(env).unwrap();
        point_at_self(&mut config).unwrap();
        assert_eq!(config.string(ISSUER_URI).unwrap(), "http://127.0.0.1:9000/idp");
        assert_eq!(
            config.string(DISCOVERY_URL).unwrap(),
            "http://127.0.0.1:9000/idp/.well-known/openid-configuration"
        );
    }
}
