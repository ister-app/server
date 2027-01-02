//! PHOTO_FILE_FOUND: reads a photo or video the scan registered — its content hash, what it
//! says about itself, and the preview every thumbnail is cut from. Then the two halves of a
//! live photo are joined, and a photo with coordinates is queued for its place name.
//!
//! Hashing and decoding a 60 MB RAW file takes seconds, so all of that happens before the one
//! short transaction that writes the result.
//!
//! A file that cannot be decoded still ends up `processed` (without a preview): that is a fact
//! about the file, and retrying it on every rescan would never end. Only a tool that cannot be
//! started at all fails the event, because that is the installation's fault and worth a dead
//! letter.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ister_core::messaging::Handler;
use ister_core::{HandlerError, activity};
use ister_db::rows::{Directory, PhotoAsset};
use ister_wire::EventType;
use ister_wire::messages::{PhotoFileFoundData, PhotoPlaceLookupData};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

use super::tools::{self, ChildProcessTools, ExifTool, PhotoPreviews, PhotoSettings, PhotoTools, ToolError};
use crate::activity::Subject;
use crate::deps::DiskDeps;
use crate::events::Events;
use crate::photos::exif::PhotoMetadata;
use crate::photos::paths;
use crate::{path_strings, store};

/// A clip that pairs with a same-named still by name alone must be this short to be a live photo.
pub const LIVE_CLIP_MAX_MS: i64 = 10_000;

const VIDEO: &str = "VIDEO";
const LIVE: &str = "LIVE";

/// What reading the file produced; nothing of it has touched the database yet.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReadResult {
    pub sha256: String,
    pub metadata: PhotoMetadata,
    /// The stored path of the preview in the cache, and the cache directory it is in.
    pub preview_path: Option<String>,
    pub preview_directory_id: Option<Uuid>,
    pub blur_hash: Option<String>,
}

pub struct PhotoFileFoundHandler {
    deps: DiskDeps,
    tools: Arc<dyn PhotoTools>,
    geocoder_enabled: bool,
}

impl PhotoFileFoundHandler {
    /// With exiftool, vipsthumbnail and ffmpeg as child processes.
    pub fn new(deps: DiskDeps, settings: &PhotoSettings) -> Self {
        let default = ister_config::default_tmp_dir();
        let tmp_dir = deps.config.string_or("app.ister.server.tmp-dir", &default).unwrap_or_else(|error| {
            tracing::warn!("{error}; photo previews are made in {default}");
            default.clone()
        });
        let previews =
            PhotoPreviews::new(&settings.vipsthumbnail, settings.preview_size, deps.ffmpeg.ffmpeg_path(), tmp_dir);
        let tools = ChildProcessTools::new(ExifTool::new(&settings.exiftool), previews);
        Self::with_tools(deps, Arc::new(tools), settings.geocoder_enabled)
    }

    pub fn with_tools(deps: DiskDeps, tools: Arc<dyn PhotoTools>, geocoder_enabled: bool) -> Self {
        Self { deps, tools, geocoder_enabled }
    }

    /// `None` when the file is gone: deleted between the scan and now, the next scan sweeps the row.
    async fn read(&self, directory: &Directory, asset: &PhotoAsset) -> Result<Option<ReadResult>, HandlerError> {
        let failed = |error: anyhow::Error| HandlerError::Other(error.context(format!("Cannot read photo {}", asset.path)));
        let gone = || {
            tracing::info!("Photo {} is gone, leaving it to the next scan", asset.path);
            Ok(None)
        };
        let local = match self.deps.local_copy.of(directory, &asset.path).await {
            Ok(local) => local,
            Err(error) if error.is_not_found() => return gone(),
            Err(error) => return Err(failed(error.into())),
        };
        let file = local.path();
        activity::step("metadata");
        let metadata = self.tools.read_metadata(file).await.map_err(|error| failed(error.into()))?;
        activity::step("hash");
        let sha256 = match sha256_of(file.to_path_buf()).await {
            Ok(sha256) => sha256,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return gone(),
            Err(error) => return Err(failed(error.into())),
        };
        activity::step("preview");
        let Some(preview) = self.preview(asset, file, &metadata).await.map_err(|error| failed(error.into()))? else {
            return Ok(Some(ReadResult { sha256, metadata, ..ReadResult::default() }));
        };
        let stored = self.store_preview(asset.id, &preview).await;
        // The temp file does not outlive this, whatever the store did with it.
        tools::delete_quietly(&preview).await;
        let (blur_hash, preview_path, preview_directory_id) = stored.map_err(failed)?;
        Ok(Some(ReadResult {
            sha256,
            metadata,
            preview_path: Some(preview_path),
            preview_directory_id: Some(preview_directory_id),
            blur_hash,
        }))
    }

