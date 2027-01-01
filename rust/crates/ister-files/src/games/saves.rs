//! The per-user save cloud. A client uploads one zip per play session; the snapshot becomes the
//! next version for (user, game), and versions beyond the retention are removed. An upload is
//! "look → stream to a temporary file → write": no database connection is held while a client
//! is still sending.
//!
//! Conflicts are found by the client's base version: when the head on the server moved past
//! what the client started from, another device played in between and the client must choose;
//! `force` overrides, and the superseded head stays in the history.

use std::path::{Path, PathBuf};

use axum::body::Body;
use chrono::Utc;
use futures_util::StreamExt;
use ister_db::rows::{Directory, GameSave};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use super::{GameSettings, hex, storage_error};
use crate::{FilesDeps, FilesError, FilesResult};

const ZIP: &str = "application/zip";

/// What the client tells about an uploaded snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Upload {
    /// The head version the client synced from (0 = none); `None` skips the check.
    pub base_version: Option<i32>,
    /// Accept even when the head moved past `base_version`.
    pub force: bool,
    pub device_name: Option<String>,
    pub note: Option<String>,
    /// The client's sha-256 of the body (hex).
    pub expected_sha: Option<String>,
}

/// How an upload ended.
#[derive(Debug)]
pub enum Stored {
    Saved(GameSave),
    /// Another device wrote this newer snapshot since the client's base version.
    Conflict(GameSave),
}

/// The words of a conflict, as the client reads them.
pub fn conflict_message(head: &GameSave) -> String {
    format!("A newer save (version {}) exists on the server", head.version)
}

/// The snapshots of one user of one game, the newest first.
pub async fn list(pool: &PgPool, user: Uuid, game: Uuid) -> sqlx::Result<Vec<GameSave>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from game_save_entity where user_entity_id = $1 and game_entity_id = $2 order by version desc",
        GameSave::COLUMNS
    )))
    .bind(user)
    .bind(game)
    .fetch_all(pool)
    .await
}

/// The newest snapshot.
pub async fn head(pool: &PgPool, user: Uuid, game: Uuid) -> sqlx::Result<Option<GameSave>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from game_save_entity where user_entity_id = $1 and game_entity_id = $2
         order by version desc limit 1",
        GameSave::COLUMNS
    )))
    .bind(user)
    .bind(game)
    .fetch_optional(pool)
    .await
}

pub async fn version(pool: &PgPool, user: Uuid, game: Uuid, version: i32) -> sqlx::Result<Option<GameSave>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from game_save_entity where user_entity_id = $1 and game_entity_id = $2 and version = $3",
        GameSave::COLUMNS
    )))
    .bind(user)
    .bind(game)
    .bind(version)
    .fetch_optional(pool)
    .await
}

/// Stores a snapshot streamed from the client as the next version, and lets go of the versions
/// beyond the retention. `content_length` is what the client announced; the body is measured
/// again while it comes in.
pub async fn store(
    deps: &FilesDeps,
    settings: &GameSettings,
    user: Uuid,
    game: Uuid,
    upload: &Upload,
    body: Body,
    content_length: u64,
) -> FilesResult<Stored> {
    if content_length > settings.save_max_bytes {
        return Err(FilesError::bad_request(format!("Save snapshot larger than {}B", settings.save_max_bytes)));
    }
    if let Some(newer) = conflict(deps.pool(), user, game, upload).await? {
        return Ok(Stored::Conflict(newer));
    }
    tokio::fs::create_dir_all(&settings.tmp_dir).await?;
    let staged = Staged(Path::new(&settings.tmp_dir).join(format!("gamesave-{}.zip", Uuid::new_v4().simple())));
    let (sha, size) = copy_and_hash(body, &staged.0, settings.save_max_bytes).await?;
    if upload.expected_sha.as_deref().is_some_and(|expected| !expected.eq_ignore_ascii_case(&sha)) {
        return Err(FilesError::bad_request("Save snapshot checksum mismatch"));
    }
    // The head may have moved while the body streamed in: look again before claiming a version.
    if let Some(newer) = conflict(deps.pool(), user, game, upload).await? {
        return Ok(Stored::Conflict(newer));
    }
    let next = next_version(deps.pool(), user, game).await?;
    let cache = deps.disk.cache.store().await.map_err(storage_error)?;
    let stored_path = cache.write_file(&key(user, game, next), &staged.0, Some(ZIP)).await.map_err(storage_error)?;
    let new = NewSave {
        user,
        game,
        version: next,
        cache_directory: cache.directory().id,
        stored_path: &stored_path,
        size_bytes: size,
        sha256: &sha,
        device_name: clean(upload.device_name.as_deref()),
        note: clean(upload.note.as_deref()),
    };
    let saved = insert(deps.pool(), &new).await?;
    trim(deps, settings.save_retention, user, game).await?;
    Ok(Stored::Saved(saved))
}

