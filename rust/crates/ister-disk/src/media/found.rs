//! MEDIA_FILE_FOUND: the scanner only saves the row of a video file; reading the file itself
//! (duration, streams, crop, episode boundaries, a background still) happens here.
//!
//! All of that runs ffprobe and ffmpeg, which on a slow disk takes minutes per file, so none of
//! it happens inside a transaction. Only storing the result is one short transaction; the events
//! that need those rows go out after its commit.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ister_core::ffmpeg::Ffmpeg;
use ister_core::messaging::Handler;
use ister_core::{HandlerError, activity};
use ister_db::rows::{MediaFile, MediaFileEpisode, MediaFileStream};
use ister_wire::EventType;
use ister_wire::messages::{DetectSegmentsData, ImageFoundData, MediaFileFoundData, SubtitleExtractRequestedData};
use sqlx::PgPool;
use uuid::Uuid;

use super::streams::{self, ProbedStream, UNKNOWN, VIDEO, VideoFormat};
use super::{background, boundaries, crop, duration, sidecar, tools};
use crate::activity::{Subject, describe_media_file};
use crate::deps::DiskDeps;
use crate::events::Events;
use crate::store::DirectoryContext;
use crate::{path_strings, store};

/// What ffprobe and ffmpeg found out about a file; nothing of it is in the database yet.
#[derive(Debug, Clone, PartialEq)]
pub struct Analysis {
    pub duration_in_milliseconds: i64,
    pub streams: Vec<ProbedStream>,
    /// The episodes of the file with their slice of it; fewer than two for an ordinary file.
    pub parts: Vec<MediaFileEpisode>,
}

pub struct MediaFileFoundHandler {
    deps: DiskDeps,
    ffmpeg: Arc<Ffmpeg>,
}

impl MediaFileFoundHandler {
    /// Analysis is background work: it runs ffmpeg and ffprobe at a lower priority when it can.
    pub fn new(deps: DiskDeps) -> Self {
        let ffmpeg = tools::background(&deps);
        Self::with_ffmpeg(deps, ffmpeg)
    }

    pub fn with_ffmpeg(deps: DiskDeps, ffmpeg: Arc<Ffmpeg>) -> Self {
        Self { deps, ffmpeg }
    }

    /// The slow part: the streams and the duration, the crop, and where the episodes begin.
    pub async fn analyze(&self, media_file: &MediaFile, input: &str) -> Result<Analysis, HandlerError> {
        activity::step("probe");
        let check = streams::check_for_streams(&self.ffmpeg, input).await?;
        let duration = if check.duration_in_milliseconds > 0 {
            check.duration_in_milliseconds
        } else {
            duration::duration_by_decoding(&self.ffmpeg, input).await?
        };
        let mut streams = check.streams;
        activity::step("crop");
        // Black bars are looked for on the primary video stream. A failure leaves the columns
        // empty, so that the scan's backfill tries again later.
        if let Some(video) = streams.iter_mut().find(|s| s.codec_type == VIDEO && s.width > 0 && s.height > 0) {
            video.crop = crop::detect_crop(&self.ffmpeg, input, duration, video.width, video.height).await;
        }
        let parts = self.locate_episode_boundaries(media_file.id, input, duration).await?;
        Ok(Analysis { duration_in_milliseconds: duration, streams, parts })
    }

    /// For a file with several episodes: where each one starts, preferably from the chapter
    /// markers. Gives the same answer when the file is analyzed again.
    async fn locate_episode_boundaries(
        &self,
        media_file_id: Uuid,
        input: &str,
        duration: i64,
    ) -> Result<Vec<MediaFileEpisode>, HandlerError> {
        let mut parts = episodes_of_file(&self.deps.pool, media_file_id).await?;
        if parts.len() < 2 || duration <= 0 {
            return Ok(parts);
        }
        activity::step("boundaries");
        let starts = boundaries::boundary_starts(&self.ffmpeg, input, duration, parts.len()).await;
        for index in 0..parts.len() {
            let start = starts.get(index).copied().unwrap_or(duration);
            let end = starts.get(index + 1).copied().unwrap_or(duration);
            parts[index].start_in_milliseconds = start;
            parts[index].duration_in_milliseconds = end - start;
        }
        Ok(parts)
    }

