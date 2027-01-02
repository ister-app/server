//! Uploads by ordinary users into a PHOTO library: one file at a time, identified by its SHA-256.
//!
//! The staging and the atomic move are those of the admin upload ([`LibraryWriteStore`]), its
//! session model is not: there is no folder plan to preview, and where a file lands is the
//! server's decision — the uploader's own folder (`<user>/<yyyy>/<mm>/<name>`) or the folder of
//! an album they may contribute to (`albums/<album>/<name>`).
//!
//! The hash does three jobs: a file the uploader already has is not stored twice, a finished
//! upload is verified against it before it counts, and the phone's "free up space" is only told
//! a photo is safe when content with exactly that hash is on the server.
//!
//! No transaction is open while bytes move or the storage is asked something.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::http::StatusCode;
use chrono::{DateTime, Datelike, Local, Utc};
use ister_config::{Config, ConfigError};
use ister_db::rows::{Directory, PhotoAlbum, PhotoAsset, PhotoDeviceAsset, PhotoRoot, PhotoUpload, User};
use ister_disk::photos::paths;
use ister_disk::scan::persist::photo_root;
use ister_disk::store;
use ister_query::photos::access;
use ister_query::photos::store as photo_store;
use ister_storage::library_write::Staged;
use ister_storage::object_store::{Body, UploadedPart};
use ister_storage::{LibraryWriteStore, PhotoUploadTarget, StorageError, path_strings};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use crate::FilesDeps;

pub const ACTIVE: &str = "ACTIVE";
pub const COMPLETED: &str = "COMPLETED";
pub const ABORTED: &str = "ABORTED";

const MAX_ROOT_NAMES: u32 = 1000;
const MAX_FILE_NAMES: u32 = 10_000;

/// `app.ister.photos.*` and `app.ister.upload.min-free-space`, as far as uploading goes.
#[derive(Debug, Clone, PartialEq)]
pub struct UploadSettings {
    /// The largest single photo or video a user may upload.
    pub max_bytes: u64,
    /// Size of one chunk the clients are told to use (the S3 part size depends on it).
    pub chunk_size: u64,
    /// How long a device's backup token stays valid without being used.
    pub backup_token_ttl: chrono::Duration,
    /// What must stay free on the library's disk after an upload.
    pub min_free_space: u64,
}

impl Default for UploadSettings {
    fn default() -> Self {
        Self {
            max_bytes: 20 << 30,
            chunk_size: 8 << 20,
            backup_token_ttl: chrono::Duration::days(365),
            min_free_space: 5 << 30,
        }
    }
}

impl UploadSettings {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let defaults = Self::default();
        let bytes = |key: &str, default: u64| match config.non_empty(key)? {
            Some(_) => config.bytes(key),
            None => Ok(default),
        };
        let ttl = config.duration_or(
            "app.ister.photos.backup-token-ttl",
            std::time::Duration::from_millis(1),
            std::time::Duration::from_secs(365 * 24 * 3600),
        )?;
        Ok(Self {
            max_bytes: bytes("app.ister.photos.upload-max-bytes", defaults.max_bytes)?,
            chunk_size: bytes("app.ister.photos.upload-chunk-size", defaults.chunk_size)?,
            backup_token_ttl: chrono::Duration::from_std(ttl).unwrap_or(defaults.backup_token_ttl),
            min_free_space: bytes("app.ister.upload.min-free-space", defaults.min_free_space)?,
        })
    }
}

/// What a client asks an upload to be.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CreateRequest {
    pub file_name: Option<String>,
    /// Absent counts as zero, which is refused.
    pub size: Option<i64>,
    pub sha256: Option<String>,
    pub album_id: Option<Uuid>,
    pub device_id: Option<String>,
    pub device_asset_id: Option<String>,
    pub taken_at_epoch_ms: Option<i64>,
}

/// How far an upload is. `duplicate`: the content was already there and nothing needs to be
/// sent; such an answer has no upload behind it and so no id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadState {
    pub id: Option<Uuid>,
    pub status: String,
    pub received_bytes: i64,
    pub size: i64,
    pub chunk_size: i64,
    pub asset_id: Option<Uuid>,
    pub duplicate: bool,
}

/// One item of a device's camera roll.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DeviceItem {
    pub device_asset_id: Option<String>,
    pub sha256: Option<String>,
}

/// An upload request the server understood and refuses, with the status the client acts on
/// (409 resync, 507 free up space), or something that simply went wrong.
#[derive(Debug)]
pub enum UploadError {
    /// `state` is sent instead of a problem document, for a client that needs data to recover
    /// (the offset to continue at).
    Refused { status: StatusCode, message: String, state: Option<Box<UploadState>> },
    Internal(anyhow::Error),
}

pub type UploadResult<T> = Result<T, UploadError>;

impl UploadError {
    pub fn refused(status: StatusCode, message: impl Into<String>) -> Self {
        Self::Refused { status, message: message.into(), state: None }
    }

