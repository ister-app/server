//! The passes themselves: what each one is asked, how FFmpeg is run and watched while its
//! segments are delivered, and what its end means for the rendition.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tracing::{debug, info, warn};

use super::arguments::{
    self, AudioPass, FMP4_AUDIO_OPTIONS, FMP4_OPTIONS, FfmpegCommand, Picture, VideoPass, copies_audio,
};
use super::playlist_state::{existing_segments, has_done_marker};
use super::seams::FfmpegRun;
use super::{
    ABANDON_MS, BurnInRequest, DONE_MARKER_PREFIX, EndOutcome, HlsTranscodeService, LEGACY_TIMING_MARKER, PassError,
    PassRange, RangeStarts, RunningPass, current_pass, locked, now_millis, range_key,
};
use crate::java_fmt::fixed;
use crate::pass_work_dir::{self, FMP4_SUFFIX, PassWorkDir};
use crate::playlist::{FMP4_INIT_SUFFIX, FMP4_LABEL};
use crate::seek_recipe::{CUT_TOLERANCE, MPEGTS_OFFSET};
use crate::viewer_demand::ViewerDemand;
use crate::{AudioQuality, SeekRecipe, SegmentGrid, StreamRole, VideoQuality, burn_in};

/// How often a running pass is checked for finished segments — the latency a viewer adds to
/// FFmpeg's own.
const PASS_POLL: Duration = Duration::from_millis(100);

/// How far the first segment of a pass may start from where its recipe put it.
const TIMING_TOLERANCE_SECONDS: f64 = 0.002;

/// How long a stopped FFmpeg gets to be gone before it is killed.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// How long FFmpeg gets to write the header of a fragmented-MP4 rendition.
const FMP4_HEADER_TIMEOUT_SECONDS: u64 = 120;

const SEG_VIDEO_PREFIX: &str = "seg_video_";

/// The header of a file's video in fragmented MP4, and the sample entry it was written with.
#[derive(Clone, PartialEq, Eq)]
pub struct Fmp4Head {
    pub tag: String,
    pub header: Vec<u8>,
}

impl std::fmt::Debug for Fmp4Head {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Fmp4Head[tag={}, header={} bytes]", self.tag, self.header.len())
    }
}

/// Removes what a pass leaves behind when it ends, however it ends: its claim on the segments
/// from its start on, and its work directory with whatever FFmpeg was still writing.
///
/// A pass that is interrupted is dropped where it stands; then this is all that is left of it.
struct PassCleanup {
    running: Option<RangeStarts>,
    start: i32,
    work: Option<PassWorkDir>,
    pass: Option<Arc<RunningPass>>,
}

impl PassCleanup {
    fn work(&mut self) -> &mut PassWorkDir {
        self.work.as_mut().expect("the work directory is only given up when the pass is over")
    }

    fn release_claim(&mut self) {
        if let Some(running) = self.running.take() {
            locked(&running).remove(&self.start);
        }
    }

    /// The orderly end: waits until the work directory is gone.
    async fn finish(mut self) {
        self.release_claim();
        if let Some(work) = self.work.take() {
            // The directory is only removed once FFmpeg no longer writes there, which is waited for.
            let _ = tokio::task::spawn_blocking(move || work.discard()).await;
        }
    }
}

impl Drop for PassCleanup {
    fn drop(&mut self) {
        self.release_claim();
        let Some(work) = self.work.take() else { return };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                let removal = runtime.spawn_blocking(move || work.discard());
                if let Some(pass) = &self.pass {
                    pass.leaves_behind(removal);
                }
            }
            // No runtime left to wait on: the process is going down, and FFmpeg with it.
            Err(_) => pass_work_dir::delete_recursively(work.dir()),
        }
    }
}

/// What one running pass writes and where, its deadlines, and whether its first segment was
/// checked yet.
struct PassWatch<'a> {
    service: &'a HlsTranscodeService,
    what: &'a str,
    cache_dir: &'a Path,
    segment_prefix: &'a str,
    /// `None` for a pass that leaves the timing to FFmpeg.
    recipe: Option<&'a SeekRecipe>,
    /// Decides whether the pass has lost its viewer.
    abandoned: Abandoned<'a>,
    timeout_seconds: u64,
    overall_deadline: i64,
    stall_deadline: i64,
    verified: bool,
}

/// Why a pass has no viewer any more, or nothing while it has one.
struct Abandoned<'a> {
    /// `None` for a pass that is not stopped for its viewer: background work has no viewer to
    /// lose (it is stopped by preemption), and only a pass that can be taken up again where it
    /// stopped is stopped at all.
    running: Option<RangeStarts>,
    demand: Option<crate::viewer_demand::Watch<'a>>,
    start: i32,
}

