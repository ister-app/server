//! The FFmpeg passes behind every rendition: who may run when, what each one is told, and what
//! it leaves in the cache directory.
//!
//! A/V sync strategy: instead of one FFmpeg process per segment (which resets the AAC encoder
//! and causes ~21 ms of drift per segment boundary), a quality level is produced by continuous
//! FFmpeg passes using `-f segment`. A pass does not have to begin at the start of the file:
//! [`SeekRecipe`](crate::SeekRecipe) makes one that starts at segment `k` write exactly what a
//! pass from zero would have, so a viewer who resumes halfway gets a pass that begins where they
//! are, and the segments stay shared between viewers.
//!
//! Every pass writes into its own [`PassWorkDir`](crate::pass_work_dir::PassWorkDir); a segment
//! only appears in the cache directory once FFmpeg has closed it. Requests either find the file
//! there (cache hit) or poll until a pass has delivered it.

pub mod arguments;
mod passes;
pub mod playlist_state;
mod retention;
pub mod seams;
mod slots;
mod sources;

#[cfg(test)]
mod burn_in_tests;
#[cfg(test)]
mod fmp4_tests;
#[cfg(test)]
mod seek_tests;
#[cfg(test)]
mod segment_boundary_tests;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tone_map_tests;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::{Semaphore, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::burn_in;
use crate::ffprobe::{FfprobeError, SourceTiming, VideoTiming};
use crate::playlist::FMP4_LABEL;
use crate::settings::TranscoderSettings;
use crate::viewer_demand::ViewerDemand;
use crate::{AudioQuality, SegmentGrid, VideoQuality};

pub use passes::Fmp4Head;
pub use seams::{FfmpegRun, FfmpegRunner, GridStore, Probes, ProcessFfmpeg};
use sources::AsyncCache;

/// Marker in a cache dir: this file's passes fell back to starting at zero.
pub const LEGACY_TIMING_MARKER: &str = "legacy_timing";

/// Marker file written once a rendition is complete: `done_<segmentPrefix>`.
pub const DONE_MARKER_PREFIX: &str = "done_";

/// Separates a rendition from the segment a range pass starts at: `<id>_video_720p@42`.
pub const RANGE_SEPARATOR: char = '@';

/// Per-cache-dir file holding the epoch-millis timestamp until which the dir must be kept.
pub const KEEP_UNTIL_FILE: &str = "keep_until";

/// How many ended passes are remembered; they are for "what just happened", the log has the rest.
pub const ENDED_CAPACITY: usize = 20;

/// How long a pass keeps running after the last request it was the nearest pass for, once
/// another pass is wanted more.
pub const ABANDON_MS: i64 = 15_000;

/// The FFmpeg release the seek recipes were established on; older ones time a pass from halfway
/// differently.
pub const MIN_SEEK_FFMPEG_MAJOR: i32 = ister_core::ffmpeg::MIN_MAJOR_VERSION;

/// When the cache cleanup runs ([`HlsTranscodeService::cleanup_old_files`]): every quarter of an
/// hour, as a six-field cron expression.
pub const CLEANUP_CRON: &str = "0 */15 * * * *";

const VIDEO_RENDITION: &str = "video_";
const AUDIO_RENDITION: &str = "audio_";

/// Why a pass, or a question about a file, came to nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PassError {
    /// A pass that started halfway did not land where its recipe said it would. The file has
    /// been switched to passes from zero by the time this is returned.
    #[error("{0}")]
    Timing(String),
    /// FFmpeg or ffprobe failed, stalled or ran out of time, or a file could not be written.
    #[error("{0}")]
    Failed(String),
    /// The pass was interrupted: preempted by other work, or the service is shutting down.
    #[error("Interrupted during FFmpeg run: {0}")]
    Interrupted(String),
    /// A background pass that found no capacity; nothing ran.
    #[error("Background pass dropped: {0}")]
    Dropped(String),
}

impl From<FfprobeError> for PassError {
    fn from(error: FfprobeError) -> Self {
        Self::Failed(error.to_string())
    }
}

/// Which stretch of a rendition a pass is asked to produce: segments `[start, end_exclusive)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassRange {
    pub start: i32,
    pub end_exclusive: i32,
}

impl PassRange {
    /// The whole rendition.
    pub fn whole() -> Self {
        Self { start: 0, end_exclusive: i32::MAX }
    }

