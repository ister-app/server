//! SUBTITLE_FILE_FOUND and the linking of sidecar subtitles to their media file.


mod common;
mod media_support;

use common::world::World;
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_disk::media::{SubtitleFileFoundHandler, sidecar};
use ister_disk::store::DirectoryContext;
use ister_wire::EventType;
use ister_wire::messages::SubtitleFileFoundData;

const MEDIA: &str = "/disk/shows/Show (2024)/Season 01/s01e01.mkv";
const SUBTITLE: &str = "/disk/shows/Show (2024)/Season 01/s01e01.nl.srt";

fn found(ctx: &DirectoryContext, path: &str) -> SubtitleFileFoundData {
    SubtitleFileFoundData {
        event_type: Some(EventType::SubtitleFileFound),
        directory_entity_uuid: Some(ctx.directory.id),
        path: Some(path.to_string()),
        ..Default::default()
    }
}

#[tokio::test]
async fn handles() {
    let Some(world) = World::create().await else { return };
    assert_eq!(SubtitleFileFoundHandler::new(world.deps.clone()).handles(), EventType::SubtitleFileFound);
    world.close().await;
}

/// A path that is no episode touches neither episodes nor streams.
#[tokio::test]
async fn handle_with_non_episode_path() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let handler = SubtitleFileFoundHandler::new(world.deps.clone());
    handler.handle(found(&ctx, "/disk/shows/Show (2024)/tvshow.srt")).await.unwrap();
    assert_eq!(world.count("show_entity").await, 0);
    assert_eq!(world.count("episode_entity").await, 0);
    assert_eq!(world.count("media_file_stream_entity").await, 0);
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn handle_links_the_subtitle_to_the_matching_media_file_of_its_directory() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let elsewhere = world.local_directory("shows2", ctx.library.as_ref().unwrap()).await;
    let episode = media_support::episode(&world, &ctx, "Show", 1, 1).await;
    let matching = media_support::media_file(&world, &ctx, MEDIA, Some(episode.id), None).await;
    let other_cut = media_support::media_file(
        &world,
        &ctx,
        "/disk/shows/Show (2024)/Season 01/s01e01 - extended.mkv",
        Some(episode.id),
        None,
    )
    .await;
    let other_directory = media_support::media_file(&world, &elsewhere, MEDIA, Some(episode.id), None).await;
    let row = media_support::sidecar(&world, &ctx, SUBTITLE).await;

    let handler = SubtitleFileFoundHandler::new(world.deps.clone());
    handler.handle(found(&ctx, SUBTITLE)).await.unwrap();

    let streams = media_support::streams(world.pool(), matching.id).await;
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0].codec_type, "EXTERNAL_SUBTITLE");
    assert_eq!(streams[0].codec_name, "subtitle srt");
    assert_eq!(streams[0].language.as_deref(), Some("nld"));
    assert_eq!(streams[0].path, SUBTITLE);
    assert_eq!(streams[0].stream_index, Some(0));
    assert_eq!(media_support::stream_of_sidecar(&world, row).await, Some(streams[0].id));
    assert!(media_support::streams(world.pool(), other_cut.id).await.is_empty());
    assert!(media_support::streams(world.pool(), other_directory.id).await.is_empty());
    assert!(world.sent().is_empty(), "the episode was there already");

    // Again: the same stream row, not a second one.
    handler.handle(found(&ctx, SUBTITLE)).await.unwrap();
    let again = media_support::streams(world.pool(), matching.id).await;
    assert_eq!(again.iter().map(|stream| stream.id).collect::<Vec<_>>(), [streams[0].id]);
    world.close().await;
}

/// The media file is scanned later; its own analysis links the subtitle then. The episode the
/// subtitle belongs to is made when it is not there yet.
#[tokio::test]
async fn handle_links_nothing_while_the_media_file_is_not_there_yet() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let row = media_support::sidecar(&world, &ctx, SUBTITLE).await;

    SubtitleFileFoundHandler::new(world.deps.clone()).handle(found(&ctx, SUBTITLE)).await.unwrap();

    assert_eq!(world.count("media_file_stream_entity").await, 0);
    assert_eq!(media_support::stream_of_sidecar(&world, row).await, None);
    assert_eq!(world.count("episode_entity").await, 1);
    let queues = world.sent_queues();
    assert!(queues.contains(&"app.ister.server.ShowFound".to_string()), "{queues:?}");
    assert!(queues.contains(&"app.ister.server.EpisodeFound".to_string()), "{queues:?}");
    world.close().await;
}

