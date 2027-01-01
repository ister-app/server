//! Serving segments: what is in the cache directory is served, and for what is not, a pass is
//! waited for or asked for.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ister_wire::enums::EventType;
use ister_wire::messages::TranscodePassRequestedData;
use tracing::debug;
use uuid::Uuid;

use super::{
    HlsError, HlsService, PASS_CATEGORY_AUDIO, PASS_CATEGORY_VIDEO, SEG_AUDIO_PREFIX, SEG_VIDEO_PREFIX, fmp4_tag_of,
    locked, now_millis, touch,
};
use crate::pass_work_dir::{self, FMP4_SUFFIX};
use crate::playlist::{FMP4_INIT, FMP4_INIT_SUFFIX, FMP4_LABEL};
use crate::range_planner::{Decision, RangePlanner};
use crate::transcode_service::{PassError, pass_key_for};
use crate::{AudioQuality, hls_codecs};

const SEGMENT_POLL_MS: i64 = 100;
const DECISION_INTERVAL_MS: i64 = 2000;

/// How often, per rendition, a served segment makes this node look at what lies ahead of it.
const LOOK_AHEAD_INTERVAL_MS: i64 = 5000;

const SHARED_SYNC_INTERVAL_MS: i64 = 500;

/// One segment request.
#[derive(Debug, Clone)]
struct SegmentRequest {
    media_file_id: Uuid,
    cache_file: PathBuf,
    /// `<mediaFileId>_video_<label>` / `<mediaFileId>_audio_<idx>_<label>`
    rendition: String,
    segment_prefix: String,
    index: i32,
    pass_category: &'static str,
    quality_label: String,
    /// The audio stream index, or `None` for video.
    audio_stream_index: Option<i32>,
}

/// The parts of a segment name between its underscores, without its extension.
fn name_parts(segment_filename: &str) -> Vec<String> {
    segment_filename.replace(".ts", "").replace(FMP4_SUFFIX, "").split('_').map(str::to_string).collect()
}

fn part<'a>(parts: &'a [String], index: usize, segment_filename: &str) -> Result<&'a str, HlsError> {
    parts
        .get(index)
        .map(String::as_str)
        .ok_or_else(|| HlsError::Internal(format!("Not the name of a segment: {segment_filename}")))
}

fn number<T: std::str::FromStr>(text: &str, segment_filename: &str) -> Result<T, HlsError> {
    text.parse().map_err(|_| HlsError::BadRequest(format!("Not a number in segment name {segment_filename}: {text}")))
}

/// The index a segment name ends with; a name that ends with something else counts as the first.
fn segment_index(name_parts: &[String]) -> i32 {
    name_parts.last().and_then(|last| last.parse().ok()).unwrap_or(0)
}

impl HlsService {
    /// The path of a (cached) video segment, `seg_video_<label>_NNNNN.ts` or `.m4s`.
    ///
    /// A segment that is not there is waited for: a pass that is on its way to it, or one that
    /// is asked for with a `TRANSCODE_PASS_REQUESTED` event. See [`HlsService::get_audio_segment`]
    /// for the errors.
    pub async fn get_video_segment(&self, media_file_id: Uuid, segment_filename: &str) -> Result<PathBuf, HlsError> {
        let cache_file = self.cache_dir(media_file_id).join(segment_filename);
        let parts = name_parts(segment_filename);
        let quality_label = part(&parts, 2, segment_filename)?;
        self.segment_or_wait(SegmentRequest {
            media_file_id,
            cache_file,
            rendition: format!("{media_file_id}_video_{quality_label}"),
            segment_prefix: format!("{SEG_VIDEO_PREFIX}{quality_label}_"),
            index: segment_index(&parts),
            pass_category: PASS_CATEGORY_VIDEO,
            quality_label: quality_label.to_string(),
            audio_stream_index: None,
        })
        .await
    }

