//! The admin's say over an item's artwork: which of the stored images is the one to show (at
//! most one per item and type is selected), and new images that are not a scan's doing: a
//! provider alternative, a frame from the item's own video, an upload. A selected row survives
//! a forced metadata refresh, which otherwise wipes and fetches every image again.
//!
//! New images land in this node's cache store under `artwork/`, as a row made right here (not
//! through `IMAGE_FOUND`: the admin is waiting for the answer, and the row must exist before it
//! is given) with its blur-hash computed at once, since the blur-hash sweep only runs on a
//! metadata refresh.
//!
//! The functions of this module are what the GraphQL fields call; [`routes`] is the upload,
//! their binary twin.

mod target;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::post;
use axum::{Extension, Json, Router};
use chrono::Utc;
use ister_db::rows::{Image, MediaFile};
use ister_disk::found::ENCODE_MAX_SIDE;
use ister_disk::media::{background, tools};
use ister_disk::store::{self, NewImage};
use ister_disk::{ImageType, blurhash};
use ister_storage::directories;
use ister_web::Principal;
use ister_worker::WorkerConfig;
use ister_worker::image_download::ImageDownload;
use ister_worker::tmdb::artwork::{ArtworkTarget, TmdbArtwork};
use ister_worker::tmdb::{TmdbClient, TmdbImageBase};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

pub use ister_worker::tmdb::artwork::RemoteImageCandidate;
pub use target::{ImageTarget, ImageTargetIds, TargetKind};

use crate::upload::{admin_login, parse_id, query_parameters, user_id};
use crate::{FilesDeps, FilesError, FilesResult};

/// The largest image an upload may be.
pub const MAX_BYTES: usize = 20 * 1024 * 1024;
const IMAGE_JPEG: &str = "image/jpeg";
const SOURCE_USER: &str = "USER";

#[derive(Debug, thiserror::Error)]
pub enum ArtworkError {
    #[error("{0}")]
    NotFound(String),
    /// The request itself is wrong; the message is for the client.
    #[error("{0}")]
    BadRequest(String),
    /// A download, ffmpeg or the cache store failed.
    #[error("{0}")]
    Io(String),
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

pub type ArtworkResult<T> = Result<T, ArtworkError>;

impl From<sqlx::Error> for ArtworkError {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl From<ister_storage::StorageError> for ArtworkError {
    fn from(error: ister_storage::StorageError) -> Self {
        Self::Io(error.to_string())
    }
}

impl From<ArtworkError> for FilesError {
    fn from(error: ArtworkError) -> Self {
        match error {
            ArtworkError::NotFound(message) => FilesError::Status(StatusCode::NOT_FOUND, message),
            ArtworkError::BadRequest(message) => FilesError::BadRequest(message),
            ArtworkError::Io(message) => {
                tracing::warn!("Artwork request failed with I/O error: {message}");
                FilesError::Unavailable
            }
            ArtworkError::Internal(error) => FilesError::Internal(error),
        }
    }
}

fn bad_request(message: impl Into<String>) -> ArtworkError {
    ArtworkError::BadRequest(message.into())
}


/// What an item's cover or background could be.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageCandidates {
    /// Every image the server has for the item and type, in id order; at most one is selected.
    pub current: Vec<Image>,
    /// Alternatives the item's metadata provider offers; empty for items without a provider link.
    pub remote: Vec<RemoteImageCandidate>,
}

/// Every image row of the item, in id order (all types).
pub async fn images_of(conn: &mut PgConnection, target: ImageTarget) -> sqlx::Result<Vec<Image>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from image_entity where {} = $1 order by id",
        Image::COLUMNS,
        target.kind.column()
    )))
    .bind(target.id)
    .fetch_all(conn)
    .await
}

async fn find_image(conn: &mut PgConnection, image_id: Uuid) -> ArtworkResult<Image> {
    let image: Option<Image> =
        sqlx::query_as(ister_db::sql(format!("select {} from image_entity where id = $1", Image::COLUMNS)))
            .bind(image_id)
            .fetch_optional(conn)
            .await?;
    image.ok_or_else(|| ArtworkError::NotFound(format!("Image not found: {image_id}")))
}

/// TMDB's image lists, the one provider of alternatives there is.
fn tmdb(deps: &FilesDeps) -> ArtworkResult<TmdbArtwork> {
    let config = WorkerConfig::from_config(deps.config()).map_err(anyhow::Error::from)?;
    Ok(TmdbArtwork::new(
        TmdbClient::new(&config.tmdb),
        TmdbImageBase::new(config.tmdb.image_base.clone()),
        config.languages,
    ))
}