#[tokio::test]
async fn link_upserts_the_stream_and_points_the_sidecar_at_it() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let file = media_support::media_file(&world, &ctx, MEDIA, None, None).await;
    let row = media_support::sidecar(&world, &ctx, SUBTITLE).await;

    let mut conn = world.pool().acquire().await.unwrap();
    sidecar::link(&mut conn, ctx.directory.id, &file, SUBTITLE).await.unwrap();

    let streams = media_support::streams(world.pool(), file.id).await;
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0].codec_type, "EXTERNAL_SUBTITLE");
    assert_eq!(streams[0].codec_name, sidecar::CODEC_NAME);
    assert_eq!(streams[0].language.as_deref(), Some("nld"));
    assert_eq!(streams[0].media_file_entity_id, file.id);
    assert_eq!(streams[0].path, SUBTITLE);
    assert_eq!(streams[0].stream_index, Some(0));
    assert_eq!((streams[0].width, streams[0].height, streams[0].title.as_deref()), (0, 0, None));
    assert_eq!(media_support::stream_of_sidecar(&world, row).await, Some(streams[0].id));
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn link_all_for_links_only_the_sidecars_of_this_media_file() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let elsewhere = world.local_directory("shows2", ctx.library.as_ref().unwrap()).await;
    let file = media_support::media_file(&world, &ctx, MEDIA, None, None).await;
    media_support::sidecar(&world, &ctx, SUBTITLE).await;
    media_support::sidecar(&world, &ctx, "/disk/shows/Show (2024)/Season 01/s01e01.en.srt").await;
    media_support::sidecar(&world, &ctx, "/disk/shows/Show (2024)/Season 01/s01e02.nl.srt").await;
    media_support::sidecar(&world, &elsewhere, "/disk/shows/Show (2024)/Season 01/s01e01.de.srt").await;
    sqlx::query(
        "insert into other_path_file_entity (id, date_created, date_updated, directory_entity_id, path, path_file_type)
         values ($1, now(), now(), $2, '/disk/shows/Show (2024)/Season 01/s01e01.nfo', 'NFO')",
    )
    .bind(uuid::Uuid::new_v4())
    .bind(ctx.directory.id)
    .execute(world.pool())
    .await
    .unwrap();

    let mut conn = world.pool().acquire().await.unwrap();
    assert_eq!(sidecar::link_all_for(&mut conn, ctx.directory.id, &file).await.unwrap(), 2);

    let languages: Vec<_> =
        media_support::streams(world.pool(), file.id).await.into_iter().map(|stream| stream.language).collect();
    assert_eq!(languages, [Some("eng".to_string()), Some("nld".to_string())]);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn link_all_for_does_nothing_without_sidecars() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let file = media_support::media_file(&world, &ctx, MEDIA, None, None).await;
    let mut conn = world.pool().acquire().await.unwrap();
    assert_eq!(sidecar::link_all_for(&mut conn, ctx.directory.id, &file).await.unwrap(), 0);
    assert_eq!(world.count("media_file_stream_entity").await, 0);
    drop(conn);
    world.close().await;
}

/// A two-letter tag that names no language fails the link, and looks the same the next time.
#[tokio::test]
async fn a_sidecar_in_no_known_language_cannot_be_linked() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let file = media_support::media_file(&world, &ctx, MEDIA, None, None).await;
    let mut conn = world.pool().acquire().await.unwrap();
    let path = "/disk/shows/Show (2024)/Season 01/s01e01.xx.srt";
    let error = sidecar::link(&mut conn, ctx.directory.id, &file, path).await.unwrap_err();
    assert!(matches!(error, HandlerError::Permanent(_)), "{error}");
    drop(conn);
    world.close().await;
}
