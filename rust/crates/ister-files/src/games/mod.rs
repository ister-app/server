//! Games for the client, which plays them on its own machine, and its saves and achievements:
//!
//! - `GET /game/{id}/manifest`: what to download. Every file with its size, the one to start,
//!   the form and platform, and a `version` (the same value as `Game.version` of the API) by
//!   which an installed client can tell that the game changed.
//! - `GET /game/{id}/file/{*relative}`: one file, with `Range` so that a client can resume.
//!   Game files are not immutable (an upload again keeps the path), so they carry an ETag and
//!   `Last-Modified` with `no-cache`; only the save zips are immutable.
//! - `/game/{id}/saves...`: the caller's save snapshots. List, upload (the zip as the body,
//!   409 when a newer head is in the way), download, restore, delete.
//! - `POST /game/{id}/achievements` and `.../achievements/{source}/{externalId}/icon`: what
//!   the client read from the trophy files or the stats cache.
//!
//! A bearer token or a `?token=` stream token gets in. Whether the caller may see the library
//! of the game is asked here once more, and saves are per user on top of that.

pub mod achievements;
pub mod files;
pub mod saves;

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, ETAG, IF_NONE_MATCH, LAST_MODIFIED, RANGE,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, SecondsFormat, Utc};
use ister_config::{Config, ConfigError};
use ister_db::rows::{Game, GameSave, User};
use ister_domain::users::{self, Caller, JwtClaims};
use ister_storage::StorageError;
use ister_web::Principal;
use ister_web::principal::Role;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use self::files::{GameFile, ManifestCache, Source};
use self::saves::{Stored, Upload};
use crate::error::require_caller;
use crate::{FilesDeps, FilesError, FilesResult, range};

const CACHE_CONTROL_IMMUTABLE: &str = "private, max-age=31536000, immutable";
const CACHE_CONTROL_REVALIDATE: &str = "private, no-cache";
const OCTET_STREAM: &str = "application/octet-stream";
const ZIP: &str = "application/zip";
/// More than any report of achievements is; a body beyond it is refused.
const REPORT_MAX_BYTES: usize = 16 * 1024 * 1024;

/// `app.ister.games.*`, and where an upload is staged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameSettings {
    /// Save snapshots kept per user per game; older ones go when a new one arrives.
    pub save_retention: usize,
    /// The largest save snapshot a client may upload.
    pub save_max_bytes: u64,
    /// The largest achievement icon a client may upload.
    pub achievement_icon_max_bytes: u64,
    pub tmp_dir: String,
}

impl GameSettings {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        Ok(Self {
            save_retention: config.parse_or("app.ister.games.save-retention", "number", 10)?,
            save_max_bytes: config.bytes("app.ister.games.save-max-bytes")?,
            achievement_icon_max_bytes: config.bytes("app.ister.games.achievement-icon-max-bytes")?,
            tmp_dir: config.string("app.ister.server.tmp-dir")?,
        })
    }
}

struct Games {
    deps: Arc<FilesDeps>,
    manifests: ManifestCache,
}

impl Games {
    fn settings(&self) -> FilesResult<GameSettings> {
        GameSettings::from_config(self.deps.config()).map_err(FilesError::internal)
    }
}

/// Who asks, when the middleware let somebody in.
type Asking = Option<Extension<Principal>>;

pub fn routes(deps: Arc<FilesDeps>) -> Router {
    let state = Arc::new(Games { deps, manifests: ManifestCache::default() });
    Router::new()
        .route("/game/{game_id}/manifest", get(manifest))
        .route("/game/{game_id}/file/{*relative}", get(file))
        .route("/game/{game_id}/saves", get(list_saves).post(upload_save))
        .route("/game/{game_id}/saves/{version}", get(download_save))
        .route("/game/{game_id}/saves/{version}/restore", post(restore_save))
        .route("/game/{game_id}/saves/{version}/delete", post(delete_save))
        .route("/game/{game_id}/achievements", post(report_achievements))
        .route("/game/{game_id}/achievements/{source}/{external_id}/icon", post(achievement_icon))
        .with_state(state)
}

// ---- files -----------------------------------------------------------------------------------

