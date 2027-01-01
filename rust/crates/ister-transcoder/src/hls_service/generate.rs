//! Writing the playlists of a media file: the master that was asked for and the playlist of
//! every rendition it names.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ister_wire::enums::SubtitleFormat;
use tracing::{debug, info, warn};
use uuid::Uuid;

use super::{
    EXT_M3U8, HlsError, HlsService, MediaFileView, STREAM_AUDIO_PREFIX, STREAM_VIDEO_PREFIX, fmp4_tag_of,
    has_stream_entries, is_audio_only, is_current_master, is_current_playlist, locked,
};
use crate::master_request::subtitle_format_name;
use crate::playlist::{self, FMP4_LABEL};
use crate::segment_upload::UploadTarget;
use crate::transcode_service::DONE_MARKER_PREFIX;
use crate::transcode_service::playlist_state::write_playlist_atomically;
use crate::{
    AudioQuality, MasterRequest, SegmentGrid, Stream, StreamCodecType, StreamRole, VideoQuality, burn_in, hls_codecs,
};

/// Holds a master playlist in the set of those being generated; gives it back however the
/// generation ends, also when it is dropped halfway.
struct InGeneration<'a> {
    service: &'a HlsService,
    cache_file: &'a Path,
}

impl Drop for InGeneration<'_> {
    fn drop(&mut self) {
        locked(&self.service.masters_in_generation).remove(self.cache_file);
    }
}

impl HlsService {
    /// Generates the master playlist that was asked for and the playlists of all its renditions,
    /// and writes them to the cache directory; for whoever consumes `TRANSCODE_REQUESTED`. When
    /// the media file is served by another node, or another node asked (`requesting_node_url`),
    /// every playlist is uploaded to that node.
    ///
    /// The keyframe probe can scan a whole video over the mount for minutes: the rows of the
    /// media file are read before it and nothing of the database is held while it runs.
    ///
    /// Returns false when nothing was generated because this very master playlist is being
    /// generated already: the playlists are then not there yet when this returns.
    pub async fn generate_all_playlists(
        &self,
        media_file_id: Uuid,
        wanted: &MasterRequest,
        requesting_node_url: Option<&str>,
    ) -> Result<bool, HlsError> {
        self.uploads.remember_upload_target(Some(media_file_id), requesting_node_url);
        let cache_file = self.cache_dir(media_file_id).join(wanted.cache_filename());

        // Duplicate TRANSCODE_REQUESTED events are common (re-sends after a timeout, the
        // pre-generation at scan time); that path stays free of the database.
        if cache_file.exists() && is_current_master(&std::fs::read_to_string(&cache_file)?) {
            debug!("Playlists already cached for {media_file_id}, skipping generation");
            self.upload_cached_playlists(media_file_id, &cache_file, requesting_node_url).await?;
            return Ok(true);
        }
        if !locked(&self.masters_in_generation).insert(cache_file.clone()) {
            debug!("Playlists for {media_file_id} are already being generated, dropping the duplicate request");
            return Ok(false);
        }
        let _in_generation = InGeneration { service: self, cache_file: &cache_file };
        self.generate_playlists(media_file_id, &cache_file, &wanted.effective()).await?;
        Ok(true)
    }