impl Abandoned<'_> {
    fn reason(&mut self, highest_promoted: Option<i32>) -> Option<String> {
        let running = self.running.as_ref()?;
        if is_abandoned(running, self.start) {
            return Some("its viewer moved to another part of the file".to_string());
        }
        let writing = self.start.max(highest_promoted.map_or(0, |highest| highest + 1));
        self.demand.as_mut()?.reason_to_stop(writing)
    }
}

/// A pass is abandoned when its viewer has moved on: nobody asked for its part of the file for a
/// while, *and* somebody did ask for another pass's part since. The second half is what keeps a
/// paused player's pass alive, and a pass whose viewer talks to another node (this node sees no
/// requests at all then).
fn is_abandoned(running: &RangeStarts, start: i32) -> bool {
    let running = locked(running);
    let Some(last_wanted) = running.get(&start).copied() else { return false };
    if now_millis() - last_wanted < ABANDON_MS {
        return false;
    }
    running.iter().any(|(other, wanted)| *other != start && *wanted > last_wanted)
}

impl PassWatch<'_> {
    /// FFmpeg ended by itself: deliver what it left.
    async fn finished(&mut self, work: &mut PassWorkDir) -> Result<(), PassError> {
        work.promote_all().map_err(|error| self.undelivered(&error))?;
        report(work, None);
        if !self.verified {
            self.verify(work).await?;
        }
        Ok(())
    }

    /// One poll while FFmpeg runs: delivers the segments it closed.
    ///
    /// Returns false when the pass has to stop: the next segment is not its to write, or its
    /// viewer left. An error when the pass ran out of time or never wrote anything.
    async fn still_needed(&mut self, work: &mut PassWorkDir) -> Result<bool, PassError> {
        let more = work.promote_closed().map_err(|error| self.undelivered(&error))?;
        report(work, None);
        if !self.verified && work.first_promoted().is_some() {
            self.verify(work).await?;
            self.verified = true;
        }
        if !more {
            report(work, Some((EndOutcome::Finished, "reached a segment that was already there, or the end of its range")));
            return Ok(false);
        }
        if let Some(reason) = self.abandoned.reason(work.highest_promoted()) {
            info!("Stopping {}: {reason}", self.what);
            report(work, Some((EndOutcome::Stopped, &reason)));
            return Ok(false);
        }
        let now = now_millis();
        if now >= self.overall_deadline {
            return Err(PassError::Failed(format!("FFmpeg timed out after {}s: {}", self.timeout_seconds, self.what)));
        }
        if now >= self.stall_deadline && !work.has_output() {
            return Err(PassError::Failed(format!(
                "FFmpeg produced no output within {}s (stalled): {}",
                self.service.settings.pass_stall_timeout.as_secs(),
                self.what
            )));
        }
        Ok(true)
    }

    fn undelivered(&self, error: &std::io::Error) -> PassError {
        PassError::Failed(format!("Could not deliver segments of {}: {error}", self.what))
    }

    /// Checks the first segment a recipe-driven pass delivered against where the recipe said it
    /// would begin. The recipes are exact for the containers that may be entered halfway, but
    /// "exact" was established on the files we could test; a source that behaves differently
    /// must be noticed here, on its first segment, and not by a viewer hearing the seam.
    async fn verify(&self, work: &PassWorkDir) -> Result<(), PassError> {
        let Some(recipe) = self.recipe else { return Ok(()) };
        if work.first_promoted() != Some(recipe.first_valid_index) {
            return Ok(());
        }
        let first = pass_work_dir::segment_path(self.cache_dir, self.segment_prefix, recipe.first_valid_index);
        let mut readable = first.to_string_lossy().into_owned();
        if pass_work_dir::is_fmp4(self.segment_prefix) {
            // A segment of fragmented MP4 says nothing without the header before it.
            let init = self.cache_dir.join(format!("{}{FMP4_INIT_SUFFIX}", self.segment_prefix));
            if !init.exists() {
                return Ok(());
            }
            readable = format!("concat:{}|{}", init.display(), first.display());
        }
        let actual = match self.service.probes.first_packet_of(&readable).await {
            Ok(actual) => actual,
            Err(error) => {
                debug!("Could not check the timing of {}: {error}", first.display());
                return Ok(());
            }
        };
        let expected = recipe.expected_first_pts + MPEGTS_OFFSET;
        if !actual.is_nan() && (actual - expected).abs() > TIMING_TOLERANCE_SECONDS {
            return Err(PassError::Timing(format!(
                "{}: segment {} starts at {}, expected {}",
                self.what,
                recipe.first_valid_index,
                fixed(actual, 6),
                fixed(expected, 6)
            )));
        }
        Ok(())
    }
}

