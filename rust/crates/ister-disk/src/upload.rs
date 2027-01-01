//! The preview of an admin upload: where each file of a picked folder would land in a library
//! directory, and what the scan would make of it there.
//!
//! It asks the real scanners ([`scanners::analyzable_by`]) and applies the real pruning
//! ([`should_descend`]), so a file reported as recognised is a file the library picks up: the
//! preview cannot drift from the scanner, because it is the scanner.
//!
//! The preview is made in two steps. [`plan`] works on paths only. What is already there or on
//! its way is the database's and the storage's to tell: the caller looks up
//! [`PreviewPlan::wanted`] and [`PreviewPlan::root_folders`] and hands the answers to
//! [`PreviewPlan::finish`].

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::library_path::{self, InvalidPath};
use crate::path_strings;
use crate::scanner::scanners;
use crate::scanner::{BookPathObject, ComicPathObject, GamePathObject, MusicPathObject, PathObject, should_descend};
use crate::text;
use crate::types::{DirType, FileType, GamePlatform, LibraryType, ScanDirectory};

/// How many paths go into one "is it already there" lookup.
pub const IN_CLAUSE_BATCH: usize = 1000;

/// One file of the picked folder: its path relative to that folder, and its size.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    #[serde(default)]
    pub relative_path: Option<String>,
    #[serde(default)]
    pub size: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRequest {
    #[serde(default)]
    pub directory_id: Option<Uuid>,
    /// Relative path inside the directory to upload under; `None`/empty = its root (an album
    /// goes under its artist folder, a show under the root).
    #[serde(default)]
    pub target_parent: Option<String>,
    /// Name the picked folder gets on the server; `None` = the folder itself is dropped and its
    /// children land directly under `target_parent` (a folder full of artists).
    #[serde(default)]
    pub root_name: Option<String>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub entries: Option<Vec<Entry>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PreviewStatus {
    /// A scanner picks the file up; [`PreviewEntry::recognition`] tells as what.
    Recognised,
    /// Nothing would scan it at this place; it is not uploaded.
    Ignored,
    /// The target is already there; skipped unless the session overwrites.
    Exists,
    /// Another active upload is writing the same target.
    Busy,
    /// The path cannot be stored (traversal, dot-prefixed or reserved name, …).
    Invalid,
    /// Two entries of this request map to the same target.
    Duplicate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IgnoreReason {
    /// No scanner of this library type takes this kind of file here.
    UnsupportedFile,
    /// A parent folder is at a level the scan does not descend into; detail = that folder.
    FolderNotScanned,
    /// A file inside a game folder whose marker (PS3_GAME/PARAM.SFO, appmanifest_<appid>.acf)
    /// is not part of the upload.
    GameIncomplete,
}

/// What the path parsers made of a file. Only the fields of its library type are set.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recognition {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episodes: Option<Vec<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disc: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub book: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chapter: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub form: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_path: Option<String>,
    pub size: i64,
    pub status: PreviewStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignore_reason: Option<IgnoreReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recognition: Option<Recognition>,
}

/// A top-level folder the upload creates or extends, and the level the scanner sees it at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewRoot {
    pub name: String,
    pub level: String,
    pub existing: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewResponse {
    pub directory_id: Uuid,
    pub library_type: LibraryType,
    pub roots: Vec<PreviewRoot>,
    pub entries: Vec<PreviewEntry>,
    pub upload_bytes: i64,
    pub upload_files: i32,
}

/// The directory an upload goes into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadDirectory {
    pub id: Uuid,
    pub name: String,
    /// Whether the row's directory type is LIBRARY (not a cache directory).
    pub library_directory: bool,
    pub scan: ScanDirectory,
}

/// Why a request is refused as a whole.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PreviewError {
    #[error("Directory {0} is not a library directory")]
    NotALibraryDirectory(String),
    #[error("Podcast libraries are fed by their feeds, not by uploads")]
    PodcastLibrary,
    /// `target_parent` or `root_name` cannot be stored.
    #[error(transparent)]
    InvalidPath(#[from] InvalidPath),
}

pub fn require_uploadable(directory: &UploadDirectory) -> Result<LibraryType, PreviewError> {
    match directory.scan.library_type {
        Some(_) if !directory.library_directory => Err(PreviewError::NotALibraryDirectory(directory.name.clone())),
        None => Err(PreviewError::NotALibraryDirectory(directory.name.clone())),
        Some(LibraryType::Podcast) => Err(PreviewError::PodcastLibrary),
        Some(library_type) => Ok(library_type),
    }
}

