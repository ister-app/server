//! The walk over a LOCAL library directory: every file below the root that the pruning lets
//! through, as [`ScanEntry`]s. The S3 counterpart lists prefixes with the same
//! [`should_descend`] and produces the same entries.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

use super::pruner::should_descend;
use crate::types::ScanDirectory;

/// One file met during a scan, storage-agnostic: `path` is an absolute local path or an
/// `s3://bucket/key` uri.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanEntry {
    pub path: String,
    pub regular_file: bool,
    pub size: i64,
    pub last_modified: Option<DateTime<Utc>>,
}

/// Visits every file of the directory the scan would look at. Symbolic links are followed; a
/// file or folder that cannot be read is skipped, like a folder the layout does not know.
///
/// Fails only when the root itself cannot be listed.
pub fn walk_local(directory: &ScanDirectory, mut visit: impl FnMut(ScanEntry)) -> io::Result<()> {
    let root = PathBuf::from(&directory.path);
    let mut ancestors = Vec::new();
    if let Ok(canonical) = fs::canonicalize(&root) {
        ancestors.push(canonical);
    }
    walk(directory, &root, &mut ancestors, &mut visit)
}

fn walk(
    directory: &ScanDirectory,
    dir: &Path,
    ancestors: &mut Vec<PathBuf>,
    visit: &mut dyn FnMut(ScanEntry),
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        // A path that is not UTF-8 cannot be stored in the `path` column either.
        let Some(path_text) = path.to_str().map(ister_storage::path_strings::portable) else {
            tracing::warn!("Skipping {}: its name is not valid UTF-8", path.display());
            continue;
        };
        let path_text: &str = &path_text;
        // Through the link; a dangling link is reported as what it is, not a regular file.
        let metadata = match fs::metadata(&path).or_else(|_| fs::symlink_metadata(&path)) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        if metadata.is_dir() {
            if !should_descend(directory, path_text) {
                tracing::trace!("Skipping {path_text}");
                continue;
            }
            // A link back to a folder above would be walked forever.
            let canonical = fs::canonicalize(&path).ok();
            if canonical.as_ref().is_some_and(|c| ancestors.contains(c)) {
                continue;
            }
            ancestors.extend(canonical.clone());
            // An unreadable folder is skipped, the walk goes on.
            let _ = walk(directory, &path, ancestors, visit);
            if canonical.is_some() {
                ancestors.pop();
            }
        } else {
            visit(ScanEntry {
                path: path_text.to_owned(),
                regular_file: metadata.is_file(),
                size: i64::try_from(metadata.len()).unwrap_or(i64::MAX),
                last_modified: metadata.modified().ok().map(DateTime::<Utc>::from),
            });
        }
    }
    Ok(())
}
