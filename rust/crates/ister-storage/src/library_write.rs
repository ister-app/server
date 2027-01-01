//! Writing files INTO a library directory, assembled from chunks that arrive over time: the
//! write counterpart of [`crate::FileAccess`], and what [`crate::CacheStore`] is for derived
//! files. A file only appears at its target path once [`LibraryWriteStore::complete`] ran;
//! until then its bytes are staged where no scanner looks.
//!
//! Implementations keep no state of their own. The caller (the upload session rows) remembers
//! how far a file is and hands that back in through [`Staged`] and the offsets.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use ister_db::PgPool;
use ister_db::rows::{Directory, Node};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use uuid::Uuid;

use crate::directories::{self, TYPE_LIBRARY, is_s3};
use crate::fs_util;
use crate::node::{self, ThisNode};
use crate::object_store::{Body, ObjectRef, ObjectStore, UploadedPart, empty_body};
use crate::path_strings;
use crate::registry::ObjectStoreRegistry;
use crate::{Result, StorageError};

/// Hidden folder under a LOCAL directory's root that holds staged bytes; dot-prefixed, so both
/// scan walkers skip it.
pub const STAGING_DIR: &str = ".ister-upload";

/// The handle of one file in staging. `upload_id` is the S3 multipart upload id; `None` for
/// LOCAL and for empty files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    pub session_id: Uuid,
    pub file_id: Uuid,
    pub target_path: String,
    pub upload_id: Option<String>,
}

#[async_trait]
pub trait LibraryWriteStore: Send + Sync {
    fn directory(&self) -> &Directory;

    async fn exists(&self, target_path: &str) -> Result<bool>;

    /// Prepares staging for one file. Of the handle that comes back, `upload_id` is what has to
    /// be remembered.
    async fn begin(&self, session_id: Uuid, file_id: Uuid, target_path: &str, size: u64) -> Result<Staged>;

    /// Stores `length` bytes of `body` that belong at `offset`. The caller has already
    /// established that `offset` is where this file continues; bytes a previous, broken-off
    /// call left behind beyond it are discarded. `part_number` is the 1-based index of this
    /// chunk (`offset / chunk_size + 1`).
    ///
    /// Returns the part's ETag for S3, `None` for LOCAL. Fails when fewer than `length` bytes
    /// arrived; nothing of the chunk counts then.
    async fn write_chunk(
        &self,
        staged: &Staged,
        offset: u64,
        part_number: i32,
        body: Body,
        length: u64,
    ) -> Result<Option<String>>;

    /// Makes the file appear at its target path. Safe to call again after it succeeded: a
    /// caller whose own commit failed afterwards retries, and finds the work done.
    ///
    /// [`StorageError::AlreadyExists`] when the target exists and `overwrite` is off; an error
    /// when the staged bytes do not add up to `expected_size`.
    async fn complete(&self, staged: &Staged, parts: &[UploadedPart], expected_size: u64, overwrite: bool)
    -> Result<()>;

    /// How many bytes of the file are really in staging: the truth a caller's bookkeeping is
    /// checked against after a crash. `None` when the store cannot say (S3: parts are known by
    /// number).
    async fn staged_bytes(&self, staged: &Staged) -> Result<Option<u64>>;

    /// Discards what was staged for one file; a no-op when nothing was.
    async fn abort(&self, staged: &Staged) -> Result<()>;

    /// Discards whatever a session left in staging that [`LibraryWriteStore::abort`] did not
    /// cover.
    async fn abort_session(&self, session_id: Uuid) -> Result<()>;

    /// Bytes that can still be written; `None` when the storage has no meaningful limit (S3).
    async fn usable_space(&self) -> Option<u64>;

    /// Whether this node can create files here at all (media mounts are often read-only).
    async fn writable(&self) -> bool;

    /// Checks up front that this process may write everything an upload of `target_paths`
    /// touches: the staging folder and each target's folder. [`LibraryWriteStore::writable`]
    /// only looks at the root, and a root the server owns can still hold folders it does not
    /// (written while it ran as another user); without this the first chunk is where that
    /// shows. Fails with [`StorageError::AccessDenied`] naming the first folder that is not
    /// writable.
    async fn require_writable(&self, _target_paths: &[String]) -> Result<()> {
        Ok(())
    }
}

