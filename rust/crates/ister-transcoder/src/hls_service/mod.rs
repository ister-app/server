//! The requesting side of HLS: playlists, and the segments a player asks for.
//!
//! Playlist generation is triggered by a `TRANSCODE_REQUESTED` event. Individual FFmpeg passes
//! are started lazily: a request for a segment that is not there sends a
//! `TRANSCODE_PASS_REQUESTED` event; whoever consumes it calls [`HlsService::start_pass`], which
//! hands the pass to [`HlsTranscodeService`]. All generated files are cached under
//! `<tmp-dir>/<mediaFileId>/`.
//!
//! The endpoints behind this service wait for files for up to two minutes. Every read of the
//! database is therefore a few short statements whose rows are copied out; the sends, the
//! ffmpeg/ffprobe work and the waiting happen without a connection.

mod generate;
mod language;
mod passes;
mod seams;
mod segments;

#[cfg(test)]
mod range_playback_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod viewer_demand_tests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ister_node::{MediaFileInputResolver, TransferError};
use ister_storage::StorageError;
use ister_wire::enums::EventType;
use ister_wire::messages::TranscodeRequestedData;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::audio_quality::UnknownAudioQuality;
use crate::burn_in::BurnLabelError;
use crate::master_request::AC3;
use crate::pass_filter::PassFilter;
use crate::playback_subtitles::{PlaybackSubtitleError, PlaybackSubtitles, SubtitleRequestError};
use crate::playlist::{self, PlaylistError};
use crate::range_planner::RangePlanner;
use crate::segment_upload::SegmentUploadCoordinator;
use crate::settings::TranscoderSettings;
use crate::shared_tmp::{MasterPlaylistError, SharedTmpReadThrough};
use crate::transcode_service::{HlsTranscodeService, PassError};
use crate::video_quality::UnknownVideoQuality;
use crate::viewer_demand::ViewerDemand;
use crate::{MasterRequest, Stream, StreamCodecType, VideoQuality, hls_codecs};

pub use seams::{MediaFileLookup, MediaFileView, PgMediaFiles, QueueInspector, TranscodeEvents};

const EXT_M3U8: &str = ".m3u8";
const EXT_X_MEDIA: &str = "#EXT-X-MEDIA";
const EXT_X_STREAM_INF: &str = "#EXT-X-STREAM-INF";
const STREAM_VIDEO_PREFIX: &str = "stream_video_";
const STREAM_AUDIO_PREFIX: &str = "stream_audio_";
const SEG_VIDEO_PREFIX: &str = "seg_video_";
const SEG_AUDIO_PREFIX: &str = "seg_audio_";
const PASS_CATEGORY_VIDEO: &str = "video";
const PASS_CATEGORY_AUDIO: &str = "audio";

/// Why a request to the HLS service came to nothing. [`HlsError::http_status`] is what a client
/// is told.
#[derive(Debug, thiserror::Error)]
pub enum HlsError {
    /// There is no such media file, stream or subtitle file.
    #[error("{0}")]
    NotFound(String),
    /// The request names something that cannot be: a playlist or quality that does not exist, a
    /// stream that is no subtitle of the file.
    #[error("{0}")]
    BadRequest(String),
    /// The request is right, but this node's FFmpeg cannot draw that kind of subtitle. Asking
    /// again changes nothing.
    #[error("{0}")]
    BurnInUnavailable(String),
    /// A segment that a completed rendition does not have, and never will. Not worth a retry,
    /// unlike [`HlsError::Unavailable`].
    #[error("{0}")]
    SegmentUnavailable(String),
    /// Not there (yet): a timeout, a failed pass, a file that could not be read or written. The
    /// same request may succeed later.
    #[error("{0}")]
    Unavailable(String),
    /// Something that should not happen: a file without keyframes, a broker or database that
    /// fails, a message that lacks what every sender fills in.
    #[error("{0}")]
    Internal(String),
}

impl HlsError {
    /// The HTTP status a client gets for this error.
    pub fn http_status(&self) -> u16 {
        match self {
            Self::NotFound(_) | Self::SegmentUnavailable(_) => 404,
            Self::BadRequest(_) => 400,
            Self::BurnInUnavailable(_) => 409,
            Self::Unavailable(_) => 503,
            Self::Internal(_) => 500,
        }
    }
}