/// Progress, and when the pass stops itself the reason, into the bookkeeping of the pass this
/// task runs.
fn report(work: &PassWorkDir, stopped: Option<(EndOutcome, &str)>) {
    let Some(pass) = current_pass() else { return };
    pass.progress(work.first_promoted(), work.highest_promoted(), work.promoted_count());
    if let Some((outcome, reason)) = stopped {
        pass.note(outcome, reason);
    }
}

/// Stops FFmpeg and waits until it is gone. The caller removes the pass's work directory next: a
/// process that is still alive then logs "Failed to open segment" for the file it wanted to
/// start, and whatever it writes during the removal keeps the directory from being deleted.
async fn stop_and_wait(run: &mut Box<dyn FfmpegRun>) {
    run.stop().await;
    if tokio::time::timeout(STOP_WAIT, run.wait()).await.is_err() {
        run.kill().await;
    }
}

fn create_cache_dir(cache_dir: &Path) -> Result<(), PassError> {
    std::fs::create_dir_all(cache_dir)
        .map_err(|error| PassError::Failed(format!("Could not create cache dir: {}: {error}", cache_dir.display())))
}

fn no_fmp4_for(input_path: &str) -> PassError {
    // The timeline of such a file is whatever FFmpeg makes of it in a pass from zero; only
    // MPEG-TS, written by that same pass as the sound, is sure to match it.
    PassError::Failed(format!("No fragmented MP4 for a file that cannot be entered halfway: {input_path}"))
}

impl HlsTranscodeService {
    /// Runs a video pass for the given quality to its end: of the file, of `range`, or up to a
    /// segment that is already there.
    ///
    /// The encoder runs continuously over the segments (`-f segment -segment_times`), which
    /// does away with the per-segment PTS reset that causes A/V drift. A file that cannot be
    /// entered halfway (see [`Self::is_seekable`]) is always produced from its first segment,
    /// whatever `range` says.
    pub async fn start_video_pass(
        &self,
        input_path: &str,
        cache_dir: &Path,
        quality: VideoQuality,
        background: bool,
        range: PassRange,
    ) -> Result<(), PassError> {
        self.video_pass(input_path, cache_dir, quality, None, None, background, range).await
    }

    /// Runs a re-encoding pass that draws a subtitle into the picture
    /// (`seg_video_720p-burn-<streamId>_NNNNN.ts`), see [`burn_in`]. It follows the grid and the
    /// timeline of the ordinary re-encoded rendition, so it plays beside the same audio.
    pub async fn start_burn_in_video_pass(
        &self,
        input_path: &str,
        cache_dir: &Path,
        quality: VideoQuality,
        burn_in: &BurnInRequest,
        background: bool,
        range: PassRange,
    ) -> Result<(), PassError> {
        if quality == VideoQuality::Copy {
            return Err(PassError::Failed("A copied video cannot carry burned-in subtitles".to_string()));
        }
        self.video_pass(input_path, cache_dir, quality, None, Some(burn_in), background, range).await
    }

    /// Runs a pass that copies the video into fragmented MP4 (`seg_video_fmp4_NNNNN.m4s`). It
    /// follows the very grid and timeline of the MPEG-TS copy, the 1.4 seconds the MPEG-TS
    /// muxer adds included, so that it plays beside the audio renditions, which stay MPEG-TS.
    ///
    /// `tag` is the sample entry of the video, see [`crate::hls_codecs`].
    pub async fn start_fmp4_video_pass(
        &self,
        input_path: &str,
        cache_dir: &Path,
        tag: &str,
        background: bool,
        range: PassRange,
    ) -> Result<(), PassError> {
        self.video_pass(input_path, cache_dir, VideoQuality::Copy, Some(tag), None, background, range).await
    }