    async fn generate_playlists(&self, media_file_id: Uuid, cache_file: &Path, wanted: &MasterRequest) -> Result<(), HlsError> {
        let view = self.media_file(media_file_id).await?;
        let cache_dir = self.cache_dir(media_file_id);
        std::fs::create_dir_all(&cache_dir)?;
        // Fragmented MP4 only for a file whose passes sit on the timeline of the file itself:
        // that is what the video in MP4 and the sound in MPEG-TS have in common. The same goes
        // for sound in it.
        let mut fmp4_video = wanted.fmp4 && wanted.direct && fmp4_tag_of(&view.streams).is_some();
        let mut fmp4_audio = wanted.fmp4_audio && view.streams.iter().any(hls_codecs::fmp4_audio);
        if (fmp4_video || fmp4_audio)
            && !self.transcode.may_start_halfway(&self.resolve_input_path(&view).await?, &cache_dir, false).await?
        {
            fmp4_video = false;
            fmp4_audio = false;
        }
        let request = MasterRequest { fmp4: fmp4_video, fmp4_audio, ..wanted.clone() };
        if let Some(burn_subtitle) = request.burn_subtitle
            && burn_in::resolve(&view.streams, burn_subtitle).is_none()
        {
            warn!("Stream {burn_subtitle} is not a subtitle of {media_file_id}, no burned-in playlists written");
            return Ok(());
        }
        let master_content = playlist::build_master_playlist(&view.streams, &request);
        if !has_stream_entries(&master_content) {
            warn!(
                "Master playlist for {media_file_id} has no stream entries (streams not yet analyzed?), skipping cache write"
            );
            return Ok(());
        }
        self.pre_generate_stream_playlists(&view, &request).await?;
        if fmp4_video {
            let file_path = self.resolve_input_path(&view).await?;
            let grid = self.transcode.grid_for(&file_path, StreamRole::VideoCopy).await?;
            self.write_stream_playlist_if_absent(media_file_id, &file_path, &fmp4_playlist(), &grid).await?;
        }
        // The master playlist goes last, so that whoever waits for it only finds it once all
        // stream playlists exist.
        std::fs::write(cache_file, master_content)?;
        self.write_all_master_variants_for_audio_only(&view)?;
        debug!("Generated all playlists for {media_file_id}");

        if let Some(target) = self.uploads.upload_target(&view.directory, media_file_id).await? {
            self.upload_playlists(media_file_id, cache_file, target.as_ref()).await;
        }
        Ok(())
    }

    /// Sends every playlist of the file, the master that was asked for last: once that is there
    /// the others are too.
    async fn upload_playlists(&self, media_file_id: Uuid, master: &Path, target: &dyn UploadTarget) {
        let cache_dir = self.cache_dir(media_file_id);
        let mut playlists: Vec<PathBuf> = match std::fs::read_dir(&cache_dir) {
            Ok(files) => files
                .flatten()
                .map(|file| file.path())
                .filter(|file| file.to_string_lossy().ends_with(EXT_M3U8) && file != master)
                .collect(),
            Err(error) => {
                warn!("Could not list the playlists of {media_file_id}: {error}");
                return;
            }
        };
        playlists.sort();
        playlists.push(master.to_path_buf());
        for playlist in playlists {
            if let Err(error) = target.upload(media_file_id, &playlist).await {
                warn!("Playlist upload failed: {}: {error}", playlist.display());
            }
        }
    }

    /// The playlists were made for another viewer, at this node or before this one asked: the
    /// node that asks now has none of them, and would wait for them until it gives up.
    async fn upload_cached_playlists(
        &self,
        media_file_id: Uuid,
        master: &Path,
        requesting_node_url: Option<&str>,
    ) -> Result<(), HlsError> {
        if requesting_node_url.is_none() || self.uploads.requester_of(media_file_id).is_none() {
            return Ok(()); // asked for by this node itself, or by nobody in particular (a scan)
        }
        let Some(view) = self.media_files.find(media_file_id).await? else { return Ok(()) };
        if let Some(target) = self.uploads.upload_target(&view.directory, media_file_id).await? {
            self.upload_playlists(media_file_id, master, target.as_ref()).await;
        }
        Ok(())
    }

    // ========== Stream playlist pre-generation ==========