    /// The preview temp file, or `None` when the file cannot be decoded.
    async fn preview(
        &self,
        asset: &PhotoAsset,
        file: &Path,
        metadata: &PhotoMetadata,
    ) -> Result<Option<PathBuf>, ToolError> {
        let made = if asset.kind == VIDEO {
            let duration = metadata.duration_ms.unwrap_or(0);
            // Not the very first frame (often black or mid-fade), but never past a short clip's end.
            self.tools.preview_of_video(&file.to_string_lossy(), (duration / 2).min(1_000)).await
        } else {
            self.tools.preview_of_image(file).await
        };
        match made {
            Ok(preview) => Ok(Some(preview)),
            Err(error) if error.tool_missing() => Err(error),
            Err(error) => {
                tracing::warn!("No preview for {}: {error}", asset.path);
                Ok(None)
            }
        }
    }

    /// Hashes the preview and puts it in the cache; returns the hash, the stored path and the
    /// cache directory.
    async fn store_preview(&self, asset_id: Uuid, preview: &Path) -> anyhow::Result<(Option<String>, String, Uuid)> {
        let blur_hash = self.tools.blur_hash(preview).await;
        let store = self.deps.cache.store().await?;
        let id = asset_id.to_string();
        let stored = store.write_file(&format!("photos/{}/{id}.jpg", &id[..2]), preview, Some("image/jpeg")).await?;
        Ok((blur_hash, stored, store.directory().id))
    }

    /// Writes what was read, in one transaction, and sends what follows from it after the commit.
    pub async fn persist(&self, asset_id: Uuid, result: Option<ReadResult>) -> Result<(), HandlerError> {
        let Some(result) = result else { return Ok(()) };
        let mut events = Events::new();
        let mut tx = self.deps.pool.begin().await?;
        let Some(before) = find_asset(&mut tx, asset_id).await? else { return Ok(()) };
        let asset = apply(before.clone(), result);
        if asset != before {
            update_asset(&mut tx, &asset).await?;
        }
        pair_live_photo(&mut tx, &asset).await?;
        if asset.latitude.is_some() && asset.photo_place_entity_id.is_none() && self.geocoder_enabled {
            let lookup = PhotoPlaceLookupData {
                event_type: Some(EventType::PhotoPlaceLookup),
                photo_asset_entity_uuid: Some(asset.id),
                ..Default::default()
            };
            events.push(EventType::PhotoPlaceLookup, &lookup);
        }
        tx.commit().await?;
        self.deps.publisher.publish(events).await?;
        Ok(())
    }
}

#[async_trait]
impl Handler for PhotoFileFoundHandler {
    type Message = PhotoFileFoundData;

    fn handles(&self) -> EventType {
        EventType::PhotoFileFound
    }

    async fn handle(&self, message: PhotoFileFoundData) -> Result<(), HandlerError> {
        let pool = &self.deps.pool;
        let directory = match message.directory_entity_uuid {
            Some(id) => store::find_directory(pool, id).await?,
            None => None,
        };
        let asset = match message.photo_asset_entity_uuid {
            Some(id) => find_asset(&mut *pool.acquire().await?, id).await?,
            None => None,
        };
        let (Some(directory), Some(asset)) = (directory, asset) else {
            tracing::debug!("PhotoFileFound: asset or directory gone for {:?}, skipping", message.path);
            return Ok(());
        };
        let library = match directory.library_entity_id {
            Some(library_id) => store::find_library(pool, library_id).await?,
            None => None,
        };
        Subject {
            title: Some(path_strings::file_name(message.path.as_deref().unwrap_or(&asset.path)).to_string()),
            directory: Some(directory.name.clone()),
            library: library.map(|library| library.name),
            ..Subject::default()
        }
        .report();
        let result = self.read(&directory, &asset).await?;
        self.persist(asset.id, result).await
    }
}