    fn with_state(status: StatusCode, message: &str, state: UploadState) -> Self {
        Self::Refused { status, message: message.to_string(), state: Some(Box::new(state)) }
    }

    pub fn status(&self) -> StatusCode {
        match self {
            Self::Refused { status, .. } => *status,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// The server process may not write a file or folder it needs. Not transient — retrying
    /// does not change who owns a folder — so a 409 the client gives up on at once, with words
    /// an admin can act on.
    fn not_writable(path: &str) -> Self {
        Self::refused(
            StatusCode::CONFLICT,
            format!(
                "The server has no permission to write {path}{}. Fix the ownership or permissions of that folder \
                 on the server.",
                owner_of(path)
            ),
        )
    }
}

impl<E: Into<anyhow::Error>> From<E> for UploadError {
    fn from(error: E) -> Self {
        Self::Internal(error.into())
    }
}

/// ` (owned by <user>)`, or nothing when that cannot be told.
#[cfg(unix)]
fn owner_of(path: &str) -> String {
    use std::os::unix::fs::MetadataExt;

    let Ok(metadata) = std::fs::metadata(path) else { return String::new() };
    let uid = metadata.uid();
    let name = std::fs::read_to_string("/etc/passwd").ok().and_then(|users| {
        users.lines().find_map(|line| {
            let mut fields = line.split(':');
            let name = fields.next()?;
            (fields.nth(1)?.parse::<u32>().ok()? == uid).then(|| name.to_string())
        })
    });
    format!(" (owned by {})", name.unwrap_or_else(|| uid.to_string()))
}

/// Who owns a folder is not a number and a name here, and the message does without it.
#[cfg(not(unix))]
fn owner_of(_path: &str) -> String {
    String::new()
}

/// A storage failure as the client gets it: a folder the server may not write is named, the
/// rest is `otherwise`.
fn storage_refusal(error: StorageError, otherwise: impl FnOnce(String) -> UploadError) -> UploadError {
    match error {
        StorageError::AccessDenied { path, .. } => UploadError::not_writable(&path),
        other => otherwise(other.to_string()),
    }
}

fn unavailable(message: String) -> UploadError {
    UploadError::refused(StatusCode::SERVICE_UNAVAILABLE, message)
}

/// The uploads of photos, for the routes.
pub struct PhotoUploads {
    deps: Arc<FilesDeps>,
    target: PhotoUploadTarget,
    settings: UploadSettings,
}

impl PhotoUploads {
    pub fn new(deps: Arc<FilesDeps>, target: PhotoUploadTarget, settings: UploadSettings) -> Self {
        Self { deps, target, settings }
    }

    pub fn settings(&self) -> &UploadSettings {
        &self.settings
    }

    pub fn chunk_size(&self) -> i64 {
        i64::try_from(self.settings.chunk_size).unwrap_or(i64::MAX)
    }

    // ---- where uploads go ------------------------------------------------------------------

    pub async fn upload_directory(&self) -> UploadResult<Option<Directory>> {
        Ok(self.target.directory().await?)
    }

    /// The URL of the node a client sends its uploads to; `None` without a PHOTO library.
    pub async fn upload_node_url(&self) -> UploadResult<Option<String>> {
        Ok(self.target.node_url(&self.deps.disk.write_stores).await?)
    }

    // ---- the upload of one file ------------------------------------------------------------

    pub async fn create(&self, user: &User, request: &CreateRequest) -> UploadResult<UploadState> {
        let file_name = require_file_name(request.file_name.as_deref())?;
        let sha256 = require_sha256(request.sha256.as_deref())?;
        let size = request.size.unwrap_or(0);
        if size <= 0 || size.unsigned_abs() > self.settings.max_bytes {
            return Err(UploadError::refused(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("A photo upload must be between 1 byte and {}B", self.settings.max_bytes),
            ));
        }
        let Some(directory) = self.upload_directory().await? else {
            return Err(UploadError::refused(StatusCode::NOT_FOUND, "This server has no photo library to upload to"));
        };
        let store = self.store_for(&directory).await?;

        let album = {
            let mut tx = self.deps.pool().begin().await?;
            let album = match request.album_id {
                Some(album_id) => Some(contributable_album(&mut tx, user, album_id).await?),
                None => None,
            };
            if let Some(present) = present_content(&mut tx, user, album.as_ref(), &sha256).await? {
                let (device, item) = (request.device_id.as_deref(), request.device_asset_id.as_deref());
                remember_device_asset(&mut tx, user, device, item, &sha256).await?;
                tx.commit().await?;
                return Ok(UploadState {
                    id: None,
                    status: COMPLETED.to_string(),
                    received_bytes: size,
                    size,
                    chunk_size: self.chunk_size(),
                    asset_id: Some(present),
                    duplicate: true,
                });
            }
            let running: Option<PhotoUpload> = sqlx::query_as(ister_db::sql(format!(
                "select {} from photo_upload_entity where user_entity_id = $1 and sha256 = $2 and status = $3 limit 1",
                PhotoUpload::COLUMNS
            )))
            .bind(user.id)
            .bind(&sha256)
            .bind(ACTIVE)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(running) = running.filter(|r| r.size == size && r.photo_album_entity_id == request.album_id) {
                return Ok(self.state(&running));
            }
            album
        };
        self.require_space(store.as_ref(), size).await?;
        let upload = self.begin(user, request, &directory, store.as_ref(), album.as_ref(), &file_name, &sha256).await?;
        Ok(self.state(&upload))
    }

    /// Reserves the target path and opens the staging area for a new upload.
    #[allow(clippy::too_many_arguments)]
    async fn begin(
        &self,
        user: &User,
        request: &CreateRequest,
        directory: &Directory,
        store: &dyn LibraryWriteStore,
        album: Option<&PhotoAlbum>,
        file_name: &str,
        sha256: &str,
    ) -> UploadResult<PhotoUpload> {
        let pool = self.deps.pool();
        let root = {
            let mut tx = pool.begin().await?;
            let root = match album {
                Some(album) => root_of_album(&mut tx, directory, album).await?,
                None => root_of_user(&mut tx, directory, user).await?,
            };
            tx.commit().await?;
            root
        };
        let folder = match album {
            Some(_) => root.name.clone(),
            None => format!("{}/{}", root.name, year_month(request.taken_at_epoch_ms)),
        };
        let folder = path_strings::join(&directory.path, &folder);
        let target = self.free_target(directory, store, &folder, file_name).await?;
        let size = request.size.unwrap_or(0);
        let upload: PhotoUpload = sqlx::query_as(ister_db::sql(format!(
            "insert into photo_upload_entity
               (id, date_created, date_updated, user_entity_id, directory_entity_id, photo_album_entity_id, file_name,
                target_path, size, sha256, received_bytes, status, device_id, device_asset_id)
             values ($1, now(), now(), $2, $3, $4, $5, $6, $7, $8, 0, $9, $10, $11) returning {}",
            PhotoUpload::COLUMNS
        )))
        .bind(Uuid::new_v4())
        .bind(user.id)
        .bind(directory.id)
        .bind(request.album_id)
        .bind(file_name)
        .bind(&target)
        .bind(size)
        .bind(sha256)
        .bind(ACTIVE)
        .bind(blank_to_none(request.device_id.as_deref()))
        .bind(blank_to_none(request.device_asset_id.as_deref()))
        .fetch_one(pool)
        .await?;

        let staged = async {
            store.require_writable(std::slice::from_ref(&target)).await?;
            store.begin(upload.id, upload.id, &target, size.unsigned_abs()).await
        };
        let staged = match staged.await {
            Ok(staged) => staged,
            Err(error) => {
                // An upload that never got a staging area is none.
                sqlx::query("delete from photo_upload_entity where id = $1").bind(upload.id).execute(pool).await?;
                return Err(storage_refusal(error, |reason| unavailable(format!("Cannot stage {target}: {reason}"))));
            }
        };
        Ok(sqlx::query_as(ister_db::sql(format!(
            "update photo_upload_entity set s3_upload_id = $2, date_updated = now() where id = $1 returning {}",
            PhotoUpload::COLUMNS
        )))
        .bind(upload.id)
        .bind(staged.upload_id)
        .fetch_one(pool)
        .await?)
    }

    pub async fn state_of(&self, user: &User, upload_id: Uuid) -> UploadResult<UploadState> {
        Ok(self.state(&self.owned(user, upload_id).await?))
    }

    /// Stores the bytes that belong at `offset`. A chunk that does not continue where the
    /// upload is answers 409 with the offset to continue at.
    pub async fn chunk(
        &self,
        user: &User,
        upload_id: Uuid,
        offset: i64,
        body: Body,
        length: i64,
    ) -> UploadResult<UploadState> {
        let upload = self.owned(user, upload_id).await?;
        require_active(&upload)?;
        if offset != upload.received_bytes {
            let state = self.state(&upload);
            return Err(UploadError::with_state(StatusCode::CONFLICT, "Chunk does not continue the upload", state));
        }
        if length <= 0 || offset.checked_add(length).is_none_or(|end| end > upload.size) {
            return Err(UploadError::refused(
                StatusCode::BAD_REQUEST,
                format!("Chunk of {length} bytes at {offset} does not fit a file of {}", upload.size),
            ));
        }
        let directory = self.directory_of(&upload).await?;
        let store = self.store_for(&directory).await?;
        let part_number = i32::try_from(offset / self.chunk_size().max(1) + 1).unwrap_or(i32::MAX);
        let etag = store
            .write_chunk(&staged(&upload), offset.unsigned_abs(), part_number, body, length.unsigned_abs())
            .await
            // Nothing of a broken chunk counts; the client asks for the state and continues there.
            .map_err(|error| storage_refusal(error, |reason| unavailable(format!("Chunk broke off: {reason}"))))?;
        let part = etag.map(|etag| format!("{part_number}:{etag}"));
        let fresh: PhotoUpload = sqlx::query_as(ister_db::sql(format!(
            "update photo_upload_entity set received_bytes = $2, date_updated = now(),
               s3_parts = case when $3::text is null then s3_parts
                               when s3_parts is null or btrim(s3_parts) = '' then $3
                               else s3_parts || ',' || $3 end
             where id = $1 returning {}",
            PhotoUpload::COLUMNS
        )))
        .bind(upload_id)
        .bind(offset + length)
        .bind(part)
        .fetch_one(self.deps.pool())
        .await?;
        Ok(self.state(&fresh))
    }

    /// Makes the file appear in the library — but only after its bytes hash to what the client
    /// announced. A mismatch (a corrupted transfer, or a phone that hashed something else than
    /// it sent) removes the file again and fails the upload, so a verified backup really is one.
    pub async fn complete(&self, user: &User, upload_id: Uuid) -> UploadResult<UploadState> {
        let upload = self.owned(user, upload_id).await?;
        if upload.status == COMPLETED {
            return Ok(self.state(&upload));
        }
        require_active(&upload)?;
        if upload.received_bytes != upload.size {
            return Err(UploadError::with_state(StatusCode::CONFLICT, "Upload is incomplete", self.state(&upload)));
        }
        let pool = self.deps.pool();
        let directory = self.directory_of(&upload).await?;
        let store = self.store_for(&directory).await?;
        let target = &upload.target_path;
        let staged = staged(&upload);
        if let Err(error) = store.complete(&staged, &parts(&upload), upload.size.unsigned_abs(), false).await {
            return Err(match error {
                StorageError::AlreadyExists(_) => UploadError::refused(
                    StatusCode::CONFLICT,
                    format!("A file appeared at {target} while the upload ran; start it again"),
                ),
                other => storage_refusal(other, |reason| unavailable(format!("Cannot finish {target}: {reason}"))),
            });
        }
        // The part file moved away; its (now empty) staging folder would otherwise sit there
        // until the hourly orphan sweep, one per uploaded photo.
        if let Err(error) = store.abort_session(upload.id).await {
            tracing::debug!("Cannot remove the staging folder of photo upload {}: {error}", upload.id);
        }
        let actual = match self.sha256_of(&directory, target).await {
            Ok(actual) => actual,
            Err(error) => return Err(unavailable(format!("Cannot verify {target}: {error}"))),
        };
        if actual != upload.sha256 {
            if let Err(error) = self.deps.disk.files.delete(&directory, target).await {
                tracing::warn!("Cannot remove unverified upload {target}: {error}");
            }
            set_status(pool, upload_id, ABORTED).await?;
            return Err(UploadError::refused(
                StatusCode::UNPROCESSABLE_ENTITY,
                "The uploaded bytes do not match the announced SHA-256; the file was not kept",
            ));
        }
        // Registered and committed first: the event it queues must find the row.
        let ctx = store::context_of(pool, directory).await.map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let asset: Option<PhotoAsset> =
            ister_disk::scan::register_photo(&self.deps.disk, &ctx, target, upload.size, Some(user.id))
                .await
                .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let asset_id = asset.map(|asset| asset.id);

        let mut tx = pool.begin().await?;
        if let Some(asset_id) = asset_id {
            // Verified above, so it may count for dedup and "free up space" before it was read.
            sqlx::query("update photo_asset_entity set sha256 = $2, date_updated = now() where id = $1")
                .bind(asset_id)
                .bind(&upload.sha256)
                .execute(&mut *tx)
                .await?;
        }
        let (device, item) = (upload.device_id.as_deref(), upload.device_asset_id.as_deref());
        remember_device_asset(&mut tx, user, device, item, &upload.sha256).await?;
        let fresh: PhotoUpload = sqlx::query_as(ister_db::sql(format!(
            "update photo_upload_entity set status = $2, photo_asset_entity_id = $3, date_updated = now()
             where id = $1 returning {}",
            PhotoUpload::COLUMNS
        )))
        .bind(upload_id)
        .bind(COMPLETED)
        .bind(asset_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(self.state(&fresh))
    }

    /// Ends an upload that is still running, staged bytes included. One that is over stays as it is.
    pub async fn abort(&self, user: &User, upload_id: Uuid) -> UploadResult<()> {
        let upload = self.owned(user, upload_id).await?;
        if upload.status != ACTIVE {
            return Ok(());
        }
        if let Some(directory) = store::find_directory(self.deps.pool(), upload.directory_entity_id).await? {
            let removed = async {
                let store = self.deps.disk.write_stores.store_for(&directory).await?;
                store.abort(&staged(&upload)).await?;
                store.abort_session(upload.id).await
            };
            // The upload is marked even when its staged bytes will not go.
            if let Err(error) = removed.await {
                tracing::warn!("Cannot remove staged bytes of photo upload {}: {error}", upload.id);
            }
        }
        set_status(self.deps.pool(), upload.id, ABORTED).await?;
        Ok(())
    }

    // ---- the phone's backup bookkeeping ----------------------------------------------------

    /// Which of a device's items need no upload: their content is already with this user (they
    /// are then remembered for this device too), or this device backed them up before — also
    /// when the user has since deleted the photo here, so a deleted photo does not come back by
    /// itself. Returns the device asset ids that are done.
    pub async fn check(&self, user: &User, device_id: &str, items: &[DeviceItem]) -> UploadResult<Vec<Option<String>>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let mut tx = self.deps.pool().begin().await?;
        let ids: Vec<String> = items.iter().filter_map(|item| item.device_asset_id.clone()).collect();
        let mut known: HashMap<String, String> = HashMap::new();
        for row in device_assets(&mut tx, user, device_id, &ids).await? {
            known.entry(row.device_asset_id).or_insert(row.sha256);
        }
        let hashes: Vec<String> =
            items.iter().filter_map(|item| item.sha256.clone()).filter(|hash| is_sha256(hash)).collect();
        let present = hashes_of_user(&mut tx, user, &hashes, false).await?;
        let mut done = Vec::new();
        for item in items {
            let Some(sha256) = item.sha256.as_deref() else { continue };
            let backed_up = item.device_asset_id.as_ref().and_then(|id| known.get(id)).is_some_and(|k| k == sha256);
            if backed_up {
                done.push(item.device_asset_id.clone());
            } else if present.contains(sha256) {
                remember_device_asset(&mut tx, user, Some(device_id), item.device_asset_id.as_deref(), sha256).await?;
                done.push(item.device_asset_id.clone());
            }
        }
        tx.commit().await?;
        Ok(done)
    }

    /// Which of a device's items may be deleted from the device: the content this device backed
    /// up under that id is on the server right now, hash-verified and not in the trash.
    pub async fn verify(&self, user: &User, device_id: &str, device_asset_ids: &[String]) -> UploadResult<Vec<String>> {
        if device_asset_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.deps.pool().acquire().await?;
        let rows = device_assets(&mut conn, user, device_id, device_asset_ids).await?;
        let hashes: Vec<String> = rows.iter().map(|row| row.sha256.clone()).collect();
        let safe = hashes_of_user(&mut conn, user, &hashes, true).await?;
        Ok(rows.into_iter().filter(|row| safe.contains(&row.sha256)).map(|row| row.device_asset_id).collect())
    }

    // ---- helpers ---------------------------------------------------------------------------

    /// `folder/name`, or `folder/name (2).ext` when that is taken on disk, in the library or by
    /// a running upload.
    async fn free_target(
        &self,
        directory: &Directory,
        store: &dyn LibraryWriteStore,
        folder: &str,
        file_name: &str,
    ) -> UploadResult<String> {
        let (stem, extension) = match file_name.rfind('.') {
            Some(dot) if dot > 0 => file_name.split_at(dot),
            _ => (file_name, ""),
        };
        for n in 1..MAX_FILE_NAMES {
            let name = if n == 1 { file_name.to_string() } else { format!("{stem} ({n}){extension}") };
            let candidate = path_strings::join(folder, &name);
            if store.exists(&candidate).await? {
                continue;
            }
            let taken: bool = sqlx::query_scalar(
                "select exists (select 1 from photo_asset_entity where directory_entity_id = $1 and path = $2)
                     or exists (select 1 from photo_upload_entity
                                where directory_entity_id = $1 and target_path = $2 and status = $3)",
            )
            .bind(directory.id)
            .bind(&candidate)
            .bind(ACTIVE)
            .fetch_one(self.deps.pool())
            .await?;
            if !taken {
                return Ok(candidate);
            }
        }
        Err(UploadError::refused(StatusCode::CONFLICT, format!("No free file name for {file_name}")))
    }

    /// The write store of the directory, or why this node cannot write there.
    async fn store_for(&self, directory: &Directory) -> UploadResult<Box<dyn LibraryWriteStore>> {
        let stores = &self.deps.disk.write_stores;
        if !stores.can_write(directory).await? {
            // The request reached a node that does not hold the library; the client has the
            // right node's URL in the photo configuration.
            return Err(UploadError::refused(
                StatusCode::MISDIRECTED_REQUEST,
                format!("Photo uploads go to the node that serves {}", directory.name),
            ));
        }
        let store = stores.store_for(directory).await?;
        if !store.writable().await {
            return Err(UploadError::refused(
                StatusCode::CONFLICT,
                format!("The server cannot write to {}", directory.name),
            ));
        }
        Ok(store)
    }

    async fn require_space(&self, store: &dyn LibraryWriteStore, size: i64) -> UploadResult<()> {
        let Some(usable) = store.usable_space().await else { return Ok(()) };
        if i128::from(usable) - i128::from(size) < i128::from(self.settings.min_free_space) {
            return Err(UploadError::refused(
                StatusCode::INSUFFICIENT_STORAGE,
                "Not enough free space on the photo library",
            ));
        }
        Ok(())
    }

    /// The upload with this id when it is this user's; for anybody else it does not exist.
    async fn owned(&self, user: &User, upload_id: Uuid) -> UploadResult<PhotoUpload> {
        let upload: Option<PhotoUpload> = sqlx::query_as(ister_db::sql(format!(
            "select {} from photo_upload_entity where id = $1",
            PhotoUpload::COLUMNS
        )))
        .bind(upload_id)
        .fetch_optional(self.deps.pool())
        .await?;
        upload
            .filter(|upload| upload.user_entity_id == user.id)
            .ok_or_else(|| UploadError::refused(StatusCode::NOT_FOUND, "No such upload"))
    }

    async fn directory_of(&self, upload: &PhotoUpload) -> UploadResult<Directory> {
        store::find_directory(self.deps.pool(), upload.directory_entity_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("The directory of photo upload {} is gone", upload.id).into())
    }

    fn state(&self, upload: &PhotoUpload) -> UploadState {
        UploadState {
            id: Some(upload.id),
            status: upload.status.clone(),
            received_bytes: upload.received_bytes,
            size: upload.size,
            chunk_size: self.chunk_size(),
            asset_id: upload.photo_asset_entity_id,
            duplicate: false,
        }
    }

    /// The SHA-256 of a stored file, read through: local or S3.
    async fn sha256_of(&self, directory: &Directory, path: &str) -> ister_storage::Result<String> {
        let mut body = self.deps.disk.files.open(directory, path).await?;
        let mut digest = Sha256::new();
        let mut buffer = vec![0u8; 1 << 16];
        loop {
            let read = body.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            digest.update(&buffer[..read]);
        }
        Ok(digest.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
    }
}

async fn set_status(pool: &sqlx::PgPool, upload_id: Uuid, status: &str) -> sqlx::Result<()> {
    sqlx::query("update photo_upload_entity set status = $2, date_updated = now() where id = $1")
        .bind(upload_id)
        .bind(status)
        .execute(pool)
        .await?;
    Ok(())
}

fn require_active(upload: &PhotoUpload) -> UploadResult<()> {
    if upload.status != ACTIVE {
        return Err(UploadError::refused(StatusCode::CONFLICT, format!("This upload is {}", upload.status)));
    }
    Ok(())
}

/// An upload is a session of one file, both named by the upload's id.
fn staged(upload: &PhotoUpload) -> Staged {
    Staged {
        session_id: upload.id,
        file_id: upload.id,
        target_path: upload.target_path.clone(),
        upload_id: upload.s3_upload_id.clone(),
    }
}

/// The parts of a multipart upload as they were remembered, `number:etag` separated by commas.
fn parts(upload: &PhotoUpload) -> Vec<UploadedPart> {
    let Some(remembered) = upload.s3_parts.as_deref().filter(|parts| !parts.trim().is_empty()) else {
        return Vec::new();
    };
    remembered
        .split(',')
        .filter_map(|part| {
            let (number, etag) = part.split_once(':')?;
            Some(UploadedPart::new(number.parse().ok()?, etag))
        })
        .collect()
}

async fn device_assets(
    conn: &mut PgConnection,
    user: &User,
    device_id: &str,
    device_asset_ids: &[String],
) -> sqlx::Result<Vec<PhotoDeviceAsset>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from photo_device_asset_entity
         where user_entity_id = $1 and device_id = $2 and device_asset_id = any($3)",
        PhotoDeviceAsset::COLUMNS
    )))
    .bind(user.id)
    .bind(device_id)
    .bind(device_asset_ids)
    .fetch_all(conn)
    .await
}