    /// The path of the initialization segment of the copied video in fragmented MP4. It is made
    /// on the spot when it is not there: a player asks for it before any segment, and it must
    /// not have to wait for a pass that begins where the player does not want to be.
    pub async fn get_fmp4_init(&self, media_file_id: Uuid) -> Result<PathBuf, HlsError> {
        let cache_file = self.cache_dir(media_file_id).join(FMP4_INIT);
        self.shared_tmp.sync_from_shared(media_file_id, &cache_file).await;
        if cache_file.exists() {
            touch(&cache_file)?;
            return Ok(cache_file);
        }
        let view = self.media_file(media_file_id).await?;
        let file_path = self.resolve_input_path(&view).await?;
        let Some(tag) = fmp4_tag_of(&view.streams) else {
            return Err(HlsError::SegmentUnavailable(format!("No fragmented MP4 for the video of {media_file_id}")));
        };
        let transcode = self.transcode.clone();
        self.get_cached_or_generate_binary(cache_file, |out| async move {
            transcode.generate_fmp4_init(&file_path, &out, tag).await
        })
        .await
    }

    /// The path of the initialization segment of an audio stream in fragmented MP4, made on the
    /// spot like that of the video.
    pub async fn get_fmp4_audio_init(&self, media_file_id: Uuid, stream_idx: i32) -> Result<PathBuf, HlsError> {
        let cache_file =
            self.cache_dir(media_file_id).join(format!("{SEG_AUDIO_PREFIX}{stream_idx}_{FMP4_LABEL}_{FMP4_INIT_SUFFIX}"));
        self.shared_tmp.sync_from_shared(media_file_id, &cache_file).await;
        if cache_file.exists() {
            touch(&cache_file)?;
            return Ok(cache_file);
        }
        let view = self.media_file(media_file_id).await?;
        if !view.streams.iter().any(|stream| stream.stream_index == stream_idx && hls_codecs::fmp4_audio(stream)) {
            return Err(HlsError::SegmentUnavailable(format!(
                "No fragmented MP4 for audio stream {stream_idx} of {media_file_id}"
            )));
        }
        let file_path = self.resolve_input_path(&view).await?;
        let transcode = self.transcode.clone();
        self.get_cached_or_generate_binary(cache_file, |out| async move {
            transcode.generate_fmp4_audio_init(&file_path, &out, stream_idx).await
        })
        .await
    }

    /// The path of a (cached) audio segment.
    ///
    /// All qualities (`copy` among them) are `seg_audio_<streamIdx>_<quality>_NNNNN.ts` (`.m4s`
    /// for the copy in fragmented MP4), produced by a pass that is waited for, or asked for with
    /// a `TRANSCODE_PASS_REQUESTED` event. The older `seg_audio_<start>_<duration>_<streamIdx>_copy.ts`
    /// (one segment spanning the whole file) is still generated on demand for playlists cached
    /// before copied audio was segmented; the retention of the cache retires those.
    ///
    /// Errors: [`HlsError::SegmentUnavailable`] for a segment a complete rendition does not
    /// have, [`HlsError::Unavailable`] when the pass failed or the segment did not come within
    /// `segment_timeout`, [`HlsError::NotFound`] for a media file that does not exist.
    pub async fn get_audio_segment(&self, media_file_id: Uuid, segment_filename: &str) -> Result<PathBuf, HlsError> {
        let parts = name_parts(segment_filename);
        let cache_file = self.cache_dir(media_file_id).join(segment_filename);

        if parts.last().map(String::as_str) == Some("copy") {
            if cache_file.exists() {
                // Cache hits stay free of the database: repeated segment requests are the
                // common case and must not compete for connections during playback.
                touch(&cache_file)?;
                return Ok(cache_file);
            }
            let audio_idx: i32 = number(part(&parts, 4, segment_filename)?, segment_filename)?;
            // Everything of the database is read up front: the generator below runs FFmpeg.
            let view = self.media_file(media_file_id).await?;
            let codec_name = view
                .streams
                .iter()
                .find(|stream| stream.stream_index == audio_idx)
                .and_then(|stream| stream.codec_name.clone())
                .unwrap_or_else(|| "aac".to_string());
            let file_path = self.resolve_input_path(&view).await?;
            let start: f64 = number(part(&parts, 2, segment_filename)?, segment_filename)?;
            let duration: f64 = number(part(&parts, 3, segment_filename)?, segment_filename)?;
            let transcode = self.transcode.clone();
            return self
                .get_cached_or_generate_binary(cache_file, |out| async move {
                    transcode
                        .generate_audio_segment(&file_path, &out, start, duration, audio_idx, AudioQuality::Copy, &codec_name)
                        .await
                })
                .await;
        }

        // seg_audio_{streamIdx}_{quality}_{%05d}
        let stream_idx: i32 = number(part(&parts, 2, segment_filename)?, segment_filename)?;
        let quality_label = part(&parts, 3, segment_filename)?;
        self.segment_or_wait(SegmentRequest {
            media_file_id,
            cache_file,
            rendition: format!("{media_file_id}_audio_{stream_idx}_{quality_label}"),
            segment_prefix: format!("{SEG_AUDIO_PREFIX}{stream_idx}_{quality_label}_"),
            index: segment_index(&parts),
            pass_category: PASS_CATEGORY_AUDIO,
            quality_label: quality_label.to_string(),
            audio_stream_index: Some(stream_idx),
        })
        .await
    }