impl From<std::io::Error> for HlsError {
    fn from(error: std::io::Error) -> Self {
        Self::Unavailable(error.to_string())
    }
}

impl From<PassError> for HlsError {
    fn from(error: PassError) -> Self {
        Self::Internal(error.to_string())
    }
}

impl From<StorageError> for HlsError {
    fn from(error: StorageError) -> Self {
        Self::Internal(error.to_string())
    }
}

impl From<sqlx::Error> for HlsError {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

impl From<TransferError> for HlsError {
    fn from(error: TransferError) -> Self {
        Self::Unavailable(error.to_string())
    }
}

impl From<MasterPlaylistError> for HlsError {
    fn from(error: MasterPlaylistError) -> Self {
        Self::Unavailable(error.to_string())
    }
}

impl From<PlaylistError> for HlsError {
    fn from(error: PlaylistError) -> Self {
        match error {
            PlaylistError::UnknownStreamFilename(_) => Self::BadRequest(error.to_string()),
            PlaylistError::NoAudioIndex(_) | PlaylistError::NoKeyframes => Self::Internal(error.to_string()),
        }
    }
}

impl From<UnknownVideoQuality> for HlsError {
    fn from(error: UnknownVideoQuality) -> Self {
        Self::BadRequest(error.to_string())
    }
}

impl From<UnknownAudioQuality> for HlsError {
    fn from(error: UnknownAudioQuality) -> Self {
        Self::BadRequest(error.to_string())
    }
}

impl From<BurnLabelError> for HlsError {
    fn from(error: BurnLabelError) -> Self {
        Self::BadRequest(error.to_string())
    }
}

impl From<SubtitleRequestError> for HlsError {
    fn from(error: SubtitleRequestError) -> Self {
        match error {
            SubtitleRequestError::BurnInUnavailable(_) => Self::BurnInUnavailable(error.to_string()),
            SubtitleRequestError::BadFileName(_) | SubtitleRequestError::NotASubtitle { .. } => {
                Self::BadRequest(error.to_string())
            }
        }
    }
}

impl From<PlaybackSubtitleError> for HlsError {
    fn from(error: PlaybackSubtitleError) -> Self {
        match error {
            PlaybackSubtitleError::Request(request) => request.into(),
            PlaybackSubtitleError::NotABitmapFile(_) => Self::BadRequest(error.to_string()),
            PlaybackSubtitleError::NotFound(message) => Self::NotFound(message),
            PlaybackSubtitleError::Subtitle(_) | PlaybackSubtitleError::Transfer(_) | PlaybackSubtitleError::Io(_) => {
                Self::Unavailable(error.to_string())
            }
            PlaybackSubtitleError::Grid(_)
            | PlaybackSubtitleError::Storage(_)
            | PlaybackSubtitleError::BurnInFetch { .. }
            | PlaybackSubtitleError::Database(_) => Self::Internal(error.to_string()),
        }
    }
}

/// What a pre-transcode of one media file asked for, so its remaining passes can be resumed.
#[derive(Debug, Clone)]
struct PreTranscodeRequest {
    direct: bool,
    transcode: bool,
    filter: PassFilter,
    resume_milliseconds: Option<i64>,
}

/// Coordinates playlist building, transcoding and subtitle handling for the files that are
/// being played. Used behind an [`Arc`].
pub struct HlsService {
    subtitles: Arc<PlaybackSubtitles>,
    transcode: Arc<HlsTranscodeService>,
    media_files: Arc<dyn MediaFileLookup>,
    events: Arc<dyn TranscodeEvents>,
    input_resolver: Arc<MediaFileInputResolver>,
    queues: Arc<dyn QueueInspector>,
    uploads: Arc<SegmentUploadCoordinator>,
    shared_tmp: Arc<SharedTmpReadThrough>,

    tmp_dir: PathBuf,
    /// How long a viewer waits for a running pass to reach their segment before one is started
    /// right there.
    seek_wait: Duration,
    segment_timeout: Duration,
    master_playlist_timeout: Duration,