    /// From the optional fields of a pass request; absent means "from the start" / "to the end".
    pub fn of(start: Option<i32>, end_exclusive: Option<i32>) -> Self {
        Self { start: start.map_or(0, |start| start.max(0)), end_exclusive: end_exclusive.unwrap_or(i32::MAX) }
    }

    /// From segment `start` to the end of the rendition.
    pub fn from(start: i32) -> Self {
        Self { start, end_exclusive: i32::MAX }
    }
}

/// What a burned-in pass draws into the picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BurnInRequest {
    /// The subtitle.
    pub source: burn_in::Source,
    /// The readable SRT of an external subtitle on this node; `None` for an embedded stream.
    pub external_srt: Option<PathBuf>,
}

/// How a pass came to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EndOutcome {
    /// It wrote what it was asked for: to the end of the file, of its range, or up to a segment
    /// that was there.
    Finished,
    /// It was stopped because nobody needed its output any more.
    Stopped,
    /// It was interrupted to make room for other work.
    Preempted,
    /// FFmpeg failed, stalled or ran out of time.
    Failed,
}

impl EndOutcome {
    /// The name other nodes and the clients know the outcome by.
    pub fn name(self) -> &'static str {
        match self {
            Self::Finished => "FINISHED",
            Self::Stopped => "STOPPED",
            Self::Preempted => "PREEMPTED",
            Self::Failed => "FAILED",
        }
    }
}

/// One running pass, for status publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningPassView {
    pub generation_key: String,
    pub media_file_id: String,
    pub background: bool,
    pub started_at_millis: i64,
    /// The segment it was asked to begin at.
    pub start_segment: i32,
    /// The highest segment it delivered so far, -1 before its first.
    pub last_segment: i32,
    /// How many it delivered so far.
    pub segments: i32,
}

/// A pass that is over; `first_segment` and `last_segment` are -1 when it delivered nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedPassView {
    pub generation_key: String,
    pub media_file_id: String,
    pub background: bool,
    pub started_at_millis: i64,
    pub ended_at_millis: i64,
    pub start_segment: i32,
    pub first_segment: i32,
    pub last_segment: i32,
    pub segments: i32,
    pub outcome: EndOutcome,
    pub reason: Option<String>,
}

/// File slots and pass threads: in use against available, plus the passes waiting for either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capacity {
    pub file_slots: usize,
    pub file_slots_in_use: usize,
    pub pass_threads: usize,
    pub passes_running: usize,
    pub passes_waiting: usize,
}

/// The outcome of one pass, shared by everybody who waits for it.
///
/// Two handles are the same pass when [`PassHandle::same`] says so; a pass that is started
/// again under the same key gets a new one.
#[derive(Debug, Clone)]
pub struct PassHandle {
    outcome: Arc<watch::Sender<Option<Result<(), PassError>>>>,
}

impl PassHandle {
    pub(crate) fn pending() -> Self {
        Self { outcome: Arc::new(watch::channel(None).0) }
    }

    #[cfg(test)]
    pub(crate) fn completed() -> Self {
        let handle = Self::pending();
        handle.complete(Ok(()));
        handle
    }

    #[cfg(test)]
    pub(crate) fn failed(error: PassError) -> Self {
        let handle = Self::pending();
        handle.complete(Err(error));
        handle
    }

    /// Settles the pass; the first outcome stays.
    pub(crate) fn complete(&self, outcome: Result<(), PassError>) {
        self.outcome.send_if_modified(|current| {
            if current.is_some() {
                return false;
            }
            *current = Some(outcome);
            true
        });
    }

    /// Whether the pass is over, however it ended.
    pub fn is_done(&self) -> bool {
        self.outcome.borrow().is_some()
    }

    /// Whether the pass is over and failed, was preempted or was dropped.
    pub fn is_completed_exceptionally(&self) -> bool {
        matches!(&*self.outcome.borrow(), Some(Err(_)))
    }

    /// How the pass ended, or `None` while it is queued or running.
    pub fn outcome(&self) -> Option<Result<(), PassError>> {
        self.outcome.borrow().clone()
    }

    /// Waits for the pass to be over.
    pub async fn wait(&self) -> Result<(), PassError> {
        let mut outcome = self.outcome.subscribe();
        match outcome.wait_for(Option::is_some).await {
            Ok(settled) => settled.clone().unwrap_or(Ok(())),
            // Cannot happen while this handle holds the sender; a pass nobody can settle is lost.
            Err(_) => Err(PassError::Failed("the pass was abandoned".to_string())),
        }
    }