    #[allow(clippy::too_many_arguments)] // one pass, described once
    async fn video_pass(
        &self,
        input_path: &str,
        cache_dir: &Path,
        quality: VideoQuality,
        fmp4_tag: Option<&str>,
        burn_in: Option<&BurnInRequest>,
        background: bool,
        range: PassRange,
    ) -> Result<(), PassError> {
        create_cache_dir(cache_dir)?;
        let copy = quality == VideoQuality::Copy;
        let grid = self.grid_for(input_path, if copy { StreamRole::VideoCopy } else { StreamRole::VideoEncode }).await?;
        let label = match (burn_in, fmp4_tag) {
            (Some(burn_in), _) => burn_in::label(quality, burn_in.source.stream_id),
            (None, Some(_)) => FMP4_LABEL.to_string(),
            (None, None) => quality.label().to_string(),
        };
        let segment_prefix = format!("{SEG_VIDEO_PREFIX}{label}_");
        let seekable = self.is_seekable(input_path, cache_dir).await?;
        if fmp4_tag.is_some() && !seekable {
            return Err(no_fmp4_for(input_path));
        }
        let Some(start) = pass_start(cache_dir, &segment_prefix, &grid, range, seekable) else {
            self.finish_rendition(cache_dir, &segment_prefix, false, None).await;
            return Ok(());
        };
        let recipe = match seekable {
            true => Some(SeekRecipe::video(&grid, start, copy, self.get_source_timing(input_path).await?.video_start)),
            false => None,
        };
        let work = self.open_work_dir(cache_dir, &segment_prefix, recipe.as_ref(), start, range)?;
        let output_pattern = work.output_pattern().to_string_lossy().into_owned();
        let cleanup = self.claim(cache_dir, &segment_prefix, recipe.as_ref(), start, work);

        debug!(
            "Starting video pass: quality={label} segments={} from={start} hwaccel={}",
            grid.segment_count(),
            self.settings.hwaccel
        );

        let tone_map = if copy { None } else { self.tone_map_of(input_path).await? };
        let subtitle_file = match burn_in {
            Some(burn_in) => {
                info!(
                    "Burning subtitle stream {} into {} of {input_path}: a full encode for this one subtitle",
                    burn_in.source.stream_id,
                    quality.label()
                );
                match burn_in.source.bitmap {
                    true => None,
                    false => Some(self.prepare_burn_in_text_file(input_path, cache_dir, burn_in).await?),
                }
            }
            None => None,
        };
        let picture = match (burn_in, &subtitle_file) {
            (None, _) => Picture::Plain,
            (Some(_), Some(subtitle_file)) => Picture::BurnedText { subtitle_file },
            (Some(burn_in), None) => Picture::BurnedBitmap { source: &burn_in.source },
        };
        let head = match fmp4_tag {
            Some(tag) => Some(self.fmp4_head(input_path, tag).await?),
            None => None,
        };
        let command = arguments::video_pass_command(&VideoPass {
            input: input_path,
            output_pattern: &output_pattern,
            quality,
            hwaccel: &self.settings.hwaccel,
            hwaccel_device: &self.settings.hwaccel_device,
            tone_map: tone_map.as_deref(),
            picture,
            fmp4_tag: head.as_ref().map(|head| head.tag.as_str()),
            recipe: recipe.as_ref(),
            grid: &grid,
        });

        let what = format!("video pass {label}{}", if start > 0 { format!(" from segment {start}") } else { String::new() });
        self.run_segment_pass(command, input_path, &what, cache_dir, &segment_prefix, cleanup, recipe.as_ref(), start, background)
            .await
    }

    /// The file libass reads a text subtitle from, copied out of the source once.
    async fn prepare_burn_in_text_file(
        &self,
        input_path: &str,
        cache_dir: &Path,
        burn_in: &BurnInRequest,
    ) -> Result<PathBuf, PassError> {
        let ffmpeg = self.ffmpeg.clone();
        let runtime = tokio::runtime::Handle::current();
        let input = input_path.to_string();
        let dir = cache_dir.to_path_buf();
        let source = burn_in.source.clone();
        let external_srt = burn_in.external_srt.clone();
        let stream_id = source.stream_id;
        let prepared = tokio::task::spawn_blocking(move || {
            burn_in::prepare_text_file(&dir, &source, external_srt.as_deref(), |part| {
                let command = arguments::burn_in_extract_command(&input, &source, part);
                let mut run = ffmpeg.start(false, &command.arguments())?;
                runtime.block_on(run.wait()).map_err(std::io::Error::other)
            })
        })
        .await
        .map_err(std::io::Error::other)
        .and_then(|prepared| prepared);
        prepared.map_err(|error| {
            PassError::Failed(format!("Could not prepare subtitle {stream_id} of {input_path} for burning in: {error}"))
        })
    }

