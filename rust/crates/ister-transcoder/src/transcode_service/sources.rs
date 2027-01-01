//! What the service knows about the files it transcodes: every answer of ffprobe is asked once
//! per file and kept, and the segment grid of each stream is derived from those answers.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex};

use tokio::sync::OnceCell;
use tracing::{debug, warn};
use uuid::Uuid;

use super::{
    GridStore, HlsTranscodeService, LEGACY_TIMING_MARKER, MIN_SEEK_FFMPEG_MAJOR, PassError, SourceRef, locked,
};
use crate::ffprobe::{SourceTiming, VideoTiming};
use crate::settings::SeekStart;
use crate::{SegmentGrid, StreamRole, tone_map};

/// Answers by key, each worked out at most once at a time: whoever asks while the first caller
/// is still working waits for that answer. A failure is not kept; the next caller tries again.
pub(super) struct AsyncCache<V> {
    entries: Mutex<HashMap<String, Arc<OnceCell<V>>>>,
}

impl<V> Default for AsyncCache<V> {
    fn default() -> Self {
        Self { entries: Mutex::default() }
    }
}

impl<V: Clone> AsyncCache<V> {
    fn cell(&self, key: &str) -> Arc<OnceCell<V>> {
        locked(&self.entries).entry(key.to_string()).or_default().clone()
    }

    pub(super) async fn get_or_try_init<E, F>(&self, key: &str, init: impl FnOnce() -> F) -> Result<V, E>
    where
        F: Future<Output = Result<V, E>>,
    {
        self.cell(key).get_or_try_init(init).await.cloned()
    }

    /// Keeps `value` for `key` unless there is an answer already.
    pub(super) fn put_if_absent(&self, key: &str, value: V) {
        // an answer that is there stays
        let _ = self.cell(key).set(value);
    }
}

impl HlsTranscodeService {
    /// Tells the service which media file `file_path` is the input of, so the scan of its video
    /// packets is kept in the database and found there after a restart.
    pub fn register_source(&self, file_path: &str, media_file_id: Uuid, file_size: i64) {
        locked(&self.sources).insert(file_path.to_string(), SourceRef { media_file_id, file_size });
    }

    /// The cut candidates of a file: the keyframes of its video that are at least two seconds
    /// apart; none for a file without video. Asked of ffprobe (or the database) once per file.
    pub async fn get_cached_keyframes(&self, file_path: &str) -> Result<Arc<Vec<f64>>, PassError> {
        self.keyframe_cache
            .get_or_try_init(file_path, || async {
                Ok(Arc::new(self.get_video_timing(file_path).await?.cut_candidates.clone()))
            })
            .await
    }

    async fn get_video_timing(&self, file_path: &str) -> Result<Arc<VideoTiming>, PassError> {
        self.video_timing_cache
            .get_or_try_init(file_path, || async { self.load_or_scan_video_timing(file_path).await.map(Arc::new) })
            .await
    }

    /// The scan of every video packet: from the database when it was done before, else from the
    /// file.
    async fn load_or_scan_video_timing(&self, file_path: &str) -> Result<VideoTiming, PassError> {
        let source = locked(&self.sources).get(file_path).copied();
        let store: Option<Arc<dyn GridStore>> = locked(&self.keyframe_grid_store).clone();
        if let (Some(source), Some(store)) = (source, &store) {
            if let Some(stored) = store.load(source.media_file_id, source.file_size).await {
                return Ok(stored);
            }
        }
        // A file whose playlists are already out was given its grid by a scan of its packets
        // (or by a row that is gone since): what its index gives need not be that grid, and a
        // pass must cut where the playlist says.
        let timing = match source {
            Some(source) if self.has_stream_playlist(source.media_file_id) => self.probes.scan_video_timing(file_path).await?,
            _ => self.probes.get_video_timing(file_path).await?,
        };
        if let (Some(source), Some(store)) = (source, &store) {
            store.save(source.media_file_id, source.file_size, &timing).await;
        }
        Ok(timing)
    }

    fn has_stream_playlist(&self, media_file_id: Uuid) -> bool {
        let Ok(files) = std::fs::read_dir(self.cache_dir_of(media_file_id)) else { return false };
        files.flatten().any(|file| {
            let name = file.file_name();
            let name = name.to_string_lossy();
            name.starts_with("stream_") && name.ends_with(".m3u8")
        })
    }