async fn manifest(
    State(state): State<Arc<Games>>,
    Path(game_id): Path<Uuid>,
    principal: Asking,
    headers: HeaderMap,
) -> FilesResult<Response> {
    let game = visible_game(&state.deps, game_id, principal.as_deref()).await?;
    let version = files::version(&game);
    let etag = format!("\"{}-{version}\"", game.id);
    if if_none_match(&headers) == Some(etag.as_str()) {
        return Ok(with_headers(StatusCode::NOT_MODIFIED.into_response(), &[(ETAG, &etag)]));
    }
    let files = files::files_of(&state.deps, &state.manifests, &game).await?;
    let total: i64 = files.iter().map(|file| file.size).sum();
    let updated_at = files.iter().filter_map(|file| file.last_modified).max();
    let body = json!({
        "gameId": game.id,
        "platform": game.platform,
        "form": game.form,
        "entryPath": game.entry_path,
        "titleId": game.title_id,
        "steamAppId": game.steam_app_id,
        "steamInstallDir": game.steam_install_dir,
        "totalBytes": total,
        "fileCount": files.len(),
        "version": version,
        "updatedAt": updated_at.map(instant),
        "files": files.iter().map(file_json).collect::<Vec<_>>(),
    });
    Ok(with_headers(Json(body).into_response(), &[(ETAG, &etag), (CACHE_CONTROL, CACHE_CONTROL_REVALIDATE)]))
}

fn file_json(file: &GameFile) -> Value {
    json!({
        "path": file.path,
        "size": file.size,
        "lastModified": file.last_modified.map(instant),
        "entry": file.entry,
    })
}

/// One file of the game by its manifest path, whole or one range of it. The ETag is
/// `"<size>-<modified, in milliseconds>"`; the same one in `If-None-Match` answers 304, so a
/// client can check an installed file without downloading it.
async fn file(
    State(state): State<Arc<Games>>,
    Path((game_id, relative)): Path<(Uuid, String)>,
    principal: Asking,
    headers: HeaderMap,
) -> FilesResult<Response> {
    let deps = &state.deps;
    let game = visible_game(deps, game_id, principal.as_deref()).await?;
    let relative = relative.strip_prefix('/').unwrap_or(&relative);
    let relative = ister_storage::library_path::require_relative(relative).map_err(storage_error)?;
    let Some(source) = files::source_of(deps, &game, &relative).await? else { return Ok(empty(StatusCode::NOT_FOUND)) };
    let modified = source.last_modified();
    let etag = format!("\"{}-{}\"", source.size(), modified.map_or(0, |moment| moment.timestamp_millis()));
    if if_none_match(&headers) == Some(etag.as_str()) {
        return Ok(with_headers(
            StatusCode::NOT_MODIFIED.into_response(),
            &[(ETAG, &etag), (ACCEPT_RANGES, "bytes"), (CACHE_CONTROL, CACHE_CONTROL_REVALIDATE)],
        ));
    }
    let asked = range_only(&headers, source.size());
    let response = match &source {
        Source::Local { path, .. } => range::file(path, OCTET_STREAM, &asked).await?,
        Source::Stored { directory, path, .. } => {
            range::stored(&deps.disk.files, directory, path, OCTET_STREAM, &asked).await?
        }
    };
    let mut response =
        with_headers(response, &[(ACCEPT_RANGES, "bytes"), (CACHE_CONTROL, CACHE_CONTROL_REVALIDATE), (ETAG, &etag)]);
    if let Some(modified) = modified {
        response = with_headers(response, &[(LAST_MODIFIED, &http_date(modified))]);
    }
    Ok(response)
}

// ---- saves -----------------------------------------------------------------------------------

async fn list_saves(
    State(state): State<Arc<Games>>,
    Path(game_id): Path<Uuid>,
    principal: Asking,
) -> FilesResult<Response> {
    let principal = require_caller(principal.as_deref())?;
    let game = visible_game(&state.deps, game_id, Some(principal)).await?;
    let user = user_of(&state.deps, principal).await?;
    let saves = saves::list(state.deps.pool(), user.id, game.id).await?;
    Ok(Json(saves.iter().map(save_json).collect::<Vec<_>>()).into_response())
}

