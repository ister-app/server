//! Has the next item(s) of a play queue transcoded when the current one is almost over, in the
//! stream settings the client last reported, so that playback goes on without waiting for the
//! transcoder. All of it is background work: the transcoder only runs it on spare capacity and
//! drops it for interactive playback.

use std::collections::HashSet;
use std::sync::Mutex;

use chrono::Utc;
use ister_db::rows::{PlayQueue, PlayQueueItem};
use ister_wire::EventType;
use ister_wire::enums::SubtitleFormat;
use ister_wire::messages::TranscodeRequestedData;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::enums::MediaType;
use crate::events::Outbox;
use crate::settings;

/// `app.ister.server.prefetch.*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefetchConfig {
    pub enabled: bool,
    /// The next video item is prefetched when less than this many seconds of the current one remain.
    pub video_threshold_seconds: i64,
    /// The next track(s) when less than this many seconds remain, or half the track is played.
    pub track_threshold_seconds: i64,
    /// How many upcoming tracks; a video item always prefetches just the next one.
    pub track_depth: usize,
    /// How long the transcoder keeps what was prefetched.
    pub keep_hours: i64,
}

impl Default for PrefetchConfig {
    fn default() -> Self {
        Self { enabled: true, video_threshold_seconds: 120, track_threshold_seconds: 60, track_depth: 2, keep_hours: 24 }
    }
}

impl PrefetchConfig {
    pub fn from_config(config: &ister_config::Config) -> ister_config::Result<Self> {
        let defaults = Self::default();
        const PREFIX: &str = "app.ister.server.prefetch";
        Ok(Self {
            enabled: config.bool_or(&format!("{PREFIX}.enabled"), defaults.enabled)?,
            video_threshold_seconds: config.parse_or(
                &format!("{PREFIX}.video-threshold-seconds"),
                "a number of seconds",
                defaults.video_threshold_seconds,
            )?,
            track_threshold_seconds: config.parse_or(
                &format!("{PREFIX}.track-threshold-seconds"),
                "a number of seconds",
                defaults.track_threshold_seconds,
            )?,
            track_depth: config.parse_or(&format!("{PREFIX}.track-depth"), "a number of tracks", defaults.track_depth)?,
            keep_hours: config.parse_or(&format!("{PREFIX}.keep-hours"), "a number of hours", defaults.keep_hours)?,
        })
    }
}

/// A file of a queue item, as far as prefetching needs it.
struct File {
    id: Uuid,
    duration_in_milliseconds: Option<i64>,
    directory_name: String,
    analysed: bool,
}

pub struct PlayQueuePrefetch {
    config: PrefetchConfig,
    default_languages: Vec<String>,
    /// Queue items prefetched since this process started; keeps the frequent progress updates
    /// from asking again.
    prefetched: Mutex<HashSet<Uuid>>,
}

impl PlayQueuePrefetch {
    /// `default_languages` is `app.ister.languages`, for a user without settings.
    pub fn new(config: PrefetchConfig, default_languages: Vec<String>) -> Self {
        Self { config, default_languages, prefetched: Mutex::new(HashSet::new()) }
    }