    /// Runs an audio pass for the given stream index and quality to its end. The encoder runs
    /// continuously across all segments, so PTS is never reset.
    ///
    /// When the source stream already is in the codec the quality targets (and therefore
    /// MPEG-TS-native), the audio is stream-copied instead of re-encoded. This both saves CPU
    /// and avoids re-encoding an audio track through the AAC encoder — a path that can hang
    /// indefinitely on some inputs (e.g. an audio file carrying an embedded cover-art picture),
    /// whereas the copy path handles the same source without issue.
    #[allow(clippy::too_many_arguments)] // one pass, described once
    pub async fn start_audio_pass(
        &self,
        input_path: &str,
        cache_dir: &Path,
        stream_idx: i32,
        audio_quality: AudioQuality,
        source_codec_name: &str,
        background: bool,
        range: PassRange,
    ) -> Result<(), PassError> {
        create_cache_dir(cache_dir)?;
        let grid = self.grid_for(input_path, StreamRole::Audio(stream_idx)).await?;
        let segment_prefix = format!("seg_audio_{stream_idx}_{}_", audio_quality.label());
        let copy_source = copies_audio(audio_quality, source_codec_name);
        let fmp4 = audio_quality == AudioQuality::CopyFmp4;

        let seekable = self.is_seekable(input_path, cache_dir).await?;
        if fmp4 && !seekable {
            return Err(no_fmp4_for(input_path));
        }
        let audio_range = self.audio_range(range);
        let start = pass_start(cache_dir, &segment_prefix, &grid, audio_range, seekable);
        let recipe = match start {
            Some(start) if seekable => self.audio_recipe(input_path, stream_idx, &grid, start, audio_quality, copy_source).await?,
            _ => None,
        };
        let start = match start {
            Some(start) if !seekable || recipe.is_some() => start,
            _ => {
                // Nothing left to write: everything asked for exists, or the track ends before
                // segment `start` — which a pass from zero would have found out by ending there.
                let last = start.filter(|start| *start > 0).map(|start| start - 1);
                self.finish_rendition(cache_dir, &segment_prefix, false, last).await;
                return Ok(());
            }
        };
        let work = self.open_work_dir(cache_dir, &segment_prefix, recipe.as_ref(), start, audio_range)?;
        let output_pattern = work.output_pattern().to_string_lossy().into_owned();
        let cleanup = self.claim(cache_dir, &segment_prefix, recipe.as_ref(), start, work);

        debug!(
            "Starting audio pass: streamIdx={stream_idx} quality={} sourceCodec={source_codec_name} copy={copy_source} from={start}",
            audio_quality.label()
        );

        let command = arguments::audio_pass_command(&AudioPass {
            input: input_path,
            output_pattern: &output_pattern,
            stream_index: stream_idx,
            quality: audio_quality,
            copy_source,
            recipe: recipe.as_ref(),
            grid: &grid,
        });
        let what = format!(
            "audio pass {stream_idx}/{}{}",
            audio_quality.label(),
            if start > 0 { format!(" from segment {start}") } else { String::new() }
        );
        self.run_segment_pass(command, input_path, &what, cache_dir, &segment_prefix, cleanup, recipe.as_ref(), start, background)
            .await
    }

    /// The recipe for an audio pass, or `None` when the track has no packet left at `start` (it
    /// ends before that segment begins).
    async fn audio_recipe(
        &self,
        input_path: &str,
        stream_idx: i32,
        grid: &SegmentGrid,
        start: i32,
        audio_quality: AudioQuality,
        copy_source: bool,
    ) -> Result<Option<SeekRecipe>, PassError> {
        if !copy_source {
            let origin = self.get_source_timing(input_path).await?.stream_start(stream_idx);
            return Ok(Some(match audio_quality {
                AudioQuality::Ac3 => SeekRecipe::ac3_encode(grid, start, origin),
                _ => SeekRecipe::aac_encode(grid, start, origin),
            }));
        }
        let first_packet = if start == 0 {
            self.first_audio_packet(input_path, stream_idx).await?
        } else {
            let from = grid.starts.get(start as usize).copied().unwrap_or(f64::NAN) - CUT_TOLERANCE;
            self.probes.first_packet_at_or_after(input_path, stream_idx, from).await?
        };
        Ok((!first_packet.is_nan()).then(|| SeekRecipe::audio_copy(grid, start, first_packet)))
    }

    fn range_starts(&self, cache_dir: &Path, segment_prefix: &str) -> RangeStarts {
        locked(&self.running_range_starts).entry(range_key(cache_dir, segment_prefix)).or_default().clone()
    }

    fn open_work_dir(
        &self,
        cache_dir: &Path,
        segment_prefix: &str,
        recipe: Option<&SeekRecipe>,
        start: i32,
        range: PassRange,
    ) -> Result<PassWorkDir, PassError> {
        let opened = match recipe {
            // A pass that cannot start halfway cannot stop halfway either: it runs through
            // whatever is already there and only fills what is missing.
            None => PassWorkDir::new(cache_dir, segment_prefix, 0, i32::MAX, false, |_| false),
            Some(recipe) => {
                let running = self.range_starts(cache_dir, segment_prefix);
                PassWorkDir::new(cache_dir, segment_prefix, recipe.first_valid_index, range.end_exclusive, true, move |index| {
                    index != start && locked(&running).contains_key(&index)
                })
            }
        };
        opened.map_err(|error| PassError::Failed(format!("Could not create a work dir in {}: {error}", cache_dir.display())))
    }

