//! ANALYZE_DATA: the files of an episode or movie in one directory are read again.


mod common;
mod media_support;

use std::sync::Arc;

use common::world::World;
use ister_core::messaging::Handler;
use ister_disk::media::AnalyzeDataHandler;
use ister_disk::store::DirectoryContext;
use ister_storage::fake::FakeObjectStore;
use ister_storage::{ObjectStore, S3TmpStore, TmpStore, TmpStoreProvider};
use ister_wire::EventType;
use ister_wire::messages::{AnalyzeData, MediaFileFoundData, NfoFileFoundData};
use uuid::Uuid;

fn analyze(ctx: &DirectoryContext, episode: Option<Uuid>, movie: Option<Uuid>) -> AnalyzeData {
    AnalyzeData {
        event_type: Some(EventType::AnalyzeData),
        directory_id: Some(ctx.directory.id),
        episode_id: episode,
        movie_id: movie,
        ..Default::default()
    }
}

fn handler(world: &World) -> AnalyzeDataHandler {
    AnalyzeDataHandler::new(world.deps.clone()).unwrap()
}

/// A metadata row of an episode or movie, and optionally the nfo file it came from.
async fn metadata(world: &World, ctx: &DirectoryContext, column: &str, owner: Uuid, nfo: Option<&str>) {
    let id = Uuid::new_v4();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "insert into metadata_entity (id, date_created, date_updated, {column}) values ($1, now(), now(), $2)"
    )))
    .bind(id)
    .bind(owner)
    .execute(world.pool())
    .await
    .unwrap();
    if let Some(path) = nfo {
        sqlx::query(
            "insert into other_path_file_entity
               (id, date_created, date_updated, directory_entity_id, path, path_file_type, metadata_entity_id)
             values ($1, now(), now(), $2, $3, 'NFO', $4)",
        )
        .bind(Uuid::new_v4())
        .bind(ctx.directory.id)
        .bind(path)
        .bind(id)
        .execute(world.pool())
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn handles() {
    let Some(world) = World::create().await else { return };
    assert_eq!(handler(&world).handles(), EventType::AnalyzeData);
    world.close().await;
}

#[tokio::test]
async fn handle_episode_path_sends_media_file_found() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let episode = media_support::episode(&world, &ctx, "Show", 1, 1).await;
    let file = media_support::media_file(&world, &ctx, "/shows/episode.mkv", Some(episode.id), None).await;
    media_support::stream(world.pool(), &file, 0, "VIDEO", "h264").await;
    media_support::stream(world.pool(), &file, 1, "SUBTITLE", "subrip").await;
    sqlx::query(
        "insert into media_file_segment_entity
           (id, date_created, date_updated, media_file_entity_id, type, start_in_milliseconds, end_in_milliseconds)
         values ($1, now(), now(), $2, 'INTRO', 0, 1000)",
    )
    .bind(Uuid::new_v4())
    .bind(file.id)
    .execute(world.pool())
    .await
    .unwrap();
    sqlx::query("update media_file_entity set segment_detector_version = 4 where id = $1")
        .bind(file.id)
        .execute(world.pool())
        .await
        .unwrap();
    world.sent();

    handler(&world).handle(analyze(&ctx, Some(episode.id), None)).await.unwrap();

    assert_eq!(world.count("media_file_stream_entity").await, 0);
    // Intro and credits are looked for again.
    assert_eq!(world.count("media_file_segment_entity").await, 0);
    assert_eq!(world.media_file(&ctx, "/shows/episode.mkv").await.unwrap().segment_detector_version, None);
    // Sidecar subtitles are linked again by the analysis that is asked for, not by an event from here.
    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, "app.ister.server.MediaFileFound.shows");
    let found: MediaFileFoundData = sent[0].as_message().unwrap();
    assert_eq!(found.event_type, Some(EventType::MediaFileFound));
    assert_eq!(found.directory_entity_uuid, Some(ctx.directory.id));
    assert_eq!(found.path.as_deref(), Some("/shows/episode.mkv"));
    assert_eq!(found.episode_entity_uuid, Some(episode.id));
    assert_eq!(found.episode_entity_uui_ds, None);
    assert_eq!(found.movie_entity_uuid, None);
    assert!(!found.video_format_only);
    world.close().await;
}

#[tokio::test]
async fn handle_movie_path_sends_media_file_found() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let movie = media_support::movie(&world, &ctx, "Film").await;
    let file = media_support::media_file(&world, &ctx, "/movies/film.mkv", None, Some(movie)).await;
    media_support::stream(world.pool(), &file, 0, "VIDEO", "h264").await;
    world.sent();

    handler(&world).handle(analyze(&ctx, None, Some(movie))).await.unwrap();

    assert_eq!(world.count("media_file_stream_entity").await, 0);
    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, "app.ister.server.MediaFileFound.movies");
    let found: MediaFileFoundData = sent[0].as_message().unwrap();
    assert_eq!(found.movie_entity_uuid, Some(movie));
    assert_eq!(found.episode_entity_uuid, None);
    world.close().await;
}

