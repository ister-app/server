//! PRE_TRANSCODE_RECENTLY_WATCHED: a background transcode of what the users are about to play.


mod common;
mod media_support;

use chrono::Utc;
use common::world::World;
use ister_core::messaging::Handler;
use ister_db::rows::WatchStatus;
use ister_disk::media::PreTranscodeRecentlyWatchedHandler;
use ister_wire::EventType;
use ister_wire::enums::SubtitleFormat;
use ister_wire::messages::{MediaFileFoundData, PreTranscodeRecentlyWatchedData, TranscodeRequestedData};
use uuid::Uuid;

fn request(disk: &str) -> PreTranscodeRecentlyWatchedData {
    PreTranscodeRecentlyWatchedData {
        event_type: Some(EventType::PreTranscodeRecentlyWatched),
        disk_name: Some(disk.to_string()),
        ..Default::default()
    }
}

/// A user who is `progress` milliseconds into the episode.
async fn watches(world: &World, external_id: &str, episode: Uuid, progress: i64) {
    let user = Uuid::new_v4();
    sqlx::query(
        "insert into user_entity (id, date_created, date_updated, external_id, name, email, admin)
         values ($1, now(), now(), $2, 'User', 'user@example.org', false)",
    )
    .bind(user)
    .bind(external_id)
    .execute(world.pool())
    .await
    .unwrap();
    let status: WatchStatus = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "insert into watch_status_entity
           (id, date_created, date_updated, play_queue_item_id, user_entity_id, episode_entity_id, watched,
            progress_in_milliseconds)
         values ($1, clock_timestamp(), clock_timestamp(), $2, $3, $4, false, $5) returning {}",
        WatchStatus::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(user)
    .bind(episode)
    .bind(progress)
    .fetch_one(world.pool())
    .await
    .unwrap();
    let mut conn = world.pool().acquire().await.unwrap();
    ister_domain::continue_watching::on_watch_status_changed(&mut conn, &status).await.unwrap();
}

#[tokio::test]
async fn handles() {
    let Some(world) = World::create().await else { return };
    let handler = PreTranscodeRecentlyWatchedHandler::new(world.deps.clone());
    assert_eq!(handler.handles(), EventType::PreTranscodeRecentlyWatched);
    world.close().await;
}

/// One request per file, with a deadline that moves on with every round and the place the
/// users left off.
#[tokio::test]
async fn handle_sends_a_transcode_request_for_each_media_file_with_a_sliding_deadline() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "disk1").await;
    let first = media_support::episode(&world, &ctx, "Show", 1, 1).await;
    let second = media_support::episode(&world, &ctx, "Show", 1, 2).await;
    let mut files = Vec::new();
    for (episode, path) in [(first.id, "/test/s01e01.mkv"), (second.id, "/test/s01e02.mkv")] {
        let file = media_support::media_file(&world, &ctx, path, Some(episode), None).await;
        media_support::stream(world.pool(), &file, 0, "VIDEO", "h264").await;
        files.push(file.id);
    }
    watches(&world, "user-1", first.id, 90_000).await;
    world.sent();

    let before = Utc::now().timestamp_millis();
    PreTranscodeRecentlyWatchedHandler::new(world.deps.clone()).handle(request("disk1")).await.unwrap();
    let after = Utc::now().timestamp_millis();

    // The episode the user is in, and the one after it for autoplay.
    let sent = world.sent();
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|message| message.queue == "app.ister.server.TranscodeRequested.disk1"));
    let requests: Vec<TranscodeRequestedData> = sent.iter().map(|message| message.as_message().unwrap()).collect();
    assert_eq!(requests.iter().map(|r| r.media_file_id.unwrap()).collect::<Vec<_>>(), files);
    let thirty_minutes = 30 * 60 * 1000;
    for request in &requests {
        assert_eq!(request.event_type, Some(EventType::TranscodeRequested));
        assert_eq!(request.pre_transcode, Some(true));
        assert_eq!(request.direct, Some(false));
        assert_eq!(request.transcode, Some(true));
        assert_eq!(request.subtitle_format, Some(SubtitleFormat::Webvtt));
        assert_eq!(request.audio_languages, Some(vec!["en".to_string(), "nl".to_string()]));
        assert_eq!(request.max_video_height, None);
        let keep_until = request.keep_until_epoch_millis.unwrap();
        assert!(keep_until >= before + thirty_minutes && keep_until <= after + thirty_minutes);
    }
    assert_eq!(requests[0].resume_milliseconds, Some(90_000), "the resume position travels with the request");
    assert_eq!(requests[1].resume_milliseconds, None);

    // Another directory has nothing of this.
    PreTranscodeRecentlyWatchedHandler::new(world.deps.clone()).handle(request("disk2")).await.unwrap();
    assert!(world.sent().is_empty());
    world.close().await;
}

/// A file without analyzed streams is read first, and that is asked for only once.
#[tokio::test]
async fn an_unanalyzed_file_triggers_analysis_instead_of_a_transcode_once() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "disk1").await;
    let episode = media_support::episode(&world, &ctx, "Show", 1, 1).await;
    media_support::media_file(&world, &ctx, "/test/file.mkv", Some(episode.id), None).await;
    watches(&world, "user-1", episode.id, 0).await;
    world.sent();

    let handler = PreTranscodeRecentlyWatchedHandler::new(world.deps.clone());
    handler.handle(request("disk1")).await.unwrap();

    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, "app.ister.server.MediaFileFound.disk1");
    let found: MediaFileFoundData = sent[0].as_message().unwrap();
    assert_eq!(found.event_type, Some(EventType::MediaFileFound));
    assert_eq!(found.directory_entity_uuid, Some(ctx.directory.id));
    assert_eq!(found.episode_entity_uuid, Some(episode.id));
    assert_eq!(found.movie_entity_uuid, None);
    assert_eq!(found.path.as_deref(), Some("/test/file.mkv"));

    handler.handle(request("disk1")).await.unwrap();
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn a_request_without_a_disk_is_refused() {
    let Some(world) = World::create().await else { return };
    let handler = PreTranscodeRecentlyWatchedHandler::new(world.deps.clone());
    let error = handler.handle(PreTranscodeRecentlyWatchedData::default()).await.unwrap_err();
    assert!(!error.is_retryable());
    world.close().await;
}
