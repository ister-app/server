//! Admin diagnostics that need the scanners: "why is this file not (properly) in the library"
//! for one path, and the start of the missing-files check of one directory.
//!
//! Any node answers from the database; only the node that holds the directory's storage can
//! also look at the file itself. The answer says which node that is and whether it was this
//! one. A diagnosis is read-only: it never starts a scan and never changes a row.

use std::sync::Arc;

use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use ister_core::messaging::{Broker, BrokerSettings, DeadLetter, DeadLetters, MAX_LIST, MessageSender};
use ister_db::rows::{Directory, Image, MediaFile};
use ister_disk::scanner::{GamePathObject, ScannerKind, scanners, should_descend};
use ister_disk::store::{self, DirectoryContext};
use ister_disk::upkeep::missing_files::{MissingFilesCheck, StartError};
use ister_disk::upload::{Recognition, first_pruned_ancestor, is_game_tree_file, recognise, relative_to};
use ister_disk::{LibraryType, Publisher, library_path};
use ister_storage::directories::{self, TYPE_LIBRARY};
use ister_web::Principal;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::require_admin;
use crate::upload::{directory_context, parse_id, query_parameters};
use crate::{FilesDeps, FilesError, FilesResult};

/// How far into the dead-letter queue the search for related failures looks.
pub const DEAD_LETTER_WINDOW: usize = MAX_LIST;
pub const MAX_DEAD_LETTERS: usize = 20;

/// The media-file columns that lead to a library item, with the item's name in the API and
/// whether such an item carries artwork of its own (tracks and chapters do not).
const ITEM_COLUMNS: [(&str, &str, bool); 7] = [
    ("movie_entity_id", "MOVIE", true),
    ("episode_entity_id", "EPISODE", true),
    ("track_entity_id", "TRACK", false),
    ("chapter_entity_id", "CHAPTER", false),
    ("book_entity_id", "BOOK", true),
    ("podcast_episode_entity_id", "PODCAST_EPISODE", true),
    ("game_entity_id", "GAME", true),
];