#[tokio::test]
async fn handle_sends_nfo_file_found_via_metadata_fk() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let episode = media_support::episode(&world, &ctx, "Show", 1, 1).await;
    metadata(&world, &ctx, "episode_entity_id", episode.id, Some("/shows/episode.nfo")).await;
    world.sent();

    handler(&world).handle(analyze(&ctx, Some(episode.id), None)).await.unwrap();

    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, "app.ister.server.NfoFileFound.shows");
    let nfo: NfoFileFoundData = sent[0].as_message().unwrap();
    assert_eq!(nfo.event_type, Some(EventType::NfoFileFound));
    assert_eq!(nfo.directory_entity_uuid, Some(ctx.directory.id));
    assert_eq!(nfo.path.as_deref(), Some("/shows/episode.nfo"));
    world.close().await;
}

#[tokio::test]
async fn handle_does_not_send_nfo_file_found_when_no_other_path_file_for_metadata() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let movie = media_support::movie(&world, &ctx, "Film").await;
    metadata(&world, &ctx, "movie_entity_id", movie, None).await;
    world.sent();

    handler(&world).handle(analyze(&ctx, None, Some(movie))).await.unwrap();

    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn handle_deletes_hls_cache_when_directory_exists() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let episode = media_support::episode(&world, &ctx, "Show", 1, 1).await;
    let file = media_support::media_file(&world, &ctx, "/shows/episode.mkv", Some(episode.id), None).await;
    let tmp = world.tmp.path().join("tmp");
    let hls = tmp.join(file.id.to_string());
    std::fs::create_dir_all(hls.join(".pass-1")).unwrap();
    std::fs::write(hls.join("segment.ts"), "fake").unwrap();
    std::fs::write(hls.join(".pass-1/half.ts"), "fake").unwrap();
    let other = tmp.join(Uuid::new_v4().to_string());
    std::fs::create_dir_all(&other).unwrap();
    // The copy every node shares goes as well.
    let bucket = Arc::new(FakeObjectStore::new("tmp"));
    let objects: Arc<dyn ObjectStore> = bucket.clone();
    bucket.insert(&format!("hls/{}/segment.ts", file.id), b"fake".to_vec());
    bucket.insert(&format!("hls/{}/segment.ts", Uuid::new_v4()), b"fake".to_vec());
    let shared: Arc<dyn TmpStore> = Arc::new(S3TmpStore::new(objects, "hls"));

    let handler = AnalyzeDataHandler::with_tmp_stores(world.deps.clone(), TmpStoreProvider::of(Some(shared.clone())));
    handler.handle(analyze(&ctx, Some(episode.id), None)).await.unwrap();

    assert!(!hls.exists());
    assert!(other.exists());
    assert!(shared.list(file.id).await.unwrap().is_empty());
    assert_eq!(shared.media_file_ids().await.unwrap().len(), 1, "the other file's copy stays");
    world.close().await;
}

#[tokio::test]
async fn handle_episode_with_no_local_files_skips_media_file_sending() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let other = world.local_directory("other", ctx.library.as_ref().unwrap()).await;
    let episode = media_support::episode(&world, &ctx, "Show", 1, 1).await;
    let file = media_support::media_file(&world, &other, "/other/episode.mkv", Some(episode.id), None).await;
    media_support::stream(world.pool(), &file, 0, "VIDEO", "h264").await;
    world.sent();

    handler(&world).handle(analyze(&ctx, Some(episode.id), None)).await.unwrap();

    assert_eq!(world.count("media_file_stream_entity").await, 1);
    assert!(world.sent().is_empty());
    world.close().await;
}

/// An episode that is not the first of its file reaches the file through the link table, and
/// the event names the first episode of the file, with all of them.
#[tokio::test]
async fn the_second_episode_of_a_file_has_the_whole_file_read_again() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let episode6 = media_support::episode(&world, &ctx, "Show", 4, 6).await;
    let episode7 = media_support::episode(&world, &ctx, "Show", 4, 7).await;
    let file = media_support::media_file(&world, &ctx, "/shows/s04e06-e07.mkv", Some(episode6.id), None).await;
    media_support::part(&world, &file, episode6.id, 0).await;
    media_support::part(&world, &file, episode7.id, 1).await;
    world.sent();

    handler(&world).handle(analyze(&ctx, Some(episode7.id), None)).await.unwrap();

    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    let found: MediaFileFoundData = sent[0].as_message().unwrap();
    assert_eq!(found.episode_entity_uuid, Some(episode6.id));
    assert_eq!(found.episode_entity_uui_ds, Some(vec![episode6.id, episode7.id]));
    world.close().await;
}

#[tokio::test]
async fn what_is_not_there_or_not_named_fails() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let handler = handler(&world);
    assert!(handler.handle(analyze(&ctx, Some(Uuid::new_v4()), None)).await.is_err());
    assert!(handler.handle(analyze(&ctx, None, Some(Uuid::new_v4()))).await.is_err());
    let nothing = handler.handle(analyze(&ctx, None, None)).await.unwrap_err();
    assert!(!nothing.is_retryable());
    assert!(world.sent().is_empty());
    world.close().await;
}
