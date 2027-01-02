//! The HTTP server the routes of the other crates are mounted on.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use axum::Router;
use axum::http::{Extensions, HeaderMap, Method, StatusCode, Version, header};
use ister_config::{Config, ConfigError};
use tokio::net::TcpListener;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{Predicate, SizeAbove};
use tower_http::cors::{Any, CorsLayer};

use crate::middleware::{AuthState, authenticate};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSettings {
    /// The address to listen on (`server.address`); every address of this machine when not set.
    pub address: Option<IpAddr>,
    /// The same for the health and metrics endpoints (`management.server.address`).
    pub management_address: Option<IpAddr>,
    pub port: u16,
    /// `""` or `/something`, never with a slash at the end.
    pub context_path: String,
    /// The health and metrics endpoints have a port of their own, so they are not exposed
    /// along with the API.
    pub management_port: u16,
}

impl ServerSettings {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        Ok(Self {
            address: address(config, "server.address")?,
            management_address: match address(config, "management.server.address")? {
                Some(address) => Some(address),
                None => address(config, "server.address")?,
            },
            port: config.parse_or("server.port", "port", 8080)?,
            context_path: normalize_context_path(&config.string_or("server.servlet.context-path", "")?),
            management_port: config.parse_or("management.server.port", "port", 8081)?,
        })
    }
}

fn address(config: &Config, key: &str) -> Result<Option<IpAddr>, ConfigError> {
    match config.non_empty(key)? {
        None => Ok(None),
        Some(text) => text.trim().parse().map(Some).map_err(|_| ConfigError::Invalid {
            key: key.to_string(),
            value: text,
            expected: "IP address",
        }),
    }
}

pub fn normalize_context_path(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    }
}

/// The path of a URL as far as routes go: `http://host/ister/` → `/ister`, no path → `""`.
pub fn path_prefix_of(url: &str) -> String {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = after_scheme.find('/').map_or("", |at| &after_scheme[at..]);
    let path = path.split(['?', '#']).next().unwrap_or("");
    normalize_context_path(path)
}

/// Puts authentication, CORS and compression around the routes and the context path in front.
pub fn assemble(routes: Router, auth: AuthState, settings: &ServerSettings) -> Router {
    // Every path, any origin, the simple methods: the web player is on another origin. That
    // only GET, HEAD and POST pass a preflight is why the API has no other methods.
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([Method::GET, Method::HEAD, Method::POST])
        .allow_headers(Any)
        .max_age(Duration::from_secs(1800));
    // Answers of the API are JSON, which shrinks to a fraction. Media, images and subtitles
    // are compressed already or served in ranges.
    let compression = CompressionLayer::new().gzip(true).compress_when(SizeAbove::new(2048).and(is_json));
    let app = routes.layer(axum::middleware::from_fn_with_state(auth, authenticate)).layer(cors).layer(compression);
    if settings.context_path.is_empty() { app } else { Router::new().nest(&settings.context_path, app) }
}

fn is_json(_: StatusCode, _: Version, headers: &HeaderMap, _: &Extensions) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json") || value.starts_with("application/graphql-response+json"))
}

/// Serves until `shutdown` resolves, then lets the requests under way finish.
pub async fn serve(
    app: Router,
    address: Option<IpAddr>,
    port: u16,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let listener = match address {
        Some(address) => TcpListener::bind(SocketAddr::from((address, port))).await?,
        // Both address families through one socket: a cluster that speaks IPv6 only reaches
        // the server as well as one that speaks IPv4. A machine without IPv6 gets the IPv4 socket.
        None => match TcpListener::bind(SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port))).await {
            Ok(listener) => listener,
            Err(_) => TcpListener::bind(SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, port))).await?,
        },
    };
    match address {
        Some(address) => tracing::info!("Listening on {address}, port {port}"),
        None => tracing::info!("Listening on port {port}"),
    }
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_to_listen_on() {
        let with = |env: &[(&str, &str)]| {
            let env = env.iter().map(|(name, value)| (name.to_string(), value.to_string()));
            ServerSettings::from_config(&Config::with_defaults(env).unwrap())
        };
        let all = with(&[]).unwrap();
        assert_eq!((all.address, all.management_address), (None, None));
        let local = with(&[("SERVER_ADDRESS", "127.0.0.1")]).unwrap();
        assert_eq!(local.address, Some(IpAddr::from([127, 0, 0, 1])));
        assert_eq!(local.management_address, local.address);
        assert!(with(&[("SERVER_ADDRESS", "localhost")]).is_err());
    }

    #[test]
    fn context_paths() {
        assert_eq!(normalize_context_path(""), "");
        assert_eq!(normalize_context_path("/"), "");
        assert_eq!(normalize_context_path("/ister/"), "/ister");
        assert_eq!(normalize_context_path("ister"), "/ister");
    }

    #[test]
    fn the_path_of_the_server_url() {
        assert_eq!(path_prefix_of("http://localhost:8080"), "");
        assert_eq!(path_prefix_of("http://localhost:8080/"), "");
        assert_eq!(path_prefix_of("https://media.example.test/ister/"), "/ister");
        assert_eq!(path_prefix_of("https://media.example.test/a/b?x=1"), "/a/b");
    }
}
