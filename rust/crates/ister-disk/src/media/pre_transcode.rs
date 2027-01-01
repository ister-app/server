//! PRE_TRANSCODE_RECENTLY_WATCHED: asks for a background transcode of what the users of a
//! directory are about to play.

use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use ister_core::messaging::Handler;
use ister_core::{HandlerError, activity};
use ister_domain::continue_watching::DEFAULT_HISTORY_DAYS;
use ister_domain::pre_transcode;
use ister_wire::EventType;
use ister_wire::enums::SubtitleFormat;
use ister_wire::messages::{MediaFileFoundData, PreTranscodeRecentlyWatchedData, TranscodeRequestedData};

use crate::deps::{DiskDeps, Once};
use crate::events::Events;

pub struct PreTranscodeRecentlyWatchedHandler {
    deps: DiskDeps,
    /// The media files whose analysis was asked for already, so that not every run asks again.
    analyze_requested: Once,
}

impl PreTranscodeRecentlyWatchedHandler {
    pub fn new(deps: DiskDeps) -> Self {
        Self { deps, analyze_requested: Once::default() }
    }
}

#[async_trait]
impl Handler for PreTranscodeRecentlyWatchedHandler {
    type Message = PreTranscodeRecentlyWatchedData;

    fn handles(&self) -> EventType {
        EventType::PreTranscodeRecentlyWatched
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let config = &self.deps.config;
        let disk_name =
            message.disk_name.as_deref().ok_or_else(|| HandlerError::permanent("a pre-transcode without a disk"))?;
        activity::subject(disk_name);
        activity::directory(Some(disk_name), None);
        tracing::info!("Handling PRE_TRANSCODE_RECENTLY_WATCHED for disk: {disk_name}");

        let languages = config.strings("app.ister.languages").map_err(HandlerError::permanent)?;
        let history_days = config
            .parse_or("app.ister.server.continue-watching.history-days", "number of days", DEFAULT_HISTORY_DAYS)
            .map_err(HandlerError::permanent)?;
        // How long the result is kept. The request comes every 15 minutes, so as long as a file
        // keeps being one the users are about to play its deadline keeps moving on; once it no
        // longer is, what was transcoded of it expires.
        let keep_minutes: u64 = config
            .parse_or("app.ister.server.pretranscode.keep-minutes", "number of minutes", 30)
            .map_err(HandlerError::permanent)?;
        let collection = {
            let mut conn = self.deps.pool.acquire().await?;
            pre_transcode::collect_media_files_to_pre_transcode(&mut conn, disk_name, &languages, history_days).await?
        };
        let keep = i64::try_from(Duration::from_secs(keep_minutes.saturating_mul(60)).as_millis()).unwrap_or(i64::MAX);
        let keep_until_epoch_millis = Utc::now().timestamp_millis().saturating_add(keep);

        let mut events = Events::new();
        for target in &collection.targets {
            let data = TranscodeRequestedData {
                event_type: Some(EventType::TranscodeRequested),
                media_file_id: Some(target.media_file_id),
                direct: Some(false),
                transcode: Some(true),
                subtitle_format: Some(SubtitleFormat::Webvtt),
                pre_transcode: Some(true),
                keep_until_epoch_millis: Some(keep_until_epoch_millis),
                audio_languages: Some(target.audio_languages.iter().cloned().collect()),
                max_video_height: target.max_video_height,
                resume_milliseconds: target.resume_milliseconds,
                ..Default::default()
            };
            events.domain().transcode_requested(data, disk_name);
        }
        // A media file without analyzed streams cannot be transcoded: its master playlist would
        // be empty. Its analysis is asked for instead, once per file for as long as the server
        // runs, so that a later round picks the file up.
        for file in &collection.unanalyzed_files {
            if self.analyze_requested.first(file.media_file_id) {
                tracing::warn!(
                    "Media file {} ({}) has no analyzed streams; requesting re-analysis instead of pre-transcode",
                    file.media_file_id,
                    file.path
                );
                let data = MediaFileFoundData {
                    event_type: Some(EventType::MediaFileFound),
                    directory_entity_uuid: Some(file.directory_id),
                    episode_entity_uuid: file.episode_id,
                    movie_entity_uuid: file.movie_id,
                    path: Some(file.path.clone()),
                    ..Default::default()
                };
                events.push_scoped(EventType::MediaFileFound, disk_name, &data);
            }
        }
        self.deps.publisher.publish(events).await?;
        tracing::info!("Queued {} media files for pre-transcoding on disk: {disk_name}", collection.targets.len());
        Ok(())
    }
}
