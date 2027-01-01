//! `/graphql` over HTTP and over a websocket (graphql-transport-ws, and the older graphql-ws).

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use async_graphql::dynamic::Schema;
use async_graphql::http::{GraphiQLSource, WebSocketProtocols, WsMessage};
use async_graphql::{Data, Request};
use axum::body::Bytes;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use ister_web::jwt::{self, JwtVerifier};
use ister_web::Principal;

/// How often the server lets a websocket client know it is still there.
const KEEP_ALIVE: Duration = Duration::from_secs(25);
/// A client that does not say who it is in time is let go.
const CONNECTION_INIT_TIMEOUT: Duration = Duration::from_secs(30);
/// The close code of graphql-transport-ws for a login that is refused.
const CLOSE_UNAUTHORIZED: u16 = 4401;
const CLOSE_INIT_TIMEOUT: u16 = 4408;
const UNAUTHORIZED: &str = "Unauthorized";

#[derive(Clone)]
pub struct GraphqlState {
    pub schema: Schema,
    pub jwt: Arc<JwtVerifier>,
    pub origins: Arc<AllowedOrigins>,
}

pub fn routes(state: GraphqlState) -> Router {
    Router::new()
        .route("/graphql", get(websocket).post(query))
        .route("/graphiql", get(graphiql))
        .with_state(state)
}

async fn graphiql() -> Html<String> {
    Html(GraphiQLSource::build().endpoint("graphql").subscription_endpoint("graphql").finish())
}

