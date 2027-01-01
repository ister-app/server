//! What a scan writes for the files of film and show libraries: video, pictures, NFO files and
//! subtitles.

mod common;

use common::world::World;
use ister_wire::EventType;
use ister_wire::messages::{
    DetectSegmentsData, ImageFoundData, MediaFileFoundData, NfoFileFoundData, SubtitleFileFoundData,
};
use uuid::Uuid;

#[tokio::test]
async fn an_episode_gets_its_show_season_and_episode_and_is_sent_for_analysis() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let path = world.write(&ctx, "Show (2024)/Season 01/s01e01.mkv", b"video");
    world.file_scan(&ctx, &path, 5).await;

    let file = world.media_file(&ctx, &path).await.unwrap();
    assert_eq!(file.size, 5);
    assert_eq!(file.duration_in_milliseconds, Some(0));
    assert!(file.game_entry_file);
    let episode: Uuid = world.value("select id from episode_entity where number = 1").await;
    assert_eq!(file.episode_entity_id, Some(episode));
    assert_eq!(world.count("show_entity where name = 'Show' and release_year = 2024").await, 1);
    assert_eq!(world.count("season_entity where number = 1").await, 1);
    assert_eq!(world.count("media_file_episode_entity").await, 0, "one episode needs no link rows");

    let found: Vec<MediaFileFoundData> = world.sent_of(EventType::MediaFileFound);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].episode_entity_uuid, Some(episode));
    assert_eq!(found[0].episode_entity_uui_ds, Some(vec![episode]));
    assert_eq!(found[0].movie_entity_uuid, None);
    assert_eq!(found[0].directory_entity_uuid, Some(ctx.directory.id));
    assert_eq!(found[0].path.as_deref(), Some(path.as_str()));
    assert!(!found[0].video_format_only);
    world.close().await;
}

#[tokio::test]
async fn a_known_file_is_not_sent_again() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = world.write(&ctx, "Heat (1995).mkv", b"video");
    world.file_scan(&ctx, &path, 5).await;
    world.sent();
    world.file_scan(&ctx, &path, 5).await;
    assert!(world.sent().is_empty());
    assert_eq!(world.count("media_file_entity").await, 1);
    assert_eq!(world.count("movie_entity").await, 1);
    world.close().await;
}

#[tokio::test]
async fn a_file_of_two_episodes_gets_both_and_a_link_row_each() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let path = world.write(&ctx, "Show (2024)/Season 04/s04e06-e07.mkv", b"video");
    world.file_scan(&ctx, &path, 5).await;

    let first: Uuid = world.value("select id from episode_entity where number = 6").await;
    let second: Uuid = world.value("select id from episode_entity where number = 7").await;
    let file = world.media_file(&ctx, &path).await.unwrap();
    assert_eq!(file.episode_entity_id, Some(first), "the file points at its first episode");
    let links: Vec<(Uuid, i32, i64, i64)> = sqlx::query_as(
        "select episode_entity_id, part_number, start_in_milliseconds, duration_in_milliseconds
         from media_file_episode_entity where media_file_entity_id = $1 order by part_number",
    )
    .bind(file.id)
    .fetch_all(world.pool())
    .await
    .unwrap();
    assert_eq!(links, [(first, 0, 0, 0), (second, 1, 0, 0)]);
    let found: Vec<MediaFileFoundData> = world.sent_of(EventType::MediaFileFound);
    assert_eq!(found[0].episode_entity_uui_ds, Some(vec![first, second]));

    // With its links in place a rescan leaves it alone.
    world.file_scan(&ctx, &path, 5).await;
    assert!(world.sent().is_empty());
    assert_eq!(world.count("media_file_episode_entity").await, 2);
    world.close().await;
}

#[tokio::test]
async fn a_known_file_of_two_episodes_without_links_gets_them_and_is_analyzed_again() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let path = world.write(&ctx, "Show (2024)/Season 04/s04e06-e07.mkv", b"video");
    world.file_scan(&ctx, &path, 5).await;
    world.execute("delete from media_file_episode_entity").await;
    world.sent();

    world.file_scan(&ctx, &path, 5).await;
    assert_eq!(world.count("media_file_episode_entity").await, 2);
    let found: Vec<MediaFileFoundData> = world.sent_of(EventType::MediaFileFound);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].episode_entity_uui_ds.as_ref().map(Vec::len), Some(2));
    assert_eq!(found[0].movie_entity_uuid, None);
    world.close().await;
}

