//! Runs before every handler: finds out who is asking and turns away who may not.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use sqlx::PgPool;

use crate::access::{self, Verdict};
use crate::jwt::{self, JwtError, JwtVerifier};
use crate::{Principal, stream_token};

/// Whether this caller may have the media a path names: the library of a media file, image or
/// game, or the photo itself. Asked for people only; node traffic is not judged.
#[async_trait::async_trait]
pub trait MediaAccess: Send + Sync {
    /// Whether the path is one this judge has an opinion about.
    fn applies_to(&self, path: &str) -> bool;
    /// `false` answers 404: what somebody may not see does not exist for them.
    async fn allowed(&self, path: &str, principal: &Principal) -> anyhow::Result<bool>;
}

#[derive(Clone)]
pub struct AuthState {
    pub jwt: Arc<JwtVerifier>,
    pub pool: PgPool,
    pub media_access: Option<Arc<dyn MediaAccess>>,
}

/// The caller of this request, for handlers: `Extension<Principal>` when somebody is signed in.
pub async fn authenticate(State(state): State<AuthState>, mut request: Request, next: Next) -> Response {
    let path = request.uri().path().to_string();
    let headers = request.headers();
    let authorization = headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());

    let principal = if let Some(token) = jwt::bearer_token(authorization) {
        // A login that is presented must be good: a bad one is never treated as no login.
        match state.jwt.verify(token).await {
            Ok(principal) => Some(principal),
            Err(JwtError::Invalid(reason)) => return invalid_token(&reason),
            Err(JwtError::KeysUnavailable(reason)) => {
                tracing::error!("Cannot verify a login: {reason}");
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        }
    } else if stream_token::applies_to(&path) {
        let cookies = headers.get(header::COOKIE).and_then(|value| value.to_str().ok());
        match stream_token::extract(request.uri().query(), cookies) {
            Some(token) => match stream_token::lookup(&state.pool, &token).await {
                Ok(facts) => facts.and_then(|facts| stream_token::principal_for(&facts, &path)),
                Err(error) => {
                    tracing::error!("Cannot look a stream token up: {error}");
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                }
            },
            None => None,
        }
    } else {
        None
    };

    match access::judge(access::requirement(request.method(), &path), principal.as_ref()) {
        Verdict::Allowed => {}
        Verdict::Unauthenticated => return StatusCode::UNAUTHORIZED.into_response(),
        Verdict::Forbidden => return StatusCode::FORBIDDEN.into_response(),
    }

    if let (Some(principal), Some(judge)) = (&principal, &state.media_access)
        && !principal.is_node()
        && judge.applies_to(&path)
    {
        match judge.allowed(&path, principal).await {
            Ok(true) => {}
            Ok(false) => return StatusCode::NOT_FOUND.into_response(),
            Err(error) => {
                tracing::error!("Cannot decide who may see {path}: {error:#}");
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        }
    }

    if let Some(principal) = principal {
        request.extensions_mut().insert(principal);
    }
    next.run(request).await
}

fn invalid_token(reason: &str) -> Response {
    let description: String = reason.chars().filter(|c| *c != '"' && *c != '\\' && !c.is_control()).collect();
    let challenge = format!("Bearer error=\"invalid_token\", error_description=\"{description}\"");
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::UNAUTHORIZED;
    if let Ok(value) = HeaderValue::from_str(&challenge) {
        response.headers_mut().insert(header::WWW_AUTHENTICATE, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jwt::testing;
    use axum::routing::{get, post};
    use axum::{Extension, Router};
    use ister_db::testing::TestDb;
    use tower::ServiceExt;
    use uuid::Uuid;

    struct OnlyAdmins;

    #[async_trait::async_trait]
    impl MediaAccess for OnlyAdmins {
        fn applies_to(&self, path: &str) -> bool {
            path.starts_with("/hls/")
        }
        async fn allowed(&self, _path: &str, principal: &Principal) -> anyhow::Result<bool> {
            Ok(principal.is_admin())
        }
    }

    async fn who(principal: Option<Extension<Principal>>) -> String {
        principal.map_or_else(|| "nobody".to_string(), |Extension(p)| format!("{}:{}", p.subject, p.bearer))
    }

    fn app(pool: PgPool) -> Router {
        let state = AuthState {
            jwt: Arc::new(testing::verifier(None)),
            pool,
            media_access: Some(Arc::new(OnlyAdmins)),
        };
        Router::new()
            .route("/time", get(who))
            .route("/movies", get(who))
            .route("/hls/{id}/master.m3u8", get(who))
            .route("/mediaFile/{id}/download", get(who))
            .route("/transcode/upload/{id}/{name}", post(who))
            .layer(axum::middleware::from_fn_with_state(state, authenticate))
    }

    async fn call(app: &Router, method: &str, uri: &str, bearer: Option<&str>) -> (StatusCode, String) {
        let mut request = axum::http::Request::builder().method(method).uri(uri);
        if let Some(token) = bearer {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn who_may_ask_what() {
        let Some(db) = TestDb::create().await else { return };
        let app = app(db.pool.clone());
        let user = testing::token("ext-user", &["user"]);
        let admin = testing::token("ext-admin", &["admin"]);
        let stranger = testing::token("ext-stranger", &["offline_access"]);

        assert_eq!(call(&app, "GET", "/time", None).await, (StatusCode::OK, "nobody".into()));
        assert_eq!(call(&app, "GET", "/movies", None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&app, "GET", "/movies", Some("rubbish")).await.0, StatusCode::UNAUTHORIZED);
        // A bad login is refused even where no login is needed.
        assert_eq!(call(&app, "GET", "/time", Some("rubbish")).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&app, "GET", "/movies", Some(&stranger)).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&app, "GET", "/movies", Some(&user)).await, (StatusCode::OK, "ext-user:true".into()));
        assert_eq!(call(&app, "GET", "/mediaFile/1/download", Some(&user)).await.0, StatusCode::FORBIDDEN);

        // What the media judge refuses does not exist.
        let id = Uuid::new_v4();
        assert_eq!(call(&app, "GET", &format!("/hls/{id}/master.m3u8"), Some(&user)).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&app, "GET", &format!("/hls/{id}/master.m3u8"), Some(&admin)).await.0, StatusCode::OK);
        db.close().await;
    }

    #[tokio::test]
    async fn stream_tokens_sign_in_on_their_own_paths() {
        let Some(db) = TestDb::create().await else { return };
        let pool = db.pool.clone();
        let user_id = Uuid::new_v4();
        sqlx::query("insert into user_entity (id, date_created, date_updated, external_id, name, email) values ($1, now(), now(), 'ext-admin', 'a', 'a@example.test')")
            .bind(user_id)
            .execute(&pool)
            .await
            .unwrap();
        let (user_token, node_token, expired) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        for (token, user, download, upload, expires) in [
            (user_token, Some(user_id), false, false, "1 hour"),
            (node_token, None, false, true, "1 hour"),
            (expired, Some(user_id), false, false, "-1 hour"),
        ] {
            sqlx::query(ister_db::sql(format!(
                "insert into stream_token_entity (id, date_created, date_updated, token, user_entity_id, download, upload, backup, expires_at)
                 values (gen_random_uuid(), now(), now(), $1, $2, $3, $4, false, now() + interval '{expires}')"
            )))
            .bind(token)
            .bind(user)
            .bind(download)
            .bind(upload)
            .execute(&pool)
            .await
            .unwrap();
        }
        let app = app(pool);
        let id = Uuid::new_v4();
        // The user of the token is no admin as far as a stream token goes: the judge says no.
        assert_eq!(call(&app, "GET", &format!("/hls/{id}/master.m3u8?token={user_token}"), None).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&app, "GET", &format!("/hls/{id}/master.m3u8?token={expired}"), None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&app, "GET", &format!("/hls/{id}/master.m3u8?token=nonsense"), None).await.0, StatusCode::UNAUTHORIZED);
        // Not a token path: the token is not looked at.
        assert_eq!(call(&app, "GET", &format!("/movies?token={user_token}"), None).await.0, StatusCode::UNAUTHORIZED);
        // An upload token writes and does not read.
        assert_eq!(
            call(&app, "POST", &format!("/transcode/upload/{id}/a.ts?token={node_token}"), None).await,
            (StatusCode::OK, "node:false".into())
        );
        assert_eq!(call(&app, "GET", &format!("/mediaFile/{id}/download?token={node_token}"), None).await.0, StatusCode::UNAUTHORIZED);
        db.close().await;
    }
}
