//! The daily sweep of the downscaled artwork under the tmp dir.
//!
//! The tree is `<tmp-dir>/image-thumbs/<first two of the image id>/<image id>-<mtime>-<size>-w<width>.<ext>`,
//! with `.part` behind the name of one that is being made. A thumbnail goes when nobody asked
//! for it in `max-idle` (every hit touches the file, so idle means cold) or when its image is
//! gone from the database. Either way the next request makes it again for one decode.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ister_config::{Config, ConfigError};
use sqlx::PgPool;
use uuid::Uuid;

use crate::deps::DiskDeps;

/// The folder of the thumbnails inside the tmp dir. Not a UUID, so the sweep of the transcode
/// tmp dirs leaves it alone; this sweep is the only one that comes here.
pub const THUMBNAIL_DIR: &str = "image-thumbs";

/// The switches are those of the cache cleanup; the idle window is its own
/// (`app.ister.server.image-thumbnail.max-idle`).
#[derive(Debug, Clone, PartialEq)]
pub struct ThumbnailCleanupSettings {
    pub tmp_dir: PathBuf,
    pub enabled: bool,
    pub dry_run: bool,
    pub max_idle: Duration,
}

impl ThumbnailCleanupSettings {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        Ok(Self {
            tmp_dir: PathBuf::from(config.string("app.ister.server.tmp-dir")?),
            enabled: config.bool_or("app.ister.server.cache-cleanup.enabled", true)?,
            dry_run: config.bool_or("app.ister.server.cache-cleanup.dry-run", true)?,
            max_idle: config.duration_or(
                "app.ister.server.image-thumbnail.max-idle",
                Duration::from_millis(1),
                Duration::from_secs(30 * 24 * 60 * 60),
            )?,
        })
    }

    pub fn root(&self) -> PathBuf {
        self.tmp_dir.join(THUMBNAIL_DIR)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CleanupResult {
    /// Thumbnails removed, or in a dry run the ones that would be.
    pub files_deleted: u64,
    pub bytes_freed: u64,
    pub files_kept: u64,
}

/// A file of the tree, as the walk found it.
#[derive(Debug)]
pub struct Candidate {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
}

/// Every regular file below `root`, or `None` when there is no such folder. Blocking.
pub fn candidates(root: &Path) -> std::io::Result<Option<Vec<Candidate>>> {
    if !root.is_dir() {
        return Ok(None);
    }
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            // Through a link, as a file's attributes are read.
            let metadata = match std::fs::metadata(entry.path()) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if entry.file_type()?.is_dir() {
                folders.push(entry.path());
            } else if metadata.is_file() {
                found.push(Candidate { path: entry.path(), size: metadata.len(), modified: metadata.modified().ok() });
            }
        }
    }
    Ok(Some(found))
}

/// The image ids the names of these files start with.
pub fn image_ids(candidates: &[Candidate]) -> HashSet<Uuid> {
    candidates.iter().filter_map(|candidate| image_id_of(&candidate.path)).collect()
}

/// Removes what has a reason to go, and afterwards the folders that emptied. `live` holds the
/// image ids of [`image_ids`] that still have a row. Blocking.
pub fn prune(
    root: &Path,
    candidates: &[Candidate],
    live: &HashSet<Uuid>,
    cutoff: SystemTime,
    dry_run: bool,
) -> std::io::Result<CleanupResult> {
    let mut result = CleanupResult::default();
    for candidate in candidates {
        let Some(reason) = deletion_reason(candidate, cutoff, live) else {
            result.files_kept += 1;
            continue;
        };
        let (path, size) = (candidate.path.display(), candidate.size);
        if dry_run {
            tracing::info!("Thumbnail cleanup [dry-run] would delete {path} ({reason}, {size} bytes)");
        } else {
            std::fs::remove_file(&candidate.path)?;
            tracing::debug!("Thumbnail cleanup deleted {path} ({reason}, {size} bytes)");
        }
        result.files_deleted += 1;
        result.bytes_freed += size;
    }
    if !dry_run {
        remove_empty_folders(root, root)?;
    }
    Ok(result)
}