    /// Called on every progress update of a play queue. A video item prefetches only the next
    /// item; tracks are short, so the next `track_depth` of them are.
    pub async fn maybe_prefetch_next(
        &self,
        conn: &mut PgConnection,
        outbox: &mut Outbox,
        queue: &PlayQueue,
        current_item_id: Uuid,
        progress_in_milliseconds: i64,
    ) -> sqlx::Result<()> {
        if !self.config.enabled {
            return Ok(());
        }
        let items: Vec<PlayQueueItem> = sqlx::query_as(ister_db::sql(format!(
            "select {} from play_queue_item_entity where play_queue_entity_id = $1 order by position asc",
            PlayQueueItem::COLUMNS
        )))
        .bind(queue.id)
        .fetch_all(&mut *conn)
        .await?;
        let Some(current_index) = items.iter().position(|item| item.id == current_item_id) else { return Ok(()) };
        let current = &items[current_index];
        let duration = duration_of(conn, queue, current).await?;
        if duration <= 0 {
            return Ok(());
        }
        let remaining = duration - progress_in_milliseconds;
        let audio_item = matches!(
            MediaType::parse(&current.r#type),
            Some(MediaType::Track | MediaType::Chapter | MediaType::PodcastEpisode)
        );
        let near_end = if audio_item {
            remaining <= self.config.track_threshold_seconds * 1000 || progress_in_milliseconds * 2 >= duration
        } else {
            remaining <= self.config.video_threshold_seconds * 1000
        };
        if !near_end {
            return Ok(());
        }
        let depth = if audio_item { self.config.track_depth } else { 1 };
        for next in items.iter().skip(current_index + 1).take(depth) {
            let first_time = self.prefetched.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(next.id);
            if first_time {
                self.prefetch_item(conn, outbox, queue, next).await?;
            }
        }
        Ok(())
    }

    /// Asks for a background transcode of every analysed file of the item, in the stream
    /// settings the client last reported.
    async fn prefetch_item(
        &self,
        conn: &mut PgConnection,
        outbox: &mut Outbox,
        queue: &PlayQueue,
        item: &PlayQueueItem,
    ) -> sqlx::Result<()> {
        let keep_until = Utc::now().timestamp_millis() + self.config.keep_hours * 60 * 60 * 1000;
        // Only what the owner of the queue will play: their audio languages and quality cap.
        let settings = settings::for_user(conn, queue.user_entity_id, &self.default_languages).await?;
        for file in media_files_of(conn, item).await? {
            if !file.analysed {
                tracing::debug!("Skipping prefetch of unanalyzed media file {}", file.id);
                continue;
            }
            tracing::debug!("Prefetching play queue item {} (media file {})", item.id, file.id);
            let subtitle_format = match queue.stream_subtitle_format.as_deref() {
                Some("SRT") => SubtitleFormat::Srt,
                _ => SubtitleFormat::Webvtt,
            };
            outbox.transcode_requested(
                TranscodeRequestedData {
                    event_type: Some(EventType::TranscodeRequested),
                    media_file_id: Some(file.id),
                    direct: Some(queue.stream_direct.unwrap_or(false)),
                    transcode: Some(queue.stream_transcode.unwrap_or(true)),
                    subtitle_format: Some(subtitle_format),
                    pre_transcode: Some(true),
                    keep_until_epoch_millis: Some(keep_until),
                    audio_languages: Some(settings.preferred_audio_languages.clone()),
                    max_video_height: settings.max_video_height,
                    ..Default::default()
                },
                &file.directory_name,
            );
        }
        Ok(())
    }
}

/// Of the file the client reported for the current item, else of the first one: versions of
/// one item can differ in length.
async fn duration_of(conn: &mut PgConnection, queue: &PlayQueue, item: &PlayQueueItem) -> sqlx::Result<i64> {
    let files = media_files_of(conn, item).await?;
    let chosen = if queue.current_item == Some(item.id) { queue.current_media_file_id } else { None };
    let file = files.iter().find(|file| chosen == Some(file.id)).or(files.first());
    Ok(file.and_then(|file| file.duration_in_milliseconds).unwrap_or(0))
}

async fn media_files_of(conn: &mut PgConnection, item: &PlayQueueItem) -> sqlx::Result<Vec<File>> {
    let (column, id) = match MediaType::parse(&item.r#type) {
        Some(MediaType::Movie) => ("movie_entity_id", item.movie_entity_id),
        Some(MediaType::Episode) => ("episode_entity_id", item.episode_entity_id),
        Some(MediaType::Track) => ("track_entity_id", item.track_entity_id),
        Some(MediaType::Chapter) => ("chapter_entity_id", item.chapter_entity_id),
        Some(MediaType::PodcastEpisode) => ("podcast_episode_entity_id", item.podcast_episode_entity_id),
        Some(MediaType::Book | MediaType::Comic | MediaType::Game) | None => return Ok(Vec::new()),
    };
    let Some(id) = id else { return Ok(Vec::new()) };
    let rows: Vec<(Uuid, Option<i64>, String, bool)> = sqlx::query_as(ister_db::sql(format!(
        "select m.id, m.duration_in_milliseconds, d.name,
                exists (select 1 from media_file_stream_entity s where s.media_file_entity_id = m.id)
         from media_file_entity m join directory_entity d on d.id = m.directory_entity_id
         where m.{column} = $1
         order by m.id"
    )))
    .bind(id)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, duration_in_milliseconds, directory_name, analysed)| File {
            id,
            duration_in_milliseconds,
            directory_name,
            analysed,
        })
        .collect())
}