#[tokio::test]
async fn a_known_file_whose_bars_were_never_looked_for_is_analyzed_once_more() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = world.write(&ctx, "Heat (1995).mkv", b"video");
    world.file_scan(&ctx, &path, 5).await;
    let file = world.media_file(&ctx, &path).await.unwrap();
    world.stream(file.id, "VIDEO", 1920, "pix_fmt = 'yuv420p'").await;
    world.sent();

    world.file_scan(&ctx, &path, 5).await;
    let found: Vec<MediaFileFoundData> = world.sent_of(EventType::MediaFileFound);
    assert_eq!(found.len(), 1);
    assert!(!found[0].video_format_only);
    assert_eq!(found[0].movie_entity_uuid, file.movie_entity_id);
    // Once per run of the server.
    world.file_scan(&ctx, &path, 5).await;
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn a_known_file_without_a_video_format_is_asked_for_it_once() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = world.write(&ctx, "Heat (1995).mkv", b"video");
    world.file_scan(&ctx, &path, 5).await;
    let file = world.media_file(&ctx, &path).await.unwrap();
    world.stream(file.id, "VIDEO", 1920, "crop_width = 1920").await;
    world.sent();

    world.file_scan(&ctx, &path, 5).await;
    let found: Vec<MediaFileFoundData> = world.sent_of(EventType::MediaFileFound);
    assert_eq!(found.len(), 1);
    assert!(found[0].video_format_only);
    world.file_scan(&ctx, &path, 5).await;
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn a_known_file_with_its_video_format_is_left_alone() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = world.write(&ctx, "Heat (1995).mkv", b"video");
    world.file_scan(&ctx, &path, 5).await;
    let file = world.media_file(&ctx, &path).await.unwrap();
    world.stream(file.id, "VIDEO", 1920, "crop_width = 1920, pix_fmt = 'yuv420p'").await;
    world.sent();
    world.file_scan(&ctx, &path, 5).await;
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn an_analyzed_episode_whose_season_was_never_searched_for_intros_asks_for_that_once_per_season() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let one = world.write(&ctx, "Show (2024)/Season 01/s01e01.mkv", b"video");
    let two = world.write(&ctx, "Show (2024)/Season 01/s01e02.mkv", b"video");
    for path in [&one, &two] {
        world.file_scan(&ctx, path, 5).await;
        let file = world.media_file(&ctx, path).await.unwrap();
        world.stream(file.id, "VIDEO", 1920, "crop_width = 1920, pix_fmt = 'yuv420p'").await;
    }
    world.execute("update media_file_entity set duration_in_milliseconds = 1000, segment_detector_version = 3").await;
    world.sent();

    world.file_scan(&ctx, &one, 5).await;
    world.file_scan(&ctx, &two, 5).await;
    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, "app.ister.server.DetectSegments.shows");
    let data: DetectSegmentsData = sent[0].as_message().unwrap();
    let season: Uuid = world.value("select id from season_entity").await;
    assert_eq!(data.season_entity_uuid, Some(season));
    assert_eq!(data.directory_entity_uuid, Some(ctx.directory.id));

    world.close().await;
}