    /// Records that the pass from `start` is running (so another pass stops where this one
    /// began) and takes its work directory in custody until the pass is over.
    fn claim(&self, cache_dir: &Path, segment_prefix: &str, recipe: Option<&SeekRecipe>, start: i32, work: PassWorkDir) -> PassCleanup {
        let running = recipe.map(|_| self.range_starts(cache_dir, segment_prefix));
        if let Some(running) = &running {
            locked(running).insert(start, now_millis());
        }
        PassCleanup { running, start, work: Some(work), pass: current_pass() }
    }

    /// Records that a viewer asked for `index`. It counts for the running pass that is the
    /// nearest at or below that segment — the one that is (or was) writing it.
    pub fn touch_demand(&self, cache_dir: &Path, segment_prefix: &str, index: i32) {
        let running = locked(&self.running_range_starts).get(&range_key(cache_dir, segment_prefix)).cloned();
        let Some(running) = running else { return };
        if let Some((_, wanted)) = locked(&running).range_mut(..=index).next_back() {
            *wanted = now_millis();
        }
    }

    /// Runs one pass to its end — of the file, of its range, or up to a segment that is already
    /// there — and settles what that means for the rendition.
    #[allow(clippy::too_many_arguments)] // one pass, described once
    async fn run_segment_pass(
        &self,
        command: FfmpegCommand,
        input_path: &str,
        what: &str,
        cache_dir: &Path,
        segment_prefix: &str,
        mut cleanup: PassCleanup,
        recipe: Option<&SeekRecipe>,
        start: i32,
        background: bool,
    ) -> Result<(), PassError> {
        let demand: Option<Arc<ViewerDemand>> = locked(&self.viewer_demand).clone();
        let ran = async {
            let timeout_seconds = self.pass_timeout_seconds(input_path).await?;
            let now = now_millis();
            let stopped_for_viewer = cleanup.running.clone().filter(|_| !background);
            let mut watch = PassWatch {
                service: self,
                what,
                cache_dir,
                segment_prefix,
                recipe,
                abandoned: Abandoned {
                    demand: match (&stopped_for_viewer, &demand) {
                        (Some(_), Some(demand)) => Some(demand.watch(cache_dir, segment_prefix)),
                        _ => None,
                    },
                    running: stopped_for_viewer,
                    start,
                },
                timeout_seconds,
                overall_deadline: now.saturating_add((timeout_seconds as i64).saturating_mul(1000)),
                stall_deadline: now.saturating_add(self.settings.pass_stall_timeout.as_millis() as i64),
                verified: recipe.is_none(),
            };
            self.execute_pass(&command, background, &mut watch, cleanup.work()).await
        }
        .await;
        if let Err(PassError::Timing(cause)) = &ran {
            self.fall_back_to_legacy_timing(cache_dir, cause).await;
        }
        let highest_promoted = cleanup.work().highest_promoted();
        let range_ended_first = cleanup.work().wrote_beyond_range();
        cleanup.finish().await;
        // FFmpeg reads a short file to its end before the first look at what it wrote. When it
        // wrote past the range of this pass, what the pass delivered last is the end of that
        // range and says nothing about where the file ends: the playlist must not be cut there.
        let ran_to_the_end = ran? && !range_ended_first;
        // A pass that reached the end of the file without writing anything started beyond the
        // end of its stream: the segments from there on will never exist.
        let last_index_at_end = match ran_to_the_end {
            true => Some(highest_promoted.unwrap_or(-1).max(start - 1)).filter(|last| *last >= 0),
            false => None,
        };
        self.finish_rendition(cache_dir, segment_prefix, ran_to_the_end && start == 0, last_index_at_end).await;
        Ok(())
    }

    /// Runs a pass with two time bounds: an overall bound derived from the media duration, and a
    /// much shorter stall bound. A pass that never writes anything is stopped after the stall
    /// timeout, so a hung FFmpeg (emitting zero bytes for a specific input) is reaped promptly
    /// instead of holding its place and slot for the full duration bound; the waiting segment
    /// request then fails fast.
    ///
    /// While it runs, every segment FFmpeg has closed is moved out of the work dir, and the pass
    /// is stopped as soon as the next one is not its to write.
    ///
    /// Returns true when FFmpeg ran to the end of the file, false when the pass was stopped
    /// because its range was done or its viewer left.
    async fn execute_pass(
        &self,
        command: &FfmpegCommand,
        background: bool,
        watch: &mut PassWatch<'_>,
        work: &mut PassWorkDir,
    ) -> Result<bool, PassError> {
        let mut run = self
            .ffmpeg
            .start(background, &command.arguments())
            .map_err(|error| PassError::Failed(format!("FFmpeg failed: {}: {error}", watch.what)))?;
        loop {
            match tokio::time::timeout(PASS_POLL, run.wait()).await {
                Ok(Ok(())) => return watch.finished(work).await.map(|()| true),
                Ok(Err(said)) => return Err(PassError::Failed(format!("FFmpeg failed: {}: {said}", watch.what))),
                Err(_) => match watch.still_needed(work).await {
                    Ok(true) => {}
                    Ok(false) => {
                        stop_and_wait(&mut run).await;
                        return Ok(false);
                    }
                    Err(error) => {
                        // A timing mismatch, a timeout or a stall: FFmpeg must not outlive its pass.
                        stop_and_wait(&mut run).await;
                        return Err(error);
                    }
                },
            }
        }
    }