    async fn pre_generate_stream_playlists(&self, view: &MediaFileView, request: &MasterRequest) -> Result<(), HlsError> {
        let media_file_id = view.media_file.id;
        let burn_subtitle = request.burn_subtitle;
        let file_path = self.resolve_input_path(view).await?;
        let audio_only = is_audio_only(&view.streams);
        self.seed_probe_caches_for_audio_only(&file_path, view);
        let total_duration = self.transcode.get_total_duration(&file_path).await?;

        let streams = &view.streams;
        let audio_streams: Vec<&Stream> =
            streams.iter().filter(|stream| stream.codec_type == StreamCodecType::Audio).collect();
        // The same filter as the master playlist has: image subtitles never get a rendition in
        // the master, so writing their playlists ahead only produces orphans.
        let subtitle_streams: Vec<&Stream> = streams
            .iter()
            .filter(|stream| {
                matches!(stream.codec_type, StreamCodecType::ExternalSubtitle | StreamCodecType::Subtitle)
                    && !playlist::is_image_subtitle(stream)
            })
            .collect();

        // Audio-only files get every stream playlist regardless of the requested stream
        // settings: they are a few hundred bytes each, and it makes every master variant (see
        // `write_all_master_variants_for_audio_only`) a complete cache hit.
        let include_video =
            if audio_only { [true, true, true] } else { [request.direct, request.transcode, request.transcode] };

        let has_video_stream = streams.iter().any(playlist::is_real_video_stream);
        if self.transcode.get_cached_keyframes(&file_path).await?.is_empty() && !audio_only {
            warn!("No keyframes found for {file_path}, falling back to a synthetic grid");
        }

        if has_video_stream {
            if let Some(burn_subtitle) = burn_subtitle {
                self.pre_generate_burn_in_playlists(media_file_id, &file_path, burn_subtitle).await?;
            } else {
                for (quality, include) in VideoQuality::ORDINARY.into_iter().zip(include_video) {
                    if include {
                        self.pre_generate_video_playlist(media_file_id, &file_path, quality).await?;
                    }
                }
                if playlist::offers_full_hd(request, streams) {
                    self.pre_generate_video_playlist(media_file_id, &file_path, VideoQuality::Q1080p).await?;
                }
            }
        }

        // Every rendition the master names, and beside them the copy, 192k and 64k ones that go
        // with the video qualities asked for: a player that still holds an older master asks
        // for those.
        for (quality, include) in AudioQuality::BESIDE_VIDEO.into_iter().zip(include_video) {
            if include {
                self.pre_generate_audio_playlists(media_file_id, &file_path, &audio_streams, |_| quality).await?;
            }
        }
        for group in playlist::groups_of(request) {
            self.pre_generate_audio_playlists(media_file_id, &file_path, &audio_streams, |stream| {
                group.quality_of(stream, request.fmp4_audio)
            })
            .await?;
        }
        if burn_subtitle.is_some() {
            // The one subtitle is in the picture: no renditions, and no sprite sheets to warm up.
            return Ok(());
        }
        self.pre_generate_subtitle_playlists(media_file_id, &file_path, &subtitle_streams, request.subtitle_format, total_duration)
            .await?;
        // Runs on a task of its own and reports its own failure.
        let _warming = self.subtitles.warm_bitmap(media_file_id, streams);
        Ok(())
    }

    /// The playlists of the re-encoded variants with a subtitle burned in; they share the grid
    /// of the ordinary ones.
    async fn pre_generate_burn_in_playlists(&self, media_file_id: Uuid, file_path: &str, burn_subtitle: Uuid) -> Result<(), HlsError> {
        let grid = self.transcode.grid_for(file_path, StreamRole::VideoEncode).await?;
        for quality in VideoQuality::ORDINARY {
            if quality == VideoQuality::Copy {
                continue;
            }
            let label = burn_in::label(quality, burn_subtitle);
            let filename = format!("{STREAM_VIDEO_PREFIX}{label}{EXT_M3U8}");
            self.write_vod_playlist_if_absent(media_file_id, file_path, &filename, &grid, |index| {
                format!("seg_video_{label}_{index:05}.ts")
            })
            .await?;
        }
        Ok(())
    }

    async fn pre_generate_video_playlist(&self, media_file_id: Uuid, file_path: &str, quality: VideoQuality) -> Result<(), HlsError> {
        let label = quality.label();
        let role = if quality == VideoQuality::Copy { StreamRole::VideoCopy } else { StreamRole::VideoEncode };
        let grid = self.transcode.grid_for(file_path, role).await?;
        let filename = format!("{STREAM_VIDEO_PREFIX}{label}{EXT_M3U8}");
        self.write_vod_playlist_if_absent(media_file_id, file_path, &filename, &grid, |index| {
            format!("seg_video_{label}_{index:05}.ts")
        })
        .await
    }