    /// One planner per rendition: which passes this node asked for, and how fast their segments
    /// arrive.
    planners: Mutex<HashMap<String, Arc<RangePlanner>>>,
    /// Per rendition, when a served segment next makes this node look at what lies ahead of it.
    next_look_ahead: Mutex<HashMap<String, i64>>,
    /// Optional: without it passes are never held back, and there is nothing to look ahead for.
    viewer_demand: Mutex<Option<Arc<ViewerDemand>>>,
    /// Per-file locks for on-demand binary generation.
    binary_generation_locks: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
    /// The master playlists being generated right now. A viewer that waits re-sends its
    /// `TRANSCODE_REQUESTED` after half the timeout, so while one generation is slow (the first
    /// keyframe scan of a big file takes minutes) its duplicates would occupy every other
    /// consumer of the transcode queues — and with them every other file's playback start.
    masters_in_generation: Mutex<HashSet<PathBuf>>,
    /// One lock per media file for replacing a stream playlist.
    playlist_publish_locks: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    /// The pre-transcode request per file being warmed up; removed once every pass is done.
    pre_transcode_requests: Mutex<HashMap<Uuid, PreTranscodeRequest>>,
}

/// Every map is whole after each statement that touches it, so what a panicked holder left
/// behind is as good as any.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_millis() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

/// Serving a file counts as use: its modification time is what the cache cleanup goes by.
fn touch(file: &Path) -> std::io::Result<()> {
    // Opened for writing: a file opened to be read may not have its times set everywhere.
    std::fs::File::options().write(true).open(file)?.set_modified(SystemTime::now())
}

/// A cached master is only served when it has stream entries and carries the current
/// [`playlist::MASTER_TAG`]; anything older is regenerated, so a bump of that tag repairs every
/// cache directory on its next request.
fn is_current_master(cached: &str) -> bool {
    has_stream_entries(cached) && cached.contains(playlist::MASTER_TAG)
}

fn has_stream_entries(master: &str) -> bool {
    master.contains(EXT_X_MEDIA) || master.contains(EXT_X_STREAM_INF)
}

/// Whether a cached playlist was written with the current grid generation. One from before is
/// treated as absent and regenerated — otherwise a directory cached while playlists could
/// over-promise keeps serving that promise.
fn is_current_playlist(cache_file: &Path) -> std::io::Result<bool> {
    Ok(cache_file.exists() && std::fs::read_to_string(cache_file)?.contains(playlist::GRID_TAG))
}

fn has_audio_stream(streams: &[Stream], stream_id: Option<Uuid>) -> bool {
    let Some(stream_id) = stream_id else { return true };
    streams.iter().any(|stream| stream.codec_type == StreamCodecType::Audio && stream.id == stream_id)
}

/// A file counts as audio-only when it has been analyzed (stream rows exist) and none of the
/// streams is video. A file that is not analyzed (no stream rows) is NOT audio-only: its probes
/// must still run.
fn is_audio_only(streams: &[Stream]) -> bool {
    !streams.is_empty() && !streams.iter().any(playlist::is_real_video_stream)
}

/// The sample entry the video of a file gets in fragmented MP4, or `None` when it cannot be
/// served that way.
fn fmp4_tag_of(streams: &[Stream]) -> Option<&'static str> {
    streams.iter().find(|stream| playlist::is_real_video_stream(stream)).and_then(hls_codecs::fmp4_tag)
}

impl HlsService {
    /// The service over its collaborators; `settings` gives the tmp root (`tmp_dir`) and the
    /// three waits (`seek_wait`, `segment_timeout`, `master_playlist_timeout`).
    ///
    /// [`HlsService::register_background_pass_resume`] is to be called once on the result.
    #[allow(clippy::too_many_arguments)] // wiring, one collaborator per concern
    pub fn new(
        subtitles: Arc<PlaybackSubtitles>,
        transcode: Arc<HlsTranscodeService>,
        media_files: Arc<dyn MediaFileLookup>,
        events: Arc<dyn TranscodeEvents>,
        input_resolver: Arc<MediaFileInputResolver>,
        queues: Arc<dyn QueueInspector>,
        uploads: Arc<SegmentUploadCoordinator>,
        shared_tmp: Arc<SharedTmpReadThrough>,
        settings: &TranscoderSettings,
    ) -> Arc<Self> {
        Arc::new(Self {
            subtitles,
            transcode,
            media_files,
            events,
            input_resolver,
            queues,
            uploads,
            shared_tmp,
            tmp_dir: settings.tmp_dir.clone(),
            seek_wait: settings.seek_wait,
            segment_timeout: settings.segment_timeout,
            master_playlist_timeout: settings.master_playlist_timeout,
            planners: Mutex::default(),
            next_look_ahead: Mutex::default(),
            viewer_demand: Mutex::default(),
            binary_generation_locks: Mutex::default(),
            masters_in_generation: Mutex::default(),
            playlist_publish_locks: Mutex::default(),
            pre_transcode_requests: Mutex::default(),
        })
    }