    /// The short transaction: replaces the stream rows and stores duration, crop and boundaries.
    /// Then asks for an SRT of every text subtitle in the file, one event per stream: that remux
    /// reads the whole container, and a helper node may do it.
    pub async fn persist(
        &self,
        ctx: &DirectoryContext,
        media_file: &MediaFile,
        analysis: &Analysis,
    ) -> Result<(), HandlerError> {
        let now = Utc::now();
        let mut tx = self.deps.pool.begin().await?;
        // Every stream row of the file goes, so that analyzing it again cannot collide with
        // what the first time left.
        sqlx::query("delete from media_file_stream_entity where media_file_entity_id = $1")
            .bind(media_file.id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "update media_file_entity set duration_in_milliseconds = $2, date_updated = $3
             where id = $1 and duration_in_milliseconds is distinct from $2",
        )
        .bind(media_file.id)
        .bind(analysis.duration_in_milliseconds)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        for stream in &analysis.streams {
            sqlx::query(
                "insert into media_file_stream_entity
                   (id, date_created, date_updated, media_file_entity_id, stream_index, codec_name, codec_type, width,
                    height, path, language, title, crop_x, crop_y, crop_width, crop_height, profile, level, pix_fmt,
                    color_transfer, color_primaries, frame_rate, dv_profile, dv_level, dv_compatibility)
                 values ($1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20,
                         $21, $22, $23, $24)",
            )
            .bind(stream.id)
            .bind(now)
            .bind(media_file.id)
            .bind(stream.stream_index)
            .bind(&stream.codec_name)
            .bind(stream.codec_type)
            .bind(stream.width)
            .bind(stream.height)
            .bind(&media_file.path)
            .bind(&stream.language)
            .bind(&stream.title)
            .bind(stream.crop.map(|crop| crop.x))
            .bind(stream.crop.map(|crop| crop.y))
            .bind(stream.crop.map(|crop| crop.w))
            .bind(stream.crop.map(|crop| crop.h))
            .bind(&stream.format.profile)
            .bind(stream.format.level)
            .bind(&stream.format.pix_fmt)
            .bind(&stream.format.color_transfer)
            .bind(&stream.format.color_primaries)
            .bind(stream.format.frame_rate)
            .bind(stream.format.dv_profile)
            .bind(stream.format.dv_level)
            .bind(stream.format.dv_compatibility)
            .execute(&mut *tx)
            .await?;
        }
        // The delete above also took the sidecar subtitles (s01e01.nl.srt) that were linked
        // while the analysis ran, and one scanned before this file's row existed was never
        // linked at all.
        sidecar::link_all_for(&mut tx, ctx.directory.id, media_file).await?;
        if analysis.parts.len() >= 2 {
            for part in &analysis.parts {
                sqlx::query(
                    "update media_file_episode_entity
                     set start_in_milliseconds = $2, duration_in_milliseconds = $3, date_updated = $4
                     where id = $1 and (start_in_milliseconds, duration_in_milliseconds) is distinct from ($2, $3)",
                )
                .bind(part.id)
                .bind(part.start_in_milliseconds)
                .bind(part.duration_in_milliseconds)
                .bind(now)
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;

        let mut events = Events::new();
        for stream in analysis.streams.iter().filter(|stream| stream.is_extractable()) {
            let data = SubtitleExtractRequestedData {
                event_type: Some(EventType::SubtitleExtractRequested),
                media_file_entity_uuid: Some(media_file.id),
                directory_entity_uuid: Some(ctx.directory.id),
                subtitle_stream_entity_uuid: Some(stream.id),
                ..Default::default()
            };
            events.push_scoped(EventType::SubtitleExtractRequested, &ctx.directory.name, &data);
        }
        self.deps.publisher.publish(events).await?;
        Ok(())
    }

    /// The backfill for a file analyzed before the format of a video stream was stored: reads
    /// the streams anew and puts the format on the video rows there are. Everything else the
    /// analysis found (crop, extracted subtitles, episode boundaries) stands.
    async fn read_video_format(&self, media_file: &MediaFile, input: &str) -> Result<(), HandlerError> {
        activity::step("probe");
        let probed = streams::check_for_streams(&self.ffmpeg, input).await?.streams;
        let mut tx = self.deps.pool.begin().await?;
        let rows: Vec<MediaFileStream> = sqlx::query_as(ister_db::sql(format!(
            "select {} from media_file_stream_entity where media_file_entity_id = $1 and codec_type = $2",
            MediaFileStream::COLUMNS
        )))
        .bind(media_file.id)
        .bind(VIDEO)
        .fetch_all(&mut *tx)
        .await?;
        for row in rows {
            let stored = format_of(&row);
            let found = probed.iter().find(|s| s.codec_type == VIDEO && Some(s.stream_index) == row.stream_index);
            let format = match found {
                Some(found) => {
                    let pix_fmt = found.format.pix_fmt.clone().or_else(|| Some(UNKNOWN.to_string()));
                    VideoFormat { pix_fmt, ..found.format.clone() }
                }
                // Gone from the file: marked as read, so that the backfill does not return.
                None => VideoFormat { pix_fmt: Some(UNKNOWN.to_string()), ..stored.clone() },
            };
            if format == stored {
                continue;
            }
            sqlx::query(
                "update media_file_stream_entity
                 set profile = $2, level = $3, pix_fmt = $4, color_transfer = $5, color_primaries = $6, frame_rate = $7,
                     dv_profile = $8, dv_level = $9, dv_compatibility = $10, date_updated = $11
                 where id = $1",
            )
            .bind(row.id)
            .bind(&format.profile)
            .bind(format.level)
            .bind(&format.pix_fmt)
            .bind(&format.color_transfer)
            .bind(&format.color_primaries)
            .bind(format.frame_rate)
            .bind(format.dv_profile)
            .bind(format.dv_level)
            .bind(format.dv_compatibility)
            .bind(Utc::now())
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Makes a still of the file the background of the episode or movie, unless that has
    /// artwork already. A still that cannot be made is logged and left out: the file is
    /// analyzed all the same.
    async fn create_background_image(
        &self,
        episode_id: Option<Uuid>,
        movie_id: Option<Uuid>,
        media_file: &MediaFile,
        input: &str,
        still_at_milliseconds: i64,
    ) -> Result<(), HandlerError> {
        let pool = &self.deps.pool;
        let episode_needs_background = match episode_id {
            Some(id) => !has_image(pool, "episode_entity_id", id).await?,
            None => false,
        };
        let movie_needs_background = match movie_id {
            Some(id) => !has_image(pool, "movie_entity_id", id).await?,
            None => false,
        };
        let Some(owner) = episode_id.or(movie_id).filter(|_| episode_needs_background || movie_needs_background)
        else {
            return Ok(());
        };
        let cache = self.deps.cache.store().await.map_err(anyhow::Error::from)?;
        // ffmpeg writes a local file; the store moves it into place, or uploads it.
        let tmp_dir = self.deps.config.string("app.ister.server.tmp-dir").map_err(HandlerError::permanent)?;
        let still = PathBuf::from(tmp_dir).join(format!("still-{}.jpg", Uuid::new_v4()));
        let written = async {
            background::create_background(&self.ffmpeg, &still, input, still_at_milliseconds).await?;
            let size = tokio::fs::metadata(&still).await.map(|metadata| metadata.len()).unwrap_or(0);
            anyhow::ensure!(size > 0, "ffmpeg wrote no frame at {still_at_milliseconds}ms");
            Ok(cache.write_file(&format!("{owner}.jpg"), &still, Some("image/jpeg")).await?)
        }
        .await;
        // What the store moved is gone already; what it uploaded or never got is not.
        let _ = tokio::fs::remove_file(&still).await;
        let to_path: String = match written {
            Ok(path) => path,
            Err(error) => {
                tracing::error!("Failed to create background image for {}: {error:#}", media_file.path);
                return Ok(());
            }
        };
        let data = ImageFoundData {
            event_type: Some(EventType::ImageFound),
            directory_entity_id: Some(cache.directory().id),
            path: Some(to_path),
            image_type: Some(ister_wire::enums::ImageType::Background),
            source_uri: Some(ister_storage::source_uris::of(&media_file.path)),
            episode_entity_id: episode_id,
            movie_entity_id: movie_id,
            ..Default::default()
        };
        self.deps.publisher.send_scoped(EventType::ImageFound, &cache.directory().name, &data).await?;
        Ok(())
    }
}

#[async_trait]
impl Handler for MediaFileFoundHandler {
    type Message = MediaFileFoundData;

    fn handles(&self) -> EventType {
        EventType::MediaFileFound
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let pool = &self.deps.pool;
        let path = message.path.as_deref().ok_or_else(|| HandlerError::permanent("a media file without a path"))?;
        activity::subject(path_strings::file_name(path));
        let ctx = store::directory_context(pool, message.directory_entity_uuid).await?;
        Subject::of_directory(&ctx).with_title(path_strings::file_name(path)).report();
        // What the event names, when it is still there: the season of the episode is what
        // segment detection is asked for, and the still becomes artwork of one of the two.
        let episode = match message.episode_entity_uuid {
            Some(id) => find_episode(pool, id).await?,
            None => None,
        };
        let movie_id = match message.movie_entity_uuid {
            Some(id) => {
                sqlx::query_scalar("select id from movie_entity where id = $1").bind(id).fetch_optional(pool).await?
            }
            None => None,
        };
        let media_file = {
            let mut conn = pool.acquire().await?;
            store::find_media_file(&mut conn, ctx.directory.id, path).await?
        };
        let Some(media_file) = media_file else {
            return Ok(());
        };
        describe_media_file(pool, &ctx, &media_file).await?.report();
        let input = self
            .deps
            .inputs
            .resolve(&ctx.directory, media_file.id, &media_file.path)
            .await
            .map_err(anyhow::Error::from)?;
        if message.video_format_only {
            return self.read_video_format(&media_file, &input).await;
        }
        let analysis = self.analyze(&media_file, &input).await?;
        self.persist(&ctx, &media_file, &analysis).await?;

        activity::step("still");
        if analysis.parts.len() >= 2 {
            // Every episode of the file gets its own still, from the middle of its own slice.
            for part in &analysis.parts {
                if let Some(part_episode) = find_episode(pool, part.episode_entity_id).await? {
                    let middle = part.start_in_milliseconds + part.duration_in_milliseconds / 2;
                    self.create_background_image(Some(part_episode.id), None, &media_file, &input, middle).await?;
                }
            }
        } else {
            let middle = analysis.duration_in_milliseconds / 2;
            self.create_background_image(episode.map(|e| e.id), movie_id, &media_file, &input, middle).await?;
        }

        // Intro and credits are looked for per season (the episodes are compared with each
        // other) and that must see the stored duration, hence only now. Asking once per analyzed
        // episode is fine: the detection skips what it did already. Not while an upload into
        // this directory is still running: detection would compete with the transfer for CPU
        // and, worse, compare the first episodes against the one or two siblings that have
        // landed, find nothing and mark them as done. The end of the upload asks once per
        // season; an episode analyzed after that asks here.
        if let Some(episode) = episode {
            let uploading: bool = sqlx::query_scalar(
                "select exists (select 1 from upload_session where directory_entity_id = $1 and status = 'ACTIVE')",
            )
            .bind(ctx.directory.id)
            .fetch_one(pool)
            .await?;
            if uploading {
                tracing::debug!(
                    "Upload into {} still active, leaving segment detection of {} to the session end",
                    ctx.directory.name,
                    media_file.path
                );
                return Ok(());
            }
            let data = DetectSegmentsData {
                event_type: Some(EventType::DetectSegments),
                season_entity_uuid: Some(episode.season_id),
                directory_entity_uuid: Some(ctx.directory.id),
                ..Default::default()
            };
            self.deps.publisher.send_scoped(EventType::DetectSegments, &ctx.directory.name, &data).await?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
struct EpisodeRef {
    id: Uuid,
    season_id: Uuid,
}

async fn find_episode(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<EpisodeRef>> {
    let row: Option<(Uuid, Uuid)> = sqlx::query_as("select id, season_entity_id from episode_entity where id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|(id, season_id)| EpisodeRef { id, season_id }))
}

/// The link rows of a file that holds several episodes, in the order of the episodes.
pub(super) async fn episodes_of_file(pool: &PgPool, media_file_id: Uuid) -> sqlx::Result<Vec<MediaFileEpisode>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from media_file_episode_entity where media_file_entity_id = $1 order by part_number",
        MediaFileEpisode::COLUMNS
    )))
    .bind(media_file_id)
    .fetch_all(pool)
    .await
}

/// Whether the episode or movie (`column` says which) has any artwork.
async fn has_image(pool: &PgPool, column: &'static str, id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(ister_db::sql(format!("select exists (select 1 from image_entity where {column} = $1)")))
        .bind(id)
        .fetch_one(pool)
        .await
}

fn format_of(row: &MediaFileStream) -> VideoFormat {
    VideoFormat {
        profile: row.profile.clone(),
        level: row.level,
        pix_fmt: row.pix_fmt.clone(),
        color_transfer: row.color_transfer.clone(),
        color_primaries: row.color_primaries.clone(),
        frame_rate: row.frame_rate,
        dv_profile: row.dv_profile,
        dv_level: row.dv_level,
        dv_compatibility: row.dv_compatibility,
    }
}
