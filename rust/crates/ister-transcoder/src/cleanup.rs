//! Removes transcode working directories (`tmpDir/{mediaFileId}/`) that no live consumer needs.
//!
//! A transcode directory is derived cache: it can always be made again. Rather than expiring
//! on an arbitrary age, the sweep reasons about whether the directory is still in use:
//!
//! - **orphan**: its media file is no longer in the database, so it is always removed;
//! - otherwise it is removed only when no FFmpeg pass is encoding it *and* nothing was written
//!   in it for longer than `min_age`. That window protects a session that just paused after
//!   its file was fully transcoded, and covers the race between the check and the delete.
//!
//! Directories whose name is not a media file id are left alone.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use uuid::Uuid;

/// What one sweep did; in a dry run, what it would have done.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CleanupResult {
    pub dirs_deleted: u64,
    pub bytes_freed: u64,
    pub dirs_kept: u64,
}

/// Why a sweep stopped before the end.
#[derive(Debug, thiserror::Error)]
pub enum CleanupError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The question whether a media file exists could not be answered. Never taken for "no":
    /// that would delete the directory as an orphan.
    #[error("could not look up media file {media_file_id}: {source:#}")]
    Lookup { media_file_id: Uuid, source: anyhow::Error },
}

/// Sweeps the directories directly below `tmp_root`. `media_file_exists` is asked first, and
/// `has_active_pass` only for a media file that exists.
pub async fn clean<Exists, ExistsFuture, Active>(
    tmp_root: &Path,
    media_file_exists: Exists,
    has_active_pass: Active,
    now: DateTime<Utc>,
    min_age: std::time::Duration,
    dry_run: bool,
) -> Result<CleanupResult, CleanupError>
where
    Exists: Fn(Uuid) -> ExistsFuture,
    ExistsFuture: Future<Output = anyhow::Result<bool>>,
    Active: Fn(Uuid) -> bool,
{
    if !tmp_root.is_dir() {
        tracing::warn!("Tmp cleanup: root {} does not exist, skipping", tmp_root.display());
        return Ok(CleanupResult::default());
    }
    let cutoff = SystemTime::from(now).checked_sub(min_age).unwrap_or(SystemTime::UNIX_EPOCH);
    let mut result = CleanupResult::default();
    for dir in blocking(tmp_root, directories_of).await? {
        let Some(reason) = deletion_reason(&dir, &media_file_exists, &has_active_pass, cutoff).await? else {
            result.dirs_kept += 1;
            continue;
        };
        let size = blocking(&dir, size_of).await?;
        if dry_run {
            tracing::info!("Tmp cleanup [dry-run] would delete {reason} transcode dir {} ({size} bytes)", dir.display());
        } else {
            blocking(&dir, delete_recursively).await?;
            tracing::debug!("Tmp cleanup deleted {reason} transcode dir {} ({size} bytes)", dir.display());
        }
        result.dirs_deleted += 1;
        result.bytes_freed += size;
    }
    Ok(result)
}

/// Why this directory may be removed, or `None` when it must be kept.
async fn deletion_reason<Exists, ExistsFuture>(
    dir: &Path,
    media_file_exists: &Exists,
    has_active_pass: &impl Fn(Uuid) -> bool,
    cutoff: SystemTime,
) -> Result<Option<&'static str>, CleanupError>
where
    Exists: Fn(Uuid) -> ExistsFuture,
    ExistsFuture: Future<Output = anyhow::Result<bool>>,
{
    let Some(media_file_id) = dir.file_name().and_then(|name| name.to_str()).and_then(media_file_id_of) else {
        return Ok(None);
    };
    let exists = media_file_exists(media_file_id)
        .await
        .map_err(|source| CleanupError::Lookup { media_file_id, source })?;
    if !exists {
        return Ok(Some("orphan"));
    }
    if has_active_pass(media_file_id) || blocking(dir, last_activity).await? > cutoff {
        return Ok(None);
    }
    Ok(Some("idle"))
}

