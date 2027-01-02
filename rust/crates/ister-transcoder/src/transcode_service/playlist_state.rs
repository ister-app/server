//! What a cache directory says about a rendition: which segments are there, what its playlist
//! promises, and the markers passes leave behind.

use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use tracing::warn;
use uuid::Uuid;

use super::{DONE_MARKER_PREFIX, HlsTranscodeService, locked};
use crate::pass_work_dir;
use crate::playlist::SEEK_TAG;
use crate::renditions::playlist_name_for;

const EXTINF: &str = "#EXTINF:";
const ENDLIST: &str = "#EXT-X-ENDLIST";

/// Indexes of the segments of a rendition that are in the cache directory.
pub fn existing_segments(cache_dir: &Path, segment_prefix: &str) -> HashSet<i32> {
    // no cache dir: nothing exists
    let Ok(files) = std::fs::read_dir(cache_dir) else { return HashSet::new() };
    files
        .flatten()
        .filter_map(|file| pass_work_dir::index_of(&file.file_name().to_string_lossy(), segment_prefix))
        .collect()
}

/// How many segments the rendition's playlist promises, or `None` when it has no playlist (yet).
pub fn advertised_segments(cache_dir: &Path, segment_prefix: &str) -> Option<usize> {
    let playlist = cache_dir.join(playlist_name_for(segment_prefix)?);
    let content = std::fs::read_to_string(playlist).ok()?;
    Some(content.lines().filter(|line| line.starts_with(EXTINF)).count())
}

/// Whether the rendition's playlist lists segment `index`. Without a playlist to ask the answer
/// is yes: only a playlist can say a stream ended earlier.
pub fn advertises(cache_dir: &Path, segment_prefix: &str, index: i32) -> bool {
    match advertised_segments(cache_dir, segment_prefix) {
        Some(advertised) => index < advertised as i32,
        None => true,
    }
}

/// True if the rendition with this segment prefix is complete (marker present on disk).
pub fn has_done_marker(cache_dir: &Path, segment_prefix: &str) -> bool {
    cache_dir.join(format!("{DONE_MARKER_PREFIX}{segment_prefix}")).exists()
}

/// Marks a rendition as complete on disk. Presence of the marker (not the presence of segments)
/// tells later pre-transcode runs to skip it: a preempted or crashed pass leaves segments behind
/// but no marker, so it is correctly restarted.
fn write_done_marker(cache_dir: &Path, segment_prefix: &str) {
    if let Err(error) = std::fs::write(cache_dir.join(format!("{DONE_MARKER_PREFIX}{segment_prefix}")), "") {
        warn!("Could not write done marker for {segment_prefix} in {}: {error}", cache_dir.display());
    }
}

/// A rendition that lost a segment (cleaned up, wiped) is not complete, whatever its marker says.
pub fn withdraw_done_marker(cache_dir: &Path, segment_prefix: &str) {
    match std::fs::remove_file(cache_dir.join(format!("{DONE_MARKER_PREFIX}{segment_prefix}"))) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            warn!("Could not remove the done marker for {segment_prefix} in {}: {error}", cache_dir.display());
        }
        _ => {}
    }
}

/// Whether the rendition's playlist says its passes may begin halfway. The playlist is written
/// by the node that probed the file and travels to whichever node serves the viewer, so that
/// node can tell without probing the file itself.
pub fn playlist_allows_seek(cache_dir: &Path, segment_prefix: &str) -> bool {
    let Some(playlist_name) = playlist_name_for(segment_prefix) else { return false };
    std::fs::read_to_string(cache_dir.join(playlist_name)).is_ok_and(|content| content.contains(SEEK_TAG))
}

/// Deletes the segments, initialization segments and done markers in a cache dir whose name
/// matches; used when their timeline is no longer valid.
pub fn delete_segments(cache_dir: &Path, name_matches: impl Fn(&str) -> bool) {
    let files = match std::fs::read_dir(cache_dir) {
        Ok(files) => files,
        Err(error) => {
            warn!("Could not clear segments in {}: {error}", cache_dir.display());
            return;
        }
    };
    for file in files.flatten() {
        let name = file.file_name();
        let name = name.to_string_lossy();
        let removable = pass_work_dir::is_segment(&name) || pass_work_dir::is_fmp4_init(&name) || name.starts_with(DONE_MARKER_PREFIX);
        if !file.path().is_dir() && name_matches(&name) && removable {
            match std::fs::remove_file(file.path()) {
                Err(error) if error.kind() != ErrorKind::NotFound => {
                    warn!("Could not clear segments in {}: {error}", cache_dir.display());
                    return;
                }
                _ => {}
            }
        }
    }
}

