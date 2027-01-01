//! What a game consists of and where its bytes are. A single-file game lists the media files
//! attached to it; a folder game (PS3, Steam) has no rows per file and is listed live from its
//! folder, for local and S3 directories alike.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use ister_db::rows::{Directory, Game, MediaFile};
use ister_disk::games::{self as tree, TreeFile};
use ister_storage::directories::is_s3;
use ister_storage::{ObjectRef, path_strings};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{hex, storage_error};
use crate::{FilesDeps, FilesError, FilesResult};

const FORM_PS3_FOLDER: &str = "PS3_FOLDER";
const FORM_STEAM: &str = "STEAM";

/// One file of a game as its manifest lists it: the path a client asks the file by, and
/// whether it is the one to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameFile {
    pub path: String,
    pub size: i64,
    pub last_modified: Option<DateTime<Utc>>,
    pub entry: bool,
}

/// Listings of folder games: one is tens of thousands of stats, so it is kept per
/// (game, size, file count), which the scanner rewrites whenever the tree changed.
#[derive(Default)]
pub struct ManifestCache(Mutex<HashMap<String, Arc<Vec<GameFile>>>>);

impl ManifestCache {
    fn get(&self, key: &str) -> Option<Arc<Vec<GameFile>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).get(key).cloned()
    }

    /// Keeps the listing, and forgets those of the same game as it was before.
    fn put(&self, game: &Game, key: String, files: Arc<Vec<GameFile>>) {
        let of_game = format!("{}:", game.id);
        let mut cache = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        cache.retain(|known, _| !known.starts_with(&of_game));
        cache.insert(key, files);
    }
}

/// Folder forms have no rows per file.
pub fn is_folder(form: &str) -> bool {
    form == FORM_PS3_FOLDER || form == FORM_STEAM
}

/// What changes when the files of a game changed on the server: Steam's build number when
/// there is one, otherwise a digest of size, file count and the moment the row last changed.
/// The same value is `Game.version` of the API, so a client can compare the two.
pub fn version(game: &Game) -> String {
    if let Some(build) = game.steam_build_id {
        return build.to_string();
    }
    let material = format!("{}|{}|{}", game.size_bytes, game.file_count, game.date_updated.timestamp_millis());
    hex(&Sha256::digest(material.as_bytes())[..8])
}

/// The files of a game, sorted by path (a Steam game's own manifest file comes last).
pub async fn files_of(deps: &FilesDeps, cache: &ManifestCache, game: &Game) -> FilesResult<Arc<Vec<GameFile>>> {
    if !is_folder(&game.form) {
        let mut files: Vec<GameFile> = media_files(deps, game)
            .await?
            .into_iter()
            .map(|file| GameFile {
                path: path_strings::file_name(&file.path).to_string(),
                size: file.size,
                last_modified: file.file_last_modified_time,
                entry: file.game_entry_file,
            })
            .collect();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        return Ok(Arc::new(files));
    }
    let key = format!("{}:{}:{}", game.id, game.size_bytes, game.file_count);
    if let Some(cached) = cache.get(&key) {
        return Ok(cached);
    }
    let directory = directory_of(deps, game).await?;
    let root = root_of(game)?;
    let mut files: Vec<GameFile> = list_tree(deps, &directory, &listed_root(game, root))
        .await?
        .into_iter()
        .map(|file| {
            let path = prefixed(game, &file.relative_path);
            let entry = game.entry_path.as_deref() == Some(path.as_str());
            GameFile { path, size: file.size, last_modified: Some(file.last_modified), entry }
        })
        .collect();
    if let Some(acf) = steam_manifest_name(game) {
        // The manifest file itself travels along, so that the client can write it back into a
        // Steam library.
        let stat = deps.disk.files.stat(&directory, &format!("{root}/{acf}")).await.map_err(storage_error)?;
        files.push(GameFile {
            path: acf,
            size: stat.as_ref().map_or(0, |stat| i64::try_from(stat.size).unwrap_or(i64::MAX)),
            last_modified: stat.and_then(|stat| stat.last_modified),
            entry: false,
        });
    }
    let files = Arc::new(files);
    cache.put(game, key, files.clone());
    Ok(files)
}

async fn media_files(deps: &FilesDeps, game: &Game) -> sqlx::Result<Vec<MediaFile>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from media_file_entity where game_entity_id = $1",
        MediaFile::COLUMNS
    )))
    .bind(game.id)
    .fetch_all(deps.pool())
    .await
}

async fn find_directory(deps: &FilesDeps, id: Uuid) -> FilesResult<Option<Directory>> {
    ister_storage::directories::find_by_id(deps.pool(), id).await.map_err(storage_error)
}

async fn directory_of(deps: &FilesDeps, game: &Game) -> FilesResult<Directory> {
    let id = game.directory_entity_id.ok_or_else(|| no_folder(game))?;
    find_directory(deps, id).await?.ok_or_else(|| no_folder(game))
}

fn root_of(game: &Game) -> FilesResult<&str> {
    game.root_path.as_deref().ok_or_else(|| no_folder(game))
}

