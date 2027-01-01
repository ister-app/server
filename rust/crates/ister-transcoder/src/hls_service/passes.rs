//! Starting FFmpeg passes: the one a `TRANSCODE_PASS_REQUESTED` event describes, and all of a
//! file for a pre-transcode.

use std::future::Future;
use std::pin::Pin;

use ister_wire::enums::EventType;
use ister_wire::messages::TranscodePassRequestedData;
use tracing::{debug, warn};
use uuid::Uuid;

use super::{
    HlsError, HlsService, MediaFileView, PASS_CATEGORY_AUDIO, PASS_CATEGORY_VIDEO, PreTranscodeRequest, SEG_AUDIO_PREFIX,
    SEG_VIDEO_PREFIX, fmp4_tag_of, language, locked,
};
use crate::pass_filter::PassFilter;
use crate::pass_work_dir::FMP4_PREFIX;
use crate::playback_subtitles::{PlaybackSubtitleError, SubtitleRequestError};
use crate::playlist::{self, FMP4_LABEL};
use crate::transcode_service::{PassError, PassRange, pass_key_for, rendition_of};
use crate::{AudioQuality, Stream, StreamCodecType, StreamRole, VideoQuality, burn_in};

type PassStarter = Pin<Box<dyn Future<Output = Result<(), PassError>> + Send + 'static>>;

/// A message that lacks what every sender fills in.
fn incomplete(field: &str) -> HlsError {
    HlsError::Internal(format!("A pass request without {field}"))
}

/// No master playlist ever points at the 64k group — it is folded into 192k — so producing it
/// in the background is wasted work. A viewer still gets it on demand. Copied audio is a real
/// segmented pass, so it warms up in the background beside the copied video whenever direct is
/// asked for.
fn produces_audio_pass(quality: AudioQuality, filter: &PassFilter) -> bool {
    !(filter.pre_transcode && quality == AudioQuality::Q64k)
}

fn exceeds_quality_cap(quality: VideoQuality, filter: &PassFilter) -> bool {
    matches!((filter.max_video_height, quality.height()), (Some(cap), Some(height)) if height > cap)
}

/// The audio streams worth transcoding: the ones in a preferred language, or all of them when no
/// preference was given. A file whose streams match no preference still gets its first stream,
/// so a pre-transcoded file is never warm but mute.
fn audio_streams_to_transcode<'a>(streams: &'a [Stream], filter: &PassFilter) -> Vec<&'a Stream> {
    let audio_streams: Vec<&Stream> = streams.iter().filter(|stream| stream.codec_type == StreamCodecType::Audio).collect();
    if filter.audio_languages.is_empty() || audio_streams.is_empty() {
        return audio_streams;
    }
    let preferred: Vec<&Stream> = audio_streams
        .iter()
        .copied()
        .filter(|stream| language::matches(stream.language.as_deref(), &filter.audio_languages))
        .collect();
    if preferred.is_empty() { audio_streams[..1].to_vec() } else { preferred }
}

impl HlsService {
    /// Starts the FFmpeg pass a `TRANSCODE_PASS_REQUESTED` event describes; for whoever consumes
    /// that event. For a file that another node serves, a watcher uploads each whole segment to
    /// that node: the one that asked (`requestingNodeUrl`), else the owner of the file.
    ///
    /// Returns once the pass is registered; the pass itself runs on.
    pub async fn start_pass(&self, data: &TranscodePassRequestedData) -> Result<(), HlsError> {
        let media_file_id = data.media_file_id.ok_or_else(|| incomplete("mediaFileId"))?;
        self.warm_keyframe_grid(media_file_id).await;
        let view = self.media_file(media_file_id).await?;
        self.do_start_pass(data, &view).await
    }

    /// Has the keyframe grid of the file read (from the database, or by scanning the file)
    /// before anything else of a pass start. The scan of a large film takes minutes, and the
    /// pass start needs the grid on its first line.
    async fn warm_keyframe_grid(&self, media_file_id: Uuid) {
        let warmed = async {
            let Some(view) = self.media_files.find(media_file_id).await? else { return Ok(()) };
            let path = self.resolve_input_path(&view).await?;
            self.transcode.get_cached_keyframes(&path).await?;
            Ok::<(), HlsError>(())
        };
        if let Err(error) = warmed.await {
            // Whatever is wrong with the file, the pass start runs into it too and reports it.
            debug!("Could not read the keyframe grid of {media_file_id} ahead of its passes: {error}");
        }
    }