    /// Serves a segment, or waits for it — and decides what it waits *for*.
    ///
    /// A segment in the cache directory is whole (it only gets there by an atomic move), so a
    /// hit is served at once. On a miss [`RangePlanner`] either finds a pass that will be at
    /// this segment within `seek_wait`, or a pass that begins at this segment is requested:
    /// that is what lets a viewer resume at minute sixty without waiting for the first hour to
    /// be encoded. The decision is taken again every couple of seconds, so a pass that died, or
    /// that was stopped because its range ended just short of here, is replaced.
    async fn segment_or_wait(&self, request: SegmentRequest) -> Result<PathBuf, HlsError> {
        let cache_dir = self.cache_dir(request.media_file_id);
        self.transcode.touch_demand(&cache_dir, &request.segment_prefix, request.index);
        if let Some(viewer_demand) = self.viewer_demand() {
            viewer_demand.requested(&cache_dir, &request.segment_prefix, request.index);
        }
        if let Some(stable) = self.transcode.stable_segment_or_null(&request.cache_file)? {
            self.look_ahead(&request, &cache_dir).await;
            return Ok(stable);
        }
        std::fs::create_dir_all(&cache_dir)?;

        let mut wait = SegmentWait::new(self, request, cache_dir);
        loop {
            let now = now_millis();
            if let Some(stable) = wait.poll(now).await? {
                return Ok(stable);
            }
            let rest = (wait.deadline - now).clamp(10, SEGMENT_POLL_MS);
            tokio::time::sleep(Duration::from_millis(rest as u64)).await;
        }
    }

    /// Keeps the stretch right ahead of a viewer on its way. A pass that got far enough ahead of
    /// its viewer was stopped (see [`crate::viewer_demand::ViewerDemand`]); without this the
    /// viewer would run into the end of what it wrote and wait there for a new pass to start up.
    /// So with every segment that is served, the first missing one within the look-ahead is
    /// planned as if it had been asked for — except that it is not needed for as long as the
    /// viewer takes to get there, which is the time a running pass gets to reach it before
    /// another one is started.
    async fn look_ahead(&self, served: &SegmentRequest, cache_dir: &Path) {
        let Some(viewer_demand) = self.viewer_demand() else { return };
        if viewer_demand.look_ahead_seconds() <= 0.0 {
            return;
        }
        let now = now_millis();
        {
            let mut next_look_ahead = locked(&self.next_look_ahead);
            if next_look_ahead.get(&served.rendition).is_some_and(|next| now < *next) {
                return;
            }
            next_look_ahead.insert(served.rendition.clone(), now + LOOK_AHEAD_INTERVAL_MS);
        }
        let starts = viewer_demand.starts(cache_dir, &served.segment_prefix);
        let Some(served_start) = usize::try_from(served.index).ok().and_then(|index| starts.get(index).copied()) else {
            return;
        };
        if self.transcode.has_done_marker(cache_dir, &served.segment_prefix)
            || !self.transcode.playlist_allows_seek(cache_dir, &served.segment_prefix)
        {
            return;
        }
        let existing: BTreeSet<i32> =
            self.transcode.existing_segments(cache_dir, &served.segment_prefix).into_iter().collect();
        let horizon = served_start + viewer_demand.look_ahead_seconds();
        for (index, start) in starts.iter().enumerate().skip(served.index as usize + 1) {
            if *start > horizon {
                break;
            }
            let index = index as i32;
            if existing.contains(&index) {
                continue;
            }
            let plays_in_ms = ((start - served_start) * 1000.0) as i64;
            let ahead = SegmentRequest {
                cache_file: pass_work_dir::segment_path(cache_dir, &served.segment_prefix, index),
                index,
                ..served.clone()
            };
            let planned = SegmentWait::new(self, ahead, cache_dir.to_path_buf()).plan_ahead(now, &existing, plays_in_ms).await;
            if let Err(error) = planned {
                // Looking ahead is a courtesy: the segment that was asked for is there and is
                // served.
                debug!("Could not look ahead of segment {} of {}: {error}", served.index, served.rendition);
            }
            return;
        }
    }