async fn query(State(state): State<GraphqlState>, principal: Option<Extension<Principal>>, body: Bytes) -> Response {
    let mut request: Request = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    if let Some(Extension(principal)) = principal {
        request = request.data(principal);
    }
    let answer = state.schema.execute(request).await;
    match serde_json::to_vec(&answer) {
        Ok(body) => ([(header::CONTENT_TYPE, "application/json")], body).into_response(),
        Err(error) => {
            tracing::error!("A GraphQL answer cannot be written: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn websocket(
    State(state): State<GraphqlState>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let Ok(upgrade) = upgrade else { return StatusCode::METHOD_NOT_ALLOWED.into_response() };
    let text = |name: header::HeaderName| headers.get(name).and_then(|value| value.to_str().ok());
    if let Some(origin) = text(header::ORIGIN)
        && !state.origins.allows(origin, text(header::HOST))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let protocol = text(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|offered| offered.split(',').find_map(|name| WebSocketProtocols::from_str(name.trim()).ok()));
    let Some(protocol) = protocol else { return StatusCode::BAD_REQUEST.into_response() };
    upgrade
        .protocols(["graphql-transport-ws", "graphql-ws"])
        .on_upgrade(move |socket| serve(socket, state, protocol))
}

/// The login of a websocket is in the payload of its first message, `{"Authorization":
/// "Bearer …"}`: a browser cannot put a header on the handshake. Without one the connection is
/// anonymous, and each subscription decides what that is worth.
async fn connection_data(jwt: Arc<JwtVerifier>, payload: serde_json::Value) -> async_graphql::Result<Data> {
    let mut data = Data::default();
    let authorization = payload.get("Authorization").or_else(|| payload.get("authorization"));
    if let Some(token) = jwt::bearer_token(authorization.and_then(|value| value.as_str())) {
        match jwt.verify(token).await {
            Ok(principal) => data.insert(principal),
            Err(error) => {
                tracing::debug!("Refusing a websocket login: {error}");
                return Err(async_graphql::Error::new(UNAUTHORIZED));
            }
        }
    }
    Ok(data)
}

async fn serve(socket: WebSocket, state: GraphqlState, protocol: WebSocketProtocols) {
    let (mut sink, stream) = socket.split();
    let (initialised, mut initialised_seen) = tokio::sync::watch::channel(false);
    let input = stream
        .take_while(|message| std::future::ready(message.is_ok()))
        .filter_map(|message| {
            std::future::ready(match message {
                Ok(Message::Text(text)) => Some(text.as_bytes().to_vec()),
                Ok(Message::Binary(bytes)) => Some(bytes.to_vec()),
                _ => None,
            })
        });
    let jwt = state.jwt.clone();
    let mut output = async_graphql::http::WebSocket::new(state.schema.clone(), input, protocol)
        .on_connection_init(move |payload| async move {
            let data = connection_data(jwt, payload).await;
            let _ = initialised.send(true);
            data
        })
        .boxed();

    let mut keep_alive = tokio::time::interval_at(tokio::time::Instant::now() + KEEP_ALIVE, KEEP_ALIVE);
    let init_deadline = tokio::time::sleep(CONNECTION_INIT_TIMEOUT);
    tokio::pin!(init_deadline);
    loop {
        let message = tokio::select! {
            message = output.next() => match message {
                Some(WsMessage::Text(text)) => Message::Text(text.into()),
                Some(WsMessage::Close(code, reason)) => {
                    let code = if reason == UNAUTHORIZED { CLOSE_UNAUTHORIZED } else { code };
                    let _ = sink.send(Message::Close(Some(CloseFrame { code, reason: reason.into() }))).await;
                    return;
                }
                None => return,
            },
            _ = keep_alive.tick() => match protocol {
                WebSocketProtocols::GraphQLWS => Message::Text(r#"{"type":"ping"}"#.into()),
                WebSocketProtocols::SubscriptionsTransportWS => Message::Text(r#"{"type":"ka"}"#.into()),
            },
            _ = &mut init_deadline, if !*initialised_seen.borrow_and_update() => {
                let frame = CloseFrame { code: CLOSE_INIT_TIMEOUT, reason: "Connection initialisation timeout".into() };
                let _ = sink.send(Message::Close(Some(frame))).await;
                return;
            }
        };
        if sink.send(message).await.is_err() {
            return;
        }
    }
}

/// Which pages may open a websocket. A client that sends no `Origin` (an app) is not asked.
///
/// Behind a proxy that terminates TLS the server itself speaks plain HTTP, so a browser on the
/// public `https://` host is not the same origin as the request the server sees. The public
/// host therefore comes from `app.ister.server.url`, in both schemes and on any port;
/// `app.ister.server.websocket.allowed-origins` adds more, `*` allows all. The origin `null`
/// is always allowed: it is what the app on a television sends, being no page of any host.
/// That costs nothing: who asks is told by the token in `connection_init`, never by a cookie
/// the browser adds by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedOrigins {
    patterns: Vec<String>,
}

impl AllowedOrigins {
    pub fn new(server_url: &str, configured: &[String]) -> Self {
        let mut patterns: Vec<String> = configured.iter().map(|origin| origin.trim().to_string()).filter(|o| !o.is_empty()).collect();
        if patterns.iter().any(|pattern| pattern == "*") {
            return Self { patterns: vec!["*".to_string()] };
        }
        patterns.push("null".to_string());
        if let Some(host) = host_of(server_url) {
            for scheme in ["http", "https"] {
                patterns.push(format!("{scheme}://{host}"));
                patterns.push(format!("{scheme}://{host}:*"));
            }
        }
        Self { patterns }
    }

    pub fn allows(&self, origin: &str, request_host: Option<&str>) -> bool {
        let origin = origin.trim().trim_end_matches('/');
        // The page the server itself served.
        let same_origin = request_host.is_some_and(|host| {
            origin.split_once("://").is_some_and(|(_, authority)| authority.eq_ignore_ascii_case(host))
        });
        same_origin
            || self.patterns.iter().any(|pattern| {
                if pattern == "*" {
                    true
                } else if let Some(prefix) = pattern.strip_suffix(":*") {
                    origin
                        .get(..prefix.len())
                        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
                        && origin[prefix.len()..]
                            .strip_prefix(':')
                            .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
                } else {
                    pattern.eq_ignore_ascii_case(origin)
                }
            })
    }
}

fn host_of(url: &str) -> Option<String> {
    let (_, rest) = url.trim().split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = if authority.starts_with('[') {
        authority.split_once(']').map(|(host, _)| format!("{host}]"))?
    } else {
        authority.split(':').next()?.to_string()
    };
    (!host.is_empty()).then_some(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_public_host_may_connect_in_both_schemes_and_on_any_port() {
        let origins = AllowedOrigins::new("https://media.example.test/ister", &[]);
        for origin in ["https://media.example.test", "http://media.example.test", "https://media.example.test:8443", "null"] {
            assert!(origins.allows(origin, None), "{origin}");
        }
        for origin in ["https://evil.test", "https://media.example.test.evil.test", "https://media.example.test:x", "https://media.example.test:"] {
            assert!(!origins.allows(origin, None), "{origin}");
        }
    }

    #[test]
    fn configured_origins_are_added_and_a_star_allows_all() {
        let more = AllowedOrigins::new("http://localhost:8080", &["https://player.example.test".to_string()]);
        assert!(more.allows("https://player.example.test", None));
        assert!(more.allows("http://localhost:3000", None));
        assert!(!more.allows("https://other.test", None));
        assert!(AllowedOrigins::new("", &["*".to_string()]).allows("https://anything.test", None));
    }

    #[test]
    fn the_page_the_server_served_itself_may_connect() {
        let origins = AllowedOrigins::new("", &[]);
        assert!(origins.allows("http://10.0.0.5:8080", Some("10.0.0.5:8080")));
        assert!(!origins.allows("http://10.0.0.5:8080", Some("10.0.0.6:8080")));
    }

    #[test]
    fn hosts_of_urls() {
        assert_eq!(host_of("http://localhost:8080").as_deref(), Some("localhost"));
        assert_eq!(host_of("https://a.example.test/x").as_deref(), Some("a.example.test"));
        assert_eq!(host_of("http://[::1]:8080/").as_deref(), Some("[::1]"));
        assert_eq!(host_of("nonsense"), None);
    }
}
