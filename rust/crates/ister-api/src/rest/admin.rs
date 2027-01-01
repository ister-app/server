//! What an admin asks of one node.

use std::sync::{Arc, LazyLock};

use axum::extract::State;
use axum::routing::get;
use axum::{Extension, Json, Router};
use ister_config::Config;
use ister_web::Principal;
use regex::Regex;
use serde::Serialize;

use crate::app::App;
use crate::{ApiError, ApiResult};

pub fn routes() -> Router<Arc<App>> {
    Router::new().route("/admin/config", get(config))
}

/// For a handler only an admin may reach.
pub fn require_admin(principal: Option<&Principal>) -> ApiResult<&Principal> {
    match principal {
        None => Err(ApiError::Unauthorized),
        Some(principal) if principal.is_admin() => Ok(principal),
        Some(_) => Err(ApiError::Forbidden),
    }
}

const MASK: &str = "******";
/// Outside `app.ister`: where the node connects to, and the switches that bit before.
const OTHER_KEYS: &[&str] = &[
    "spring.profiles.active",
    "spring.datasource.url",
    "spring.datasource.username",
    "spring.datasource.hikari.maximum-pool-size",
    "spring.rabbitmq.host",
    "spring.rabbitmq.port",
    "spring.rabbitmq.username",
    "spring.rabbitmq.virtual-host",
    "spring.jpa.open-in-view",
    "spring.threads.virtual.enabled",
    "spring.security.oauth2.resourceserver.jwt.issuer-uri",
    "server.port",
    "management.server.port",
];

fn pattern(text: &str) -> Regex {
    Regex::new(text).unwrap_or_else(|error| panic!("{text}: {error}"))
}

static SECRET_KEY: LazyLock<Regex> = LazyLock::new(|| {
    pattern("password|passwd|secret|token|credential|api[-_.]?key|access[-_.]?key|private[-_.]?key")
});
/// A setting ABOUT a secret (how long a token lives) is not one: showing it is the point.
static ABOUT_A_SECRET: LazyLock<Regex> =
    LazyLock::new(|| pattern("[-_.](ttl|timeout|expiry|lifetime|interval|days|hours|minutes|seconds|enabled)$"));
/// `scheme://user:password@host`
static URL_PASSWORD: LazyLock<Regex> = LazyLock::new(|| pattern(r"(://[^/:@\s]+:)[^@/\s]+(@)"));
/// `?password=…` and the like inside a URL.
static QUERY_SECRET: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)((?:password|secret|token|key)=)[^&;\s]+"));

/// Secrets never leave the process: a key that names a password, secret, token, key or
/// credential is masked, and so is the password inside a URL.
pub fn masked(name: &str, value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let key = name.to_lowercase();
    if SECRET_KEY.is_match(&key) && !ABOUT_A_SECRET.is_match(&key) {
        return MASK.to_string();
    }
    let without_password = URL_PASSWORD.replace_all(value, format!("${{1}}{MASK}${{2}}"));
    QUERY_SECRET.replace_all(&without_password, format!("${{1}}{MASK}")).into_owned()
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Property {
    pub name: String,
    pub value: String,
    pub source: String,
}

/// The configuration this process runs with, sorted by name: every `app.ister` key, a handful
/// of others that decide how the node connects, and which source each value comes from.
/// "I set the variable and nothing changed" is answered by seeing the default still win.
pub fn properties(config: &Config) -> Vec<Property> {
    config
        .effective("app.ister.", "APP_ISTER_", OTHER_KEYS)
        .into_iter()
        .map(|entry| Property { value: masked(&entry.name, &entry.value), name: entry.name, source: entry.source })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NodeConfig {
    node_name: String,
    version: String,
    properties: Vec<Property>,
}

async fn config(State(app): State<Arc<App>>, principal: Option<Extension<Principal>>) -> ApiResult<Json<NodeConfig>> {
    require_admin(principal.as_ref().map(|Extension(principal)| principal))?;
    let version = app.config.string_or("git.build.version", "?.?.?-development").map_err(ApiError::internal)?;
    Ok(Json(NodeConfig { node_name: app.node_name.clone(), version, properties: properties(&app.config) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_masked_and_a_setting_about_one_is_not() {
        assert_eq!(masked("app.ister.server.tmdb.api-key", "abc"), MASK);
        assert_eq!(masked("APP_ISTER_S3_CONNECTIONS_0_SECRETKEY", "abc"), MASK);
        assert_eq!(masked("app.ister.s3.connections[0].access-key", "abc"), MASK);
        assert_eq!(masked("app.ister.stream-token.ttl", "PT4H"), "PT4H");
        assert_eq!(masked("app.ister.server.name", "node-a"), "node-a");
        assert_eq!(masked("app.ister.server.tmdb.api-key", ""), "");
    }

    #[test]
    fn the_password_inside_a_url_is_masked() {
        assert_eq!(masked("spring.datasource.url", "postgres://ister:hunter2@db/app"), "postgres://ister:******@db/app");
        assert_eq!(
            masked("app.ister.some.url", "http://h/x?user=a&password=b&Token=c;d"),
            "http://h/x?user=a&password=******&Token=******;d"
        );
        assert_eq!(masked("app.ister.server.url", "http://localhost:8080"), "http://localhost:8080");
    }

    #[test]
    fn the_configuration_names_no_secret() {
        let env = [("TMDB_APIKEY".to_string(), "contract".to_string())];
        let mut config = Config::with_defaults(env).unwrap();
        config.set("app.ister.server.tmdb.api-key", "contract");
        let all = properties(&config);
        assert!(all.iter().any(|property| property.name == "app.ister.server.name"));
        let key = all.iter().find(|property| property.name == "app.ister.server.tmdb.api-key").unwrap();
        assert_eq!(key.value, MASK);
    }
}