    /// The segment boundaries for one stream of a file: the shared keyframe grid, trimmed to
    /// where that particular stream ends.
    ///
    /// Both the playlist and the FFmpeg pass go through here with the same arguments, so what is
    /// advertised and what is produced cannot drift apart.
    pub async fn grid_for(&self, file_path: &str, role: StreamRole) -> Result<Arc<SegmentGrid>, PassError> {
        let key = format!("{file_path}|{role:?}");
        self.grid_cache
            .get_or_try_init(&key, || async {
                let total_duration = self.get_total_duration(file_path).await?;
                let candidates = self.get_cached_keyframes(file_path).await?;
                let video = matches!(role, StreamRole::VideoCopy | StreamRole::VideoEncode);
                if candidates.is_empty() && video {
                    // A video file with no detectable keyframes is broken; a synthetic grid
                    // would advertise cuts the pass cannot honour. Fail loudly.
                    return Err(PassError::Failed(format!("No keyframes found for {file_path}")));
                }
                if role == StreamRole::Subtitle {
                    // Subtitle segments are written by the subtitle service itself, so they
                    // always exist — trimming could only drop a real one.
                    return Ok(Arc::new(SegmentGrid::trim(&candidates, f64::NAN, total_duration)));
                }
                let trim_end = self.trim_end(file_path, role, total_duration).await?;
                let playlist_end = self.playlist_end(file_path, role, total_duration).await?;
                Ok(Arc::new(SegmentGrid::trim_to(&candidates, trim_end, playlist_end, total_duration)))
            })
            .await
    }

    /// The last position a cut can still land a segment on.
    ///
    /// For a stream copy that is the last keyframe: the segment muxer cuts at the first keyframe
    /// at or after the requested time, so past the last one there is nothing left to cut at. A
    /// cut landing *on* the last keyframe is the uncertain case — synthetically it still splits,
    /// but the file this was found on did not — so it is trimmed too. That costs nothing: the
    /// previous segment simply runs to the end.
    async fn trim_end(&self, file_path: &str, role: StreamRole, total_duration: f64) -> Result<f64, PassError> {
        if role == StreamRole::VideoCopy && !self.candidates_are_synthetic(file_path).await? {
            return Ok(self.get_video_timing(file_path).await?.last_keyframe);
        }
        self.playlist_end(file_path, role, total_duration).await
    }

    /// Where the stream really ends — what the last segment plays to.
    async fn playlist_end(&self, file_path: &str, role: StreamRole, total_duration: f64) -> Result<f64, PassError> {
        if self.candidates_are_synthetic(file_path).await? {
            return Ok(f64::NAN);
        }
        match role {
            StreamRole::VideoCopy | StreamRole::VideoEncode => Ok(self.get_video_timing(file_path).await?.last_packet_end),
            StreamRole::Audio(index) => {
                let ends: Result<Arc<BTreeMap<i32, f64>>, PassError> = self
                    .stream_end_cache
                    .get_or_try_init(file_path, || async {
                        Ok(Arc::new(self.probes.get_stream_ends(file_path, total_duration).await))
                    })
                    .await;
                Ok(ends?.get(&index).copied().unwrap_or(f64::NAN))
            }
            StreamRole::Subtitle => Ok(f64::NAN),
        }
    }

    async fn candidates_are_synthetic(&self, file_path: &str) -> Result<bool, PassError> {
        Ok(self.get_cached_keyframes(file_path).await?.is_empty())
    }

    /// The duration of a file in seconds, asked of ffprobe once.
    pub async fn get_total_duration(&self, file_path: &str) -> Result<f64, PassError> {
        self.duration_cache
            .get_or_try_init(file_path, || async { Ok(self.probes.get_total_duration(file_path).await?) })
            .await
    }

    /// Records that a file has no video stream, so the keyframe probe — an ffprobe that scans
    /// the whole file over the mount only to find no video packets — is skipped everywhere the
    /// cache is consulted (playlist generation and the FFmpeg passes alike).
    pub fn seed_audio_only_keyframes(&self, file_path: &str) {
        self.keyframe_cache.put_if_absent(file_path, Arc::new(Vec::new()));
    }

    /// Seeds the duration cache from an already-known value (the database), avoiding an ffprobe.
    pub fn seed_duration(&self, file_path: &str, seconds: f64) {
        self.duration_cache.put_if_absent(file_path, seconds);
    }

    pub(super) async fn get_source_timing(&self, file_path: &str) -> Result<Arc<SourceTiming>, PassError> {
        self.source_timing_cache
            .get_or_try_init(file_path, || async { Ok(Arc::new(self.probes.get_source_timing(file_path).await?)) })
            .await
    }

    /// The first packet of an audio stream, asked once per stream.
    pub(super) async fn first_audio_packet(&self, file_path: &str, stream_index: i32) -> Result<f64, PassError> {
        self.first_audio_packet_cache
            .get_or_try_init(&format!("{file_path}|{stream_index}"), || async {
                Ok(self.probes.first_packet_at_or_after(file_path, stream_index, -1.0).await?)
            })
            .await
    }