/// [`LibraryWriteStore`] on a LOCAL directory. Chunks are appended to
/// `<root>/.ister-upload/<session>/<file>.part`: on the same filesystem as the target, so
/// completing is an atomic move rather than a second copy of a 40 GB file.
///
/// Chunks are not fsynced one by one: the page cache survives a restart of the server, and a
/// power loss is recovered from by [`LibraryWriteStore::staged_bytes`]: the caller lowers its
/// idea of the file to what is really on disk and the client resends from there.
/// [`LibraryWriteStore::complete`] syncs the part and its target folder once, so a COMPLETED
/// file is on disk when its row commits.
pub struct LocalLibraryWriteStore {
    directory: Directory,
    root: PathBuf,
}

/// Big enough that the copy loop is not the bottleneck at line rate.
const BUFFER_SIZE: usize = 1 << 20;

impl LocalLibraryWriteStore {
    pub fn new(directory: Directory) -> Self {
        let root = PathBuf::from(&directory.path);
        Self { directory, root }
    }

    fn session_dir(&self, session_id: Uuid) -> PathBuf {
        self.root.join(STAGING_DIR).join(session_id.to_string())
    }

    fn part_file(&self, staged: &Staged) -> PathBuf {
        self.session_dir(staged.session_id).join(format!("{}.part", staged.file_id))
    }

    /// The string-level containment check cannot see a symlinked folder inside the library that
    /// points elsewhere; the real path of the nearest folder that already exists can. Checked
    /// before any folder is created, so nothing is ever made on the far side of such a link.
    async fn require_inside_root(&self, parent: &Path) -> Result<()> {
        let mut existing = Some(parent);
        while let Some(folder) = existing {
            if fs_util::exists(folder).await {
                break;
            }
            existing = folder.parent();
        }
        let inside = match existing {
            Some(folder) => {
                tokio::fs::canonicalize(folder).await?.starts_with(tokio::fs::canonicalize(&self.root).await?)
            }
            None => false,
        };
        if !inside {
            return Err(StorageError::Failed(format!(
                "Target folder {} resolves outside {}",
                parent.display(),
                self.root.display()
            )));
        }
        Ok(())
    }
}

/// Copies at most `length` bytes; the number that arrived.
async fn copy(body: &mut Body, out: &mut tokio::fs::File, length: u64) -> std::io::Result<u64> {
    let mut buffer = vec![0u8; BUFFER_SIZE.min(usize::try_from(length).unwrap_or(BUFFER_SIZE))];
    let mut total = 0u64;
    while total < length {
        let want = buffer.len().min(usize::try_from(length - total).unwrap_or(buffer.len()));
        let read = body.read(&mut buffer[..want]).await?;
        if read == 0 {
            break;
        }
        out.write_all(&buffer[..read]).await?;
        total += read as u64;
    }
    Ok(total)
}

/// Makes the rename itself durable; not every filesystem lets a directory be opened for that,
/// then it is skipped.
async fn sync_directory(dir: &Path) {
    if let Ok(folder) = tokio::fs::File::open(dir).await {
        let _ = folder.sync_all().await;
    }
}

fn is_writable(path: &Path) -> bool {
    rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok()
}

/// The folder itself when it exists, else the nearest ancestor it would be created in.
fn require_writable_folder(folder: &Path, checked: &mut HashSet<PathBuf>) -> Result<()> {
    let mut existing = Some(folder);
    while let Some(candidate) = existing {
        if candidate.exists() {
            break;
        }
        existing = candidate.parent();
    }
    let Some(existing) = existing else { return Ok(()) };
    if !checked.insert(existing.to_path_buf()) {
        return Ok(());
    }
    if !is_writable(existing) {
        return Err(StorageError::AccessDenied {
            path: existing.display().to_string(),
            reason: "not writable for the server".to_string(),
        });
    }
    Ok(())
}