/// Copies an existing version to a new head version, so that the history stays linear.
/// `NotFound` when the caller has no such version. Nothing is trimmed: see [`trim`].
pub async fn restore(
    deps: &FilesDeps,
    user: Uuid,
    game: Uuid,
    of_version: i32,
    device_name: Option<&str>,
) -> FilesResult<GameSave> {
    let source = version(deps.pool(), user, game, of_version).await?.ok_or(FilesError::NotFound)?;
    let next = next_version(deps.pool(), user, game).await?;
    let cache = deps.disk.cache.store().await.map_err(storage_error)?;
    let from = directory_of(deps, &source).await?;
    let body = deps.disk.files.open(&from, &source.stored_path).await.map_err(storage_error)?;
    let length = u64::try_from(source.size_bytes).unwrap_or(0);
    let stored_path = cache.write(&key(user, game, next), body, length, Some(ZIP)).await.map_err(storage_error)?;
    let new = NewSave {
        user,
        game,
        version: next,
        cache_directory: cache.directory().id,
        stored_path: &stored_path,
        size_bytes: source.size_bytes,
        sha256: &source.sha256,
        device_name: clean(device_name),
        note: Some(format!("restored from v{of_version}")),
    };
    Ok(insert(deps.pool(), &new).await?)
}

/// Removes the oldest versions beyond `retention`.
pub async fn trim(deps: &FilesDeps, retention: usize, user: Uuid, game: Uuid) -> FilesResult<()> {
    for save in list(deps.pool(), user, game).await?.iter().skip(retention) {
        delete(deps, save).await?;
    }
    Ok(())
}

/// Removes a snapshot: the object first, so that a failed delete of the row never leaves an
/// object nothing points at. An object that cannot be deleted is logged and left to the
/// cache sweep.
pub async fn delete(deps: &FilesDeps, save: &GameSave) -> FilesResult<()> {
    match directory_of(deps, save).await {
        Ok(directory) => {
            if let Err(error) = deps.disk.files.delete(&directory, &save.stored_path).await {
                tracing::warn!("Could not delete save object {}: {error}", save.stored_path);
            }
        }
        Err(error) => tracing::warn!("Could not delete save object {}: {error}", save.stored_path),
    }
    sqlx::query("delete from game_save_entity where id = $1").bind(save.id).execute(deps.pool()).await?;
    Ok(())
}

/// Every snapshot of a game, of all users: for when the game itself goes away.
pub async fn delete_all_for_game(deps: &FilesDeps, game: Uuid) -> FilesResult<()> {
    let saves: Vec<GameSave> = sqlx::query_as(ister_db::sql(format!(
        "select {} from game_save_entity where game_entity_id = $1",
        GameSave::COLUMNS
    )))
    .bind(game)
    .fetch_all(deps.pool())
    .await?;
    for save in &saves {
        delete(deps, save).await?;
    }
    Ok(())
}

/// The cache directory a snapshot was written to, which need not be this node's.
pub async fn directory_of(deps: &FilesDeps, save: &GameSave) -> FilesResult<Directory> {
    ister_storage::directories::find_by_id(deps.pool(), save.cache_directory_entity_id)
        .await
        .map_err(storage_error)?
        .ok_or_else(|| FilesError::internal(anyhow::anyhow!("save {} has no cache directory", save.id)))
}

