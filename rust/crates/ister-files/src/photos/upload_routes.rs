//! `/photo-upload/**`: photo uploads by ordinary users. GET and POST only — the web player is
//! cross-origin and nothing else is allowed to it.
//!
//! Two ways to sign in. The app in the foreground uses the login. A phone's background backup
//! cannot: a login lives minutes and an upload queued by the phone may run hours later, so the
//! app first asks for a *backup token* (`POST /photo-upload/token`) and sends that as `?token=`.
//! Such a token is tied to one device, opens these endpoints and nothing else, and dies with the
//! device or a year without use. Everything here needs the `user` role; the `admin` role alone
//! does not open it.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use ister_db::rows::User;
use ister_domain::{tokens, users};
use ister_web::{Principal, Role};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio_util::io::StreamReader;
use uuid::Uuid;

use super::uploads::{CreateRequest, DeviceItem, PhotoUploads, UploadError, UploadResult, UploadState};
use super::{Photos, caller_of};

/// A request body is read whole only when it is one of the small JSON ones.
const MAX_JSON_BYTES: usize = 8 << 20;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UploadConfig {
    available: bool,
    node_url: Option<String>,
    chunk_size: i64,
    max_bytes: u64,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TokenRequest {
    device_id: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TokenResponse {
    token: String,
    expires_at: DateTime<Utc>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct CheckRequest {
    device_id: Option<String>,
    items: Option<Vec<DeviceItem>>,
}

#[derive(Serialize)]
struct CheckResponse {
    done: Vec<Option<String>>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct VerifyRequest {
    device_id: Option<String>,
    device_asset_ids: Option<Vec<String>>,
}

#[derive(Serialize)]
struct VerifyResponse {
    safe: Vec<String>,
}

pub(super) fn routes() -> Router<Arc<Photos>> {
    Router::new()
        .route("/photo-upload/config", get(config))
        .route("/photo-upload/token", post(token))
        .route("/photo-upload/check", post(check))
        .route("/photo-upload/verify", post(verify))
        .route("/photo-upload/files", post(create))
        .route("/photo-upload/files/{upload_id}", get(state))
        .route("/photo-upload/files/{upload_id}/chunk", post(chunk))
        .route("/photo-upload/files/{upload_id}/content", post(content))
        .route("/photo-upload/files/{upload_id}/complete", post(complete))
        .route("/photo-upload/files/{upload_id}/abort", post(abort))
}

type Caller = Option<Extension<Principal>>;
type Shared = State<Arc<Photos>>;
type Answer<T> = UploadResult<Json<T>>;

impl IntoResponse for UploadError {
    fn into_response(self) -> Response {
        match self {
            Self::Refused { status, state: Some(state), .. } => (status, Json(*state)).into_response(),
            Self::Refused { status, message, .. } => problem(status, &message),
            Self::Internal(cause) => {
                tracing::error!("Photo upload request failed: {cause:#}");
                problem(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR")
            }
        }
    }
}

/// The problem document of a refusal. Two statuses carry the names they have had since RFC 9110.
fn problem(status: StatusCode, detail: &str) -> Response {
    let title = match status {
        StatusCode::PAYLOAD_TOO_LARGE => "Content Too Large",
        StatusCode::UNPROCESSABLE_ENTITY => "Unprocessable Content",
        other => other.canonical_reason().unwrap_or(""),
    };
    let status_code = status.as_u16();
    let body = serde_json::json!({ "type": "about:blank", "title": title, "status": status_code, "detail": detail });
    let mut response = (status, body.to_string()).into_response();
    response.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("application/problem+json"));
    response
}

/// Somebody with the `user` role.
fn require_user(caller: &Caller) -> UploadResult<&Principal> {
    match caller {
        None => Err(UploadError::refused(StatusCode::UNAUTHORIZED, "Unauthorized")),
        Some(Extension(principal)) if principal.has(Role::User) => Ok(principal),
        Some(_) => Err(UploadError::refused(StatusCode::FORBIDDEN, "Forbidden")),
    }
}

/// The row of the caller, made on the first request of a login.
async fn user_of(photos: &Photos, caller: &Caller) -> UploadResult<User> {
    let principal = require_user(caller)?;
    let mut conn = photos.deps.pool().acquire().await?;
    Ok(users::get_or_create(&mut conn, &caller_of(principal)).await?)
}

fn bad_request(message: &str) -> UploadError {
    UploadError::refused(StatusCode::BAD_REQUEST, message)
}

async fn json<T: DeserializeOwned>(request: Request) -> UploadResult<T> {
    let bytes = axum::body::to_bytes(request.into_body(), MAX_JSON_BYTES)
        .await
        .map_err(|_| bad_request("Failed to read request"))?;
    serde_json::from_slice(&bytes).map_err(|_| bad_request("Failed to read request"))
}

fn require_device_id(device_id: Option<&str>) -> UploadResult<String> {
    match device_id {
        Some(id) if !id.trim().is_empty() && id.encode_utf16().count() <= 64 => Ok(id.trim().to_string()),
        _ => Err(bad_request("deviceId is required")),
    }
}

/// The value of a query parameter, as it was sent.
fn query_parameter(query: Option<&str>, name: &str) -> Option<String> {
    query?.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (key == name).then(|| value.to_string())
    })
}

/// A backup token in use stays alive; one nobody uses expires on its own.
async fn touch_token(photos: &Photos, query: Option<&str>) -> UploadResult<()> {
    if let Some(token) = ister_web::stream_token::extract(query, None) {
        tokens::extend_backup_token(photos.deps.pool(), &token, photos.uploads.settings().backup_token_ttl).await?;
    }
    Ok(())
}

fn content_length(headers: &HeaderMap) -> UploadResult<i64> {
    headers
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|length| *length >= 0)
        .ok_or_else(|| UploadError::refused(StatusCode::LENGTH_REQUIRED, "Content-Length is required"))
}

fn reader(body: Body) -> ister_storage::object_store::Body {
    Box::pin(StreamReader::new(body.into_data_stream().map_err(std::io::Error::other)))
}

/// Whether this server takes photo uploads, and which node to send them to.
async fn config(State(photos): State<Arc<Photos>>, caller: Caller) -> UploadResult<Json<UploadConfig>> {
    require_user(&caller)?;
    let uploads: &PhotoUploads = &photos.uploads;
    let node_url = uploads.upload_node_url().await?;
    Ok(Json(UploadConfig {
        available: node_url.is_some(),
        node_url,
        chunk_size: uploads.chunk_size(),
        max_bytes: uploads.settings().max_bytes,
    }))
}

/// Hands out this device's backup token. Only to a login: a backup token cannot renew itself.
async fn token(State(photos): Shared, caller: Caller, request: Request) -> Answer<TokenResponse> {
    if !require_user(&caller)?.bearer {
        return Err(UploadError::refused(StatusCode::FORBIDDEN, "A backup token is issued to a signed-in user only"));
    }
    let request: TokenRequest = json(request).await?;
    let device_id = require_device_id(request.device_id.as_deref())?;
    let user = user_of(&photos, &caller).await?;
    let ttl = photos.uploads.settings().backup_token_ttl;
    let token = tokens::create_backup_token(photos.deps.pool(), user.id, &device_id, ttl).await?;
    Ok(Json(TokenResponse { token: token.token.to_string(), expires_at: token.expires_at }))
}

async fn check(State(photos): Shared, caller: Caller, request: Request) -> Answer<CheckResponse> {
    require_user(&caller)?;
    let query = request.uri().query().map(str::to_string);
    let request: CheckRequest = json(request).await?;
    touch_token(&photos, query.as_deref()).await?;
    let user = user_of(&photos, &caller).await?;
    let device_id = require_device_id(request.device_id.as_deref())?;
    let done = photos.uploads.check(&user, &device_id, &request.items.unwrap_or_default()).await?;
    Ok(Json(CheckResponse { done }))
}

async fn verify(State(photos): Shared, caller: Caller, request: Request) -> Answer<VerifyResponse> {
    require_user(&caller)?;
    let request: VerifyRequest = json(request).await?;
    let user = user_of(&photos, &caller).await?;
    let device_id = require_device_id(request.device_id.as_deref())?;
    let safe = photos.uploads.verify(&user, &device_id, &request.device_asset_ids.unwrap_or_default()).await?;
    Ok(Json(VerifyResponse { safe }))
}

async fn create(State(photos): Shared, caller: Caller, request: Request) -> Answer<UploadState> {
    require_user(&caller)?;
    let query = request.uri().query().map(str::to_string);
    let request: CreateRequest = json(request).await?;
    touch_token(&photos, query.as_deref()).await?;
    let user = user_of(&photos, &caller).await?;
    Ok(Json(photos.uploads.create(&user, &request).await?))
}

async fn state(
    State(photos): State<Arc<Photos>>,
    caller: Caller,
    Path(upload_id): Path<Uuid>,
) -> UploadResult<Json<UploadState>> {
    let user = user_of(&photos, &caller).await?;
    Ok(Json(photos.uploads.state_of(&user, upload_id).await?))
}

/// One chunk as the raw body; `Content-Length` is required.
async fn chunk(
    State(photos): State<Arc<Photos>>,
    caller: Caller,
    Path(upload_id): Path<Uuid>,
    request: Request,
) -> UploadResult<Json<UploadState>> {
    require_user(&caller)?;
    let offset = query_parameter(request.uri().query(), "offset")
        .and_then(|offset| offset.trim().parse::<i64>().ok())
        .ok_or_else(|| bad_request("offset is required"))?;
    let user = user_of(&photos, &caller).await?;
    let length = content_length(request.headers())?;
    Ok(Json(photos.uploads.chunk(&user, upload_id, offset, reader(request.into_body()), length).await?))
}

/// The whole file as one raw body, then complete — for a phone's background transfer, which
/// the phone runs as a single request from a file and cannot split or follow up on.
async fn content(
    State(photos): State<Arc<Photos>>,
    caller: Caller,
    Path(upload_id): Path<Uuid>,
    request: Request,
) -> UploadResult<Json<UploadState>> {
    let user = user_of(&photos, &caller).await?;
    let uploads = &photos.uploads;
    let state = uploads.state_of(&user, upload_id).await?;
    if state.received_bytes < state.size {
        // A retried background transfer starts over from byte 0, which a partly staged file cannot take.
        if state.received_bytes > 0 {
            return Err(UploadError::Refused {
                status: StatusCode::CONFLICT,
                message: "Upload is partly there; continue with chunks".to_string(),
                state: Some(Box::new(state)),
            });
        }
        let length = content_length(request.headers())?;
        uploads.chunk(&user, upload_id, 0, reader(request.into_body()), length).await?;
    }
    Ok(Json(uploads.complete(&user, upload_id).await?))
}

async fn complete(
    State(photos): State<Arc<Photos>>,
    caller: Caller,
    Path(upload_id): Path<Uuid>,
) -> UploadResult<Json<UploadState>> {
    let user = user_of(&photos, &caller).await?;
    Ok(Json(photos.uploads.complete(&user, upload_id).await?))
}

async fn abort(State(photos): Shared, caller: Caller, Path(upload_id): Path<Uuid>) -> UploadResult<StatusCode> {
    let user = user_of(&photos, &caller).await?;
    photos.uploads.abort(&user, upload_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_id_is_required_and_at_most_64_long() {
        assert_eq!(require_device_id(Some(" phone-1 ")).unwrap(), "phone-1");
        for wrong in [None, Some(""), Some("   "), Some(&*"x".repeat(65))] {
            assert_eq!(require_device_id(wrong).expect_err("refused").status(), StatusCode::BAD_REQUEST);
        }
        assert!(require_device_id(Some(&"x".repeat(64))).is_ok());
    }

    #[test]
    fn the_length_of_a_body_must_be_told() {
        let mut headers = HeaderMap::new();
        assert_eq!(content_length(&headers).expect_err("refused").status(), StatusCode::LENGTH_REQUIRED);
        headers.insert(CONTENT_LENGTH, HeaderValue::from_static("12"));
        assert_eq!(content_length(&headers).unwrap(), 12);
    }

    #[test]
    fn a_query_parameter_is_found_by_its_name() {
        assert_eq!(query_parameter(Some("token=a&offset=42"), "offset").as_deref(), Some("42"));
        assert_eq!(query_parameter(Some("token=a"), "offset"), None);
        assert_eq!(query_parameter(None, "offset"), None);
    }
}