#[tokio::test]
async fn the_pictures_of_a_show_go_to_the_show_the_season_and_the_episode() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    for (relative, image_type, owner) in [
        ("Show (2024)/background.jpg", "BACKGROUND", "show_entity_id"),
        ("Show (2024)/cover.jpg", "COVER", "show_entity_id"),
        ("Show (2024)/Season 01/background.jpg", "BACKGROUND", "season_entity_id"),
        ("Show (2024)/Season 01/s01e01-thumb.jpg", "BACKGROUND", "episode_entity_id"),
    ] {
        let path = world.write(&ctx, relative, b"jpg");
        world.file_scan(&ctx, &path, 3).await;
        let (row_type, source, source_uri, selected): (String, Option<String>, Option<String>, bool) =
            sqlx::query_as("select type, source, source_uri, selected from image_entity where path = $1")
                .bind(&path)
                .fetch_one(world.pool())
                .await
                .unwrap();
        assert_eq!(row_type, image_type, "{relative}");
        assert_eq!(source.as_deref(), Some("LOCAL_FILE"));
        assert_eq!(source_uri, Some(format!("file://{path}")));
        assert!(!selected);
        assert_eq!(
            world.count(&format!("image_entity where path = '{path}' and {owner} is not null")).await,
            1,
            "{relative} belongs to {owner}"
        );
        let found: Vec<ImageFoundData> = world.sent_of(EventType::ImageFound);
        assert_eq!(found.len(), 1, "{relative}");
        assert_eq!(found[0].path.as_deref(), Some(path.as_str()));
        assert_eq!(found[0].directory_entity_id, Some(ctx.directory.id));
        assert_eq!(found[0].source_uri, Some(format!("file://{path}")));

        // A known image is left alone.
        world.file_scan(&ctx, &path, 3).await;
        assert!(world.sent().is_empty());
    }
    assert_eq!(world.count("image_entity").await, 4);
    assert_eq!(world.count("show_entity").await, 1);
    world.close().await;
}

#[tokio::test]
async fn the_picture_of_a_film_goes_to_the_film() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = world.write(&ctx, "Heat (1995)-thumb.jpg", b"jpg");
    world.file_scan(&ctx, &path, 3).await;
    let movie: Uuid = world.value("select id from movie_entity where name = 'Heat' and release_year = 1995").await;
    let owner: Option<Uuid> = world.value("select movie_entity_id from image_entity").await;
    assert_eq!(owner, Some(movie));
    assert_eq!(world.value::<String>("select type from image_entity").await, "BACKGROUND");
    let found: Vec<ImageFoundData> = world.sent_of(EventType::ImageFound);
    assert_eq!(found[0].movie_entity_id, Some(movie));
    world.close().await;
}

#[tokio::test]
async fn an_nfo_file_is_registered_once() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let path = world.write(&ctx, "Show (2024)/tvshow.nfo", b"<tvshow/>");
    world.file_scan(&ctx, &path, 9).await;
    assert_eq!(world.count("other_path_file_entity where path_file_type = 'NFO'").await, 1);
    let found: Vec<NfoFileFoundData> = world.sent_of(EventType::NfoFileFound);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path.as_deref(), Some(path.as_str()));
    assert_eq!(found[0].directory_entity_uuid, Some(ctx.directory.id));

    world.file_scan(&ctx, &path, 9).await;
    assert!(world.sent().is_empty(), "a known NFO file is not read again by the scan");
    assert_eq!(world.count("other_path_file_entity").await, 1);
    world.close().await;
}

#[tokio::test]
async fn a_subtitle_is_offered_again_until_it_belongs_to_a_media_file() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let video = world.write(&ctx, "Show (2024)/Season 01/s01e01.mkv", b"video");
    let path = world.write(&ctx, "Show (2024)/Season 01/s01e01.en.srt", b"1");
    world.file_scan(&ctx, &path, 1).await;
    assert_eq!(world.count("other_path_file_entity where path_file_type = 'SUBTITLE'").await, 1);
    let found: Vec<SubtitleFileFoundData> = world.sent_of(EventType::SubtitleFileFound);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path.as_deref(), Some(path.as_str()));

    // Known, but it lost the race against the analysis of its video: another go.
    world.file_scan(&ctx, &path, 1).await;
    assert_eq!(world.sent_of::<SubtitleFileFoundData>(EventType::SubtitleFileFound).len(), 1);
    assert_eq!(world.count("other_path_file_entity").await, 1);

    // Linked: left alone.
    world.file_scan(&ctx, &video, 5).await;
    let file = world.media_file(&ctx, &video).await.unwrap();
    let stream = world.stream(file.id, "EXTERNAL_SUBTITLE", 0, "").await;
    world.execute(&format!("update other_path_file_entity set media_file_stream_entity_id = '{stream}'")).await;
    world.sent();
    world.file_scan(&ctx, &path, 1).await;
    assert!(world.sent().is_empty());
    world.close().await;
}