fn no_folder(game: &Game) -> FilesError {
    FilesError::internal(anyhow::anyhow!("folder game {} has no folder", game.id))
}

/// Every file below a folder, local or in a bucket.
async fn list_tree(deps: &FilesDeps, directory: &Directory, root: &str) -> FilesResult<Vec<TreeFile>> {
    if !is_s3(directory) {
        let root = root.to_string();
        return Ok(tokio::task::spawn_blocking(move || tree::list_local(&root)).await.map_err(FilesError::internal)??);
    }
    let store = deps.disk.registry.for_directory(directory).map_err(storage_error)?;
    let prefix = format!("{}/", ObjectRef::parse(root).map_err(storage_error)?.key);
    let objects: Vec<_> = store.list(&prefix).try_collect().await.map_err(storage_error)?;
    Ok(tree::tree_from_objects(
        &prefix,
        objects.into_iter().map(|object| {
            let size = i64::try_from(object.size).unwrap_or(i64::MAX);
            (object.key, size, object.last_modified.unwrap_or_default())
        }),
    ))
}

fn steam_install_dir(game: &Game) -> Option<&str> {
    game.steam_install_dir.as_deref().filter(|_| game.form == FORM_STEAM)
}

/// Steam trees are listed from the install folder; PS3 from the game folder itself.
fn listed_root(game: &Game, root: &str) -> String {
    steam_install_dir(game).map_or_else(|| root.to_string(), |install| format!("{root}/{install}"))
}

fn prefixed(game: &Game, relative_to_listed_root: &str) -> String {
    match steam_install_dir(game) {
        Some(install) => format!("{install}/{relative_to_listed_root}"),
        None => relative_to_listed_root.to_string(),
    }
}

fn steam_manifest_name(game: &Game) -> Option<String> {
    game.steam_app_id.filter(|_| game.form == FORM_STEAM).map(|app| format!("appmanifest_{app}.acf"))
}

/// Where the bytes of a manifest path are.
#[derive(Debug)]
pub enum Source {
    /// A file of this machine.
    Local { path: PathBuf, size: u64, last_modified: Option<DateTime<Utc>> },
    /// A file of a directory, by its stored path.
    Stored { directory: Directory, path: String, size: u64, last_modified: Option<DateTime<Utc>> },
}

impl Source {
    pub fn size(&self) -> u64 {
        match self {
            Self::Local { size, .. } | Self::Stored { size, .. } => *size,
        }
    }

    pub fn last_modified(&self) -> Option<DateTime<Utc>> {
        match self {
            Self::Local { last_modified, .. } | Self::Stored { last_modified, .. } => *last_modified,
        }
    }
}

/// The source of a manifest path, or nothing when it is no file of this game.
pub async fn source_of(deps: &FilesDeps, game: &Game, relative: &str) -> FilesResult<Option<Source>> {
    if !is_folder(&game.form) {
        return single_file_source(deps, game, relative).await;
    }
    let directory = directory_of(deps, game).await?;
    let root = root_of(game)?;
    let full = format!("{root}/{relative}");
    if is_s3(&directory) {
        return stored_source(deps, directory, full).await;
    }
    local_tree_source(&tokio::fs::canonicalize(root).await?, Path::new(&full)).await
}

async fn stored_source(deps: &FilesDeps, directory: Directory, path: String) -> FilesResult<Option<Source>> {
    let stat = deps.disk.files.stat(&directory, &path).await.map_err(storage_error)?;
    Ok(stat.map(|stat| Source::Stored { directory, path, size: stat.size, last_modified: stat.last_modified }))
}

/// A single-file game: the manifest path is the file name of one of its rows.
async fn single_file_source(deps: &FilesDeps, game: &Game, relative: &str) -> FilesResult<Option<Source>> {
    for file in media_files(deps, game).await? {
        if relative != path_strings::file_name(&file.path) {
            continue;
        }
        let Some(directory) = find_directory(deps, file.directory_entity_id).await? else { return Ok(None) };
        let local = deps.disk.local_copy.local_path(&directory, &file.path).await.map_err(storage_error)?;
        if let Some(local) = local {
            if let Ok(metadata) = tokio::fs::metadata(&local).await {
                return Ok(Some(local_source(local, &metadata)));
            }
        }
        return stored_source(deps, directory, file.path).await;
    }
    Ok(None)
}

/// A file of a local folder game, followed through links and kept inside the game's folder.
async fn local_tree_source(root: &Path, target: &Path) -> FilesResult<Option<Source>> {
    if !tokio::fs::metadata(target).await.is_ok_and(|metadata| metadata.is_file()) {
        return Ok(None);
    }
    let real = tokio::fs::canonicalize(target).await?;
    if !real.starts_with(root) {
        tracing::warn!("Refusing game file outside its folder: {}", target.display());
        return Ok(None);
    }
    let metadata = tokio::fs::metadata(&real).await?;
    Ok(Some(local_source(real, &metadata)))
}

fn local_source(path: PathBuf, metadata: &std::fs::Metadata) -> Source {
    Source::Local { path, size: metadata.len(), last_modified: metadata.modified().ok().map(DateTime::from) }
}