/// The row as it is after reading the file.
fn apply(mut asset: PhotoAsset, result: ReadResult) -> PhotoAsset {
    let m = result.metadata;
    asset.sha256 = Some(result.sha256);
    // A file without a shot date keeps the provisional one the scan gave it.
    if let Some(taken_at) = m.taken_at {
        asset.taken_at = taken_at;
        asset.taken_at_offset_minutes = m.offset_minutes;
    }
    asset.width = m.width;
    asset.height = m.height;
    asset.duration_ms = m.duration_ms;
    asset.make = m.make;
    asset.model = m.model;
    asset.lens = m.lens;
    asset.f_number = m.f_number;
    asset.exposure_time = m.exposure_time;
    asset.iso = m.iso;
    asset.focal_length = m.focal_length;
    asset.latitude = m.latitude;
    asset.longitude = m.longitude;
    asset.altitude = m.altitude;
    asset.content_identifier = m.content_identifier;
    asset.preview_path = result.preview_path;
    asset.preview_directory_entity_id = result.preview_directory_id;
    asset.blur_hash = result.blur_hash;
    // A motion photo carries its clip at the end of the file; a length that does not fit is not one.
    if asset.kind != VIDEO
        && let Some(motion_length) = m.motion_length
        && motion_length < asset.size
    {
        asset.kind = LIVE.to_string();
        asset.motion_offset = Some(asset.size - motion_length);
        asset.motion_length = Some(motion_length);
    }
    asset.processed = true;
    asset
}