    fn planner_of(&self, rendition: &str) -> Arc<RangePlanner> {
        locked(&self.planners).entry(rendition.to_string()).or_default().clone()
    }

    /// Sends a `TRANSCODE_PASS_REQUESTED` event for the stretch the planner asked for. The media
    /// file is only read here, when an event actually needs to be sent.
    async fn request_pass(&self, request: &SegmentRequest, pass_key: String, range: Decision) -> Result<(), HlsError> {
        let view = self.media_file(request.media_file_id).await?;
        let input_path = self.resolve_input_path(&view).await?;
        let data = TranscodePassRequestedData {
            event_type: Some(EventType::TranscodePassRequested),
            media_file_id: Some(request.media_file_id),
            pass_key: Some(pass_key),
            media_file_path: Some(input_path),
            pass_category: Some(request.pass_category.to_string()),
            quality_label: Some(request.quality_label.clone()),
            audio_stream_index: request.audio_stream_index,
            start_segment: (range.start > 0).then_some(range.start),
            end_segment: range.end_exclusive,
            requesting_node_url: self.uploads.requester_of(request.media_file_id),
            ..TranscodePassRequestedData::default()
        };
        self.events
            .send_transcode_pass_requested(data, &view.directory.name)
            .await
            .map_err(|error| HlsError::Internal(format!("Could not send TRANSCODE_PASS_REQUESTED: {error:#}")))
    }

    /// Returns the cached file, generating it first when absent. The generator writes to a
    /// `.part` sibling that is moved into place on success: the cache file either does not exist
    /// or is complete, so a request arriving while it is generated can never be served half a
    /// file (the client would see it as a corrupt segment and, for players built on FFmpeg, ask
    /// again from byte 0 in a loop). Requests for the same file at the same time share one
    /// generation through a lock per file instead of racing a second FFmpeg run.
    async fn get_cached_or_generate_binary<G, F>(&self, cache_file: PathBuf, generator: G) -> Result<PathBuf, HlsError>
    where
        G: FnOnce(PathBuf) -> F,
        F: Future<Output = Result<(), PassError>>,
    {
        if cache_file.exists() {
            touch(&cache_file)?;
            return Ok(cache_file);
        }
        if let Some(cache_dir) = cache_file.parent() {
            std::fs::create_dir_all(cache_dir)?;
        }
        let lock = locked(&self.binary_generation_locks).entry(cache_file.clone()).or_default().clone();
        let generated = async {
            let _generating = lock.lock().await;
            if !cache_file.exists() {
                let mut part_name = cache_file.file_name().unwrap_or_default().to_os_string();
                part_name.push(".part");
                let part_file = cache_file.with_file_name(part_name);
                generator(part_file.clone()).await?;
                std::fs::rename(&part_file, &cache_file)?;
            }
            Ok::<(), HlsError>(())
        }
        .await;
        locked(&self.binary_generation_locks).remove(&cache_file);
        generated?;
        Ok(cache_file)
    }
}

/// The state of one request waiting for one segment; [`SegmentWait::poll`] is one round of the
/// loop in `segment_or_wait` and returns the segment as soon as it is there.
struct SegmentWait<'a> {
    service: &'a HlsService,
    request: SegmentRequest,
    cache_dir: PathBuf,
    planner: Arc<RangePlanner>,
    deadline: i64,
    next_decision: i64,
    next_sync: i64,
    waiting_on: Option<String>,
}

impl<'a> SegmentWait<'a> {
    fn new(service: &'a HlsService, request: SegmentRequest, cache_dir: PathBuf) -> Self {
        let planner = service.planner_of(&request.rendition);
        Self {
            service,
            request,
            cache_dir,
            planner,
            deadline: now_millis() + service.segment_timeout.as_millis() as i64,
            next_decision: 0,
            next_sync: 0,
            waiting_on: None,
        }
    }

    fn seek_wait_ms(&self) -> i64 {
        self.service.seek_wait.as_millis() as i64
    }