#[async_trait]
impl LibraryWriteStore for LocalLibraryWriteStore {
    fn directory(&self) -> &Directory {
        &self.directory
    }

    async fn exists(&self, target_path: &str) -> Result<bool> {
        Ok(fs_util::exists(Path::new(target_path)).await)
    }

    async fn begin(&self, session_id: Uuid, file_id: Uuid, target_path: &str, _size: u64) -> Result<Staged> {
        tokio::fs::create_dir_all(self.session_dir(session_id)).await?;
        Ok(Staged { session_id, file_id, target_path: target_path.to_string(), upload_id: None })
    }

    async fn write_chunk(
        &self,
        staged: &Staged,
        offset: u64,
        _part_number: i32,
        mut body: Body,
        length: u64,
    ) -> Result<Option<String>> {
        let part = self.part_file(staged);
        if let Some(parent) = part.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut file = tokio::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&part).await?;
        let have = file.metadata().await?.len();
        if have < offset {
            return Err(StorageError::Failed(format!(
                "Staged bytes of {} are gone: have {have}, chunk continues at {offset}",
                staged.target_path
            )));
        }
        // Whatever lies beyond the offset is the tail of a chunk that never finished.
        file.set_len(offset).await?;
        file.seek(std::io::SeekFrom::Start(offset)).await?;
        let copied = copy(&mut body, &mut file, length).await;
        // Also when the body failed: a write still on its way must not land after a retry
        // has cut the file back to the offset.
        let flushed = file.flush().await;
        let written = copied?;
        flushed?;
        if written != length {
            file.set_len(offset).await?;
            return Err(StorageError::Failed(format!(
                "Chunk of {} broke off after {written} of {length} bytes",
                staged.target_path
            )));
        }
        Ok(None)
    }

    async fn staged_bytes(&self, staged: &Staged) -> Result<Option<u64>> {
        let part = self.part_file(staged);
        if !fs_util::exists(&part).await {
            return Ok(Some(0));
        }
        Ok(Some(tokio::fs::metadata(&part).await?.len()))
    }

    async fn complete(
        &self,
        staged: &Staged,
        _parts: &[UploadedPart],
        expected_size: u64,
        overwrite: bool,
    ) -> Result<()> {
        let part = self.part_file(staged);
        let stored = path_strings::normalized(&staged.target_path);
        let target = PathBuf::from(&stored);
        let part_exists = fs_util::exists(&part).await;
        if !part_exists
            && expected_size > 0
            && tokio::fs::metadata(&target).await.is_ok_and(|m| m.is_file() && m.len() == expected_size)
        {
            // A retry: the move already happened, only the caller's bookkeeping did not make it.
            return Ok(());
        }
        if expected_size == 0 && !part_exists {
            if let Some(parent) = part.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::OpenOptions::new().write(true).create_new(true).open(&part).await?;
        }
        let staged_bytes = tokio::fs::metadata(&part).await?.len();
        if staged_bytes != expected_size {
            return Err(StorageError::Failed(format!(
                "Staged {staged_bytes} bytes for {stored}, expected {expected_size}"
            )));
        }
        if !overwrite && fs_util::exists(&target).await {
            return Err(StorageError::AlreadyExists(stored));
        }
        let Some(parent) = target.parent() else {
            return Err(StorageError::InvalidArgument(format!("Target {stored} has no folder")));
        };
        self.require_inside_root(parent).await?;
        tokio::fs::create_dir_all(parent).await?;
        // The one fsync of the upload: the chunks only went to the page cache.
        tokio::fs::OpenOptions::new().write(true).open(&part).await?.sync_all().await?;
        // A rename replaces an existing target either way; the exists check above is the guard
        // for a write that may not, this is the move.
        fs_util::move_file(&part, &target, overwrite).await?;
        sync_directory(parent).await;
        Ok(())
    }

    async fn abort(&self, staged: &Staged) -> Result<()> {
        fs_util::delete_if_exists(&self.part_file(staged)).await?;
        Ok(())
    }

    async fn abort_session(&self, session_id: Uuid) -> Result<()> {
        let dir = self.session_dir(session_id);
        if !fs_util::is_directory(&dir).await {
            return Ok(());
        }
        match tokio::fs::remove_dir_all(&dir).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    async fn usable_space(&self) -> Option<u64> {
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || {
            let stat = rustix::fs::statvfs(&root).ok()?;
            Some(stat.f_bavail.saturating_mul(stat.f_frsize))
        })
        .await
        .unwrap_or(None)
    }

    async fn writable(&self) -> bool {
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || root.is_dir() && is_writable(&root)).await.unwrap_or(false)
    }

    async fn require_writable(&self, target_paths: &[String]) -> Result<()> {
        let staging = self.root.join(STAGING_DIR);
        let parents: Vec<PathBuf> =
            target_paths.iter().filter_map(|target| Path::new(target).parent().map(Path::to_path_buf)).collect();
        let checked = tokio::task::spawn_blocking(move || {
            let mut checked = HashSet::new();
            require_writable_folder(&staging, &mut checked)?;
            for parent in &parents {
                require_writable_folder(parent, &mut checked)?;
            }
            Ok(())
        });
        match checked.await {
            Ok(result) => result,
            Err(error) => Err(StorageError::Io(std::io::Error::other(error))),
        }
    }
}