/// `target_parent/root_name`, either part optional; relative to the directory.
pub fn base_path(request: &PlanRequest) -> Result<String, InvalidPath> {
    let parent = library_path::optional_relative(request.target_parent.as_deref())?;
    match request.root_name.as_deref().filter(|name| !text::is_blank(name)) {
        Some(root_name) => Ok(path_strings::join(&parent, &library_path::require_segment(text::strip(root_name))?)),
        None => Ok(parent),
    }
}

/// Whether a session uploads a file with this verdict: the single rule preview totals and
/// session creation share.
pub fn will_upload(status: PreviewStatus, overwrite: bool) -> bool {
    status == PreviewStatus::Recognised || (status == PreviewStatus::Exists && overwrite)
}

pub fn relative_to<'a>(directory: &ScanDirectory, path: &'a str) -> &'a str {
    let rest = path.strip_prefix(directory.path.as_str());
    let rest = if directory.path.ends_with('/') { rest } else { rest.and_then(|r| r.strip_prefix('/')) };
    rest.unwrap_or(path)
}

/// The scan walks top-down and skips a whole subtree at the first folder it does not descend into.
pub fn first_pruned_ancestor(directory: &ScanDirectory, target: &str) -> Option<String> {
    let root = directory.path.as_str();
    let mut ancestors = Vec::new();
    let mut dir = path_strings::parent(target);
    while let Some(current) = dir.filter(|d| path_strings::is_under(root, d) && *d != root) {
        ancestors.push(current);
        dir = path_strings::parent(current);
    }
    ancestors.into_iter().rev().find(|dir| !should_descend(directory, dir)).map(str::to_owned)
}

pub fn is_game_tree_file(directory: &ScanDirectory, target: &str) -> bool {
    directory.library_type == Some(LibraryType::Game)
        && GamePathObject::parse(&directory.path, target, false).file_type == FileType::GameTreeFile
}

fn positive(value: i32) -> Option<i32> {
    (value > 0).then_some(value)
}

/// What the path grammar of the library type reads from a target path.
pub fn recognise(directory: &ScanDirectory, library_type: LibraryType, target: &str) -> Recognition {
    let root = directory.path.as_str();
    match library_type {
        LibraryType::Music => {
            let p = MusicPathObject::parse(root, target, false);
            Recognition {
                kind: Some(p.file_type.as_str().to_owned()),
                artist: p.artist_name,
                album: p.album_name,
                disc: Some(p.disc_number),
                track: positive(p.track_number),
                ..Recognition::default()
            }
        }
        LibraryType::Book => {
            let p = BookPathObject::parse(root, target, false);
            Recognition {
                kind: Some(p.file_type.as_str().to_owned()),
                year: positive(p.book_year),
                author: p.author_name,
                book: p.book_name,
                chapter: positive(p.chapter_number),
                ..Recognition::default()
            }
        }
        LibraryType::Game => {
            let p = GamePathObject::parse(root, target, false);
            Recognition {
                kind: Some(p.file_type.as_str().to_owned()),
                title: p.game_name,
                year: positive(p.path_year),
                platform: p.platform.map(|platform| platform.as_str().to_owned()),
                form: p.form.map(|form| form.as_str().to_owned()),
                ..Recognition::default()
            }
        }
        LibraryType::Comic => {
            let p = ComicPathObject::parse(root, target, false);
            Recognition {
                kind: Some(p.file_type.as_str().to_owned()),
                title: p.volume_title,
                year: positive(p.start_year),
                series: p.series_name,
                volume: p.volume_number,
                ..Recognition::default()
            }
        }
        _ => {
            let p = PathObject::parse(target);
            let episode = p.dir_type == DirType::Episode;
            Recognition {
                kind: Some(p.file_type.as_str().to_owned()),
                title: p.name.as_deref().map(|name| text::strip(name).to_owned()),
                year: positive(p.year),
                season: episode.then_some(p.season),
                episodes: episode.then(|| p.episodes()),
                ..Recognition::default()
            }
        }
    }
}

/// The level the scan sees a folder at.
fn level_of(directory: &ScanDirectory, library_type: LibraryType, folder: &str) -> &'static str {
    let root = directory.path.as_str();
    let dir_type = match library_type {
        LibraryType::Music => MusicPathObject::parse(root, folder, true).dir_type,
        LibraryType::Book => BookPathObject::parse(root, folder, true).dir_type,
        LibraryType::Comic => ComicPathObject::parse(root, folder, true).dir_type,
        LibraryType::Game => GamePathObject::parse(root, folder, true).dir_type,
        _ => PathObject::parse(folder).dir_type,
    };
    // The movie and show layouts share one parser, which calls every "Name (Year)" folder a show.
    if library_type == LibraryType::Movie && dir_type == DirType::Show {
        return DirType::Movie.as_str();
    }
    dir_type.as_str()
}