    /// Optional: without it passes are never held back, and there is nothing to look ahead for.
    pub fn set_viewer_demand(&self, viewer_demand: Arc<ViewerDemand>) {
        *locked(&self.viewer_demand) = Some(viewer_demand);
    }

    fn viewer_demand(&self) -> Option<Arc<ViewerDemand>> {
        locked(&self.viewer_demand).clone()
    }

    /// Makes the transcode service tell this service of every background pass that finished (so
    /// the next pending pass of the same file is started) and of every playlist it rewrote (so
    /// that reaches the node that serves the file). To be called once, after construction.
    pub fn register_background_pass_resume(self: &Arc<Self>) {
        let service = Arc::downgrade(self);
        self.transcode.set_background_pass_finished_listener(Arc::new(move |media_file_id| {
            let service = service.clone();
            Box::pin(async move {
                if let Some(service) = service.upgrade() {
                    service.start_next_pending_pass(media_file_id).await;
                }
            })
        }));
        let service = Arc::downgrade(self);
        self.transcode.set_playlist_rewritten_listener(Arc::new(move |playlist| {
            let service = service.clone();
            Box::pin(async move {
                if let Some(service) = service.upgrade() {
                    service.reupload_playlist_if_remote(&playlist).await;
                }
            })
        }));
    }

    /// A playlist that was corrected after its pass must reach the source node too, or that
    /// node keeps serving the version promising a segment nobody has.
    async fn reupload_playlist_if_remote(&self, playlist: &Path) {
        let reupload = async {
            let media_file_id = playlist
                .parent()
                .and_then(Path::file_name)
                .and_then(|name| Uuid::parse_str(&name.to_string_lossy()).ok())
                .ok_or_else(|| "not in the directory of a media file".to_string())?;
            let view = self.media_files.find(media_file_id).await.map_err(|error| error.to_string())?;
            let Some(view) = view else { return Ok(()) };
            let target =
                self.uploads.upload_target(&view.directory, media_file_id).await.map_err(|error| error.to_string())?;
            let Some(target) = target else { return Ok(()) };
            target.upload(media_file_id, playlist).await.map_err(|error| error.to_string())
        };
        let outcome: Result<(), String> = reupload.await;
        if let Err(error) = outcome {
            warn!("Could not re-upload corrected playlist {}: {error}", playlist.display());
        }
    }

    // ========== Master playlist ==========