    /// Whether both handles stand for the same run of a pass.
    pub fn same(&self, other: &PassHandle) -> bool {
        Arc::ptr_eq(&self.outcome, &other.outcome)
    }
}

/// What a pass does once it has a slot and a thread: usually one of the `start_…_pass` methods.
pub type PassStarter = Pin<Box<dyn Future<Output = Result<(), PassError>> + Send + 'static>>;

/// Called with the media file id after each background pass that finished; awaited before the
/// file's slot is given back, so a pass it starts inherits that slot.
pub type BackgroundPassFinishedListener = Arc<dyn Fn(Uuid) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Called with a playlist that was rewritten after a pass, and awaited.
pub type PlaylistRewrittenListener = Arc<dyn Fn(PathBuf) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// What a running pass delivered so far, and why it stopped itself when it did.
#[derive(Debug, Default)]
struct Progress {
    first_segment: Option<i32>,
    last_segment: Option<i32>,
    segments: usize,
    noted: Option<(EndOutcome, String)>,
}

/// Bookkeeping for a pass that is currently executing.
pub(crate) struct RunningPass {
    generation_key: String,
    media_file_id: String,
    background: bool,
    /// Whether it holds a thread of the bounded pool; a copy pass for a viewer does not.
    pooled: bool,
    started_at_millis: i64,
    /// Fires when the pass is to make room; whatever the pass was doing is dropped.
    interrupt: CancellationToken,
    /// False once the pass is finishing: a preemptor can no longer interrupt it. Only changed
    /// under the lock of the service's state.
    interruptible: AtomicBool,
    progress: Mutex<Progress>,
    /// Work the pass left behind when it was interrupted (its work directory being removed);
    /// the slot of the file is only given back when that is done.
    cleanup: Mutex<Vec<JoinHandle<()>>>,
}

tokio::task_local! {
    /// The pass the current task is executing; lets the pass loop report into its bookkeeping.
    static CURRENT_PASS: Arc<RunningPass>;
}

fn current_pass() -> Option<Arc<RunningPass>> {
    CURRENT_PASS.try_with(Arc::clone).ok()
}

/// Which media file an input path is, so its keyframe scan can be kept across restarts.
#[derive(Debug, Clone, Copy)]
struct SourceRef {
    media_file_id: Uuid,
    file_size: i64,
}

/// Start index of every running range pass of one rendition, with the time (epoch millis) a
/// viewer last asked for a segment that pass is the nearest one below of.
type RangeStarts = Arc<Mutex<BTreeMap<i32, i64>>>;

/// Everything about who runs and who waits. One lock: every decision reads several of these.
#[derive(Default)]
struct State {
    /// The pass per generation key (`<mediaFileId>_video_<quality>[@<start>]` or
    /// `<mediaFileId>_audio_<streamIdx>_<quality>[@<start>]`): queued, running or over.
    active_generations: HashMap<String, PassHandle>,
    /// Number of passes per media file id that are queued or running.
    active_passes_per_file: HashMap<String, usize>,
    /// Media file ids that currently hold a file slot.
    files_with_acquired_slot: HashSet<String>,
    /// Media file ids whose slot was acquired under the background budget (preemptable).
    files_with_background_budget: HashSet<String>,
    /// Media file ids preempted in favour of interactive work; queued background passes for
    /// these do not start FFmpeg.
    preempted_files: HashSet<String>,
    /// Generation keys whose running pass was individually preempted.
    preempted_keys: HashSet<String>,
    /// Passes currently executing, by generation key.
    running_passes: HashMap<String, Arc<RunningPass>>,
    /// The passes that ended most recently, newest first.
    recently_ended: VecDeque<EndedPassView>,
}

/// Manages the FFmpeg passes of this node, what they leave on disk, and the cleanup of the HLS
/// cache. Used behind an [`Arc`].
pub struct HlsTranscodeService {
    ffmpeg: Arc<dyn FfmpegRunner>,
    probes: Arc<dyn Probes>,
    settings: TranscoderSettings,

