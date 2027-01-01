//! The HTTP server the routes of the other crates are mounted on.

use std::net::SocketAddr;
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
            port: config.parse_or("server.port", "port", 8080)?,
            context_path: normalize_context_path(&config.string_or("server.servlet.context-path", "")?),
            management_port: config.parse_or("management.server.port", "port", 8081)?,
        })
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
    port: u16,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    // Both address families through one socket: a cluster that speaks IPv6 only reaches the
    // server as well as one that speaks IPv4. A machine without IPv6 gets the IPv4 socket.
    let listener = match TcpListener::bind(SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port))).await {
        Ok(listener) => listener,
        Err(_) => TcpListener::bind(SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, port))).await?,
    };
    tracing::info!("Listening on port {port}");
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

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