/// The textual form the directories are named in, nothing looser: a name that merely can be
/// read as an id belongs to somebody else.
fn media_file_id_of(name: &str) -> Option<Uuid> {
    if name.len() != 36 {
        return None;
    }
    Uuid::try_parse(name).ok()
}

/// A tree of a whole film is tens of thousands of segments: walked off the async threads.
async fn blocking<T: Send + 'static>(
    path: &Path,
    work: fn(&Path) -> std::io::Result<T>,
) -> std::io::Result<T> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || work(&path)).await.map_err(std::io::Error::other)?
}

fn directories_of(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let path = entry?.path();
        if path.is_dir() {
            dirs.push(path);
        }
    }
    Ok(dirs)
}

/// Calls `visit` for the directory and everything below it; links are not followed.
fn walk(path: &Path, visit: &mut impl FnMut(&std::fs::Metadata)) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    visit(&metadata);
    if metadata.is_dir() {
        for entry in std::fs::read_dir(path)? {
            walk(&entry?.path(), visit)?;
        }
    }
    Ok(())
}

/// The most recent modification time in the tree: when the last segment was written.
fn last_activity(dir: &Path) -> std::io::Result<SystemTime> {
    let mut newest = SystemTime::UNIX_EPOCH;
    let mut unreadable = None;
    walk(dir, &mut |metadata| match metadata.modified() {
        Ok(modified) => newest = newest.max(modified),
        Err(error) => unreadable = Some(error),
    })?;
    match unreadable {
        Some(error) => Err(error),
        None => Ok(newest),
    }
}

fn size_of(dir: &Path) -> std::io::Result<u64> {
    let mut total = 0;
    walk(dir, &mut |metadata| {
        if metadata.is_file() {
            total += metadata.len();
        }
    })?;
    Ok(total)
}