    state: Mutex<State>,
    /// Limits the number of media files being transcoded simultaneously.
    concurrent_file_slots: Semaphore,
    /// Bounds the passes that encode (one pass per quality level).
    ///
    /// The interactive passes that copy a stream do not take part. They cost next to no CPU, so
    /// they are not what `max-concurrent-passes` is there to hold back, and the copied video a
    /// viewer is waiting for must never queue behind the encodes of renditions a player merely
    /// looked at. Their number is bounded by the file slots: a file has a handful of renditions.
    pass_pool: Arc<Semaphore>,
    /// Limits the file slots background work may hold.
    background_file_budget: Semaphore,
    /// Limits the pool places background passes may hold.
    background_pass_budget: Semaphore,
    /// Set once no pass is taken on any more.
    shut_down: AtomicBool,

    /// Start index of every running range pass, per rendition (`<cacheDir>/<segmentPrefix>`).
    /// A pass that reaches the start of another one stops there instead of encoding it twice.
    running_range_starts: Mutex<HashMap<String, RangeStarts>>,

    /// Keyframes per file path, shared between video and audio passes.
    keyframe_cache: AsyncCache<Arc<Vec<f64>>>,
    /// Total duration per file path; the pass timeout is derived from it.
    duration_cache: AsyncCache<f64>,
    /// Video timing (grid + where a copy and a re-encode end) per file path.
    video_timing_cache: AsyncCache<Arc<VideoTiming>>,
    /// Measured stream ends per file path: one probe answers for every stream of the file.
    stream_end_cache: AsyncCache<Arc<BTreeMap<i32, f64>>>,
    /// Segment grids per file path and stream role.
    grid_cache: AsyncCache<Arc<SegmentGrid>>,
    /// Container/stream start times per file path: what decides whether a file can be entered
    /// halfway.
    source_timing_cache: AsyncCache<Arc<SourceTiming>>,
    /// How the colours of a file are to be read, by its path; `None` for one that does not say.
    color_transfer_cache: AsyncCache<Option<String>>,
    /// First packet of an audio stream, by file path and stream index.
    first_audio_packet_cache: AsyncCache<f64>,
    /// The header of a file's video in fragmented MP4, by file path and sample entry.
    fmp4_heads: AsyncCache<Arc<Fmp4Head>>,
    sources: Mutex<HashMap<String, SourceRef>>,
    seek_recipes_supported: OnceLock<bool>,

    keyframe_grid_store: Mutex<Option<Arc<dyn GridStore>>>,
    viewer_demand: Mutex<Option<Arc<ViewerDemand>>>,
    background_pass_finished_listener: Mutex<Option<BackgroundPassFinishedListener>>,
    playlist_rewritten_listener: Mutex<Option<PlaylistRewrittenListener>>,
}

/// What a thread that panicked left behind is as good as any: every map is whole after each
/// statement that touches it.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_millis() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

impl HlsTranscodeService {
    /// The service over an FFmpeg and an ffprobe. Nothing is running yet, so every work
    /// directory found in the tmp root belongs to a pass that died with the last process, and is
    /// removed.
    pub fn new(ffmpeg: Arc<dyn FfmpegRunner>, probes: Arc<dyn Probes>, settings: TranscoderSettings) -> Arc<Self> {
        let service = Arc::new(Self {
            concurrent_file_slots: Semaphore::new(settings.max_concurrent_files),
            pass_pool: Arc::new(Semaphore::new(settings.max_concurrent_passes)),
            background_file_budget: Semaphore::new(settings.max_background_files.min(settings.max_concurrent_files)),
            background_pass_budget: Semaphore::new(settings.max_background_passes.min(settings.max_concurrent_passes)),
            shut_down: AtomicBool::new(false),
            ffmpeg,
            probes,
            settings,
            state: Mutex::default(),
            running_range_starts: Mutex::default(),
            keyframe_cache: AsyncCache::default(),
            duration_cache: AsyncCache::default(),
            video_timing_cache: AsyncCache::default(),
            stream_end_cache: AsyncCache::default(),
            grid_cache: AsyncCache::default(),
            source_timing_cache: AsyncCache::default(),
            color_transfer_cache: AsyncCache::default(),
            first_audio_packet_cache: AsyncCache::default(),
            fmp4_heads: AsyncCache::default(),
            sources: Mutex::default(),
            seek_recipes_supported: OnceLock::new(),
            keyframe_grid_store: Mutex::default(),
            viewer_demand: Mutex::default(),
            background_pass_finished_listener: Mutex::default(),
            playlist_rewritten_listener: Mutex::default(),
        });
        service.discard_leftover_work_dirs();
        service
    }