/// Whether the snapshot's object can be read from this node: not when it sits in the local
/// cache of another node.
pub async fn readable_here(deps: &FilesDeps, directory: &Directory, save: &GameSave) -> bool {
    match deps.disk.files.exists(directory, &save.stored_path).await {
        Ok(exists) => exists,
        Err(error) => {
            tracing::warn!("Cannot open save {}: {error}", save.stored_path);
            false
        }
    }
}

/// The head, when it is newer than what the client started from and the client did not force.
async fn conflict(pool: &PgPool, user: Uuid, game: Uuid, upload: &Upload) -> sqlx::Result<Option<GameSave>> {
    let Some(base) = upload.base_version.filter(|_| !upload.force) else { return Ok(None) };
    Ok(head(pool, user, game).await?.filter(|head| head.version > base))
}

async fn next_version(pool: &PgPool, user: Uuid, game: Uuid) -> sqlx::Result<i32> {
    Ok(head(pool, user, game).await?.map_or(0, |head| head.version) + 1)
}

struct NewSave<'a> {
    user: Uuid,
    game: Uuid,
    version: i32,
    cache_directory: Uuid,
    stored_path: &'a str,
    size_bytes: i64,
    sha256: &'a str,
    device_name: Option<String>,
    note: Option<String>,
}

async fn insert(pool: &PgPool, save: &NewSave<'_>) -> sqlx::Result<GameSave> {
    sqlx::query_as(ister_db::sql(format!(
        "insert into game_save_entity
           (id, date_created, date_updated, user_entity_id, game_entity_id, version, cache_directory_entity_id,
            stored_path, size_bytes, sha256, device_name, note)
         values ($1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) returning {}",
        GameSave::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(save.user)
    .bind(save.game)
    .bind(save.version)
    .bind(save.cache_directory)
    .bind(save.stored_path)
    .bind(save.size_bytes)
    .bind(save.sha256)
    .bind(&save.device_name)
    .bind(&save.note)
    .fetch_one(pool)
    .await
}

/// Where a version lives in the cache store.
fn key(user: Uuid, game: Uuid, version: i32) -> String {
    format!("saves/{user}/{game}/{version}.zip")
}

/// The temporary file of an upload, gone when the upload is done, however it ended.
struct Staged(PathBuf);

impl Drop for Staged {
    fn drop(&mut self) {
        // Moved into the cache when all went well: then there is nothing left to remove.
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Writes the body to `target`; its sha-256 and its size. Stops at the first byte past the limit.
async fn copy_and_hash(body: Body, target: &Path, max_bytes: u64) -> FilesResult<(String, i64)> {
    let mut digest = Sha256::new();
    let mut copied: u64 = 0;
    let mut out = tokio::fs::File::create(target).await?;
    let mut chunks = body.into_data_stream();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|error| {
            tracing::warn!("Save upload broke off: {error}");
            FilesError::Unavailable
        })?;
        copied += chunk.len() as u64;
        if copied > max_bytes {
            return Err(FilesError::bad_request(format!("Save snapshot larger than {max_bytes} bytes")));
        }
        digest.update(&chunk);
        out.write_all(&chunk).await?;
    }
    out.flush().await?;
    Ok((hex(&digest.finalize()), i64::try_from(copied).unwrap_or(i64::MAX)))
}

/// A name or note as it is kept: without the blanks around it, nothing when it is empty, and
/// no longer than its column.
fn clean(value: Option<&str>) -> Option<String> {
    let stripped = value?.trim();
    if stripped.is_empty() {
        return None;
    }
    Some(stripped.chars().take(255).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_stripped_cut_and_nothing_when_blank() {
        assert_eq!(clean(None), None);
        assert_eq!(clean(Some("   ")), None);
        assert_eq!(clean(Some("  desk ")), Some("desk".to_string()));
        assert_eq!(clean(Some(&"x".repeat(300))).map(|name| name.len()), Some(255));
    }

    #[test]
    fn a_version_has_its_own_key() {
        let (user, game) = (Uuid::nil(), Uuid::max());
        assert_eq!(key(user, game, 7), format!("saves/{user}/{game}/7.zip"));
    }
}
