//! What every resolver and REST handler of this node shares.

use std::sync::Arc;

use ister_config::{Config, ConfigError};
use ister_core::messaging::{DeadLetters, MessageSender};
use ister_core::status::{ClusterStatus, StatusPublisher};
use ister_db::rows::User;
use ister_domain::library_access::{Allowed, LibraryAccess};
use ister_domain::users::{self, Caller, JwtClaims};
use ister_playback::sharing::PlaybackSharing;
use ister_search::SearchQueryService;
use ister_web::{Principal, Role};
use sqlx::PgPool;

use crate::{ApiError, ApiResult};

/// How this server presents itself to a client that has not signed in yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerMeta {
    pub cluster_name: String,
    pub url: String,
    /// The discovery document of the OIDC provider, where a player starts its login.
    pub open_id_url: String,
    /// Whether both addresses are given as the caller reached the server
    /// (`app.ister.idp.enabled`): a server that signs people in itself is reached by the
    /// computer it runs on at another address than by a television in the house, and each is
    /// told the one that works for it.
    pub as_the_caller_reached_it: bool,
}

impl ServerMeta {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        Ok(Self {
            cluster_name: config.string("app.ister.cluster.name")?,
            url: config.string("app.ister.server.url")?,
            open_id_url: config.string("springdoc.oAuthFlow.openIdConnectUrl")?,
            as_the_caller_reached_it: config.bool_or("app.ister.idp.enabled", false)?,
        })
    }

    /// The url of this server and of its discovery document for a caller that reached it at
    /// `origin` (`http://192.168.1.5:8080`).
    pub fn addresses(&self, origin: Option<&str>) -> (String, String) {
        match origin {
            Some(origin) if self.as_the_caller_reached_it => {
                (at_origin(&self.url, origin), at_origin(&self.open_id_url, origin))
            }
            _ => (self.url.clone(), self.open_id_url.clone()),
        }
    }
}

/// `origin` of the caller's request: its scheme and host, behind a proxy the ones the proxy
/// was reached at. `None` without a `Host`.
pub fn origin_of(headers: &axum::http::HeaderMap) -> Option<String> {
    let first = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(',').next())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let scheme = first("x-forwarded-proto").filter(|scheme| scheme == "https" || scheme == "http");
    let host = first("x-forwarded-host").or_else(|| first("host"))?;
    Some(format!("{}://{host}", scheme.as_deref().unwrap_or("http")))
}

/// The same path at another scheme and host.
fn at_origin(url: &str, origin: &str) -> String {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = after_scheme.find('/').map_or("", |at| &after_scheme[at..]);
    format!("{origin}{path}")
}

#[cfg(test)]
mod meta_tests {
    use super::*;

    #[test]
    fn a_server_that_signs_in_itself_names_the_address_it_was_reached_at() {
        let mut meta = ServerMeta {
            cluster_name: "Home".into(),
            url: "http://127.0.0.1:8080".into(),
            open_id_url: "http://127.0.0.1:8080/idp/.well-known/openid-configuration".into(),
            as_the_caller_reached_it: true,
        };
        assert_eq!(
            meta.addresses(Some("http://192.168.1.5:8080")),
            (
                "http://192.168.1.5:8080".to_string(),
                "http://192.168.1.5:8080/idp/.well-known/openid-configuration".to_string()
            )
        );
        assert_eq!(meta.addresses(None).0, "http://127.0.0.1:8080");
        meta.as_the_caller_reached_it = false;
        assert_eq!(meta.addresses(Some("http://192.168.1.5:8080")).0, "http://127.0.0.1:8080");
    }

    #[test]
    fn the_origin_of_a_request() {
        let mut headers = axum::http::HeaderMap::new();
        assert_eq!(origin_of(&headers), None);
        headers.insert("host", "192.168.1.5:8080".parse().unwrap());
        assert_eq!(origin_of(&headers).as_deref(), Some("http://192.168.1.5:8080"));
        headers.insert("x-forwarded-proto", "https".parse().unwrap());
        assert_eq!(origin_of(&headers).as_deref(), Some("https://192.168.1.5:8080"));
    }
}

/// What this node's FFmpeg can burn into a picture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BurnInSupport {
    pub text: bool,
    pub bitmap: bool,
}

pub struct App {
    pub config: Arc<Config>,
    pub pool: PgPool,
    /// The name of this node (`app.ister.server.name`).
    pub node_name: String,
    /// For the events a request sets off. Send after the transaction that made them true
    /// has committed (`ister_core::messaging::Outbox`).
    pub sender: MessageSender,
    /// For what this node tells the cluster about playback, followers and devices.
    pub publisher: StatusPublisher,
    pub dead_letters: DeadLetters,
    pub meta: ServerMeta,
    pub status: Arc<ClusterStatus>,
    pub sharing: Arc<PlaybackSharing>,
    pub burn_in: BurnInSupport,
    /// Which libraries a caller may see, remembered for a few seconds: one per server, so
    /// that a page of resolvers asks the database once.
    pub library_access: Arc<LibraryAccess>,
    pub search: SearchQueryService,
    /// Play queues, playlists and history: their seams to the rest and what they remember.
    pub playback: Arc<crate::seams::Playback>,
    /// What this node has of a media file's HLS output, as the transcoder tells it (the
    /// fields of `TranscodeState` that are about files). `None` on a server without one.
    pub transcode_state: Option<TranscodeStateSource>,
    /// The services behind the file routes, for the resolvers that share them (artwork, game
    /// saves). `None` in a test that has no use for them.
    pub files: Option<Arc<ister_files::FilesDeps>>,
}

/// Answers the file side of `transcodeState` for one media file.
pub type TranscodeStateSource =
    Arc<dyn Fn(uuid::Uuid) -> futures_util::future::BoxFuture<'static, serde_json::Value> + Send + Sync>;

impl App {
    /// The libraries the caller may see; `None` is all of them.
    pub async fn allowed_libraries(&self, principal: Option<&Principal>) -> ApiResult<Allowed> {
        let principal = principal.ok_or(ApiError::Unauthorized)?;
        let mut connection = self.pool.acquire().await.map_err(ApiError::internal)?;
        Ok(self.library_access.allowed_library_ids(&mut connection, &caller(principal)).await?)
    }

    /// The row of whoever is signed in, made on their first request.
    pub async fn user(&self, principal: Option<&Principal>) -> ApiResult<User> {
        let principal = principal.ok_or(ApiError::Unauthorized)?;
        let mut connection = self.pool.acquire().await.map_err(ApiError::internal)?;
        Ok(users::get_or_create(&mut connection, &caller(principal)).await.map_err(ApiError::internal)?)
    }
}

/// The caller as the domain knows one.
pub fn caller(principal: &Principal) -> Caller {
    if principal.bearer {
        let claims = JwtClaims { name: principal.name.clone(), email: principal.email.clone() };
        Caller::jwt(principal.subject.clone(), claims, principal.has(Role::Admin))
    } else {
        Caller::stream_token(principal.subject.clone())
    }
}