/// What the client says about the snapshot it sends, in the query.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct UploadQuery {
    base_version: Option<String>,
    force: Option<String>,
    device: Option<String>,
    note: Option<String>,
}

/// Takes a snapshot, the zip as the body. `baseVersion` is the head the client synced from; a
/// newer head answers 409 with what that head is, unless `force`.
async fn upload_save(
    State(state): State<Arc<Games>>,
    Path(game_id): Path<Uuid>,
    Query(query): Query<UploadQuery>,
    principal: Asking,
    headers: HeaderMap,
    body: Body,
) -> FilesResult<Response> {
    let principal = require_caller(principal.as_deref())?;
    consumes(&headers, &[ZIP, OCTET_STREAM])?;
    require_user(principal)?;
    let upload = Upload {
        base_version: match query.base_version.as_deref().filter(|text| !text.is_empty()) {
            None => None,
            Some(text) => Some(text.parse().map_err(|_| FilesError::bad_request("baseVersion is not a number"))?),
        },
        force: flag(query.force.as_deref())?,
        device_name: query.device,
        note: query.note,
        expected_sha: header(&headers, "X-Content-SHA256").map(str::to_string),
    };
    let deps = &state.deps;
    let game = visible_game(deps, game_id, Some(principal)).await?;
    let user = user_of(deps, principal).await?;
    let Some(length) = header(&headers, CONTENT_LENGTH.as_str()).and_then(|length| length.trim().parse::<u64>().ok())
    else {
        return Ok(empty(StatusCode::LENGTH_REQUIRED));
    };
    Ok(match saves::store(deps, &state.settings()?, user.id, game.id, &upload, body, length).await? {
        Stored::Saved(saved) => (StatusCode::CREATED, Json(save_json(&saved))).into_response(),
        Stored::Conflict(head) => {
            let conflict = json!({
                "error": saves::conflict_message(&head),
                "latestVersion": head.version,
                "latestCreatedAt": instant(head.date_created),
                "latestDevice": head.device_name,
            });
            (StatusCode::CONFLICT, Json(conflict)).into_response()
        }
    })
}

async fn download_save(
    State(state): State<Arc<Games>>,
    Path((game_id, version)): Path<(Uuid, i32)>,
    principal: Asking,
    headers: HeaderMap,
) -> FilesResult<Response> {
    let principal = require_caller(principal.as_deref())?;
    let deps = &state.deps;
    let game = visible_game(deps, game_id, Some(principal)).await?;
    let user = user_of(deps, principal).await?;
    let Some(save) = saves::version(deps.pool(), user.id, game.id, version).await? else {
        return Ok(empty(StatusCode::NOT_FOUND));
    };
    let directory = saves::directory_of(deps, &save).await?;
    if !saves::readable_here(deps, &directory, &save).await {
        // In the local cache of another node: there is nothing to send from here.
        tracing::warn!("Save {} is not on this node", save.id);
        return Err(FilesError::NotFound);
    }
    let asked = range_only(&headers, u64::try_from(save.size_bytes).unwrap_or(0));
    let response = range::stored(&deps.disk.files, &directory, &save.stored_path, ZIP, &asked).await?;
    let etag = format!("\"{}\"", save.sha256);
    Ok(with_headers(response, &[(ACCEPT_RANGES, "bytes"), (CACHE_CONTROL, CACHE_CONTROL_IMMUTABLE), (ETAG, &etag)]))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RestoreQuery {
    device: Option<String>,
}

async fn restore_save(
    State(state): State<Arc<Games>>,
    Path((game_id, version)): Path<(Uuid, i32)>,
    Query(query): Query<RestoreQuery>,
    principal: Asking,
) -> FilesResult<Response> {
    let principal = require_user(require_caller(principal.as_deref())?)?;
    let deps = &state.deps;
    let game = visible_game(deps, game_id, Some(principal)).await?;
    let user = user_of(deps, principal).await?;
    let restored = saves::restore(deps, user.id, game.id, version, query.device.as_deref()).await?;
    saves::trim(deps, state.settings()?.save_retention, user.id, game.id).await?;
    Ok(Json(save_json(&restored)).into_response())
}

async fn delete_save(
    State(state): State<Arc<Games>>,
    Path((game_id, version)): Path<(Uuid, i32)>,
    principal: Asking,
) -> FilesResult<Response> {
    let principal = require_user(require_caller(principal.as_deref())?)?;
    let deps = &state.deps;
    let game = visible_game(deps, game_id, Some(principal)).await?;
    let user = user_of(deps, principal).await?;
    let Some(save) = saves::version(deps.pool(), user.id, game.id, version).await? else {
        return Ok(empty(StatusCode::NOT_FOUND));
    };
    saves::delete(deps, &save).await?;
    Ok(empty(StatusCode::NO_CONTENT))
}

fn save_json(save: &GameSave) -> Value {
    json!({
        "id": save.id,
        "version": save.version,
        "sizeBytes": save.size_bytes,
        "sha256": save.sha256,
        "deviceName": save.device_name,
        "note": save.note,
        "createdAt": instant(save.date_created),
    })
}

// ---- achievements ----------------------------------------------------------------------------

/// What a client reports. With `complete` the list is all the game has for the source, and
/// definitions it does not name may go.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AchievementReport {
    #[serde(default)]
    source: Option<achievements::Source>,
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    achievements: Option<Vec<achievements::Reported>>,
    #[serde(default)]
    complete: Option<bool>,
}