    /// The master playlist a player asked for, from the cache or generated.
    ///
    /// On a cache miss a `TRANSCODE_REQUESTED` event is sent to the queue of the file's
    /// directory, and the playlist is waited for until whoever consumes that has written it
    /// (for at most `master_playlist_timeout`, with the event sent once more halfway).
    ///
    /// Errors: [`HlsError::NotFound`] for a media file that does not exist,
    /// [`HlsError::BadRequest`] when the subtitle to burn in is not one of this media file,
    /// [`HlsError::BurnInUnavailable`] when this node's FFmpeg cannot draw that subtitle,
    /// [`HlsError::Unavailable`] for a file that is not analyzed yet, whose directory no node
    /// transcodes for, or whose playlist did not come in time.
    pub async fn get_master_playlist(&self, media_file_id: Uuid, wanted: &MasterRequest) -> Result<String, HlsError> {
        let mut wanted = wanted.clone();
        loop {
            let cache_file = self.cache_dir(media_file_id).join(wanted.cache_filename());

            self.shared_tmp.sync_from_shared(media_file_id, &cache_file).await;
            if cache_file.exists() {
                let cached = std::fs::read_to_string(&cache_file)?;
                if is_current_master(&cached) {
                    touch(&cache_file)?;
                    return Ok(cached);
                }
                warn!(
                    "Stale master playlist cache for {media_file_id} (no stream entries or old generation), deleting and regenerating"
                );
                std::fs::remove_file(&cache_file)?;
            }

            let view = self.media_file(media_file_id).await?;
            if view.streams.is_empty() {
                return Err(HlsError::Unavailable(format!(
                    "Media file not yet analyzed, no stream entries for: {media_file_id}"
                )));
            }
            self.subtitles.require_burnable(media_file_id, &view.streams, wanted.burn_subtitle)?;
            if !has_audio_stream(&view.streams, wanted.default_audio) {
                // An id from before the file was analyzed again: it plays, from its first track.
                debug!(
                    "Stream {:?} is not an audio stream of {media_file_id}, the first one is the default",
                    wanted.default_audio
                );
                wanted.default_audio = None;
                continue;
            }
            let directory_name = view.directory.name.as_str();
            self.require_transcode_queue(directory_name, media_file_id).await?;
            debug!(
                "Master playlist cache miss for {media_file_id}, sending TRANSCODE_REQUESTED to directory queue {directory_name}"
            );

            let request = TranscodeRequestedData {
                event_type: Some(EventType::TranscodeRequested),
                media_file_id: Some(media_file_id),
                direct: Some(wanted.direct),
                transcode: Some(wanted.transcode),
                subtitle_format: Some(wanted.subtitle_format),
                copy_audio: Some(wanted.copy_audio),
                convert_audio: Some(wanted.convert_audio),
                convert_audio_to: wanted.convert_to_ac3.then(|| AC3.to_string()),
                fmp4: Some(wanted.fmp4),
                fmp4_audio: Some(wanted.fmp4_audio),
                max_height: if wanted.full_hd { VideoQuality::Q1080p.height() } else { None },
                burn_subtitle_stream_id: wanted.burn_subtitle,
                default_audio_stream_id: wanted.default_audio,
                requesting_node_url: Some(self.uploads.own_url().to_string()),
                ..TranscodeRequestedData::default()
            };
            self.send_transcode_requested(&request, directory_name).await?;

            let half = self.master_playlist_timeout / 2;
            return match self.shared_tmp.wait_for_master_playlist(media_file_id, &cache_file, half).await {
                Ok(master) => Ok(master),
                Err(_) => {
                    // The event may have been lost or dead-lettered; it is sent once more
                    // before giving up.
                    warn!("Master playlist for {media_file_id} not produced in time, re-sending TRANSCODE_REQUESTED once");
                    self.send_transcode_requested(&request, directory_name).await?;
                    Ok(self.shared_tmp.wait_for_master_playlist(media_file_id, &cache_file, half).await?)
                }
            };
        }
    }

    async fn send_transcode_requested(&self, request: &TranscodeRequestedData, directory_name: &str) -> Result<(), HlsError> {
        self.events
            .send_transcode_requested(request.clone(), directory_name)
            .await
            .map_err(|error| HlsError::Internal(format!("Could not send TRANSCODE_REQUESTED: {error:#}")))
    }

    /// Transcode events are published to the default exchange with the queue name as routing
    /// key, so a message for a queue no node declared is discarded by the broker without a
    /// trace. Rather than keeping a request waiting for the full master-playlist timeout for a
    /// playlist that can never arrive, it fails at once when the target queue does not exist.
    async fn require_transcode_queue(&self, directory_name: &str, media_file_id: Uuid) -> Result<(), HlsError> {
        let queue = EventType::TranscodeRequested
            .scoped_queue(directory_name)
            .ok_or_else(|| HlsError::Internal("TRANSCODE_REQUESTED has no queue".to_string()))?;
        let exists = self
            .queues
            .queue_exists(&queue)
            .await
            .map_err(|error| HlsError::Internal(format!("Could not ask the broker about queue {queue}: {error:#}")))?;
        if exists {
            return Ok(());
        }
        Err(HlsError::Unavailable(format!(
            "No transcoder is listening on queue {queue} for media file {media_file_id}; its directory is not served by any node"
        )))
    }

    // ========== Stream playlists ==========

