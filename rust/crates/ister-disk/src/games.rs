//! Folder-form games (PS3, Steam): the files of a game folder, and what a Steam manifest says.
//!
//! Folder games have no per-file rows: the listing here is what the scanner sizes the game with
//! and what the game manifest endpoint hands to clients. Dot-files are skipped (the upload
//! staging dir, OS junk); symlinks to folders are not followed.

use std::fs;
use std::io;
use std::path::Path;

use chrono::{DateTime, Utc};

use crate::scanner::vdf;
use crate::text;

/// One file of the tree: path relative to the game folder ('/'-separated), its size and mtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeFile {
    pub relative_path: String,
    pub size: i64,
    pub last_modified: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeStats {
    pub total_bytes: i64,
    pub file_count: i32,
}

/// Every regular file under a local `root_path`, sorted by relative path; empty when the folder
/// is not there.
pub fn list_local(root_path: &str) -> io::Result<Vec<TreeFile>> {
    let root = Path::new(root_path);
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    collect(root, "", &mut files)?;
    files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(files)
}

fn collect(dir: &Path, relative_dir: &str, files: &mut Vec<TreeFile>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let relative = if relative_dir.is_empty() { name.to_owned() } else { format!("{relative_dir}/{name}") };
        if entry.file_type()?.is_dir() {
            collect(&entry.path(), &relative, files)?;
            continue;
        }
        // through a link: a link to a file is a file of the game, a dangling one is nothing
        let Ok(metadata) = fs::metadata(entry.path()) else {
            continue;
        };
        if metadata.is_file() && !has_dot_segment(&relative) {
            files.push(TreeFile {
                relative_path: relative,
                size: i64::try_from(metadata.len()).unwrap_or(i64::MAX),
                last_modified: DateTime::<Utc>::from(metadata.modified()?),
            });
        }
    }
    Ok(())
}

/// The tree of a game on S3, from a recursive listing of `prefix` (the game folder's key with a
/// trailing slash): `(key, size, last_modified)` per object. The prefix itself (a folder marker
/// object) and everything below a dot-folder is left out.
pub fn tree_from_objects(
    prefix: &str,
    objects: impl IntoIterator<Item = (String, i64, DateTime<Utc>)>,
) -> Vec<TreeFile> {
    let mut files: Vec<TreeFile> = objects
        .into_iter()
        .filter(|(key, _, _)| key.len() > prefix.len())
        .filter_map(|(key, size, last_modified)| {
            let relative_path = key.get(prefix.len()..)?.to_owned();
            Some(TreeFile { relative_path, size, last_modified })
        })
        .filter(|file| !has_dot_segment(&file.relative_path))
        .collect();
    files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    files
}

pub fn stats(files: &[TreeFile]) -> TreeStats {
    TreeStats {
        total_bytes: files.iter().map(|file| file.size).sum(),
        file_count: i32::try_from(files.len()).unwrap_or(i32::MAX),
    }
}

/// Whether `root_path/relative` is a local directory.
pub fn is_local_directory(root_path: &str, relative: &str) -> bool {
    Path::new(root_path).join(relative).is_dir()
}

fn has_dot_segment(relative: &str) -> bool {
    relative.split('/').any(|segment| segment.starts_with('.'))
}

/// What a Steam `appmanifest_<appid>.acf` says about the game next to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamManifest {
    pub app_id: i64,
    pub name: Option<String>,
    /// The folder next to the manifest that holds the installed tree. It must exist (and on S3
    /// hold something) for the game to count; that check needs the storage.
    pub install_dir: String,
    pub build_id: Option<i64>,
}

/// Reads a manifest. `app_id_of_file_name` is the id in the manifest's own file name, used when
/// the document names none. `None` when it is no VDF document or has no usable appid/installdir.
pub fn steam_manifest(document: &str, app_id_of_file_name: Option<i64>) -> Option<SteamManifest> {
    let parsed = match vdf::parse(document) {
        Ok(parsed) => parsed,
        Err(e) => {
            tracing::warn!("Unreadable Steam manifest: {e}");
            return None;
        }
    };
    let state = parsed.body();
    let app_id = state.number("appid").or(app_id_of_file_name).unwrap_or(-1);
    let install_dir = state.string("installdir").map(text::strip).filter(|dir| !text::is_blank(dir))?;
    if app_id <= 0 || install_dir.contains('/') || install_dir.contains('\\') {
        return None;
    }
    Some(SteamManifest {
        app_id,
        name: state.string("name").map(str::to_owned),
        install_dir: install_dir.to_owned(),
        build_id: state.number("buildid"),
    })
}