/// The target as TMDB knows it.
async fn tmdb_target(pool: &PgPool, target: ImageTarget) -> sqlx::Result<ArtworkTarget> {
    let tmdb_id = |table: &'static str| async move {
        let id: Option<Option<i64>> =
            sqlx::query_scalar(ister_db::sql(format!("select tmdb_id::bigint from {table} where id = $1")))
                .bind(target.id)
                .fetch_optional(pool)
                .await?;
        Ok::<_, sqlx::Error>(id.flatten())
    };
    Ok(match target.kind {
        TargetKind::Movie => ArtworkTarget::Movie { tmdb_id: tmdb_id("movie_entity").await? },
        TargetKind::Show => ArtworkTarget::Show { tmdb_id: tmdb_id("show_entity").await? },
        TargetKind::Person => ArtworkTarget::Person { tmdb_id: tmdb_id("person_entity").await? },
        TargetKind::Episode => {
            let episode: Option<(Option<i64>, Option<i32>, i32)> = sqlx::query_as(
                "select sh.tmdb_id::bigint, se.number, e.number from episode_entity e
                 left join show_entity sh on sh.id = e.show_entity_id
                 left join season_entity se on se.id = e.season_entity_id
                 where e.id = $1",
            )
            .bind(target.id)
            .fetch_optional(pool)
            .await?;
            match episode {
                Some((show_tmdb_id, season_number, episode_number)) => {
                    ArtworkTarget::Episode { show_tmdb_id, season_number, episode_number }
                }
                None => ArtworkTarget::Other,
            }
        }
        _ => ArtworkTarget::Other,
    })
}

/// The stored images of the item and type, and what its provider has besides.
pub async fn candidates(
    deps: &FilesDeps,
    target: ImageTarget,
    image_type: ister_wire::enums::ImageType,
) -> ArtworkResult<ImageCandidates> {
    let name = wire_type_name(image_type);
    let mut conn = deps.pool().acquire().await?;
    let current: Vec<Image> =
        images_of(&mut conn, target).await?.into_iter().filter(|image| image.r#type == name).collect();
    drop(conn);
    // The provider is asked with no connection held.
    let provider_target = tmdb_target(deps.pool(), target).await?;
    let remote = match provider_target {
        ArtworkTarget::Other => Vec::new(),
        known => tmdb(deps)?.candidates(known, image_type).await,
    };
    Ok(ImageCandidates { current, remote })
}

fn wire_type_name(image_type: ister_wire::enums::ImageType) -> &'static str {
    use ister_wire::enums::ImageType as Wire;
    match image_type {
        Wire::Cover => "COVER",
        Wire::Background => "BACKGROUND",
        Wire::Icon => "ICON",
        Wire::Unknown => "UNKNOWN",
    }
}

fn disk_type(image_type: ister_wire::enums::ImageType) -> ImageType {
    use ister_wire::enums::ImageType as Wire;
    match image_type {
        Wire::Cover => ImageType::Cover,
        Wire::Background => ImageType::Background,
        Wire::Icon => ImageType::Icon,
        Wire::Unknown => ImageType::Unknown,
    }
}

/// Marks a stored image as the one to show for its item and type; clears the previous choice.
pub async fn select(deps: &FilesDeps, image_id: Uuid) -> ArtworkResult<Image> {
    let mut tx = deps.pool().begin().await?;
    let image = find_image(&mut tx, image_id).await?;
    let target = ImageTarget::of_image(&image)
        .ok_or_else(|| bad_request(format!("Image {image_id} belongs to no selectable item")))?;
    let selected = mark_selected(&mut tx, target, &image).await?;
    tx.commit().await?;
    Ok(selected)
}