    /// What brings the colours of this file back to those of an ordinary screen; `None` for a
    /// file that is not HDR, and on a server whose FFmpeg cannot do it.
    pub(super) async fn tone_map_of(&self, input_path: &str) -> Result<Option<String>, PassError> {
        let transfer: Option<String> = self
            .color_transfer_cache
            .get_or_try_init(input_path, || async {
                Ok::<_, PassError>(self.probes.get_color_transfer(input_path).await?)
            })
            .await?;
        let Some(filter) = tone_map::filter_for(transfer.as_deref()) else { return Ok(None) };
        for needed in tone_map::NEEDED_FILTERS {
            let ffmpeg = self.ffmpeg.clone();
            let has_filter = tokio::task::spawn_blocking(move || ffmpeg.has_filter(needed)).await.unwrap_or(false);
            if !has_filter {
                warn!("This FFmpeg has no {needed} filter: the HDR colours of {input_path} will look washed out");
                return Ok(None);
            }
        }
        Ok(Some(filter))
    }

    fn audio_may_start_halfway(&self) -> bool {
        self.settings.seek_start == SeekStart::All
    }

    /// The range an audio pass really works on: with `seek-start` set to `video` the audio
    /// stays on the timeline range passes share, but always starts at zero.
    pub(super) fn audio_range(&self, range: super::PassRange) -> super::PassRange {
        if self.audio_may_start_halfway() { range } else { super::PassRange::whole() }
    }

    /// Whether a pass of this kind over this file may begin at another segment than the first.
    pub async fn may_start_halfway(&self, input_path: &str, cache_dir: &Path, audio: bool) -> Result<bool, PassError> {
        Ok((!audio || self.audio_may_start_halfway()) && self.is_seekable(input_path, cache_dir).await?)
    }

    /// Whether passes over this file may begin halfway — and, with that, whether its passes use
    /// the unshifted timeline of [`SeekRecipe`](crate::SeekRecipe) at all.
    ///
    /// Deliberately narrow. The recipes were verified on Matroska and MP4, on files that start
    /// at zero with every audio track beginning inside the first segment; MPEG-TS sources seek
    /// and report their start differently. Anything else keeps the from-zero pass it always had.
    pub async fn is_seekable(&self, input_path: &str, cache_dir: &Path) -> Result<bool, PassError> {
        if self.settings.seek_start == SeekStart::Off
            || !self.ffmpeg_supports_seek_recipes().await
            || cache_dir.join(LEGACY_TIMING_MARKER).exists()
        {
            return Ok(false);
        }
        let keyframes = self.get_cached_keyframes(input_path).await?;
        if keyframes.is_empty() {
            return Ok(false); // audio-only: short, and a from-zero copy is nearly free
        }
        let timing = match self.get_source_timing(input_path).await {
            Ok(timing) => timing,
            Err(error) => {
                debug!("Could not probe the start times of {input_path}: {error}");
                return Ok(false);
            }
        };
        if !timing.starts_at_zero() || !timing.is_seekable_container() {
            return Ok(false);
        }
        let first_cut = match keyframes.get(1) {
            Some(second) => *second,
            None => self.get_total_duration(input_path).await?,
        };
        Ok(timing.audio_starts.iter().all(|start| *start < first_cut - 0.5))
    }

    /// Range passes rest on details of how FFmpeg numbers its timestamps, and those changed
    /// between releases: on 6.1 a re-encoded video pass from halfway sits 37 ms beside the pass
    /// from zero. The version check at startup keeps the server from starting on such an FFmpeg;
    /// this is what holds when that check was switched off: every pass starts at zero.
    async fn ffmpeg_supports_seek_recipes(&self) -> bool {
        if let Some(known) = self.seek_recipes_supported.get() {
            return *known;
        }
        let ffmpeg = self.ffmpeg.clone();
        let major = tokio::task::spawn_blocking(move || ffmpeg.major_version()).await.unwrap_or(-1);
        let supported = major >= MIN_SEEK_FFMPEG_MAJOR;
        if self.seek_recipes_supported.set(supported).is_ok() && !supported && self.settings.seek_start != SeekStart::Off {
            let found = if major < 0 { "of an unknown version".to_string() } else { major.to_string() };
            warn!(
                "FFmpeg {found} found; passes that begin halfway a file need FFmpeg {MIN_SEEK_FFMPEG_MAJOR} or newer. \
                 Every pass starts at the beginning of the file until it is upgraded."
            );
        }
        supported
    }
}