/// The first folder below the directory root on the way to `target`; `None` for a file in the
/// root itself.
fn root_folder_of(directory: &ScanDirectory, base: &str, target: &str) -> Option<String> {
    let relative = relative_to(directory, target);
    let slash = relative.find('/')?;
    // Below targetParent/rootName the interesting folder is the deepest one the admin named.
    if !base.is_empty() {
        let named = path_strings::join(&directory.path, base);
        if path_strings::is_under(&named, target) {
            return Some(named);
        }
    }
    Some(path_strings::join(&directory.path, &relative[..slash]))
}

/// A top-level folder of the upload, before anybody looked whether it is already there.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PlannedRoot {
    path: String,
    name: String,
    level: &'static str,
}

/// The preview as far as paths alone decide it.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewPlan {
    directory_id: Uuid,
    scan: ScanDirectory,
    library_type: LibraryType,
    overwrite: bool,
    entries: Vec<Entry>,
    /// Per entry: where it goes; `None` for an invalid or duplicate one.
    targets: Vec<Option<String>>,
    /// Per entry: the verdict the paths alone gave it.
    verdicts: Vec<Option<PreviewEntry>>,
    wanted: Vec<String>,
    roots: Vec<PlannedRoot>,
}

/// Places every entry and asks the scanners about it.
///
/// Fails when the directory takes no uploads at all, or `target_parent`/`root_name` are not
/// storable.
pub fn plan(directory: &UploadDirectory, request: &PlanRequest) -> Result<PreviewPlan, PreviewError> {
    let library_type = require_uploadable(directory)?;
    let base = base_path(request)?;
    let scan = &directory.scan;
    let entries = request.entries.clone().unwrap_or_default();

    // Indexed, not keyed by the entry: two identical entries are equal.
    let mut targets: Vec<Option<String>> = vec![None; entries.len()];
    let mut verdicts: Vec<Option<PreviewEntry>> = vec![None; entries.len()];

    place_entries(scan, &base, &entries, &mut targets, &mut verdicts);
    let wanted = scannable_targets(scan, &entries, &targets, &mut verdicts);

    // The folders this upload creates or extends (the named root, or without one every first
    // folder on the way down), with the level the scan sees them at. This is what exposes a
    // misplaced upload: an album dropped in the root of a music directory shows up as ARTIST, a
    // show folder without a year as NONE.
    let mut roots: Vec<PlannedRoot> = Vec::new();
    for target in targets.iter().flatten() {
        let Some(root_path) = root_folder_of(scan, &base, target) else {
            continue;
        };
        if roots.iter().any(|root| root.path == root_path) {
            continue;
        }
        roots.push(PlannedRoot {
            name: relative_to(scan, &root_path).to_owned(),
            level: level_of(scan, library_type, &root_path),
            path: root_path,
        });
    }

    Ok(PreviewPlan {
        directory_id: directory.id,
        scan: scan.clone(),
        library_type,
        overwrite: request.overwrite,
        entries,
        targets,
        verdicts,
        wanted,
        roots,
    })
}

fn verdict(
    entry: &Entry,
    target: Option<&str>,
    status: PreviewStatus,
    ignore_reason: Option<IgnoreReason>,
    detail: Option<String>,
    recognition: Option<Recognition>,
) -> PreviewEntry {
    PreviewEntry {
        relative_path: entry.relative_path.clone(),
        target_path: target.map(str::to_owned),
        size: entry.size,
        status,
        ignore_reason,
        detail,
        recognition,
    }
}

/// Pass 1: where does everything go, and is that a storable, unique place.
fn place_entries(
    directory: &ScanDirectory,
    base: &str,
    entries: &[Entry],
    targets: &mut [Option<String>],
    verdicts: &mut [Option<PreviewEntry>],
) {
    let mut seen = HashSet::new();
    for (i, entry) in entries.iter().enumerate() {
        let placed = library_path::require_relative(entry.relative_path.as_deref())
            .and_then(|relative| library_path::resolve(&directory.path, &path_strings::join(base, &relative)));
        match placed {
            Ok(target) => {
                if seen.insert(target.clone()) {
                    targets[i] = Some(target);
                } else {
                    verdicts[i] = Some(verdict(entry, Some(&target), PreviewStatus::Duplicate, None, None, None));
                }
            }
            Err(e) => verdicts[i] = Some(verdict(entry, None, PreviewStatus::Invalid, None, Some(e.0), None)),
        }
    }
}