    async fn do_start_pass(&self, data: &TranscodePassRequestedData, view: &MediaFileView) -> Result<(), HlsError> {
        let media_file_id = data.media_file_id.ok_or_else(|| incomplete("mediaFileId"))?;
        self.uploads.remember_upload_target(Some(media_file_id), data.requesting_node_url.as_deref());
        let target = self.uploads.upload_target(&view.directory, media_file_id).await?;
        let background = data.background == Some(true);
        let media_file_path = self.resolve_input_path(view).await?;

        let cache_dir = self.cache_dir(media_file_id);
        let video = data.pass_category.as_deref() == Some(PASS_CATEGORY_VIDEO);
        // Whoever asked could not know for sure whether this file can be entered halfway; a pass
        // that will start at zero anyway must also be registered as the pass from zero, or two
        // viewers at different positions would each get their own.
        let range = if self.transcode.may_start_halfway(&media_file_path, &cache_dir, !video).await? {
            PassRange::of(data.start_segment, data.end_segment)
        } else {
            PassRange::whole()
        };
        let asked_key = data.pass_key.as_deref().ok_or_else(|| incomplete("passKey"))?;
        let pass_key = pass_key_for(rendition_of(asked_key), range.start);
        let quality_label = data.quality_label.as_deref().unwrap_or_default();

        let transcode = self.transcode.clone();
        let input = media_file_path.clone();
        let output = cache_dir.clone();
        let segment_prefix;
        let pass_starter: PassStarter;
        if video && quality_label == FMP4_LABEL {
            let Some(tag) = fmp4_tag_of(&view.streams) else {
                return Err(HlsError::Internal(format!("No fragmented MP4 for the video of {media_file_id}")));
            };
            segment_prefix = FMP4_PREFIX.to_string();
            pass_starter =
                Box::pin(async move { transcode.start_fmp4_video_pass(&input, &output, tag, background, range).await });
        } else if video && burn_in::is_burn_label(data.quality_label.as_deref()) {
            let quality = burn_in::quality_of(quality_label)?;
            let stream_id = burn_in::stream_id_of(quality_label)?
                .ok_or_else(|| HlsError::Internal(format!("No subtitle stream in quality {quality_label}")))?;
            segment_prefix = format!("{SEG_VIDEO_PREFIX}{quality_label}_");
            let plan = self
                .subtitles
                .burn_in_plan(&view.media_file, &view.directory, &view.streams, stream_id)
                .await
                .map_err(|error| match error {
                    // Whoever wrote the playlist checked the stream; a pass for one that is no
                    // subtitle (any more) is not a request a client can correct.
                    PlaybackSubtitleError::Request(SubtitleRequestError::NotASubtitle { .. }) => {
                        HlsError::Internal(error.to_string())
                    }
                    other => other.into(),
                })?;
            let subtitles = self.subtitles.clone();
            pass_starter = Box::pin(async move {
                // The subtitle file is fetched or copied out here, when the pass runs: starting
                // a pass must not wait for a download or an FFmpeg run.
                let burn_in =
                    subtitles.burn_in_request(&plan).await.map_err(|error| PassError::Failed(error.to_string()))?;
                transcode.start_burn_in_video_pass(&input, &output, quality, &burn_in, background, range).await
            });
        } else if video {
            let quality = VideoQuality::from_label(quality_label)?;
            segment_prefix = format!("{SEG_VIDEO_PREFIX}{quality_label}_");
            pass_starter =
                Box::pin(async move { transcode.start_video_pass(&input, &output, quality, background, range).await });
        } else {
            let quality = AudioQuality::from_label(quality_label)?;
            let audio_stream_index = data.audio_stream_index.ok_or_else(|| incomplete("audioStreamIndex"))?;
            segment_prefix = format!("{SEG_AUDIO_PREFIX}{audio_stream_index}_{}_", quality.label());
            let source_codec = view
                .streams
                .iter()
                .find(|stream| stream.stream_index == audio_stream_index)
                .and_then(|stream| stream.codec_name.clone())
                .unwrap_or_default();
            pass_starter = Box::pin(async move {
                transcode
                    .start_audio_pass(&input, &output, audio_stream_index, quality, &source_codec, background, range)
                    .await
            });
        }

        self.transcode.ensure_pass_started(&pass_key, pass_starter, background);

        if let Some(target) = target
            && let Some(pass) = self.transcode.get_active_future(&pass_key)
        {
            // The watcher runs on a task of its own and ends with the pass.
            let _watcher = self.uploads.watch(cache_dir, segment_prefix, target, media_file_id, pass);
        }
        Ok(())
    }