async fn report_achievements(
    State(state): State<Arc<Games>>,
    Path(game_id): Path<Uuid>,
    principal: Asking,
    headers: HeaderMap,
    body: Body,
) -> FilesResult<Response> {
    let principal = require_caller(principal.as_deref())?;
    consumes(&headers, &["application/json"])?;
    require_user(principal)?;
    let unreadable = || FilesError::bad_request("Failed to read request");
    let bytes = axum::body::to_bytes(body, REPORT_MAX_BYTES).await.map_err(|_| unreadable())?;
    let report: AchievementReport = serde_json::from_slice(&bytes).map_err(|_| unreadable())?;
    let deps = &state.deps;
    let game = visible_game(deps, game_id, Some(principal)).await?;
    let user = user_of(deps, principal).await?;
    let (Some(source), Some(reported)) = (report.source, report.achievements) else {
        return Err(FilesError::bad_request("source and achievements are required"));
    };
    let complete = report.complete.unwrap_or(false);
    let device = report.device_name.as_deref();
    let summary = achievements::report(deps.pool(), user.id, game.id, source, &reported, device, complete).await?;
    Ok(Json(json!({"total": summary.total, "unlocked": summary.unlocked})).into_response())
}

/// The PNG of one achievement, as the body.
async fn achievement_icon(
    State(state): State<Arc<Games>>,
    Path((game_id, source, external_id)): Path<(Uuid, String, String)>,
    principal: Asking,
    headers: HeaderMap,
    body: Body,
) -> FilesResult<Response> {
    let principal = require_caller(principal.as_deref())?;
    consumes(&headers, &["image/png", OCTET_STREAM])?;
    require_user(principal)?;
    let source = achievements::Source::parse(&source)
        .ok_or_else(|| FilesError::bad_request(format!("{source} is no source of achievements")))?;
    let deps = &state.deps;
    let game = visible_game(deps, game_id, Some(principal)).await?;
    let max_bytes = state.settings()?.achievement_icon_max_bytes;
    // One byte more than may be kept is enough to know that it is too much.
    let limit = usize::try_from(max_bytes).unwrap_or(usize::MAX).saturating_add(1);
    let png = match axum::body::to_bytes(body, limit).await {
        Ok(png) => png.to_vec(),
        Err(_) => return Err(FilesError::bad_request(format!("Icon larger than {max_bytes}B"))),
    };
    let stored = achievements::store_icon(deps, max_bytes, game.id, source, &external_id, png).await?;
    Ok(empty(if stored.is_some() { StatusCode::NO_CONTENT } else { StatusCode::NOT_FOUND }))
}

// ---- helpers ---------------------------------------------------------------------------------