    async fn pre_generate_audio_playlists(
        &self,
        media_file_id: Uuid,
        file_path: &str,
        audio_streams: &[&Stream],
        served_as: impl Fn(&Stream) -> AudioQuality,
    ) -> Result<(), HlsError> {
        for stream in audio_streams {
            let filename = playlist::audio_playlist_name(stream, served_as(stream));
            let grid = self.transcode.grid_for(file_path, StreamRole::Audio(stream.stream_index)).await?;
            self.write_stream_playlist_if_absent(media_file_id, file_path, &filename, &grid).await?;
        }
        Ok(())
    }

    async fn pre_generate_subtitle_playlists(
        &self,
        media_file_id: Uuid,
        file_path: &str,
        subtitle_streams: &[&Stream],
        subtitle_format: SubtitleFormat,
        total_duration: f64,
    ) -> Result<(), HlsError> {
        let format_label = subtitle_format_name(subtitle_format).to_lowercase();
        for stream in subtitle_streams {
            let subtitle_id = stream.id;
            let filename = format!("stream_sub_{subtitle_id}_{format_label}{EXT_M3U8}");
            if subtitle_format == SubtitleFormat::Srt {
                let content = playlist::build_single_segment_playlist(total_duration, &format!("sub_{subtitle_id}.srt"));
                self.write_playlist_if_absent(media_file_id, &filename, &content)?;
            } else {
                // Subtitle segments are written by the subtitle service itself, so they always
                // exist: this grid is deliberately untrimmed.
                let grid = self.transcode.grid_for(file_path, StreamRole::Subtitle).await?;
                self.write_vod_playlist_if_absent(media_file_id, file_path, &filename, &grid, |index| {
                    format!("seg_sub_{subtitle_id}_{index:05}.vtt")
                })
                .await?;
            }
        }
        Ok(())
    }

    /// For audio-only files, also writes the master playlists for every other combination of
    /// stream settings a client can ask for. All stream playlists exist for audio-only files
    /// (see `pre_generate_stream_playlists`), so each variant is a handful of string writes and
    /// any later choice of stream settings is a cache hit instead of a round trip over the queue.
    fn write_all_master_variants_for_audio_only(&self, view: &MediaFileView) -> Result<(), HlsError> {
        if !is_audio_only(&view.streams) {
            return Ok(());
        }
        for (direct, transcode) in [(true, false), (false, true), (true, true)] {
            for format in [SubtitleFormat::Webvtt, SubtitleFormat::Srt] {
                let request = MasterRequest::new(direct, transcode, format);
                let variant_file = self.cache_dir(view.media_file.id).join(request.cache_filename());
                if variant_file.exists() {
                    continue;
                }
                let content = playlist::build_master_playlist(&view.streams, &request);
                if has_stream_entries(&content) {
                    std::fs::write(variant_file, content)?;
                }
            }
        }
        Ok(())
    }

    async fn write_stream_playlist_if_absent(
        &self,
        media_file_id: Uuid,
        file_path: &str,
        filename: &str,
        grid: &Arc<SegmentGrid>,
    ) -> Result<(), HlsError> {
        let cache_file = self.cache_dir(media_file_id).join(filename);
        if !is_current_playlist(&cache_file)? {
            let built = playlist::build_stream_playlist(filename, &grid.starts, grid.end)?;
            let content = self.seek_tagged(file_path, &cache_file, built).await?;
            self.publish_stream_playlist(media_file_id, &cache_file, &content).await?;
        }
        Ok(())
    }