/// Pass 2: would the scan pick it up. Returns the targets it would; the others get their
/// verdict here.
fn scannable_targets(
    directory: &ScanDirectory,
    entries: &[Entry],
    targets: &[Option<String>],
    verdicts: &mut [Option<PreviewEntry>],
) -> Vec<String> {
    let marked_game_roots = marked_game_roots(directory, targets);
    let mut wanted = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        let Some(target) = targets[i].as_deref() else {
            continue;
        };
        if let Some(pruned_at) = first_pruned_ancestor(directory, target) {
            verdicts[i] = Some(verdict(
                entry,
                Some(target),
                PreviewStatus::Ignored,
                Some(IgnoreReason::FolderNotScanned),
                Some(relative_to(directory, &pruned_at).to_owned()),
                None,
            ));
        } else if !scanners::analyzable_by(directory, target, true, entry.size).is_empty() {
            wanted.push(target.to_owned());
        } else if is_game_tree_file(directory, target) {
            // Folder-form games (PS3, Steam) are thousands of files of which only the marker is
            // scannable; the scan accepts the whole tree through that marker. The preview does
            // the same: every file under a game folder whose marker is part of the upload is
            // uploaded, a tree without its marker is reported incomplete rather than silently
            // dropped as "unsupported".
            let path = GamePathObject::parse(&directory.path, target, false);
            let game_root = path.game_root_path.as_deref().unwrap_or_default();
            if marked_game_roots.contains(game_root) {
                wanted.push(target.to_owned());
                continue;
            }
            let marker = if path.platform == Some(GamePlatform::Steam) {
                "appmanifest_<appid>.acf"
            } else {
                "PS3_GAME/PARAM.SFO"
            };
            verdicts[i] = Some(verdict(
                entry,
                Some(target),
                PreviewStatus::Ignored,
                Some(IgnoreReason::GameIncomplete),
                Some(format!("missing {marker} in {}", relative_to(directory, game_root))),
                None,
            ));
        } else {
            verdicts[i] = Some(verdict(
                entry,
                Some(target),
                PreviewStatus::Ignored,
                Some(IgnoreReason::UnsupportedFile),
                None,
                None,
            ));
        }
    }
    wanted
}

/// The game folders whose marker is part of the upload.
fn marked_game_roots(directory: &ScanDirectory, targets: &[Option<String>]) -> HashSet<String> {
    if directory.library_type != Some(LibraryType::Game) {
        return HashSet::new();
    }
    targets
        .iter()
        .flatten()
        .map(|target| GamePathObject::parse(&directory.path, target, false))
        .filter(|path| path.file_type == FileType::GameMarker)
        .filter_map(|path| path.game_root_path)
        .collect()
}

impl PreviewPlan {
    /// The targets a scanner would pick up: the ones to ask the database (media files, images,
    /// NFO and subtitle rows, active uploads) and the storage about, [`IN_CLAUSE_BATCH`] at a time.
    pub fn wanted(&self) -> &[String] {
        &self.wanted
    }

    /// The top-level folders of the upload, as full paths: the ones to look for on the storage.
    pub fn root_folders(&self) -> impl Iterator<Item = &str> {
        self.roots.iter().map(|root| root.path.as_str())
    }

    pub fn library_type(&self) -> LibraryType {
        self.library_type
    }

    /// Pass 3: is it already there, or on its way.
    ///
    /// `existing`: the wanted targets that have a row or are in the storage. `busy`: the ones an
    /// active upload is writing. `existing_folders`: the root folders that are there.
    pub fn finish(
        self,
        existing: &HashSet<String>,
        busy: &HashSet<String>,
        existing_folders: &HashSet<String>,
    ) -> PreviewResponse {
        let mut upload_bytes = 0;
        let mut upload_files = 0;
        let mut entries = Vec::with_capacity(self.entries.len());
        for ((entry, target), planned) in self.entries.iter().zip(&self.targets).zip(self.verdicts) {
            let verdict = match (planned, target) {
                (Some(verdict), _) => verdict,
                (None, Some(target)) => {
                    let status = if busy.contains(target) {
                        PreviewStatus::Busy
                    } else if existing.contains(target) {
                        PreviewStatus::Exists
                    } else {
                        PreviewStatus::Recognised
                    };
                    if will_upload(status, self.overwrite) {
                        upload_bytes += entry.size;
                        upload_files += 1;
                    }
                    let recognition = recognise(&self.scan, self.library_type, target);
                    verdict(entry, Some(target), status, None, None, Some(recognition))
                }
                // Every entry without a target got its verdict when it was placed.
                (None, None) => verdict(entry, None, PreviewStatus::Invalid, None, None, None),
            };
            entries.push(verdict);
        }
        let roots = self
            .roots
            .into_iter()
            .map(|root| PreviewRoot { existing: existing_folders.contains(&root.path), name: root.name, level: root.level.to_owned() })
            .collect();
        PreviewResponse {
            directory_id: self.directory_id,
            library_type: self.library_type,
            roots,
            entries,
            upload_bytes,
            upload_files,
        }
    }
}