    /// The segment, or `None` when it is not there yet.
    async fn poll(&mut self, now: i64) -> Result<Option<PathBuf>, HlsError> {
        let transcode = &self.service.transcode;
        if now >= self.next_sync {
            self.service
                .shared_tmp
                .sync_segment_from_shared(self.request.media_file_id, &self.request.cache_file, &self.request.segment_prefix)
                .await;
            self.next_sync = now + SHARED_SYNC_INTERVAL_MS;
        }
        if let Some(stable) = transcode.stable_segment_or_null(&self.request.cache_file)? {
            return Ok(Some(stable));
        }
        if let Some(stable) = self.check_done_marker()? {
            return Ok(Some(stable));
        }
        if let Some(waiting_on) = &self.waiting_on
            && transcode.has_failed_pass(waiting_on)
        {
            return Err(HlsError::Unavailable(format!("FFmpeg pass failed for: {waiting_on}")));
        }
        if now >= self.deadline {
            return Err(HlsError::Unavailable(format!(
                "Timeout waiting for HLS segment: {}",
                self.request.cache_file.display()
            )));
        }
        if now >= self.next_decision { self.decide(now).await } else { Ok(None) }
    }

    /// What a `done_` marker means for a segment that is not there.
    fn check_done_marker(&self) -> Result<Option<PathBuf>, HlsError> {
        let transcode = &self.service.transcode;
        if !transcode.has_done_marker(&self.cache_dir, &self.request.segment_prefix) {
            return Ok(None);
        }
        // A pass may have delivered the segment and finished between the caller's look and this
        // one: look again before concluding anything from the marker.
        if let Some(stable) = transcode.stable_segment_or_null(&self.request.cache_file)? {
            return Ok(Some(stable));
        }
        if !transcode.advertises(&self.cache_dir, &self.request.segment_prefix, self.request.index) {
            // The rendition is complete and this segment is not part of it: the stream ended
            // earlier than the playlist the player holds (an older copy) says.
            return Err(HlsError::SegmentUnavailable(format!(
                "Segment not produced by FFmpeg pass: {}",
                self.request.cache_file.display()
            )));
        }
        // Marked complete, yet a segment of it is gone: it has to be produced again.
        transcode.withdraw_done_marker(&self.cache_dir, &self.request.segment_prefix);
        Ok(None)
    }

    /// Plans a segment nobody waits for yet: a pass is requested unless one is on its way that
    /// will be there within `needed_in_ms`.
    async fn plan_ahead(&self, now: i64, existing: &BTreeSet<i32>, needed_in_ms: i64) -> Result<(), HlsError> {
        let transcode = &self.service.transcode;
        let decision = self.planner.decide(
            self.request.index,
            existing,
            now,
            true,
            needed_in_ms.max(self.seek_wait_ms()),
            &transcode.active_starts(&self.request.rendition),
        );
        let pass_key = pass_key_for(&self.request.rendition, decision.start);
        if decision.request && !transcode.has_failed_pass(&pass_key) {
            debug!("Requesting {pass_key} ahead of its viewer");
            self.service.request_pass(&self.request, pass_key, decision).await?;
        }
        Ok(())
    }

    /// Asks the planner whether to keep waiting for a running pass or to request one.
    async fn decide(&mut self, now: i64) -> Result<Option<PathBuf>, HlsError> {
        let transcode = &self.service.transcode;
        self.next_decision = now + DECISION_INTERVAL_MS;
        let existing: BTreeSet<i32> =
            transcode.existing_segments(&self.cache_dir, &self.request.segment_prefix).into_iter().collect();
        let decision = self.planner.decide(
            self.request.index,
            &existing,
            now,
            transcode.playlist_allows_seek(&self.cache_dir, &self.request.segment_prefix),
            self.seek_wait_ms(),
            &transcode.active_starts(&self.request.rendition),
        );
        let waiting_on = pass_key_for(&self.request.rendition, decision.start);
        self.waiting_on = Some(waiting_on.clone());
        if transcode.has_failed_pass(&waiting_on) {
            // A pass that failed here is not tried again on every request of every viewer.
            return Err(HlsError::Unavailable(format!("FFmpeg pass failed for: {waiting_on}")));
        }
        if decision.request {
            // The pass that was on its way may just have delivered it and ended, which to the
            // planner looks like nobody working on it.
            if let Some(stable) = transcode.stable_segment_or_null(&self.request.cache_file)? {
                return Ok(Some(stable));
            }
            self.service.request_pass(&self.request, waiting_on, decision).await?;
        }
        Ok(None)
    }
}