    /// The configuration this service runs on.
    pub fn settings(&self) -> &TranscoderSettings {
        &self.settings
    }

    /// The cache directory of a media file: `<tmp-dir>/<mediaFileId>`.
    pub fn cache_dir_of(&self, media_file_id: Uuid) -> PathBuf {
        self.settings.tmp_dir.join(media_file_id.to_string())
    }

    fn discard_leftover_work_dirs(&self) {
        // no tmp root yet: nothing to discard
        let Ok(dirs) = std::fs::read_dir(&self.settings.tmp_dir) else { return };
        for dir in dirs.flatten() {
            if dir.path().is_dir() {
                crate::pass_work_dir::discard_leftovers(&dir.path());
            }
        }
    }

    /// Optional: without it an interactive pass runs on whether or not anybody still watches.
    pub fn set_viewer_demand(&self, viewer_demand: Arc<ViewerDemand>) {
        *locked(&self.viewer_demand) = Some(viewer_demand);
    }

    /// Optional: without a store every process scans a file once for itself.
    pub fn set_keyframe_grid_store(&self, store: Arc<dyn GridStore>) {
        *locked(&self.keyframe_grid_store) = Some(store);
    }

    /// Who hears of a background pass that finished, so the next pass of the same file can take
    /// over its budget.
    pub fn set_background_pass_finished_listener(&self, listener: BackgroundPassFinishedListener) {
        *locked(&self.background_pass_finished_listener) = Some(listener);
    }

    /// Who hears of a playlist that was rewritten after a pass (to upload it again).
    pub fn set_playlist_rewritten_listener(&self, listener: PlaylistRewrittenListener) {
        *locked(&self.playlist_rewritten_listener) = Some(listener);
    }

    fn state(&self) -> MutexGuard<'_, State> {
        locked(&self.state)
    }

    fn cache_dir_of_key(&self, generation_key: &str) -> Option<PathBuf> {
        let (media_file_id, _) = generation_key.split_once('_')?;
        Some(self.settings.tmp_dir.join(media_file_id))
    }
}

/// Whether the pass copies its stream: the video as it is (in MPEG-TS or fragmented MP4) or an
/// audio track as it is (likewise). The rare audio track MPEG-TS cannot carry is encoded to AAC
/// under the same name, which is light work as well.
pub fn copies_its_stream(generation_key: &str) -> bool {
    let Some((_, rest)) = generation_key.split_once('_') else { return false };
    let rendition = rendition_of(rest);
    rendition == format!("{VIDEO_RENDITION}{}", VideoQuality::Copy.label())
        || rendition == format!("{VIDEO_RENDITION}{FMP4_LABEL}")
        || (rendition.starts_with(AUDIO_RENDITION)
            && (rendition.ends_with(&format!("_{}", AudioQuality::Copy.label()))
                || rendition.ends_with(&format!("_{}", AudioQuality::CopyFmp4.label()))))
}

/// `<rendition>@<startSegment>` to the start segment; a pass without one begins at zero.
pub fn start_segment_of(pass_key: &str) -> i32 {
    pass_key.split_once(RANGE_SEPARATOR).and_then(|(_, start)| start.parse().ok()).unwrap_or(0)
}

/// `<mediaFileId>_video_<label>` / `<mediaFileId>_audio_<idx>_<label>` to its segment prefix;
/// `None` for a key that is not one of a pass.
pub fn segment_prefix_of(generation_key: &str) -> Option<String> {
    let (_, rest) = generation_key.split_once('_')?;
    let rest = rendition_of(rest);
    (rest.starts_with(VIDEO_RENDITION) || rest.starts_with(AUDIO_RENDITION)).then(|| format!("seg_{rest}_"))
}

/// A pass key without its `@<startSegment>` suffix: the rendition it works on.
pub fn rendition_of(pass_key: &str) -> &str {
    pass_key.split_once(RANGE_SEPARATOR).map_or(pass_key, |(rendition, _)| rendition)
}

/// The key of a pass over `rendition` that starts at `start_segment`.
pub fn pass_key_for(rendition: &str, start_segment: i32) -> String {
    if start_segment <= 0 { rendition.to_string() } else { format!("{rendition}{RANGE_SEPARATOR}{start_segment}") }
}

fn range_key(cache_dir: &Path, segment_prefix: &str) -> String {
    format!("{}/{segment_prefix}", cache_dir.display())
}