/// Returns the segment when it is in the cache directory, else `None`.
///
/// A segment only gets there by an atomic move out of a work directory (or, on a node that
/// receives it from another, out of a temp file), so "it exists" means "it is whole". Serving it
/// counts as use: its modification time is what the cache cleanup goes by.
pub fn stable_segment_or_null(segment_path: &Path) -> io::Result<Option<PathBuf>> {
    // Opened for writing: a file opened to be read may not have its times set everywhere.
    let file = match std::fs::File::options().write(true).open(segment_path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if file.metadata()?.len() == 0 {
        return Ok(None);
    }
    file.set_modified(SystemTime::now())?;
    Ok(Some(segment_path.to_path_buf()))
}

/// Replaces a playlist in one move, so that no reader ever sees half of it.
pub fn write_playlist_atomically(target: &Path, content: &str) -> io::Result<()> {
    // A name of its own: two writers of one playlist must not move each other's temp file away.
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", Uuid::new_v4()));
    let tmp = target.with_file_name(name);
    let written = std::fs::write(&tmp, content).and_then(|()| std::fs::rename(&tmp, target));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// The playlist cut back to its first `keep` segments.
fn truncate_playlist(lines: &[&str], keep: usize) -> String {
    let mut playlist = String::new();
    let mut kept = 0;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let segment = line.starts_with(EXTINF);
        if line.starts_with(ENDLIST) || (segment && kept >= keep) {
            break;
        }
        playlist.push_str(line);
        playlist.push('\n');
        if segment {
            kept += 1;
            // The URI line belongs to the #EXTINF above it; the two are kept or dropped together.
            if let Some(uri) = lines.get(i + 1) {
                playlist.push_str(uri);
                playlist.push('\n');
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    playlist.push_str(ENDLIST);
    playlist.push('\n');
    playlist
}

impl HlsTranscodeService {
    /// See [`existing_segments`].
    pub fn existing_segments(&self, cache_dir: &Path, segment_prefix: &str) -> HashSet<i32> {
        existing_segments(cache_dir, segment_prefix)
    }

    /// See [`advertised_segments`].
    pub fn advertised_segments(&self, cache_dir: &Path, segment_prefix: &str) -> Option<usize> {
        advertised_segments(cache_dir, segment_prefix)
    }

    /// See [`advertises`].
    pub fn advertises(&self, cache_dir: &Path, segment_prefix: &str, index: i32) -> bool {
        advertises(cache_dir, segment_prefix, index)
    }

    /// See [`has_done_marker`].
    pub fn has_done_marker(&self, cache_dir: &Path, segment_prefix: &str) -> bool {
        has_done_marker(cache_dir, segment_prefix)
    }

    /// See [`withdraw_done_marker`].
    pub fn withdraw_done_marker(&self, cache_dir: &Path, segment_prefix: &str) {
        withdraw_done_marker(cache_dir, segment_prefix);
    }

    /// See [`playlist_allows_seek`].
    pub fn playlist_allows_seek(&self, cache_dir: &Path, segment_prefix: &str) -> bool {
        playlist_allows_seek(cache_dir, segment_prefix)
    }

    /// See [`delete_segments`].
    pub fn delete_segments(&self, cache_dir: &Path, name_matches: impl Fn(&str) -> bool) {
        delete_segments(cache_dir, name_matches);
    }

    /// See [`stable_segment_or_null`].
    pub fn stable_segment_or_null(&self, segment_path: &Path) -> io::Result<Option<PathBuf>> {
        stable_segment_or_null(segment_path)
    }

    /// Decides whether a rendition is complete after a pass, and corrects its playlist first.
    ///
    /// The grid is trimmed up front so the correction should never fire; it is the net for
    /// whatever the prediction cannot reach — a remote input whose audio end could not be
    /// probed, or FFmpeg dropping more than expected on a codec we have not seen. Only a pass
    /// that ran to the end of the file may shorten the playlist: a rendition assembled from
    /// several passes has holes that are simply not written *yet*.
    ///
    /// - `ran_from_zero_to_end`: one pass wrote the whole rendition, so it is complete by
    ///   definition
    /// - `last_index_at_end`: the last segment a pass wrote before the file ended, or `None` when
    ///   the pass stopped earlier (its range was done) or wrote nothing
    pub async fn finish_rendition(
        &self,
        cache_dir: &Path,
        segment_prefix: &str,
        ran_from_zero_to_end: bool,
        last_index_at_end: Option<i32>,
    ) {
        if let Some(last) = last_index_at_end.filter(|last| *last >= 0) {
            self.trim_playlist(cache_dir, segment_prefix, last as usize + 1).await;
        }
        if ran_from_zero_to_end {
            // The whole file was read: what it yields is there, written now or found there.
            write_done_marker(cache_dir, segment_prefix);
            return;
        }
        let Some(advertised) = advertised_segments(cache_dir, segment_prefix).filter(|advertised| *advertised > 0) else {
            return;
        };
        let existing = existing_segments(cache_dir, segment_prefix);
        if (0..advertised as i32).all(|index| existing.contains(&index)) {
            write_done_marker(cache_dir, segment_prefix);
        }
    }

    /// Cuts a playlist back to `produced` segments when it advertises more.
    pub async fn trim_playlist(&self, cache_dir: &Path, segment_prefix: &str, produced: usize) {
        let Some(playlist_name) = playlist_name_for(segment_prefix) else { return };
        let playlist = cache_dir.join(&playlist_name);
        let content = match std::fs::read_to_string(&playlist) {
            Ok(content) => content,
            Err(error) if error.kind() == ErrorKind::NotFound => return,
            Err(error) => {
                // A playlist we could not repair is the situation we already had.
                warn!("Could not reconcile playlist {}: {error}", playlist.display());
                return;
            }
        };
        let lines: Vec<&str> = content.lines().collect();
        let advertised = lines.iter().filter(|line| line.starts_with(EXTINF)).count();
        if produced >= advertised {
            return;
        }
        warn!("Playlist {playlist_name} advertised {advertised} segments but the file ended after {produced}; trimming it");
        if let Err(error) = write_playlist_atomically(&playlist, &truncate_playlist(&lines, produced)) {
            warn!("Could not reconcile playlist {}: {error}", playlist.display());
            return;
        }
        self.playlist_rewritten(playlist).await;
    }

    /// Tells the requesting side, through the playlists, that this file is entered at zero only.
    pub(super) async fn withdraw_seek_tag(&self, cache_dir: &Path) {
        let files = match std::fs::read_dir(cache_dir) {
            Ok(files) => files,
            Err(error) => {
                warn!("Could not update the playlists in {}: {error}", cache_dir.display());
                return;
            }
        };
        let playlists: Vec<PathBuf> = files
            .flatten()
            .filter(|file| {
                let name = file.file_name();
                let name = name.to_string_lossy();
                name.starts_with("stream_") && name.ends_with(".m3u8")
            })
            .map(|file| file.path())
            .collect();
        for playlist in playlists {
            let rewritten = std::fs::read_to_string(&playlist).and_then(|content| {
                if !content.contains(SEEK_TAG) {
                    return Ok(false);
                }
                write_playlist_atomically(&playlist, &content.replace(&format!("{SEEK_TAG}\n"), "")).map(|()| true)
            });
            match rewritten {
                Ok(true) => self.playlist_rewritten(playlist).await,
                Ok(false) => {}
                Err(error) => {
                    warn!("Could not update the playlists in {}: {error}", cache_dir.display());
                    return;
                }
            }
        }
    }

    async fn playlist_rewritten(&self, playlist: PathBuf) {
        let listener = locked(&self.playlist_rewritten_listener).clone();
        if let Some(listener) = listener {
            listener(playlist).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_truncated_playlist_keeps_its_head_and_ends() {
        let lines = ["#EXTM3U", "#EXTINF:2.000000,", "a.ts", "#EXTINF:2.000000,", "b.ts", "#EXT-X-ENDLIST"];
        assert_eq!("#EXTM3U\n#EXTINF:2.000000,\na.ts\n#EXT-X-ENDLIST\n", truncate_playlist(&lines, 1));
        assert_eq!("#EXTM3U\n#EXT-X-ENDLIST\n", truncate_playlist(&lines, 0));
        assert_eq!(lines.join("\n") + "\n", truncate_playlist(&lines, 5));
    }

    #[test]
    fn a_playlist_is_replaced_without_a_temp_file_left() {
        let dir = tempfile::tempdir().unwrap();
        let playlist = dir.path().join("stream_video_copy.m3u8");
        write_playlist_atomically(&playlist, "one").unwrap();
        write_playlist_atomically(&playlist, "two").unwrap();
        assert_eq!("two", std::fs::read_to_string(&playlist).unwrap());
        assert_eq!(1, std::fs::read_dir(dir.path()).unwrap().count());
    }
}