    /// Starts FFmpeg passes for all quality variants of a media file, so that its segments are
    /// there before anybody asks; passes that are running or complete are skipped.
    ///
    /// - `direct`: whether the stream-copy (direct) quality is included
    /// - `transcode`: whether the re-encoded (720p + 480p) qualities are included
    /// - `filter`: which passes are worth producing, see [`PassFilter`]
    /// - `resume_milliseconds`: where the viewer will pick the file up, if known. The passes
    ///   begin at that segment; what lies before it is filled in once they are through.
    pub async fn start_all_passes(
        &self,
        media_file_id: Uuid,
        direct: bool,
        transcode: bool,
        filter: PassFilter,
        resume_milliseconds: Option<i64>,
    ) -> Result<(), HlsError> {
        self.warm_keyframe_grid(media_file_id).await;
        let view = self.media_file(media_file_id).await?;
        let request = PreTranscodeRequest { direct, transcode, filter, resume_milliseconds };
        locked(&self.pre_transcode_requests).insert(media_file_id, request.clone());
        for pass in self.pending_passes(media_file_id, &view, &request).await? {
            self.do_start_pass(&pass, &view).await?;
        }
        Ok(())
    }

    /// Starts the next pass of a pre-transcoded file that is not transcoded yet; called by the
    /// transcode service whenever a background pass frees its budget. Passes that find no budget
    /// when they are asked for are dropped rather than queued, so without this a file gains only
    /// as many passes per pre-transcode cycle as the background budget allows — a file with many
    /// audio streams would need days to finish.
    pub(super) async fn start_next_pending_pass(&self, media_file_id: Uuid) {
        let Some(request) = locked(&self.pre_transcode_requests).get(&media_file_id).cloned() else { return };
        let started = async {
            let Some(view) = self.media_files.find(media_file_id).await? else {
                locked(&self.pre_transcode_requests).remove(&media_file_id);
                return Ok(());
            };
            let pending = self.pending_passes(media_file_id, &view, &request).await?;
            let Some(next) = pending.first() else {
                // A pass that is registered but still queued (waiting for a place in the pool)
                // counts as active, not pending — so an empty list can mean "all remaining
                // passes are in flight at this moment", not "all done". The resume request is
                // only retired once no pass for the file is still active; otherwise a queued
                // pass that later drops for lack of budget would never be pulled back in and
                // the file would stall.
                if !self.transcode.has_active_pass_for_file(media_file_id) {
                    locked(&self.pre_transcode_requests).remove(&media_file_id);
                    debug!("All pre-transcode passes finished for {media_file_id}");
                }
                return Ok(());
            };
            debug!("Starting next pre-transcode pass for {media_file_id} ({} pending)", pending.len());
            self.do_start_pass(next, &view).await
        };
        let outcome: Result<(), HlsError> = started.await;
        if let Err(error) = outcome {
            warn!("Could not start the next pre-transcode pass of {media_file_id}: {error}");
        }
    }

    /// The passes of this media file that are neither running nor already completed on disk.
    async fn pending_passes(
        &self,
        media_file_id: Uuid,
        view: &MediaFileView,
        request: &PreTranscodeRequest,
    ) -> Result<Vec<TranscodePassRequestedData>, HlsError> {
        let input_path = self.resolve_input_path(view).await?;
        let filter = &request.filter;
        let mut pending = Vec::new();

        let include_quality = [request.direct, request.transcode, request.transcode];
        let audio_streams = audio_streams_to_transcode(&view.streams, filter);

        // Never a video pass for a file without a real video stream: FFmpeg's `-map 0:v:0`
        // would grab embedded cover art and fail (or transcode a JPEG).
        let has_video = view.streams.iter().any(playlist::is_real_video_stream);
        for (quality, include) in VideoQuality::ORDINARY.into_iter().zip(include_quality) {
            if has_video && include && !exceeds_quality_cap(quality, filter) {
                let pass = self.pending_video_pass(media_file_id, &input_path, quality, request.resume_milliseconds).await?;
                pending.extend(pass);
            }
        }

        for (quality, include) in AudioQuality::BESIDE_VIDEO.into_iter().zip(include_quality) {
            if include && produces_audio_pass(quality, filter) {
                for audio_stream in &audio_streams {
                    let pass = self
                        .pending_audio_pass(
                            media_file_id,
                            &input_path,
                            quality.label(),
                            audio_stream.stream_index,
                            request.resume_milliseconds,
                        )
                        .await?;
                    pending.extend(pass);
                }
            }
        }
        Ok(pending)
    }