/// The game, when it is there and the caller may see its library; `NotFound` otherwise.
async fn visible_game(deps: &FilesDeps, id: Uuid, principal: Option<&Principal>) -> FilesResult<Game> {
    let principal = require_caller(principal)?;
    let mut connection = deps.pool().acquire().await?;
    let game: Option<Game> =
        sqlx::query_as(ister_db::sql(format!("select {} from game_entity where id = $1", Game::COLUMNS)))
            .bind(id)
            .fetch_optional(&mut *connection)
            .await?;
    let game = game.ok_or(FilesError::NotFound)?;
    let may = deps.library_access.can_access(&mut connection, Some(game.library_entity_id), &caller(principal)).await?;
    if may { Ok(game) } else { Err(FilesError::NotFound) }
}

/// The row of the caller, made on their first request.
async fn user_of(deps: &FilesDeps, principal: &Principal) -> FilesResult<User> {
    let mut connection = deps.pool().acquire().await?;
    users::get_or_create(&mut connection, &caller(principal)).await.map_err(FilesError::internal)
}

/// The caller as the domain knows one.
fn caller(principal: &Principal) -> Caller {
    if principal.bearer {
        let claims = JwtClaims { name: principal.name.clone(), email: principal.email.clone() };
        Caller::jwt(principal.subject.clone(), claims, principal.has(Role::Admin))
    } else {
        Caller::stream_token(principal.subject.clone())
    }
}

/// For what only somebody with the role `user` may do.
fn require_user(principal: &Principal) -> FilesResult<&Principal> {
    if principal.has(Role::User) { Ok(principal) } else { Err(FilesError::Forbidden) }
}