fn deletion_reason(candidate: &Candidate, cutoff: SystemTime, live: &HashSet<Uuid>) -> Option<&'static str> {
    let name = candidate.path.file_name().map(|name| name.to_string_lossy()).unwrap_or_default();
    // A thumbnail that was never finished; only a crash leaves one.
    if name.ends_with(".part") {
        return Some("incomplete");
    }
    let Some(image_id) = image_id_of(&candidate.path) else { return Some("unrecognized") };
    if !live.contains(&image_id) {
        return Some("image gone");
    }
    candidate.modified.is_some_and(|modified| modified < cutoff).then_some("idle")
}

/// The image id a `{uuid}-{mtime}-{size}-w{width}.{ext}` name starts with.
fn image_id_of(path: &Path) -> Option<Uuid> {
    let name = path.file_name()?.to_str()?;
    Uuid::parse_str(name.get(..36)?).ok()
}

/// Depth first, so a folder whose only content was an empty folder goes as well. Whether
/// `folder` itself is empty afterwards is what comes back.
fn remove_empty_folders(root: &Path, folder: &Path) -> std::io::Result<bool> {
    let mut empty = true;
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || !remove_empty_folders(root, &entry.path())? {
            empty = false;
        }
    }
    if empty && folder != root {
        std::fs::remove_dir(folder)?;
    }
    Ok(empty)
}

/// Which of these image ids still have a row: one query for a whole sweep.
pub async fn live_image_ids(pool: &PgPool, candidates: &HashSet<Uuid>) -> sqlx::Result<HashSet<Uuid>> {
    if candidates.is_empty() {
        return Ok(HashSet::new());
    }
    let ids: Vec<Uuid> = candidates.iter().copied().collect();
    let live: Vec<Uuid> =
        sqlx::query_scalar("select id from image_entity where id = any($1)").bind(ids).fetch_all(pool).await?;
    Ok(live.into_iter().collect())
}

/// One sweep of a thumbnail tree as it would be at `now`; an absent root is an empty one.
pub async fn clean(
    pool: &PgPool,
    root: &Path,
    max_idle: Duration,
    now: SystemTime,
    dry_run: bool,
) -> anyhow::Result<CleanupResult> {
    let walk_root = root.to_path_buf();
    let Some(found) = tokio::task::spawn_blocking(move || candidates(&walk_root)).await?? else {
        tracing::debug!("Thumbnail cleanup: {} does not exist, skipping", root.display());
        return Ok(CleanupResult::default());
    };
    let live = live_image_ids(pool, &image_ids(&found)).await?;
    let cutoff = now.checked_sub(max_idle).unwrap_or(SystemTime::UNIX_EPOCH);
    let root = root.to_path_buf();
    Ok(tokio::task::spawn_blocking(move || prune(&root, &found, &live, cutoff, dry_run)).await??)
}

pub struct ThumbnailCleanup {
    deps: DiskDeps,
    settings: ThumbnailCleanupSettings,
}

impl ThumbnailCleanup {
    pub fn new(deps: DiskDeps, settings: ThumbnailCleanupSettings) -> Self {
        Self { deps, settings }
    }

    /// Never fails: a tree that cannot be read today is tried again tomorrow.
    pub async fn run(&self) -> anyhow::Result<()> {
        self.sweep().await;
        Ok(())
    }

    /// What the sweep did, or `None` when it is switched off or failed.
    pub async fn sweep(&self) -> Option<CleanupResult> {
        if !self.settings.enabled {
            tracing::debug!("Thumbnail cleanup disabled, skipping");
            return None;
        }
        let root = self.settings.root();
        let dry_run = self.settings.dry_run;
        match clean(&self.deps.pool, &root, self.settings.max_idle, SystemTime::now(), dry_run).await {
            Ok(result) => {
                if result.files_deleted > 0 || result.files_kept > 0 {
                    tracing::info!(
                        "Thumbnail cleanup {} for {}: {} removed ({} MB), {} kept",
                        if dry_run { "[dry-run]" } else { "[live]" },
                        root.display(),
                        result.files_deleted,
                        result.bytes_freed / (1024 * 1024),
                        result.files_kept
                    );
                }
                Some(result)
            }
            Err(error) => {
                tracing::error!("Thumbnail cleanup failed for {}: {error:#}", root.display());
                None
            }
        }
    }
}