/// [`LibraryWriteStore`] on an S3 directory: a file is one multipart upload, a chunk is one
/// part. Nothing is visible under the target key until the upload completes, so there is no
/// staging folder; what an abandoned session leaves behind are unfinished multipart uploads,
/// which [`LibraryWriteStore::abort`] discards. The caller keeps the upload id for exactly
/// that.
pub struct S3LibraryWriteStore {
    directory: Directory,
    store: Arc<dyn ObjectStore>,
}

impl S3LibraryWriteStore {
    pub fn new(directory: Directory, store: Arc<dyn ObjectStore>) -> Self {
        Self { directory, store }
    }
}

fn key_of(target_path: &str) -> Result<String> {
    Ok(ObjectRef::parse(target_path)?.key)
}

#[async_trait]
impl LibraryWriteStore for S3LibraryWriteStore {
    fn directory(&self) -> &Directory {
        &self.directory
    }

    async fn exists(&self, target_path: &str) -> Result<bool> {
        Ok(self.store.stat(&key_of(target_path)?).await?.is_some())
    }

    async fn begin(&self, session_id: Uuid, file_id: Uuid, target_path: &str, size: u64) -> Result<Staged> {
        // An empty file has no part to upload, and S3 refuses to complete an upload without parts.
        let upload_id = if size == 0 {
            None
        } else {
            Some(self.store.create_multipart_upload(&key_of(target_path)?, None).await?)
        };
        Ok(Staged { session_id, file_id, target_path: target_path.to_string(), upload_id })
    }

    async fn write_chunk(
        &self,
        staged: &Staged,
        _offset: u64,
        part_number: i32,
        body: Body,
        length: u64,
    ) -> Result<Option<String>> {
        let Some(upload_id) = staged.upload_id.as_deref() else {
            return Err(StorageError::Failed(format!("No multipart upload for {}", staged.target_path)));
        };
        let etag = self.store.upload_part(&key_of(&staged.target_path)?, upload_id, part_number, body, length).await?;
        Ok(Some(etag))
    }

    async fn complete(
        &self,
        staged: &Staged,
        parts: &[UploadedPart],
        expected_size: u64,
        overwrite: bool,
    ) -> Result<()> {
        let key = key_of(&staged.target_path)?;
        if !overwrite && self.store.stat(&key).await?.is_some() {
            return Err(StorageError::AlreadyExists(staged.target_path.clone()));
        }
        let Some(upload_id) = staged.upload_id.as_deref() else {
            return self.store.put(&key, empty_body(), 0, None).await;
        };
        if let Err(error) = self.store.complete_multipart_upload(&key, upload_id, parts).await {
            // A retry: the upload was already completed, only the caller's bookkeeping did not make it.
            if self.store.stat(&key).await?.map(|stat| stat.size) != Some(expected_size) {
                return Err(error);
            }
        }
        let stored = self.store.stat(&key).await?.map(|stat| stat.size);
        if stored != Some(expected_size) {
            self.store.delete(&key).await?;
            return Err(StorageError::Failed(format!(
                "Assembled {} bytes for {}, expected {expected_size}",
                stored.map_or(-1, |size| size as i64),
                staged.target_path
            )));
        }
        Ok(())
    }

