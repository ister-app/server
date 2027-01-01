//! Small filesystem helpers shared by the local stores.

use std::io;
use std::path::{Path, PathBuf};

/// Whether something is there; an entry that cannot be looked at counts as absent.
pub(crate) async fn exists(path: &Path) -> bool {
    tokio::fs::try_exists(path).await.unwrap_or(false)
}

pub(crate) async fn is_regular_file(path: &Path) -> bool {
    tokio::fs::metadata(path).await.is_ok_and(|m| m.is_file())
}

pub(crate) async fn is_directory(path: &Path) -> bool {
    tokio::fs::metadata(path).await.is_ok_and(|m| m.is_dir())
}

/// Whether a file was removed.
pub(crate) async fn delete_if_exists(path: &Path) -> io::Result<bool> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        // An empty folder goes the same way a file does.
        Err(_) if is_directory(path).await => tokio::fs::remove_dir(path).await.map(|()| true),
        Err(error) => Err(error),
    }
}

/// A rename where the filesystem allows it, which replaces the target in one step; a copy
/// followed by removing the source where the two are on different filesystems.
pub(crate) async fn move_file(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
    match tokio::fs::rename(from, to).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
            if !replace && exists(to).await {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, to.display().to_string()));
            }
            tokio::fs::copy(from, to).await?;
            tokio::fs::remove_file(from).await
        }
        Err(error) => Err(error),
    }
}

/// Every regular file under `root`, handed to `visit` as it is found; `visit` answers whether
/// to go on. A link to a file counts as that file, a link to a folder is not followed.
pub(crate) fn walk_files(root: &Path, visit: &mut dyn FnMut(PathBuf) -> bool) -> io::Result<bool> {
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            if !walk_files(&path, visit)? {
                return Ok(false);
            }
        } else if std::fs::metadata(&path).is_ok_and(|m| m.is_file()) && !visit(path) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) fn modified(metadata: &std::fs::Metadata) -> Option<chrono::DateTime<chrono::Utc>> {
    metadata.modified().ok().map(chrono::DateTime::from)
}