/// Of these hashes, the content a user already has: in a root of theirs or uploaded by them
/// (into an album). `safe`: only what is not in the trash.
async fn hashes_of_user(
    conn: &mut PgConnection,
    user: &User,
    hashes: &[String],
    safe: bool,
) -> sqlx::Result<HashSet<String>> {
    if hashes.is_empty() {
        return Ok(HashSet::new());
    }
    let found: Vec<String> = sqlx::query_scalar(
        "select a.sha256 from photo_asset_entity a
         where a.sha256 = any($1) and (not $3 or a.trashed_at is null)
           and (a.uploaded_by_user_entity_id = $2
                or a.photo_root_entity_id in (select id from photo_root_entity where owner_user_entity_id = $2))",
    )
    .bind(hashes)
    .bind(user.id)
    .bind(safe)
    .fetch_all(conn)
    .await?;
    Ok(found.into_iter().collect())
}

/// The same content already where this upload would put it: in the user's roots, or in the album's.
async fn present_content(
    conn: &mut PgConnection,
    user: &User,
    album: Option<&PhotoAlbum>,
    sha256: &str,
) -> sqlx::Result<Option<Uuid>> {
    let roots = match album {
        Some(_) => "select id from photo_root_entity where photo_album_entity_id = $2",
        None => "select id from photo_root_entity where owner_user_entity_id = $2",
    };
    sqlx::query_scalar(ister_db::sql(format!(
        "select id from photo_asset_entity where sha256 = $1 and photo_root_entity_id in ({roots}) limit 1"
    )))
    .bind(sha256)
    .bind(album.map_or(user.id, |album| album.id))
    .fetch_optional(conn)
    .await
}