    /// The (cached) playlist of one rendition. The filename determines the type:
    /// `stream_video_*`, `stream_audio_*` or `stream_sub_*`; any other is [`HlsError::BadRequest`].
    pub async fn get_stream_playlist(&self, media_file_id: Uuid, stream_filename: &str) -> Result<String, HlsError> {
        let cache_file = self.cache_dir(media_file_id).join(stream_filename);
        self.shared_tmp.sync_from_shared(media_file_id, &cache_file).await;
        if is_current_playlist(&cache_file)? {
            touch(&cache_file)?;
            return Ok(std::fs::read_to_string(&cache_file)?);
        }
        let view = self.media_file(media_file_id).await?;
        let file_path = self.resolve_input_path(&view).await?;
        self.seed_probe_caches_for_audio_only(&file_path, &view);
        // The grid is trimmed to where this particular stream ends, and the pass is started
        // from the very same call — so the playlist can only advertise segments FFmpeg will
        // write. Audio-only files have no keyframes; the grid falls back to a synthetic one
        // that the pass uses too.
        let role = playlist::role_of(stream_filename)?;
        let grid = self.transcode.grid_for(&file_path, role).await?;
        if let Some(cache_dir) = cache_file.parent() {
            std::fs::create_dir_all(cache_dir)?;
        }
        let built = playlist::build_stream_playlist(stream_filename, &grid.starts, grid.end)?;
        let content = self.seek_tagged(&file_path, &cache_file, built).await?;
        self.publish_stream_playlist(media_file_id, &cache_file, &content).await?;
        Ok(content)
    }

    // ========== Subtitles ==========

    /// The content of a WebVTT subtitle segment, see [`PlaybackSubtitles::segment`].
    pub async fn get_subtitle_segment(&self, media_file_id: Uuid, segment_filename: &str) -> Result<String, HlsError> {
        Ok(self.subtitles.segment(media_file_id, segment_filename).await?)
    }

    /// The path of a whole subtitle as SRT, see [`PlaybackSubtitles::srt`].
    pub async fn get_srt_subtitle(&self, media_file_id: Uuid, filename: &str) -> Result<PathBuf, HlsError> {
        Ok(self.subtitles.srt(media_file_id, filename).await?)
    }

    /// The path of the index or a sprite sheet of a bitmap subtitle, see
    /// [`PlaybackSubtitles::bitmap_file`].
    pub async fn get_bitmap_subtitle_file(&self, media_file_id: Uuid, file_name: &str) -> Result<PathBuf, HlsError> {
        Ok(self.subtitles.bitmap_file(media_file_id, file_name).await?)
    }

    // ========== Shared helpers ==========

    async fn media_file(&self, media_file_id: Uuid) -> Result<MediaFileView, HlsError> {
        self.media_files
            .find(media_file_id)
            .await?
            .ok_or_else(|| HlsError::NotFound(format!("No media file {media_file_id}")))
    }

    /// What FFmpeg and ffprobe are given as the input for this file; it is made known to the
    /// transcode service as this file's, so the scan of its packets is kept.
    async fn resolve_input_path(&self, view: &MediaFileView) -> Result<String, HlsError> {
        let path = self.input_resolver.resolve(&view.directory, view.media_file.id, &view.media_file.path).await?;
        self.transcode.register_source(&path, view.media_file.id, view.media_file.size);
        Ok(path)
    }

    /// Audio-only files need no ffprobe at all: the keyframe probe scans the whole file over the
    /// mount only to find no video packets, and the duration is already in the database from
    /// analysis. Seeding both caches here also keeps the later FFmpeg passes probe-free.
    fn seed_probe_caches_for_audio_only(&self, file_path: &str, view: &MediaFileView) {
        if !is_audio_only(&view.streams) {
            return;
        }
        self.transcode.seed_audio_only_keyframes(file_path);
        let duration_in_milliseconds = view.media_file.duration_in_milliseconds.unwrap_or(0);
        if duration_in_milliseconds > 0 {
            self.transcode.seed_duration(file_path, duration_in_milliseconds as f64 / 1000.0);
        }
    }

    fn cache_dir(&self, media_file_id: Uuid) -> PathBuf {
        self.tmp_dir.join(media_file_id.to_string())
    }

    /// Makes the next served segment look ahead again, whatever was looked at a moment ago.
    #[cfg(test)]
    pub(crate) fn reset_look_ahead(&self) {
        locked(&self.next_look_ahead).clear();
    }
}