pub(super) async fn find_asset(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<PhotoAsset>> {
    sqlx::query_as(ister_db::sql(format!("select {} from photo_asset_entity where id = $1", PhotoAsset::COLUMNS)))
        .bind(id)
        .fetch_optional(conn)
        .await
}

async fn update_asset(conn: &mut PgConnection, asset: &PhotoAsset) -> sqlx::Result<()> {
    sqlx::query(
        "update photo_asset_entity set
           date_updated = $2, sha256 = $3, taken_at = $4, taken_at_offset_minutes = $5, width = $6, height = $7,
           duration_ms = $8, make = $9, model = $10, lens = $11, f_number = $12, exposure_time = $13, iso = $14,
           focal_length = $15, latitude = $16, longitude = $17, altitude = $18, content_identifier = $19,
           preview_path = $20, preview_directory_entity_id = $21, blur_hash = $22, kind = $23, motion_offset = $24,
           motion_length = $25, processed = $26
         where id = $1",
    )
    .bind(asset.id)
    .bind(Utc::now())
    .bind(&asset.sha256)
    .bind(asset.taken_at)
    .bind(asset.taken_at_offset_minutes)
    .bind(asset.width)
    .bind(asset.height)
    .bind(asset.duration_ms)
    .bind(&asset.make)
    .bind(&asset.model)
    .bind(&asset.lens)
    .bind(asset.f_number)
    .bind(&asset.exposure_time)
    .bind(asset.iso)
    .bind(asset.focal_length)
    .bind(asset.latitude)
    .bind(asset.longitude)
    .bind(asset.altitude)
    .bind(&asset.content_identifier)
    .bind(&asset.preview_path)
    .bind(asset.preview_directory_entity_id)
    .bind(&asset.blur_hash)
    .bind(&asset.kind)
    .bind(asset.motion_offset)
    .bind(asset.motion_length)
    .bind(asset.processed)
    .execute(conn)
    .await?;
    Ok(())
}

/// An Apple live photo is two files: the still and a short clip, sharing a content identifier
/// and (on every export path seen so far) a base name. Whichever half is read last finds the
/// other one, so the order they are scanned in does not matter. The clip then hangs under the
/// still (`live_parent_id`) and no longer shows as a video of its own.
async fn pair_live_photo(conn: &mut PgConnection, asset: &PhotoAsset) -> sqlx::Result<()> {
    if asset.kind == VIDEO {
        if asset.live_parent_id.is_some() {
            return Ok(());
        }
        let partners = partners(conn, asset).await?;
        let still = partners
            .iter()
            .filter(|other| other.kind != VIDEO && other.motion_length.is_none())
            .find(|still| matches(still, asset));
        if let Some(still) = still {
            join(conn, still, asset).await?;
        }
    } else if asset.motion_length.is_none() {
        let partners = partners(conn, asset).await?;
        // A clip that was not read yet pairs itself when its own event runs.
        let clip = partners
            .iter()
            .filter(|other| other.kind == VIDEO && other.live_parent_id.is_none() && other.processed)
            .find(|clip| matches(asset, clip));
        if let Some(clip) = clip {
            join(conn, asset, clip).await?;
        }
    }
    Ok(())
}

/// The rows that may be the other half: the same content identifier under the same root first,
/// then the same base name in the same folder.
async fn partners(conn: &mut PgConnection, asset: &PhotoAsset) -> sqlx::Result<Vec<PhotoAsset>> {
    let same_id: Vec<PhotoAsset> = match &asset.content_identifier {
        Some(content_identifier) => {
            sqlx::query_as(ister_db::sql(format!(
                "select {} from photo_asset_entity
                 where photo_root_entity_id = $1 and content_identifier = $2 order by path",
                PhotoAsset::COLUMNS
            )))
            .bind(asset.photo_root_entity_id)
            .bind(content_identifier)
            .fetch_all(&mut *conn)
            .await?
        }
        None => Vec::new(),
    };
    let same_name: Vec<PhotoAsset> = sqlx::query_as(ister_db::sql(format!(
        "select {} from photo_asset_entity
         where directory_entity_id = $1 and folder = $2 and lower(file_name) like $3 escape '\\' order by path",
        PhotoAsset::COLUMNS
    )))
    .bind(asset.directory_entity_id)
    .bind(&asset.folder)
    .bind(sibling_pattern(&asset.file_name))
    .fetch_all(&mut *conn)
    .await?;
    let mut partners: Vec<PhotoAsset> = Vec::new();
    for other in same_id.into_iter().chain(same_name) {
        if other.id != asset.id && partners.iter().all(|known| known.id != other.id) {
            partners.push(other);
        }
    }
    Ok(partners)
}

/// The LIKE pattern of every file with the base name of `file_name` ("img_1234.%"), with the
/// wildcards a file name may hold escaped.
pub fn sibling_pattern(file_name: &str) -> String {
    let base = paths::base_name_of(file_name).replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    format!("{base}.%")
}

fn matches(still: &PhotoAsset, clip: &PhotoAsset) -> bool {
    if still.content_identifier.is_some() && still.content_identifier == clip.content_identifier {
        return true;
    }
    // By name alone only for a clip short enough to be one: IMG_1.JPG next to a 3-minute
    // IMG_1.MOV is a photo and a video that happen to share a number.
    clip.content_identifier.is_none()
        && clip.duration_ms.is_some_and(|duration| duration <= LIVE_CLIP_MAX_MS)
        && paths::base_name_of(&still.file_name) == paths::base_name_of(&clip.file_name)
}

async fn join(conn: &mut PgConnection, still: &PhotoAsset, clip: &PhotoAsset) -> sqlx::Result<()> {
    let now = Utc::now();
    if still.kind != LIVE {
        sqlx::query("update photo_asset_entity set kind = $2, date_updated = $3 where id = $1")
            .bind(still.id)
            .bind(LIVE)
            .bind(now)
            .execute(&mut *conn)
            .await?;
    }
    sqlx::query("update photo_asset_entity set live_parent_id = $2, date_updated = $3 where id = $1")
        .bind(clip.id)
        .bind(still.id)
        .bind(now)
        .execute(conn)
        .await?;
    Ok(())
}

/// The SHA-256 of a file's content, as lower-case hex.
pub async fn sha256_of(file: PathBuf) -> std::io::Result<String> {
    tokio::task::spawn_blocking(move || {
        let mut input = std::fs::File::open(&file)?;
        let mut digest = Sha256::new();
        let mut buffer = vec![0_u8; 1 << 16];
        loop {
            let read = input.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            digest.update(&buffer[..read]);
        }
        Ok(digest.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
    })
    .await
    .map_err(std::io::Error::other)?
}