/// Remembers that this item of this device is this content; nothing without both names.
async fn remember_device_asset(
    conn: &mut PgConnection,
    user: &User,
    device_id: Option<&str>,
    device_asset_id: Option<&str>,
    sha256: &str,
) -> sqlx::Result<()> {
    let (Some(device_id), Some(device_asset_id)) = (device_id, device_asset_id) else { return Ok(()) };
    if device_id.trim().is_empty() || device_asset_id.trim().is_empty() {
        return Ok(());
    }
    sqlx::query(
        "insert into photo_device_asset_entity
           (id, date_created, date_updated, user_entity_id, device_id, device_asset_id, sha256)
         values (gen_random_uuid(), now(), now(), $1, $2, $3, $4)
         on conflict (user_entity_id, device_id, device_asset_id)
         do update set sha256 = excluded.sha256, date_updated = now()",
    )
    .bind(user.id)
    .bind(device_id)
    .bind(device_asset_id)
    .bind(sha256)
    .execute(conn)
    .await?;
    Ok(())
}

/// The album, when the user may add to it; for anybody else it does not exist.
async fn contributable_album(conn: &mut PgConnection, user: &User, album_id: Uuid) -> UploadResult<PhotoAlbum> {
    let no_such = || UploadError::refused(StatusCode::NOT_FOUND, "No such album");
    let album = photo_store::album(&mut *conn, album_id).await?.ok_or_else(no_such)?;
    let access = access::album_access_in(conn, &album, user.id).await.map_err(|error| anyhow::anyhow!("{error}"))?;
    if access.is_some_and(|access| access.can_contribute()) { Ok(album) } else { Err(no_such()) }
}