    /// As [`Self::write_stream_playlist_if_absent`], for a playlist whose segments are named by
    /// their index through `namer`.
    async fn write_vod_playlist_if_absent(
        &self,
        media_file_id: Uuid,
        file_path: &str,
        filename: &str,
        grid: &Arc<SegmentGrid>,
        namer: impl Fn(usize) -> String,
    ) -> Result<(), HlsError> {
        let cache_file = self.cache_dir(media_file_id).join(filename);
        if !is_current_playlist(&cache_file)? {
            let built = playlist::build_vod_playlist(&grid.starts, grid.end, |_, _, index| namer(index))?;
            let content = self.seek_tagged(file_path, &cache_file, built).await?;
            self.publish_stream_playlist(media_file_id, &cache_file, &content).await?;
        }
        Ok(())
    }

    /// Puts a freshly built stream playlist in place of an absent or older-generation one.
    ///
    /// Building it can take long (the probes behind the grid), and somebody else — another
    /// consumer on a duplicate event, or a player asking for this playlist directly — may have
    /// built and written the same one in the meantime. Whoever comes second must find a current
    /// playlist and leave it alone: without the second look it would take the fresh playlist for
    /// an old one and delete the segments its passes are writing.
    pub(super) async fn publish_stream_playlist(&self, media_file_id: Uuid, cache_file: &Path, content: &str) -> Result<(), HlsError> {
        let lock = locked(&self.playlist_publish_locks).entry(media_file_id).or_default().clone();
        let _publishing = lock.lock().await;
        if is_current_playlist(cache_file)? {
            return Ok(());
        }
        self.retire_older_generation(media_file_id, cache_file).await;
        write_playlist_atomically(cache_file, content)?;
        Ok(())
    }

    /// Marks the playlist of a rendition whose passes may begin halfway. The node that serves a
    /// viewer reads it from there — it has the playlist, but not necessarily the probe results.
    pub(super) async fn seek_tagged(&self, file_path: &str, playlist_file: &Path, content: String) -> Result<String, HlsError> {
        let name = playlist_file.file_name().unwrap_or_default().to_string_lossy();
        let audio = name.starts_with(STREAM_AUDIO_PREFIX);
        if !audio && !name.starts_with(STREAM_VIDEO_PREFIX) {
            return Ok(content);
        }
        let cache_dir = playlist_file.parent().unwrap_or(Path::new(""));
        if self.transcode.may_start_halfway(file_path, cache_dir, audio).await? {
            Ok(playlist::with_seek_tag(&content))
        } else {
            Ok(content)
        }
    }

    /// A playlist of an older generation is about to be replaced: the segments written for it
    /// sit on that generation's timeline, and a rendition must not be assembled from both. They
    /// go before the new playlist appears, so no player that reads the new one can be handed an
    /// old segment.
    async fn retire_older_generation(&self, media_file_id: Uuid, playlist_file: &Path) {
        let name = playlist_file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !playlist_file.exists() || !(name.starts_with(STREAM_VIDEO_PREFIX) || name.starts_with(STREAM_AUDIO_PREFIX)) {
            return;
        }
        let rendition = name.strip_prefix("stream_").and_then(|rest| rest.strip_suffix(EXT_M3U8)).unwrap_or_default();
        let segment_prefix = format!("seg_{rendition}_");
        info!("Removing the segments of {segment_prefix} for {media_file_id}: written by an older generation");
        let done_marker = format!("{DONE_MARKER_PREFIX}{segment_prefix}");
        if let Some(cache_dir) = playlist_file.parent() {
            self.transcode.delete_segments(cache_dir, |file| file.starts_with(&segment_prefix) || file == done_marker);
        }
        self.shared_tmp.retire(media_file_id).await;
    }

    fn write_playlist_if_absent(&self, media_file_id: Uuid, filename: &str, content: &str) -> Result<(), HlsError> {
        let cache_file = self.cache_dir(media_file_id).join(filename);
        if !cache_file.exists() {
            std::fs::write(cache_file, content)?;
        }
        Ok(())
    }
}

/// The playlist of the copied video in fragmented MP4.
fn fmp4_playlist() -> String {
    format!("{STREAM_VIDEO_PREFIX}{FMP4_LABEL}{EXT_M3U8}")
}