/// Everything the server knows about one library path, from the file on the storage to the
/// metadata of the item it became.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathDiagnosis {
    pub directory_id: Uuid,
    pub directory_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_type: Option<String>,
    pub storage_kind: String,
    pub path: String,
    pub relative_path: String,
    /// The node that answered.
    pub answered_by: String,
    /// The node that holds the directory's storage, with its url.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serving_node: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serving_node_url: Option<String>,
    /// Whether the answering node could look at the storage itself; when false there is no
    /// `file` and the same question belongs at `serving_node_url`.
    pub storage_checked: bool,
    /// What is on the storage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<StoredFile>,
    /// What a scan makes of the path.
    pub scan: ScanVerdict,
    /// What the database has for the path; left out when the scan never registered it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<Rows>,
    /// The library item the file belongs to, with its metadata and artwork.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<Item>,
    /// Dead-lettered events that mention the path or one of the ids above.
    pub dead_letters: Vec<DeadLetter>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredFile {
    pub exists: bool,
    pub directory: bool,
    pub size: Option<i64>,
    pub last_modified: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ScanOutcome {
    /// A scanner takes the file: a scan creates or keeps its row.
    PickedUp,
    /// The folder itself is one the scan descends into.
    FolderScanned,
    /// The folder, or a folder above the file, is at a level the scan does not descend into.
    FolderNotScanned,
    /// No scanner of this library type takes this kind of file here.
    UnsupportedFile,
    /// A file inside a folder-form game: it has no row of its own, the game's marker file
    /// carries the tree.
    GameTreeFile,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanVerdict {
    pub outcome: ScanOutcome,
    /// The first folder on the way down that the scan skips, relative to the directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pruned_at: Option<String>,
    /// The scanners that take the file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scanners: Option<Vec<String>>,
    /// What the path parsers read from the path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recognition: Option<Recognition>,
}

/// At most one of these is set for a path.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rows {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_file: Option<MediaFileRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_file: Option<OtherFileRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub photo_asset_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game_id: Option<Uuid>,
}

impl Rows {
    pub fn none(&self) -> bool {
        self.media_file.is_none()
            && self.image.is_none()
            && self.other_file.is_none()
            && self.photo_asset_id.is_none()
            && self.game_id.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaFileRow {
    pub id: Uuid,
    pub size: i64,
    pub duration_in_milliseconds: i64,
    pub streams: i64,
    pub date_created: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageRow {
    pub id: Uuid,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub image_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub blur_hash: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OtherFileRow {
    pub id: Uuid,
    #[serde(rename = "type")]
    pub file_type: Option<String>,
}

/// `type` is MOVIE, EPISODE, TRACK, BOOK, CHAPTER, PODCAST_EPISODE or GAME.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    #[serde(rename = "type")]
    pub item_type: String,
    pub id: Uuid,
    /// One entry per stored language.
    pub metadata: Vec<MetadataRow>,
    /// Number of images per type.
    pub images: Vec<ImageCount>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetadataRow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Whether there is a description, not what it says.
    pub description: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_uri: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImageCount {
    #[serde(rename = "type")]
    pub image_type: String,
    pub count: i64,
}

/// Whether a check was started; false when one is running for the directory already.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Started {
    pub started: bool,
}

/// What the diagnostics routes work with.
pub struct Diagnostics {
    deps: Arc<FilesDeps>,
    missing_files: MissingFilesCheck,
    dead_letters: Option<DeadLetters>,
}

impl Diagnostics {
    /// With a missing-files check and a view of the dead-letter queue of its own. A server that
    /// also runs the check on a schedule hands that one to [`Diagnostics::with`] instead, so
    /// that both know which directories are being checked.
    pub fn new(deps: Arc<FilesDeps>) -> Self {
        let missing_files = MissingFilesCheck::new(deps.disk.clone());
        let shared = deps.dead_letters.clone();
        let dead_letters = match (&deps.disk.publisher, BrokerSettings::from_config(deps.config())) {
            _ if shared.is_some() => shared,
            (Publisher::Recording(_), _) => None,
            (Publisher::Broker(_), Ok(settings)) => {
                let broker = Broker::new(&settings);
                Some(DeadLetters::new(broker.clone(), MessageSender::new(broker)))
            }
            (Publisher::Broker(_), Err(error)) => {
                tracing::warn!("Path diagnoses will not list dead letters: {error}");
                None
            }
        };
        Self { deps, missing_files, dead_letters }
    }

    pub fn with(deps: Arc<FilesDeps>, missing_files: MissingFilesCheck, dead_letters: Option<DeadLetters>) -> Self {
        Self { deps, missing_files, dead_letters }
    }

    fn pool(&self) -> &PgPool {
        self.deps.pool()
    }

    /// The path of a media file the caller only knows by id.
    pub async fn diagnose_media_file(&self, media_file_id: Uuid) -> FilesResult<PathDiagnosis> {
        let mut conn = self.pool().acquire().await?;
        let media_file = store::find_media_file_by_id(&mut conn, media_file_id)
            .await?
            .ok_or_else(|| not_found(format!("No media file {media_file_id}")))?;
        drop(conn);
        let directory = directories::find_by_id(self.pool(), media_file.directory_entity_id)
            .await
            .map_err(FilesError::internal)?
            .ok_or_else(|| not_found(format!("Media file {media_file_id} has no directory")))?;
        self.diagnose_in(directory, media_file.path).await
    }

    /// `directory_id` is optional when `path` is a stored (absolute) path: the library
    /// directory with the longest matching root is taken. With a directory the path may also be
    /// relative to its root. A path no library directory holds is a bad request.
    pub async fn diagnose(&self, directory_id: Option<Uuid>, path: Option<&str>) -> FilesResult<PathDiagnosis> {
        let asked = path.map(str::trim).filter(|path| !path.is_empty());
        let asked = asked.ok_or_else(|| FilesError::bad_request("path is required"))?.to_string();
        let Some(directory_id) = directory_id else {
            let libraries: Vec<Directory> = sqlx::query_as(ister_db::sql(format!(
                "select {} from directory_entity where directory_type = $1 order by name",
                Directory::COLUMNS
            )))
            .bind(TYPE_LIBRARY)
            .fetch_all(self.pool())
            .await?;
            let directory = libraries
                .into_iter()
                .filter(|directory| is_inside(directory, &asked))
                .max_by_key(|directory| directory.path.len())
                .ok_or_else(|| FilesError::bad_request(format!("No library directory holds {asked}")))?;
            return self.diagnose_in(directory, asked).await;
        };
        let directory = directories::find_by_id(self.pool(), directory_id)
            .await
            .map_err(FilesError::internal)?
            .ok_or_else(|| not_found(format!("No directory {directory_id}")))?;
        if directory.directory_type != TYPE_LIBRARY {
            return Err(FilesError::bad_request(format!("Directory {} is not a library directory", directory.name)));
        }
        let stored = if is_inside(&directory, &asked) {
            asked
        } else {
            library_path::require_relative(Some(&asked))
                .and_then(|relative| library_path::resolve(&directory.path, &relative))
                .map_err(|error| FilesError::bad_request(error.to_string()))?
        };
        self.diagnose_in(directory, stored).await
    }

    async fn diagnose_in(&self, directory: Directory, path: String) -> FilesResult<PathDiagnosis> {
        let ctx = directory_context(self.pool(), directory).await?;
        let write_stores = &self.deps.disk.write_stores;
        let storage_checked = write_stores.can_write(&ctx.directory).await.map_err(FilesError::internal)?;
        let file = if storage_checked { self.stored(&ctx.directory, &path).await } else { None };
        let (rows, media_file) = self.rows(&ctx, &path).await?;
        let scan = scan_verdict(&ctx, &path, file.as_ref(), &rows);
        // A photo belongs to one user: nothing of its content is shown here, only that the row exists.
        let item = match media_file.filter(|_| ctx.library_type() != Some(LibraryType::Photo)) {
            Some(media_file) => self.item(&media_file).await?,
            None => None,
        };
        let serving = write_stores.serving_node(&ctx.directory).await.ok();
        let answered_by = self.deps.disk.node.get_or_create(self.pool()).await.map_err(FilesError::internal)?.name;
        let dead_letters = self.dead_letters(&path, &rows, item.as_ref()).await;
        Ok(PathDiagnosis {
            directory_id: ctx.directory.id,
            library_id: ctx.library.as_ref().map(|library| library.id),
            library_type: ctx.library.as_ref().map(|library| library.library_type.clone()),
            relative_path: relative_to(&ctx.scan, &path).to_string(),
            directory_name: ctx.directory.name,
            storage_kind: ctx.directory.storage_kind,
            path,
            answered_by,
            serving_node: serving.as_ref().map(|node| node.name.clone()),
            serving_node_url: serving.map(|node| node.url),
            storage_checked,
            file,
            scan,
            rows: (!rows.none()).then_some(rows),
            item,
            dead_letters,
        })
    }

    /// What is on the storage; nothing when it cannot be looked at.
    async fn stored(&self, directory: &Directory, path: &str) -> Option<StoredFile> {
        let files = &self.deps.disk.files;
        if files.is_directory(path).await {
            return Some(StoredFile { exists: true, directory: true, size: None, last_modified: None });
        }
        match files.stat(directory, path).await {
            Ok(Some(stat)) => Some(StoredFile {
                exists: true,
                directory: false,
                size: Some(i64::try_from(stat.size).unwrap_or(i64::MAX)),
                last_modified: stat.last_modified,
            }),
            Ok(None) => Some(StoredFile { exists: false, directory: false, size: None, last_modified: None }),
            Err(error) => {
                tracing::warn!("Could not stat {path} for a path diagnosis: {error}");
                None
            }
        }
    }

    async fn rows(&self, ctx: &DirectoryContext, path: &str) -> FilesResult<(Rows, Option<MediaFile>)> {
        let directory_id = ctx.directory.id;
        let mut conn = self.pool().acquire().await?;
        let media_file = store::find_media_file(&mut conn, directory_id, path).await?;
        let media_file_row = match &media_file {
            Some(file) => {
                let streams: i64 =
                    sqlx::query_scalar("select count(*) from media_file_stream_entity where media_file_entity_id = $1")
                        .bind(file.id)
                        .fetch_one(&mut *conn)
                        .await?;
                Some(MediaFileRow {
                    id: file.id,
                    size: file.size,
                    duration_in_milliseconds: file.duration_in_milliseconds.unwrap_or(0),
                    streams,
                    date_created: file.date_created,
                })
            }
            None => None,
        };
        let image = store::find_image(&mut conn, directory_id, path).await?.map(|image| image_row(&image));
        let other_file: Option<(Uuid, Option<String>)> = sqlx::query_as(
            "select id, path_file_type from other_path_file_entity where directory_entity_id = $1 and path = $2",
        )
        .bind(directory_id)
        .bind(path)
        .fetch_optional(&mut *conn)
        .await?;
        let photo_asset_id: Option<Uuid> =
            sqlx::query_scalar("select id from photo_asset_entity where directory_entity_id = $1 and path = $2")
                .bind(directory_id)
                .bind(path)
                .fetch_optional(&mut *conn)
                .await?;
        // A folder-form game (PS3, Steam) is one row for the whole tree; any path inside it
        // leads there.
        let game_root = (ctx.library_type() == Some(LibraryType::Game))
            .then(|| GamePathObject::parse(&ctx.scan.path, path, false).game_root_path)
            .flatten();
        let game_id: Option<Uuid> = match game_root {
            Some(root) => {
                sqlx::query_scalar("select id from game_entity where directory_entity_id = $1 and root_path = $2")
                    .bind(directory_id)
                    .bind(root)
                    .fetch_optional(&mut *conn)
                    .await?
            }
            None => None,
        };
        let rows = Rows {
            media_file: media_file_row,
            image,
            other_file: other_file.map(|(id, file_type)| OtherFileRow { id, file_type }),
            photo_asset_id,
            game_id,
        };
        Ok((rows, media_file))
    }

    /// The library item a media file belongs to, with its metadata and artwork.
    async fn item(&self, media_file: &MediaFile) -> FilesResult<Option<Item>> {
        let owners = [
            media_file.movie_entity_id,
            media_file.episode_entity_id,
            media_file.track_entity_id,
            media_file.chapter_entity_id,
            media_file.book_entity_id,
            media_file.podcast_episode_entity_id,
            media_file.game_entity_id,
        ];
        let found = ITEM_COLUMNS.iter().zip(owners).find_map(|(item, id)| id.map(|id| (item, id)));
        let Some(((column, item_type, has_images), id)) = found else { return Ok(None) };
        // The column names are the constants above; the id is bound.
        let metadata: Vec<(Option<String>, Option<String>, Option<String>, Option<String>, Option<String>)> =
            sqlx::query_as(ister_db::sql(format!(
                "select language, title, description, source, source_uri from metadata_entity
                 where {column} = $1 order by language"
            )))
            .bind(id)
            .fetch_all(self.pool())
            .await?;
        let metadata = metadata
            .into_iter()
            .map(|(language, title, description, source, source_uri)| MetadataRow {
                language,
                title,
                description: description.is_some_and(|text| !text.trim().is_empty()),
                source,
                source_uri,
            })
            .collect();
        let images: Vec<(String, i64)> = if *has_images {
            sqlx::query_as(ister_db::sql(format!(
                "select type, count(*) from image_entity where {column} = $1 group by type order by type"
            )))
            .bind(id)
            .fetch_all(self.pool())
            .await?
        } else {
            Vec::new()
        };
        Ok(Some(Item {
            item_type: (*item_type).to_string(),
            id,
            metadata,
            images: images.into_iter().map(|(image_type, count)| ImageCount { image_type, count }).collect(),
        }))
    }

    /// Failed events for this file: the payload of an event names the path or the id of what it
    /// is about. A broker that cannot be reached must not hide what the database and the storage say.
    async fn dead_letters(&self, path: &str, rows: &Rows, item: Option<&Item>) -> Vec<DeadLetter> {
        let Some(dead_letters) = &self.dead_letters else { return Vec::new() };
        // A JSON payload escapes nothing that a path usually holds, but it does escape a quote
        // or a backslash.
        let mut needles = vec![path.replace('\\', "\\\\").replace('"', "\\\"")];
        let ids = [
            rows.media_file.as_ref().map(|row| row.id),
            rows.image.as_ref().map(|row| row.id),
            rows.photo_asset_id,
            rows.game_id,
            item.map(|item| item.id),
        ];
        needles.extend(ids.into_iter().flatten().map(|id| id.to_string()));
        match dead_letters.list(i32::try_from(DEAD_LETTER_WINDOW).unwrap_or(i32::MAX)).await {
            Ok(letters) => letters
                .into_iter()
                .filter(|letter| {
                    let payload = letter.payload.as_deref();
                    payload.is_some_and(|payload| needles.iter().any(|needle| payload.contains(needle)))
                })
                .take(MAX_DEAD_LETTERS)
                .collect(),
            Err(error) => {
                tracing::warn!("Could not read the dead-letter queue for a path diagnosis: {error:#}");
                Vec::new()
            }
        }
    }
}

fn not_found(message: String) -> FilesError {
    FilesError::Status(StatusCode::NOT_FOUND, message)
}

fn is_inside(directory: &Directory, path: &str) -> bool {
    let root = directory.path.as_str();
    path == root
        || path.strip_prefix(root).is_some_and(|rest| root.ends_with('/') || rest.starts_with('/'))
}

fn image_row(image: &Image) -> ImageRow {
    let owners = [
        ("MOVIE", image.movie_entity_id),
        ("SHOW", image.show_entity_id),
        ("SEASON", image.season_entity_id),
        ("EPISODE", image.episode_entity_id),
        ("PERSON", image.person_entity_id),
        ("ALBUM", image.album_entity_id),
        ("BOOK", image.book_entity_id),
        ("SERIES", image.series_entity_id),
        ("GAME", image.game_entity_id),
        ("PODCAST", image.podcast_entity_id),
        ("PODCAST_EPISODE", image.podcast_episode_entity_id),
    ];
    let owner = owners.into_iter().find_map(|(owner_type, id)| id.map(|id| (owner_type, id)));
    ImageRow {
        id: image.id,
        image_type: Some(image.r#type.clone()),
        source: image.source.clone(),
        blur_hash: image.blur_hash.is_some(),
        owner_type: owner.map(|(owner_type, _)| owner_type.to_string()),
        owner_id: owner.map(|(_, id)| id),
    }
}

/// The name a scanner goes by in a diagnosis.
fn scanner_name(scanner: ScannerKind) -> &'static str {
    match scanner {
        ScannerKind::MediaFile => "MediaFileScanner",
        ScannerKind::Image => "ImageScanner",
        ScannerKind::Nfo => "NfoScanner",
        ScannerKind::Subtitle => "SubtitleScanner",
        ScannerKind::Audio => "AudioScanner",
        ScannerKind::Epub => "EpubScanner",
        ScannerKind::Comic => "ComicScanner",
        ScannerKind::Game => "GameScanner",
        ScannerKind::Photo => "PhotoScanner",
    }
}

/// What a scan makes of the path: asked of the real scanners and the real pruning, as in the
/// upload preview, so it cannot drift from what a scan does.
fn scan_verdict(ctx: &DirectoryContext, path: &str, file: Option<&StoredFile>, rows: &Rows) -> ScanVerdict {
    let verdict = |outcome| ScanVerdict { outcome, pruned_at: None, scanners: None, recognition: None };
    let folder = file.is_some_and(|file| file.directory);
    let mut pruned_at = first_pruned_ancestor(&ctx.scan, path);
    if pruned_at.is_none() && folder && !should_descend(&ctx.scan, path) {
        pruned_at = Some(path.to_string());
    }
    if let Some(pruned_at) = pruned_at {
        return ScanVerdict {
            pruned_at: Some(relative_to(&ctx.scan, &pruned_at).to_string()),
            ..verdict(ScanOutcome::FolderNotScanned)
        };
    }
    if folder {
        return verdict(ScanOutcome::FolderScanned);
    }
    // Without a look at the storage the size comes from the row; no scanner decides on more
    // than "not empty".
    let size = file
        .and_then(|file| file.size)
        .unwrap_or_else(|| rows.media_file.as_ref().map_or(1, |media_file| media_file.size));
    let taken_by: Vec<String> = scanners::analyzable_by(&ctx.scan, path, true, size)
        .into_iter()
        .map(|scanner| scanner_name(scanner).to_string())
        .collect();
    let recognition = || ctx.library_type().map(|library_type| recognise(&ctx.scan, library_type, path));
    if !taken_by.is_empty() {
        return ScanVerdict { scanners: Some(taken_by), recognition: recognition(), ..verdict(ScanOutcome::PickedUp) };
    }
    if is_game_tree_file(&ctx.scan, path) {
        return ScanVerdict { recognition: recognition(), ..verdict(ScanOutcome::GameTreeFile) };
    }
    verdict(ScanOutcome::UnsupportedFile)
}

pub fn routes(deps: Arc<FilesDeps>) -> Router {
    routes_of(Arc::new(Diagnostics::new(deps)))
}

/// The routes over services that already exist.
pub fn routes_of(diagnostics: Arc<Diagnostics>) -> Router {
    Router::new()
        .route("/admin/diagnostics/path", get(path))
        .route("/admin/diagnostics/missing-files", post(missing_files))
        .with_state(diagnostics)
}

type Caller = Option<Extension<Principal>>;

fn admin(principal: &Caller) -> FilesResult<&Principal> {
    require_admin(principal.as_ref().map(|Extension(principal)| principal))
}

/// Either `mediaFileId`, or `path` with an optional `directoryId`.
async fn path(
    State(diagnostics): State<Arc<Diagnostics>>,
    principal: Caller,
    RawQuery(query): RawQuery,
) -> FilesResult<Json<PathDiagnosis>> {
    admin(&principal)?;
    let parameters = query_parameters(query.as_deref());
    let id = |name: &str| parameters.get(name).filter(|id| !id.is_empty()).map(|id| parse_id(name, id)).transpose();
    if let Some(media_file_id) = id("mediaFileId")? {
        return Ok(Json(diagnostics.diagnose_media_file(media_file_id).await?));
    }
    let directory_id = id("directoryId")?;
    Ok(Json(diagnostics.diagnose(directory_id, parameters.get("path").map(String::as_str)).await?))
}

/// Starts the missing-files check of one library directory beside the request; its outcome is
/// the directory's `MISSING_FILES` entry of the maintenance runs. Must go to a node that holds
/// the directory's storage (400 otherwise).
async fn missing_files(
    State(diagnostics): State<Arc<Diagnostics>>,
    principal: Caller,
    RawQuery(query): RawQuery,
) -> FilesResult<(StatusCode, Json<Started>)> {
    admin(&principal)?;
    let parameters = query_parameters(query.as_deref());
    let directory_id = parameters
        .get("directoryId")
        .ok_or_else(|| FilesError::bad_request("Required parameter 'directoryId' is not present."))?;
    let directory_id = parse_id("directoryId", directory_id)?;
    let started = diagnostics.missing_files.start(directory_id).await.map_err(|error| match error {
        StartError::Storage(error) => FilesError::internal(error),
        refused => FilesError::bad_request(refused.to_string()),
    })?;
    Ok((StatusCode::ACCEPTED, Json(Started { started })))
}