/// The user's folder in the upload directory: the first root they own there (so a folder an
/// admin assigned to them is where their uploads go too), else a new one named after them.
async fn root_of_user(conn: &mut PgConnection, directory: &Directory, user: &User) -> UploadResult<PhotoRoot> {
    let owned: Option<PhotoRoot> = sqlx::query_as(ister_db::sql(format!(
        "select {} from photo_root_entity where directory_entity_id = $1 and owner_user_entity_id = $2
         order by date_created limit 1",
        PhotoRoot::COLUMNS
    )))
    .bind(directory.id)
    .bind(user.id)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(owned) = owned {
        return Ok(owned);
    }
    let id = user.id.to_string();
    let mut base = paths::safe_name(user.name.as_deref(), &format!("user-{}", &id[..8]));
    if base.eq_ignore_ascii_case(paths::ALBUMS_FOLDER) {
        base.push_str(" (user)");
    }
    let root = claim_free_root(conn, directory, &base).await?;
    Ok(sqlx::query_as(ister_db::sql(format!(
        "update photo_root_entity set owner_user_entity_id = $2, date_updated = now() where id = $1 returning {}",
        PhotoRoot::COLUMNS
    )))
    .bind(root.id)
    .bind(user.id)
    .fetch_one(conn)
    .await?)
}