/// Downloads a provider candidate (by the source URI a provider handed out), stores and selects
/// it. A candidate the server already has is selected without a download.
pub async fn select_remote(
    deps: &FilesDeps,
    target: ImageTarget,
    image_type: ister_wire::enums::ImageType,
    source_uri: &str,
) -> ArtworkResult<Image> {
    // Only what a provider offers: the URI is admin input, and nothing else is fetched.
    let url = tmdb(deps)?
        .download_url(Some(source_uri))
        .ok_or_else(|| bad_request(format!("No provider offers {source_uri}")))?;
    let name = wire_type_name(image_type);
    // Already stored once (the scan fetched it, or the admin picked it before): the row is used again.
    let mut tx = deps.pool().begin().await?;
    let existing = images_of(&mut tx, target)
        .await?
        .into_iter()
        .find(|image| image.r#type == name && image.source_uri.as_deref() == Some(source_uri));
    if let Some(existing) = existing {
        let selected = mark_selected(&mut tx, target, &existing).await?;
        tx.commit().await?;
        return Ok(selected);
    }
    drop(tx);
    let downloaded = temp_file(deps, "artwork-", "jpg").await?;
    let stored = async {
        ImageDownload::new()
            .download(&url, &downloaded)
            .await
            .map_err(|error| ArtworkError::Io(format!("Downloading {url} failed: {error}")))?;
        store_file(deps, target, disk_type(image_type), &downloaded, IMAGE_JPEG, "jpg", source_uri).await
    }
    .await;
    let _ = tokio::fs::remove_file(&downloaded).await;
    stored
}

/// Grabs one frame of the media file at `position_ms` (the file's own timeline: for a file
/// that holds several episodes the caller adds the episode's start), stores it and selects it.
pub async fn select_video_frame(
    deps: &FilesDeps,
    target: ImageTarget,
    image_type: ister_wire::enums::ImageType,
    media_file_id: Uuid,
    position_ms: i64,
) -> ArtworkResult<Image> {
    if !target.has_video() {
        return Err(bad_request("Only movies and episodes have a video to take a frame from"));
    }
    if position_ms < 0 {
        return Err(bad_request("positionMs must not be negative"));
    }
    let mut conn = deps.pool().acquire().await?;
    let media_file: MediaFile = store::find_media_file_by_id(&mut conn, media_file_id)
        .await?
        .ok_or_else(|| ArtworkError::NotFound(format!("Media file not found: {media_file_id}")))?;
    drop(conn);
    let duration = media_file.duration_in_milliseconds.unwrap_or(0);
    if duration > 0 && position_ms >= duration {
        return Err(bad_request("positionMs lies past the end of the file"));
    }
    let directory = directories::find_by_id(deps.pool(), media_file.directory_entity_id)
        .await?
        .ok_or_else(|| ArtworkError::NotFound(format!("Media file not found: {media_file_id}")))?;
    // Through the input resolver, so it works on a node that does not hold the file, and at
    // the priority of background work.
    let input = deps.disk.inputs.resolve(&directory, media_file.id, &media_file.path).await?;
    let still = temp_file(deps, "still-", "jpg").await?;
    let stored = async {
        background::create_background(&tools::background(&deps.disk), &still, &input, position_ms)
            .await
            .map_err(|error| ArtworkError::Io(format!("ffmpeg could not grab a frame at {position_ms}ms: {error:#}")))?;
        let size = tokio::fs::metadata(&still).await.map(|metadata| metadata.len()).unwrap_or(0);
        if size == 0 {
            return Err(ArtworkError::Io(format!("ffmpeg produced no frame at {position_ms}ms")));
        }
        let source_uri = format!("frame://{media_file_id}@{position_ms}");
        store_file(deps, target, disk_type(image_type), &still, IMAGE_JPEG, "jpg", &source_uri).await
    }
    .await;
    let _ = tokio::fs::remove_file(&still).await;
    stored
}

/// Stores an uploaded image (a jpeg, png or webp body) and selects it.
pub async fn store_upload(
    deps: &FilesDeps,
    target: ImageTarget,
    image_type: ister_wire::enums::ImageType,
    body: &[u8],
    content_type: &str,
    source_uri: &str,
) -> ArtworkResult<Image> {
    let extension = match content_type {
        "image/png" => "png",
        "image/webp" => "webp",
        IMAGE_JPEG => "jpg",
        other => return Err(bad_request(format!("Unsupported image type {other}"))),
    };
    let uploaded = temp_file(deps, "upload-", extension).await?;
    let stored = async {
        tokio::fs::write(&uploaded, body).await.map_err(|error| ArtworkError::Io(error.to_string()))?;
        store_file(deps, target, disk_type(image_type), &uploaded, content_type, extension, source_uri).await
    }
    .await;
    let _ = tokio::fs::remove_file(&uploaded).await;
    stored
}

/// Drops the choice for an item and type; the automatic rule picks again. Whether there was one.
pub async fn clear_selected(
    deps: &FilesDeps,
    target: ImageTarget,
    image_type: ister_wire::enums::ImageType,
) -> ArtworkResult<bool> {
    let cleared = sqlx::query(ister_db::sql(format!(
        "update image_entity set selected = false, date_updated = $3 where {} = $1 and type = $2 and selected",
        target.kind.column()
    )))
    .bind(target.id)
    .bind(wire_type_name(image_type))
    .bind(Utc::now())
    .execute(deps.pool())
    .await?
    .rows_affected();
    Ok(cleared > 0)
}

/// Deletes an image the admin added; refuses scanned and provider images. The row only: the
/// file may sit in another node's cache, the cache cleanup sweeps it.
pub async fn delete_user_image(deps: &FilesDeps, image_id: Uuid) -> ArtworkResult<bool> {
    let mut tx = deps.pool().begin().await?;
    let image = find_image(&mut tx, image_id).await?;
    if image.source.as_deref() != Some(SOURCE_USER) {
        return Err(bad_request(format!(
            "Only uploaded or frame images can be deleted; this one came from {}",
            image.source.as_deref().map_or("a scan", source_display_name)
        )));
    }
    sqlx::query("delete from image_entity where id = $1").bind(image_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// How a source is named to a person.
fn source_display_name(source: &str) -> &str {
    match source {
        "TMDB" => "TMDB",
        "MUSICBRAINZ" => "MusicBrainz",
        "COVER_ART_ARCHIVE" => "Cover Art Archive",
        "WIKIMEDIA_COMMONS" => "Wikimedia Commons",
        "WIKIPEDIA" => "Wikipedia",
        "WIKIDATA" => "Wikidata",
        "OPEN_LIBRARY" => "Open Library",
        "PODCAST_FEED" => "Podcast feed",
        "LOCAL_FILE" => "Local file",
        "STEAM" => "Steam",
        "USER" => "User",
        other => other,
    }
}

/// Writes a finished local file into the cache (consuming it), creates the row and selects it.
/// The file is stored before the transaction that makes the row is opened.
async fn store_file(
    deps: &FilesDeps,
    target: ImageTarget,
    image_type: ImageType,
    file: &Path,
    content_type: &str,
    extension: &str,
    source_uri: &str,
) -> ArtworkResult<Image> {
    let blur_hash = blur_hash_of(file).await;
    let cache = deps.disk.cache.store().await?;
    let stored_path =
        cache.write_file(&format!("artwork/{}.{extension}", Uuid::new_v4()), file, Some(content_type)).await?;
    let now = Utc::now();
    let mut tx = deps.pool().begin().await?;
    let image = store::insert_image(
        &mut tx,
        &NewImage {
            directory_id: cache.directory().id,
            path: &stored_path,
            image_type: Some(image_type),
            source_uri: Some(source_uri),
            blur_hash: blur_hash.as_deref(),
            file_creation_time: Some(now),
            file_last_modified_time: Some(now),
            movie_id: target.id_for(TargetKind::Movie),
            show_id: target.id_for(TargetKind::Show),
            episode_id: target.id_for(TargetKind::Episode),
            album_id: target.id_for(TargetKind::Album),
            person_id: target.id_for(TargetKind::Person),
            book_id: target.id_for(TargetKind::Book),
            podcast_id: target.id_for(TargetKind::Podcast),
            game_id: target.id_for(TargetKind::Game),
            series_id: target.id_for(TargetKind::Series),
            ..NewImage::default()
        },
    )
    .await?;
    let selected = mark_selected(&mut tx, target, &image).await?;
    tx.commit().await?;
    Ok(selected)
}

/// Makes `image` the selected one of its item and type, and no other.
async fn mark_selected(conn: &mut PgConnection, target: ImageTarget, image: &Image) -> sqlx::Result<Image> {
    let now = Utc::now();
    sqlx::query(ister_db::sql(format!(
        "update image_entity set selected = false, date_updated = $4
         where {} = $1 and type = $2 and selected and id <> $3",
        target.kind.column()
    )))
    .bind(target.id)
    .bind(&image.r#type)
    .bind(image.id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    sqlx::query_as(ister_db::sql(format!(
        "update image_entity set selected = true, date_updated = $2 where id = $1 returning {}",
        Image::COLUMNS
    )))
    .bind(image.id)
    .bind(now)
    .fetch_one(conn)
    .await
}

/// Best effort, like the sweep: a picture that cannot be decoded simply has no blur-hash.
async fn blur_hash_of(file: &Path) -> Option<String> {
    let path = file.to_path_buf();
    match tokio::task::spawn_blocking(move || blurhash::of_file(&path, Some(ENCODE_MAX_SIDE))).await {
        Ok(Ok(hash)) => Some(hash),
        Ok(Err(error)) => {
            tracing::debug!("No blur-hash for {}: {error}", file.display());
            None
        }
        Err(_) => None,
    }
}

/// A name for a file of our own in the tmp dir, which is made if need be.
async fn temp_file(deps: &FilesDeps, prefix: &str, extension: &str) -> ArtworkResult<PathBuf> {
    let tmp_dir = deps.config().string("app.ister.server.tmp-dir").map_err(anyhow::Error::from)?;
    tokio::fs::create_dir_all(&tmp_dir).await.map_err(|error| ArtworkError::Io(error.to_string()))?;
    Ok(Path::new(&tmp_dir).join(format!("{prefix}{}.{extension}", Uuid::new_v4())))
}

pub fn routes(deps: Arc<FilesDeps>) -> Router {
    Router::new().route("/artwork/upload", post(upload)).with_state(deps)
}

/// `POST /artwork/upload?type=COVER|BACKGROUND&movieId=…` (or `showId`, `episodeId`, `albumId`,
/// `personId`, `bookId`, `podcastId`, `gameId`, `seriesId`: exactly one) with the image as the
/// raw body (`image/jpeg`, `image/png` or `image/webp`, at most [`MAX_BYTES`]). The image is
/// stored in this node's cache, becomes the item's selected image of that type, and the answer
/// carries its `imageId`.
///
/// The login only, like the library upload: a stream token in a URL must never be able to
/// write. POST without custom headers, because the web player calls this cross-origin.
/// Deliberately not under `/images/`, where a stream token logs a caller in.
async fn upload(
    State(deps): State<Arc<FilesDeps>>,
    principal: Option<Extension<Principal>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> FilesResult<Json<serde_json::Value>> {
    let principal = admin_login(principal.as_ref().map(|Extension(principal)| principal))?;
    let media_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.split(';').next().unwrap_or_default().trim().to_ascii_lowercase())
        .filter(|media_type| matches!(media_type.as_str(), IMAGE_JPEG | "image/png" | "image/webp"))
        .ok_or_else(|| {
            FilesError::Status(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Content-Type is not supported.".to_string())
        })?;
    let parameters = query_parameters(query.as_deref());
    let type_name = parameters
        .get("type")
        .ok_or_else(|| FilesError::bad_request("Required parameter 'type' is not present."))?;
    let image_type = match type_name.as_str() {
        "COVER" => ister_wire::enums::ImageType::Cover,
        "BACKGROUND" => ister_wire::enums::ImageType::Background,
        "ICON" | "UNKNOWN" => return Err(FilesError::bad_request("type must be COVER or BACKGROUND")),
        other => return Err(FilesError::bad_request(format!("type is not an image type: {other}"))),
    };
    let id = |name: &str| parameters.get(name).filter(|id| !id.is_empty()).map(|id| parse_id(name, id)).transpose();
    let ids = ImageTargetIds {
        movie_id: id("movieId")?,
        show_id: id("showId")?,
        episode_id: id("episodeId")?,
        album_id: id("albumId")?,
        person_id: id("personId")?,
        book_id: id("bookId")?,
        podcast_id: id("podcastId")?,
        game_id: id("gameId")?,
        series_id: id("seriesId")?,
    };
    let body = axum::body::to_bytes(body, MAX_BYTES + 1)
        .await
        .map_err(|_| FilesError::bad_request(format!("Image larger than {MAX_BYTES} bytes")))?;
    if body.is_empty() {
        return Err(FilesError::bad_request("Empty image"));
    }
    if body.len() > MAX_BYTES {
        return Err(FilesError::bad_request(format!("Image larger than {MAX_BYTES} bytes")));
    }
    let target = ids.target()?;
    let user = user_id(deps.pool(), principal).await?;
    let source_uri = format!("upload://{user}/{}", Uuid::new_v4());
    let image = store_upload(&deps, target, image_type, &body, &media_type, &source_uri).await?;
    Ok(Json(serde_json::json!({"imageId": image.id, "type": image.r#type})))
}