    /// A pass is stopped after `max(duration * multiplier, minimum)` to reap a hung FFmpeg.
    async fn pass_timeout_seconds(&self, input_path: &str) -> Result<u64, PassError> {
        let by_duration = self.get_total_duration(input_path).await? * self.settings.pass_timeout_multiplier;
        Ok((by_duration as u64).max(self.settings.pass_timeout_min.as_secs()))
    }

    /// A file whose passes do not land where the recipes say is produced the old way from now
    /// on: every pass from zero, FFmpeg's own timestamp handling. What was written so far sits
    /// on the other timeline and has to go, together with the passes still writing it.
    async fn fall_back_to_legacy_timing(&self, cache_dir: &Path, cause: &str) {
        let media_file_id = cache_dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        warn!("Range passes disabled for {media_file_id}: {cause}");
        if let Err(error) = std::fs::write(cache_dir.join(LEGACY_TIMING_MARKER), cause) {
            warn!("Could not write {LEGACY_TIMING_MARKER} in {}: {error}", cache_dir.display());
        }
        {
            let own = current_pass();
            let mut state = self.state();
            for pass in state.running_passes_of(&media_file_id, own.as_deref().map(RunningPass::generation_key)) {
                state.preempt_pass(&pass);
            }
        }
        self.delete_segments(cache_dir, |name| name.starts_with("seg_") || name.starts_with(DONE_MARKER_PREFIX));
        self.withdraw_seek_tag(cache_dir).await;
    }