/// A failure of the storage as the client gets to see it: a path that cannot be right is the
/// client's mistake, bytes that cannot be had are media that is not available right now.
pub(crate) fn storage_error(error: StorageError) -> FilesError {
    match error {
        StorageError::InvalidArgument(message) => FilesError::BadRequest(message),
        StorageError::Database(error) => error.into(),
        StorageError::Config(error) => FilesError::internal(error),
        StorageError::State(message) => FilesError::internal(anyhow::anyhow!(message)),
        other => {
            tracing::warn!("Request failed with I/O error: {other}");
            FilesError::Unavailable
        }
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `2027-01-01T10:00:00Z`, with a fraction of three, six or nine digits when there is one.
fn instant(moment: DateTime<Utc>) -> String {
    let nanos = moment.timestamp_subsec_nanos();
    let format = if nanos == 0 {
        SecondsFormat::Secs
    } else if nanos % 1_000_000 == 0 {
        SecondsFormat::Millis
    } else if nanos % 1_000 == 0 {
        SecondsFormat::Micros
    } else {
        SecondsFormat::Nanos
    };
    moment.to_rfc3339_opts(format, true)
}

/// A moment as a header carries it: `Thu, 01 Oct 2026 12:00:00 GMT`.
fn http_date(moment: DateTime<Utc>) -> String {
    moment.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn if_none_match(headers: &HeaderMap) -> Option<&str> {
    header(headers, IF_NONE_MATCH.as_str())
}

/// An answer without a body.
fn empty(status: StatusCode) -> Response {
    status.into_response()
}

/// Sets headers on an answer that went well; a refusal is passed on as it is.
fn with_headers(mut response: Response, headers: &[(axum::http::HeaderName, &str)]) -> Response {
    if response.status().is_client_error() || response.status().is_server_error() {
        return response;
    }
    for (name, value) in headers {
        if let Ok(value) = HeaderValue::from_str(value) {
            response.headers_mut().insert(name.clone(), value);
        }
    }
    response
}

/// Refuses a body of a kind the path does not take. A request that names no kind sends bytes.
fn consumes(headers: &HeaderMap, accepted: &[&str]) -> FilesResult<()> {
    let sent = header(headers, CONTENT_TYPE.as_str()).unwrap_or(OCTET_STREAM);
    let kind = sent.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    if accepted.contains(&kind.as_str()) {
        return Ok(());
    }
    Err(FilesError::Status(StatusCode::UNSUPPORTED_MEDIA_TYPE, format!("Content-Type '{sent}' is not supported.")))
}

/// A switch in the query: nothing is off.
fn flag(text: Option<&str>) -> FilesResult<bool> {
    match text.map(|text| text.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("false" | "off" | "no" | "0") => Ok(false),
        Some("true" | "on" | "yes" | "1") => Ok(true),
        Some(other) => Err(FilesError::bad_request(format!("{other} is neither true nor false"))),
    }
}

/// The headers to answer a file by: the `Range` of the request when it asks for one range that
/// the file has, written as `bytes=<first>-<last>`, and nothing else. A range that is
/// malformed, is several ranges or lies past the end is not refused: the whole file is sent.
fn range_only(request: &HeaderMap, size: u64) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let asked = header(request, RANGE.as_str()).and_then(|range| single_range(range, size));
    if let Some(value) = asked.and_then(|(first, last)| HeaderValue::from_str(&format!("bytes={first}-{last}")).ok()) {
        headers.insert(RANGE, value);
    }
    headers
}

/// The first and last byte of `bytes=a-b`, `bytes=a-` or `bytes=-n` within a file of `size`.
fn single_range(header: &str, size: u64) -> Option<(u64, u64)> {
    let spec = header.strip_prefix("bytes=")?.trim();
    if header.contains(',') || size == 0 {
        return None;
    }
    let (first, last) = spec.split_once('-')?;
    let (first, last) = (first.trim(), last.trim());
    if first.is_empty() {
        let suffix: u64 = last.parse().ok().filter(|suffix| *suffix > 0)?;
        return Some((size.saturating_sub(suffix), size - 1));
    }
    let first: u64 = first.parse().ok()?;
    let last = if last.is_empty() { size - 1 } else { last.parse::<u64>().ok()?.min(size - 1) };
    (first <= last && first < size).then_some((first, last))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn one_range_within_the_file_is_kept_and_anything_else_is_the_whole_file() {
        assert_eq!(single_range("bytes=6-10", 12), Some((6, 10)));
        assert_eq!(single_range("bytes=6-", 12), Some((6, 11)));
        assert_eq!(single_range("bytes=-4", 12), Some((8, 11)));
        assert_eq!(single_range("bytes=-40", 12), Some((0, 11)));
        assert_eq!(single_range("bytes=6-99", 12), Some((6, 11)));
        assert_eq!(single_range("bytes= 6 - 7 ", 12), Some((6, 7)));
        for whole in ["bytes=12-", "bytes=7-6", "bytes=0-1,4-5", "items=0-1", "bytes=a-b", "bytes=5", "bytes=-0"] {
            assert_eq!(single_range(whole, 12), None, "{whole}");
        }
        assert_eq!(single_range("bytes=0-", 0), None);

        let mut request = HeaderMap::new();
        request.insert(RANGE, HeaderValue::from_static("bytes=-4"));
        request.insert(IF_NONE_MATCH, HeaderValue::from_static("\"x\""));
        let asked = range_only(&request, 12);
        assert_eq!(asked.len(), 1);
        assert_eq!(asked.get(RANGE).unwrap(), "bytes=8-11");
        request.insert(RANGE, HeaderValue::from_static("bytes=12-"));
        assert!(range_only(&request, 12).is_empty());
    }

    #[test]
    fn moments_are_written_as_clients_know_them() {
        let moment = Utc.with_ymd_and_hms(2026, 10, 1, 12, 0, 0).unwrap();
        assert_eq!(http_date(moment), "Thu, 01 Oct 2026 12:00:00 GMT");
        assert_eq!(instant(moment), "2026-10-01T12:00:00Z");
        assert_eq!(instant(moment + chrono::Duration::microseconds(1500)), "2026-10-01T12:00:00.001500Z");
    }

    #[test]
    fn a_body_of_another_kind_is_refused() {
        let mut headers = HeaderMap::new();
        assert!(consumes(&headers, &[ZIP, OCTET_STREAM]).is_ok());
        assert!(consumes(&headers, &["application/json"]).is_err());
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("Application/JSON; charset=utf-8"));
        assert!(consumes(&headers, &["application/json"]).is_ok());
        let refused = consumes(&headers, &[ZIP]).unwrap_err();
        assert_eq!(refused.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }

    #[test]
    fn a_switch_is_off_unless_it_says_so() {
        assert!(!flag(None).unwrap() && !flag(Some("")).unwrap() && !flag(Some("false")).unwrap());
        assert!(flag(Some("true")).unwrap() && flag(Some("1")).unwrap());
        assert!(flag(Some("maybe")).is_err());
    }
}