fn delete_recursively(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const HOUR: Duration = Duration::from_secs(3_600);
    const DAY: Duration = Duration::from_secs(24 * 3_600);

    struct Fixture {
        tmp: tempfile::TempDir,
        now: DateTime<Utc>,
        existing_idle: Uuid,
        existing_active: Uuid,
        existing_fresh: Uuid,
        orphan: Uuid,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                tmp: tempfile::tempdir().unwrap(),
                now: "2026-07-11T04:30:00Z".parse().unwrap(),
                existing_idle: Uuid::new_v4(),
                existing_active: Uuid::new_v4(),
                existing_fresh: Uuid::new_v4(),
                orphan: Uuid::new_v4(),
            }
        }

        /// A transcode directory with one segment of four bytes, last written `age` ago.
        fn dir(&self, name: &str, age: Duration) -> PathBuf {
            let modified = SystemTime::from(self.now) - age;
            let dir = self.tmp.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let segment = dir.join("seg_0.ts");
            std::fs::write(&segment, [1, 2, 3, 4]).unwrap();
            std::fs::File::open(&segment).unwrap().set_modified(modified).unwrap();
            std::fs::File::open(&dir).unwrap().set_modified(modified).unwrap();
            dir
        }

        async fn clean(&self, min_age: Duration, dry_run: bool) -> CleanupResult {
            let orphan = self.orphan;
            let active = self.existing_active;
            clean(self.tmp.path(), |id| async move { Ok(id != orphan) }, |id| id == active, self.now, min_age, dry_run)
                .await
                .unwrap()
        }
    }

    #[tokio::test]
    async fn deletes_orphan_and_idle_but_keeps_active_fresh_and_foreign() {
        let fixture = Fixture::new();
        let idle = fixture.dir(&fixture.existing_idle.to_string(), 2 * DAY);
        let active = fixture.dir(&fixture.existing_active.to_string(), 2 * DAY);
        let fresh = fixture.dir(&fixture.existing_fresh.to_string(), HOUR);
        let orphan_dir = fixture.dir(&fixture.orphan.to_string(), HOUR);
        let foreign = fixture.dir("not-a-uuid", 30 * DAY);

        let result = fixture.clean(24 * HOUR, false).await;

        assert!(!idle.exists(), "idle dir with no active pass must be deleted");
        assert!(!orphan_dir.exists(), "orphan dir (media file gone) must be deleted even when fresh");
        assert!(active.exists(), "dir with active pass must stay");
        assert!(fresh.exists(), "recently active dir must stay (grace)");
        assert!(foreign.exists(), "non-uuid dir must not be touched");
        assert_eq!(result.dirs_deleted, 2);
        assert_eq!(result.dirs_kept, 3);
        assert_eq!(result.bytes_freed, 8);
    }

    /// The image thumbnail cache parks its derived artwork under `tmp-dir/image-thumbs/`, which
    /// is only safe because this sweep ignores directories that are not named after a media
    /// file. Named here so that renaming that directory to something id-shaped fails loudly
    /// instead of quietly deleting every thumbnail on the node.
    #[tokio::test]
    async fn leaves_the_image_thumbnail_cache_alone() {
        let fixture = Fixture::new();
        let thumbnails = fixture.dir("image-thumbs", 90 * DAY);

        fixture.clean(24 * HOUR, false).await;

        assert!(thumbnails.exists());
    }

    #[tokio::test]
    async fn dry_run_deletes_nothing() {
        let fixture = Fixture::new();
        let idle = fixture.dir(&fixture.existing_idle.to_string(), 2 * DAY);

        let result = fixture.clean(24 * HOUR, true).await;

        assert!(idle.exists(), "dry-run must not delete");
        assert_eq!(result.dirs_deleted, 1);
        assert_eq!(result.bytes_freed, 4);
    }

    #[tokio::test]
    async fn a_root_that_is_not_there_is_skipped() {
        let fixture = Fixture::new();
        let missing = fixture.tmp.path().join("gone");

        let result = clean(&missing, |_| async { Ok(false) }, |_| false, fixture.now, DAY, false).await.unwrap();

        assert_eq!(result, CleanupResult::default());
    }

    #[tokio::test]
    async fn a_segment_written_in_a_work_dir_keeps_the_whole_directory() {
        let fixture = Fixture::new();
        let idle = fixture.dir(&fixture.existing_idle.to_string(), 2 * DAY);
        let work = idle.join(".pass-1");
        std::fs::create_dir(&work).unwrap();
        std::fs::write(work.join("seg_1.ts"), [0; 16]).unwrap();
        let recent = SystemTime::from(fixture.now) - HOUR;
        for path in [work.join("seg_1.ts"), work.clone(), idle.clone()] {
            std::fs::File::open(&path).unwrap().set_modified(if path == idle { recent - 2 * DAY } else { recent }).unwrap();
        }

        let result = fixture.clean(24 * HOUR, false).await;

        assert!(idle.exists());
        assert_eq!((result.dirs_deleted, result.dirs_kept), (0, 1));
    }

    #[tokio::test]
    async fn a_lookup_that_fails_deletes_nothing_and_ends_the_sweep() {
        let fixture = Fixture::new();
        let dir = fixture.dir(&fixture.existing_idle.to_string(), 2 * DAY);

        let error = clean(
            fixture.tmp.path(),
            |_| async { Err(anyhow::anyhow!("connection refused")) },
            |_| false,
            fixture.now,
            DAY,
            false,
        )
        .await
        .unwrap_err();

        assert!(matches!(error, CleanupError::Lookup { .. }));
        assert!(dir.exists());
    }

    #[test]
    fn only_the_canonical_form_of_an_id_names_a_transcode_directory() {
        let id = Uuid::new_v4();
        assert_eq!(media_file_id_of(&id.to_string()), Some(id));
        assert_eq!(media_file_id_of(&id.simple().to_string()), None);
        assert_eq!(media_file_id_of("1-2-3-4-5"), None);
        assert_eq!(media_file_id_of("image-thumbs"), None);
    }
}
