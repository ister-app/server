//! How long a cache directory stays: the retention deadline a pre-transcode writes, and the
//! cleanup that removes what nobody touched for a while.

use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use ister_core::ffmpeg::WRAPPER_DIR_NAME;
use tracing::{debug, info, warn};
use uuid::Uuid;

use super::{HlsTranscodeService, KEEP_UNTIL_FILE, now_millis};

impl HlsTranscodeService {
    /// Extends the retention deadline of a media file's cache dir; the highest deadline ever
    /// written wins. The cleanup keeps the dir until the deadline has passed.
    pub fn extend_keep_until(&self, media_file_id: Uuid, keep_until_epoch_millis: i64) {
        let dir = self.cache_dir_of(media_file_id);
        let written = std::fs::create_dir_all(&dir).and_then(|()| {
            if keep_until_epoch_millis > read_keep_until(&dir) {
                std::fs::write(dir.join(KEEP_UNTIL_FILE), keep_until_epoch_millis.to_string())?;
            }
            Ok(())
        });
        if let Err(error) = written {
            warn!("Could not write keep-until for {media_file_id}: {error}");
        }
    }

    /// Removes the cache directories nothing was read from or written to for the retention
    /// time, and forgets what the service knew about their passes. To be run every quarter of an
    /// hour, see [`super::CLEANUP_CRON`].
    pub async fn cleanup_old_files(self: &Arc<Self>) {
        let service = self.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || service.cleanup_old_files_now()).await {
            warn!("Error during HLS cache cleanup: {error}");
        }
    }

    fn cleanup_old_files_now(&self) {
        let root = &self.settings.tmp_dir;
        if !root.exists() {
            return;
        }
        delete_legacy_keep_files(root);
        let retention_threshold = SystemTime::now().checked_sub(self.settings.cache_retention).unwrap_or(SystemTime::UNIX_EPOCH);
        let now = now_millis();
        let dirs = match std::fs::read_dir(root) {
            Ok(dirs) => dirs,
            Err(error) => {
                warn!("Error during HLS cache cleanup: {error}");
                return;
            }
        };
        for dir in dirs.flatten() {
            if dir.path().is_dir() {
                self.cleanup_cache_dir(&dir.path(), retention_threshold, now);
            }
        }
    }

    /// Removes a single HLS cache dir when it is stale and its retention deadline has passed.
    fn cleanup_cache_dir(&self, dir: &Path, retention_threshold: SystemTime, now: i64) {
        let dir_name = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if dir_name == WRAPPER_DIR_NAME {
            return;
        }
        if read_keep_until(dir) > now {
            debug!("Skipping dir kept by retention deadline: {}", dir.display());
            return;
        }
        let files: Vec<_> = match std::fs::read_dir(dir) {
            Ok(files) => files.flatten().map(|file| file.path()).collect(),
            Err(error) => {
                warn!("Error scanning cache dir {}: {error}", dir.display());
                return;
            }
        };
        // Dirs holding nothing but playlists are a few KB of pre-generated playlists — the
        // scan-time playlists for music. Keeping them permanently is what makes first play
        // instant; re-analysis still replaces them. The exemption is deliberately this narrow:
        // a dir with extracted subtitles or other leftovers (but no .ts) must still age out, or
        // the cache disk fills.
        let playlists_only = !files.is_empty() && files.iter().all(|file| file.to_string_lossy().ends_with(".m3u8"));
        if playlists_only {
            return;
        }
        if files.iter().all(|file| is_older_than(file, retention_threshold)) {
            debug!("Removing stale HLS cache: {}", dir.display());
            delete_recursively(dir);
            self.forget_cache_dir_state(&dir_name);
        }
    }

    /// Drops all in-memory pass bookkeeping of a removed cache dir and frees its slot/budget.
    fn forget_cache_dir_state(&self, dir_name: &str) {
        super::locked(&self.running_range_starts).retain(|key, _| !key.contains(dir_name));
        let mut state = self.state();
        state.active_generations.retain(|key, _| !key.starts_with(dir_name));
        if state.files_with_acquired_slot.remove(dir_name) {
            self.concurrent_file_slots.add_permits(1);
            warn!("Released stale transcode slot during cleanup: {dir_name}");
        }
        if state.files_with_background_budget.remove(dir_name) {
            self.background_file_budget.add_permits(1);
        }
        state.preempted_files.remove(dir_name);
        state.active_passes_per_file.remove(dir_name);
    }
}

/// Retention deadline (epoch millis) of a cache dir; 0 when absent or unreadable.
fn read_keep_until(cache_dir: &Path) -> i64 {
    let file = cache_dir.join(KEEP_UNTIL_FILE);
    if !file.exists() {
        return 0;
    }
    match std::fs::read_to_string(&file).map(|content| content.trim().parse::<i64>()) {
        Ok(Ok(keep_until)) => keep_until,
        _ => {
            warn!("Unreadable keep-until file {}", file.display());
            0
        }
    }
}

fn delete_recursively(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if is_dir {
            delete_recursively(&path);
        } else if let Err(error) = std::fs::remove_file(&path) {
            warn!("Could not delete {}: {error}", path.display());
        }
    }
    if let Err(error) = std::fs::remove_dir(dir) {
        warn!("Could not delete {}: {error}", dir.display());
    }
}

/// Removes the keep files of before the retention deadline existed; superseded by
/// [`KEEP_UNTIL_FILE`].
fn delete_legacy_keep_files(root: &Path) {
    let files = match std::fs::read_dir(root) {
        Ok(files) => files,
        Err(error) => {
            warn!("Could not scan for legacy keep files: {error}");
            return;
        }
    };
    for file in files.flatten() {
        let name = file.file_name();
        let name = name.to_string_lossy();
        if file.path().is_dir() || !name.starts_with("pretranscode_keep_") || !name.ends_with(".txt") {
            continue;
        }
        match std::fs::remove_file(file.path()) {
            Ok(()) => info!("Deleted legacy pre-transcode keep file {}", file.path().display()),
            Err(error) => warn!("Could not delete legacy keep file {}: {error}", file.path().display()),
        }
    }
}

fn is_older_than(path: &Path, threshold: SystemTime) -> bool {
    std::fs::metadata(path).and_then(|metadata| metadata.modified()).is_ok_and(|modified| modified < threshold)
}