async fn root_of_album(conn: &mut PgConnection, directory: &Directory, album: &PhotoAlbum) -> UploadResult<PhotoRoot> {
    let existing: Option<PhotoRoot> = sqlx::query_as(ister_db::sql(format!(
        "select {} from photo_root_entity where directory_entity_id = $1 and photo_album_entity_id = $2 limit 1",
        PhotoRoot::COLUMNS
    )))
    .bind(directory.id)
    .bind(album.id)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(existing) = existing {
        return Ok(existing);
    }
    let base = format!("{}/{}", paths::ALBUMS_FOLDER, paths::safe_name(Some(&album.name), "album"));
    let root = claim_free_root(conn, directory, &base).await?;
    Ok(sqlx::query_as(ister_db::sql(format!(
        "update photo_root_entity set photo_album_entity_id = $2, date_updated = now() where id = $1 returning {}",
        PhotoRoot::COLUMNS
    )))
    .bind(root.id)
    .bind(album.id)
    .fetch_one(conn)
    .await?)
}

/// A root row nobody has yet: `base`, else "base 2", "base 3", ...
async fn claim_free_root(conn: &mut PgConnection, directory: &Directory, base: &str) -> UploadResult<PhotoRoot> {
    for n in 1..MAX_ROOT_NAMES {
        let name = if n == 1 { base.to_string() } else { format!("{base} {n}") };
        let taken: bool = sqlx::query_scalar(
            "select exists (select 1 from photo_root_entity where directory_entity_id = $1 and name = $2)",
        )
        .bind(directory.id)
        .bind(&name)
        .fetch_one(&mut *conn)
        .await?;
        if !taken {
            return Ok(photo_root(conn, directory.id, &name).await?);
        }
    }
    Err(UploadError::refused(StatusCode::CONFLICT, format!("No free folder name for {base}")))
}