    async fn pending_video_pass(
        &self,
        media_file_id: Uuid,
        input_path: &str,
        quality: VideoQuality,
        resume_milliseconds: Option<i64>,
    ) -> Result<Option<TranscodePassRequestedData>, HlsError> {
        let quality_label = quality.label();
        let segment_prefix = format!("{SEG_VIDEO_PREFIX}{quality_label}_");
        let role = if quality == VideoQuality::Copy { StreamRole::VideoCopy } else { StreamRole::VideoEncode };
        let start_segment = self.resume_segment(media_file_id, input_path, role, &segment_prefix, resume_milliseconds).await?;
        let pass_key = pass_key_for(&format!("{media_file_id}_video_{quality_label}"), start_segment.unwrap_or(0));
        if self.transcode.is_pass_active(&pass_key) || self.transcode.has_completed_pass(&pass_key) {
            return Ok(None);
        }
        if self.transcode.has_done_marker(&self.cache_dir(media_file_id), &segment_prefix) {
            debug!("Skipping video pass for {media_file_id} quality={quality_label} — pass already completed on disk");
            return Ok(None);
        }
        Ok(Some(TranscodePassRequestedData {
            event_type: Some(EventType::TranscodePassRequested),
            media_file_id: Some(media_file_id),
            pass_key: Some(pass_key),
            media_file_path: Some(input_path.to_string()),
            pass_category: Some(PASS_CATEGORY_VIDEO.to_string()),
            quality_label: Some(quality_label.to_string()),
            start_segment,
            background: Some(true),
            requesting_node_url: self.uploads.requester_of(media_file_id),
            ..TranscodePassRequestedData::default()
        }))
    }

    async fn pending_audio_pass(
        &self,
        media_file_id: Uuid,
        input_path: &str,
        quality_label: &str,
        stream_idx: i32,
        resume_milliseconds: Option<i64>,
    ) -> Result<Option<TranscodePassRequestedData>, HlsError> {
        let segment_prefix = format!("{SEG_AUDIO_PREFIX}{stream_idx}_{quality_label}_");
        let start_segment = self
            .resume_segment(media_file_id, input_path, StreamRole::Audio(stream_idx), &segment_prefix, resume_milliseconds)
            .await?;
        let pass_key =
            pass_key_for(&format!("{media_file_id}_audio_{stream_idx}_{quality_label}"), start_segment.unwrap_or(0));
        if self.transcode.is_pass_active(&pass_key) || self.transcode.has_completed_pass(&pass_key) {
            return Ok(None);
        }
        if self.transcode.has_done_marker(&self.cache_dir(media_file_id), &segment_prefix) {
            debug!(
                "Skipping audio pass for {media_file_id} streamIdx={stream_idx} quality={quality_label} — pass already completed on disk"
            );
            return Ok(None);
        }
        Ok(Some(TranscodePassRequestedData {
            event_type: Some(EventType::TranscodePassRequested),
            media_file_id: Some(media_file_id),
            pass_key: Some(pass_key),
            media_file_path: Some(input_path.to_string()),
            pass_category: Some(PASS_CATEGORY_AUDIO.to_string()),
            quality_label: Some(quality_label.to_string()),
            audio_stream_index: Some(stream_idx),
            start_segment,
            background: Some(true),
            requesting_node_url: self.uploads.requester_of(media_file_id),
            ..TranscodePassRequestedData::default()
        }))
    }

    /// The segment a pre-transcode pass should begin at so that the part the viewer is about to
    /// watch comes first: the one holding the resume position, as long as something from there
    /// on is still missing. `None` — begin at the first missing segment — once that part is
    /// complete, which is how the stretch before the resume position gets its turn.
    async fn resume_segment(
        &self,
        media_file_id: Uuid,
        input_path: &str,
        role: StreamRole,
        segment_prefix: &str,
        resume_milliseconds: Option<i64>,
    ) -> Result<Option<i32>, HlsError> {
        let Some(resume_milliseconds) = resume_milliseconds.filter(|milliseconds| *milliseconds > 0) else {
            return Ok(None);
        };
        let cache_dir = self.cache_dir(media_file_id);
        if !self.transcode.may_start_halfway(input_path, &cache_dir, matches!(role, StreamRole::Audio(_))).await? {
            return Ok(None);
        }
        let grid = self.transcode.grid_for(input_path, role).await?;
        let starts = &grid.starts;
        let resume_seconds = resume_milliseconds as f64 / 1000.0;
        let mut segment = 0;
        while segment + 1 < starts.len() && starts[segment + 1] <= resume_seconds {
            segment += 1;
        }
        if segment == 0 {
            return Ok(None);
        }
        let existing = self.transcode.existing_segments(&cache_dir, segment_prefix);
        let missing = (segment..starts.len()).any(|index| !existing.contains(&(index as i32)));
        Ok(missing.then_some(segment as i32))
    }
}