    async fn staged_bytes(&self, _staged: &Staged) -> Result<Option<u64>> {
        Ok(None)
    }

    async fn abort(&self, staged: &Staged) -> Result<()> {
        if let Some(upload_id) = staged.upload_id.as_deref() {
            self.store.abort_multipart_upload(&key_of(&staged.target_path)?, upload_id).await?;
        }
        Ok(())
    }

    async fn abort_session(&self, _session_id: Uuid) -> Result<()> {
        // nothing session-scoped to remove: every file's multipart upload is aborted on its own
        Ok(())
    }

    async fn usable_space(&self) -> Option<u64> {
        None
    }

    async fn writable(&self) -> bool {
        // Bucket permissions only show on the first write; a probe object would cost a request
        // per directory listing.
        true
    }
}

/// The [`LibraryWriteStore`] for a library directory, and the check that THIS node is the one
/// to write it: a LOCAL directory is a path on exactly one node, so a write that arrives
/// anywhere else would land on a disk that does not hold the library. Uploads are therefore
/// sent to the directory's serving node; this is where a request that went to the wrong one is
/// turned away.
pub struct LibraryWriteStoreResolver {
    pool: PgPool,
    node: ThisNode,
    registry: Arc<ObjectStoreRegistry>,
}

impl LibraryWriteStoreResolver {
    pub fn new(pool: PgPool, node: ThisNode, registry: Arc<ObjectStoreRegistry>) -> Self {
        Self { pool, node, registry }
    }

    /// The node a client talks to for this directory's files: the owner for LOCAL; for S3
    /// every attached node can, and the node the client is already talking to is the natural
    /// choice when it is one of them.
    pub async fn serving_node(&self, directory: &Directory) -> Result<Node> {
        if let Some(owner) = directory.node_entity_id {
            return node::find_by_id(&self.pool, owner).await?.ok_or_else(|| sqlx::Error::RowNotFound.into());
        }
        let this = self.node.get_or_create(&self.pool).await?;
        let mut attached = directories::find_attached_nodes(&self.pool, directory.id).await?;
        Ok(match attached.iter().position(|node| node.id == this.id) {
            Some(index) => attached.swap_remove(index),
            None if attached.is_empty() => this,
            None => attached.swap_remove(0),
        })
    }

    /// Whether this node can write the directory: it owns it (LOCAL) or has its S3 connection.
    pub async fn can_write(&self, directory: &Directory) -> Result<bool> {
        if is_s3(directory) {
            return Ok(directory.s3_connection.as_deref().is_some_and(|name| self.registry.by_connection(name).is_some()));
        }
        let Some(owner) = directory.node_entity_id else { return Ok(false) };
        Ok(owner == self.node.get_or_create(&self.pool).await?.id)
    }

    /// [`StorageError::InvalidArgument`] for a cache directory: only libraries take uploads.
    /// [`StorageError::State`] when another node has to take this write.
    pub async fn store_for(&self, directory: &Directory) -> Result<Box<dyn LibraryWriteStore>> {
        if directory.directory_type != TYPE_LIBRARY {
            return Err(StorageError::InvalidArgument(format!("Directory {} is not a library directory", directory.name)));
        }
        if !self.can_write(directory).await? {
            return Err(StorageError::State(format!(
                "Directory {} is not writable from this node; send the upload to its serving node",
                directory.name
            )));
        }
        if is_s3(directory) {
            let store = self.registry.for_directory(directory)?;
            return Ok(Box::new(S3LibraryWriteStore::new(directory.clone(), store)));
        }
        Ok(Box::new(LocalLibraryWriteStore::new(directory.clone())))
    }
}

#[cfg(test)]
mod tests;