/// `yyyy/mm` of when the photo was taken, in the server's time zone; of now when that is not told.
fn year_month(taken_at_epoch_ms: Option<i64>) -> String {
    let taken: DateTime<Utc> = taken_at_epoch_ms
        .filter(|millis| *millis > 0)
        .and_then(DateTime::from_timestamp_millis)
        .unwrap_or_else(Utc::now);
    let local = taken.with_timezone(&Local);
    format!("{:04}/{:02}", local.year(), local.month())
}

/// Only the last segment of whatever the client sent, and nothing a filesystem trips over.
fn require_file_name(file_name: Option<&str>) -> UploadResult<String> {
    let Some(file_name) = file_name else {
        return Err(UploadError::refused(StatusCode::BAD_REQUEST, "A file name is required"));
    };
    let slashed = file_name.replace('\\', "/");
    let safe = paths::safe_name(Some(paths::file_name_of(&slashed)), "");
    if safe.is_empty() || paths::kind_of(&safe).is_none() {
        return Err(UploadError::refused(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            format!("Not a photo or video file: {file_name}"),
        ));
    }
    Ok(safe)
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn require_sha256(sha256: Option<&str>) -> UploadResult<String> {
    let normalized = sha256.unwrap_or("").trim().to_lowercase();
    if !is_sha256(&normalized) {
        return Err(UploadError::refused(StatusCode::BAD_REQUEST, "sha256 must be 64 hex characters"));
    }
    Ok(normalized)
}

fn blank_to_none(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status_of<T: std::fmt::Debug>(result: UploadResult<T>) -> StatusCode {
        result.expect_err("refused").status()
    }

    #[test]
    fn a_file_name_is_the_last_segment_and_must_be_a_photo_or_video() {
        assert_eq!(status_of(require_file_name(None)), StatusCode::BAD_REQUEST);
        assert_eq!(status_of(require_file_name(Some("notes.txt"))), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(status_of(require_file_name(Some("..."))), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(require_file_name(Some("C:\\Users\\anna\\Pictures/../IMG 1.JPG")).unwrap(), "IMG 1.JPG");
    }

    #[test]
    fn a_hash_is_sha256_in_hex_and_is_normalised() {
        assert_eq!(status_of(require_sha256(None)), StatusCode::BAD_REQUEST);
        assert_eq!(status_of(require_sha256(Some("abc123"))), StatusCode::BAD_REQUEST);
        assert_eq!(status_of(require_sha256(Some(&"g".repeat(64)))), StatusCode::BAD_REQUEST);
        assert_eq!(require_sha256(Some(&format!("  {}  ", "AB".repeat(32)))).unwrap(), "ab".repeat(32));
    }

    #[test]
    fn the_folder_of_an_upload_is_the_year_and_month_the_photo_was_taken() {
        // 2024-05-15 12:00 UTC is in May in every time zone.
        assert_eq!(year_month(Some(1_715_774_400_000)), "2024/05");
        let now = Local::now();
        assert_eq!(year_month(None), format!("{:04}/{:02}", now.year(), now.month()));
        assert_eq!(year_month(Some(0)), year_month(None));
    }

    #[test]
    fn remembered_parts_are_read_back_in_order() {
        let upload = |parts: Option<&str>| PhotoUpload {
            id: Uuid::nil(),
            date_created: Default::default(),
            date_updated: Default::default(),
            user_entity_id: Uuid::nil(),
            directory_entity_id: Uuid::nil(),
            photo_album_entity_id: None,
            file_name: String::new(),
            target_path: String::new(),
            size: 0,
            sha256: String::new(),
            received_bytes: 0,
            status: ACTIVE.to_string(),
            s3_upload_id: None,
            s3_parts: parts.map(str::to_string),
            device_id: None,
            device_asset_id: None,
            photo_asset_entity_id: None,
        };
        assert!(parts(&upload(None)).is_empty());
        assert!(parts(&upload(Some(" "))).is_empty());
        let read = parts(&upload(Some("1:etag-1,2:etag-2")));
        assert_eq!(read, [UploadedPart::new(1, "etag-1"), UploadedPart::new(2, "etag-2")]);
    }

    #[test]
    fn the_settings_are_read_from_their_keys() {
        let mut config = Config::with_defaults([]).unwrap();
        assert_eq!(UploadSettings::from_config(&config).unwrap(), UploadSettings::default());
        config.set("app.ister.photos.upload-chunk-size", "2MB");
        config.set("app.ister.photos.upload-max-bytes", "100");
        config.set("app.ister.upload.min-free-space", "0");
        config.set("app.ister.photos.backup-token-ttl", "2d");
        let settings = UploadSettings::from_config(&config).unwrap();
        assert_eq!((settings.chunk_size, settings.max_bytes, settings.min_free_space), (2 << 20, 100, 0));
        assert_eq!(settings.backup_token_ttl, chrono::Duration::days(2));
    }
}