    async fn execute_with_timeout(&self, command: &FfmpegCommand, timeout_seconds: u64, what: &str) -> Result<(), PassError> {
        let mut run = self
            .ffmpeg
            .start(false, &command.arguments())
            .map_err(|error| PassError::Failed(format!("FFmpeg failed: {what}: {error}")))?;
        match tokio::time::timeout(Duration::from_secs(timeout_seconds), run.wait()).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(said)) => Err(PassError::Failed(format!("FFmpeg failed: {what}: {said}"))),
            Err(_) => {
                run.stop().await;
                Err(PassError::Failed(format!("FFmpeg timed out after {timeout_seconds}s: {what}")))
            }
        }
    }

    fn segment_timeout_seconds(&self) -> u64 {
        self.settings.segment_timeout.as_secs().max(60)
    }

    /// Writes one video segment by itself: `duration` seconds from `start`, for a file whose
    /// segments are not produced by a pass.
    pub async fn generate_video_segment(
        &self,
        input_path: &str,
        output_path: &Path,
        start: f64,
        duration: f64,
        quality: VideoQuality,
    ) -> Result<(), PassError> {
        let tone_map = if quality == VideoQuality::Copy { None } else { self.tone_map_of(input_path).await? };
        let command = arguments::video_segment_command(
            input_path,
            output_path,
            start,
            duration,
            quality,
            &self.settings.hwaccel,
            &self.settings.hwaccel_device,
            tone_map.as_deref(),
        );
        debug!(
            "Generating video segment: start={start} duration={duration} quality={} hwaccel={} -> {}",
            quality.label(),
            self.settings.hwaccel,
            output_path.display()
        );
        let what = format!("video segment {}", output_path.file_name().unwrap_or_default().to_string_lossy());
        self.execute_with_timeout(&command, self.segment_timeout_seconds(), &what).await
    }

    /// Writes one audio segment by itself: `duration` seconds from `start`.
    #[allow(clippy::too_many_arguments)] // one segment, described once
    pub async fn generate_audio_segment(
        &self,
        input_path: &str,
        output_path: &Path,
        start: f64,
        duration: f64,
        audio_idx: i32,
        quality: AudioQuality,
        source_codec_name: &str,
    ) -> Result<(), PassError> {
        let command = arguments::audio_segment_command(input_path, output_path, start, duration, audio_idx, quality, source_codec_name);
        debug!(
            "Generating audio segment: start={start} duration={duration} idx={audio_idx} quality={} -> {}",
            quality.label(),
            output_path.display()
        );
        let what = format!("audio segment {}", output_path.file_name().unwrap_or_default().to_string_lossy());
        self.execute_with_timeout(&command, self.segment_timeout_seconds(), &what).await
    }

    /// Writes the initialization segment of the copied video in fragmented MP4: the header the
    /// muxer of [`Self::start_fmp4_video_pass`] puts before a segment, made the same way from
    /// the first picture of the file. It does not wait for a pass, so a player that asks for it
    /// before its first segment does not set one going at the wrong place.
    pub async fn generate_fmp4_init(&self, input_path: &str, output_path: &Path, tag: &str) -> Result<(), PassError> {
        let head = self.fmp4_head(input_path, tag).await?;
        std::fs::write(output_path, &head.header)
            .map_err(|error| PassError::Failed(format!("Could not write the MP4 header of {input_path}: {error}")))
    }

    /// The initialization segment of a Dolby Digital Plus stream in fragmented MP4, from its
    /// first packet.
    pub async fn generate_fmp4_audio_init(&self, input_path: &str, output_path: &Path, stream_idx: i32) -> Result<(), PassError> {
        let what = arguments::fmp4_audio_header_arguments(stream_idx);
        let header = self.write_fmp4_header(input_path, FMP4_AUDIO_OPTIONS, &what).await?;
        std::fs::write(output_path, header).map_err(|error| {
            PassError::Failed(format!("Could not write the MP4 header of stream {stream_idx} of {input_path}: {error}"))
        })
    }

    /// The header for the wanted sample entry — or for the one beside it. `hvc1` and `dvh1`
    /// promise that the parameter sets of the video are in the header, and FFmpeg writes an
    /// empty one when the file does not hold them apart from the pictures (a remux of a stream,
    /// where they only travel with every keyframe). Such a file gets `hev1` or `dvhe`, which
    /// make no such promise; the pass has to use the same.
    pub async fn fmp4_head(&self, input_path: &str, tag: &str) -> Result<Arc<Fmp4Head>, PassError> {
        self.fmp4_heads
            .get_or_try_init(&format!("{input_path}|{tag}"), || async {
                let header = self.write_fmp4_header(input_path, FMP4_OPTIONS, &arguments::fmp4_video_header_arguments(tag)).await?;
                let head = Fmp4Head { tag: tag.to_string(), header };
                let in_band = match tag {
                    "hvc1" => "hev1",
                    "dvh1" => "dvhe",
                    _ => return Ok(Arc::new(head)),
                };
                if pass_work_dir::holds_parameter_sets(&head.header) {
                    return Ok(Arc::new(head));
                }
                debug!("{input_path} keeps its parameter sets with the pictures: fragmented MP4 as {in_band}");
                let header =
                    self.write_fmp4_header(input_path, FMP4_OPTIONS, &arguments::fmp4_video_header_arguments(in_band)).await?;
                Ok(Arc::new(Fmp4Head { tag: in_band.to_string(), header }))
            })
            .await
    }

    /// `what` says which stream to write, how, and how little of it.
    async fn write_fmp4_header(&self, input_path: &str, options: &str, what: &[String]) -> Result<Vec<u8>, PassError> {
        let unwritable = |error: std::io::Error| PassError::Failed(format!("Could not write the MP4 header of {input_path}: {error}"));
        let work_dir = pass_work_dir::scratch_directory("ister-fmp4-head").map_err(unwritable)?;
        let written = async {
            let pattern = work_dir.join(format!("init_%05d{FMP4_SUFFIX}"));
            let what: Vec<&str> = what.iter().map(String::as_str).collect();
            let command = arguments::fmp4_header_command(input_path, &pattern.to_string_lossy(), options, &what);
            self.execute_with_timeout(&command, FMP4_HEADER_TIMEOUT_SECONDS, "fmp4 header").await?;
            let header = pass_work_dir::header(&work_dir.join(format!("init_00000{FMP4_SUFFIX}"))).map_err(unwritable)?;
            if header.is_empty() {
                return Err(PassError::Failed(format!("No MP4 header in what FFmpeg wrote for {input_path}")));
            }
            Ok(header)
        }
        .await;
        pass_work_dir::delete_recursively(&work_dir);
        written
    }
}

/// Where a pass over `range` really begins: the first segment in it that does not exist yet, or
/// `None` when there is nothing to do. A file that cannot be entered halfway starts at zero
/// whatever was asked.
fn pass_start(cache_dir: &Path, segment_prefix: &str, grid: &SegmentGrid, range: PassRange, seekable: bool) -> Option<i32> {
    if !seekable {
        return (!has_done_marker(cache_dir, segment_prefix)).then_some(0);
    }
    let count = i32::try_from(grid.segment_count()).unwrap_or(i32::MAX);
    let end = range.end_exclusive.min(count);
    let existing = existing_segments(cache_dir, segment_prefix);
    (range.start.min(count)..end).find(|index| !existing.contains(index))
}
