//! MEDIA_FILE_FOUND against a real database and real (tiny) video files.


mod common;
mod media_support;

use common::world::{World, has_ffmpeg};
use ister_core::messaging::Handler;
use ister_disk::media::crop::CropRect;
use ister_disk::media::streams::{ProbedStream, VideoFormat};
use ister_disk::media::{Analysis, MediaFileFoundHandler};
use ister_disk::store::DirectoryContext;
use ister_wire::EventType;
use ister_wire::messages::{DetectSegmentsData, ImageFoundData, MediaFileFoundData, SubtitleExtractRequestedData};
use uuid::Uuid;

const IMAGE_QUEUE: &str = "app.ister.server.ImageFound.test-node-cache-directory";

fn found(ctx: &DirectoryContext, path: &str, episode: Option<Uuid>, movie: Option<Uuid>) -> MediaFileFoundData {
    MediaFileFoundData {
        event_type: Some(EventType::MediaFileFound),
        directory_entity_uuid: Some(ctx.directory.id),
        episode_entity_uuid: episode,
        movie_entity_uuid: movie,
        path: Some(path.to_string()),
        ..Default::default()
    }
}

fn path_in(ctx: &DirectoryContext, relative: &str) -> String {
    format!("{}/{relative}", ctx.directory.path)
}

async fn world() -> Option<World> {
    if !has_ffmpeg() {
        return None;
    }
    World::create().await
}

#[tokio::test]
async fn handles() {
    let Some(world) = World::create().await else { return };
    assert_eq!(MediaFileFoundHandler::new(world.deps.clone()).handles(), EventType::MediaFileFound);
    world.close().await;
}

/// Storing replaces every stream row of the file, sidecar subtitles included: they are linked
/// again afterwards, in the same transaction.
#[tokio::test]
async fn happy_flow_with_episode_that_has_images() {
    let Some(world) = world().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let path = path_in(&ctx, "Show (2024)/Season 01/s01e01.mkv");
    media_support::video_with_subtitle(&path, "2");
    let episode = media_support::episode(&world, &ctx, "Show", 1, 1).await;
    media_support::image(&world, "episode_entity_id", episode.id).await;
    let file = media_support::media_file(&world, &ctx, &path, Some(episode.id), None).await;
    let stale = media_support::stream(world.pool(), &file, 7, "AUDIO", "mp3").await;
    let sidecar_path = path_in(&ctx, "Show (2024)/Season 01/s01e01.nl.srt");
    let sidecar = media_support::sidecar(&world, &ctx, &sidecar_path).await;
    let other = media_support::sidecar(&world, &ctx, &path_in(&ctx, "Show (2024)/Season 01/s01e02.nl.srt")).await;

    let handler = MediaFileFoundHandler::new(world.deps.clone());
    handler.handle(found(&ctx, &path, Some(episode.id), None)).await.unwrap();

    let stored = world.media_file(&ctx, &path).await.unwrap();
    assert_eq!(stored.duration_in_milliseconds, Some(2000));
    assert!(stored.date_updated > file.date_updated);
    let streams = media_support::streams(world.pool(), file.id).await;
    assert!(streams.iter().all(|stream| stream.id != stale));
    let kinds: Vec<_> = streams.iter().map(|s| (s.stream_index, s.codec_type.as_str(), s.codec_name.as_str())).collect();
    assert_eq!(
        kinds,
        [(Some(0), "VIDEO", "h264"), (Some(0), "EXTERNAL_SUBTITLE", "subtitle srt"), (Some(1), "SUBTITLE", "subrip")]
    );
    let video = &streams[0];
    assert_eq!((video.width, video.height), (64, 64));
    assert_eq!(video.path, path);
    assert_eq!(video.pix_fmt.as_deref(), Some("yuv420p"));
    assert_eq!(video.frame_rate, Some(25.0));
    // No bars in the picture: the full frame, which also says that it was looked for.
    assert_eq!((video.crop_x, video.crop_y, video.crop_width, video.crop_height), (Some(0), Some(0), Some(64), Some(64)));
    assert_eq!(streams[2].language.as_deref(), Some("dut"));
    assert_eq!(streams[2].pix_fmt, None);
    assert_eq!(streams[1].language.as_deref(), Some("nld"));
    assert_eq!(streams[1].path, sidecar_path);
    assert_eq!(media_support::stream_of_sidecar(&world, sidecar).await, Some(streams[1].id));
    assert_eq!(media_support::stream_of_sidecar(&world, other).await, None);

    // The text subtitle gets its own event, after the rows are there; an episode with artwork
    // gets no still; the season is looked at for intro and credits.
    let sent = world.sent();
    let queues: Vec<_> = sent.iter().map(|m| m.queue.as_str()).collect();
    assert_eq!(queues, ["app.ister.server.SubtitleExtractRequested.shows", "app.ister.server.DetectSegments.shows"]);
    let extract: SubtitleExtractRequestedData = sent[0].as_message().unwrap();
    assert_eq!(extract.subtitle_stream_entity_uuid, Some(streams[2].id));
    assert_eq!(extract.media_file_entity_uuid, Some(file.id));
    assert_eq!(extract.directory_entity_uuid, Some(ctx.directory.id));
    let detect: DetectSegmentsData = sent[1].as_message().unwrap();
    assert_eq!(detect.season_entity_uuid, Some(episode.season_entity_id));
    assert_eq!(detect.directory_entity_uuid, Some(ctx.directory.id));

    // Once more: the same rows again, nothing doubled.
    handler.handle(found(&ctx, &path, Some(episode.id), None)).await.unwrap();
    assert_eq!(media_support::streams(world.pool(), file.id).await.len(), 3);
    world.close().await;
}

/// The backfill for a file analyzed before the format of a video stream was stored: the format
/// goes on the row there is, and nothing else of the analysis is redone or replaced.
#[tokio::test]
async fn video_format_only_puts_the_format_on_the_rows_there_are() {
    let Some(world) = world().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = path_in(&ctx, "Film (2024)/Film (2024).mkv");
    std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
    media_support::ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc=size=64x64:rate=24", "-t", "0.5", "-c:v", "libx264", "-preset", "ultrafast",
        "-pix_fmt", "yuv420p10le", "-x264-params", "colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc", &path,
    ]);
    let file = media_support::media_file(&world, &ctx, &path, None, None).await;
    let stored = media_support::stream(world.pool(), &file, 0, "VIDEO", "h264").await;
    sqlx::query("update media_file_stream_entity set crop_width = 3840 where id = $1")
        .bind(stored)
        .execute(world.pool())
        .await
        .unwrap();
    let gone = media_support::stream(world.pool(), &file, 5, "VIDEO", "mjpeg").await;
    let audio = media_support::stream(world.pool(), &file, 1, "AUDIO", "aac").await;

    let mut message = found(&ctx, &path, None, None);
    message.video_format_only = true;
    MediaFileFoundHandler::new(world.deps.clone()).handle(message).await.unwrap();

    let streams = media_support::streams(world.pool(), file.id).await;
    assert_eq!(streams.iter().map(|s| s.id).collect::<Vec<_>>(), [stored, audio, gone], "no row replaced");
    assert_eq!(streams[0].pix_fmt.as_deref(), Some("yuv420p10le"));
    assert_eq!(streams[0].profile.as_deref(), Some("High 10"));
    assert!(streams[0].level.is_some());
    assert_eq!(streams[0].color_transfer.as_deref(), Some("smpte2084"));
    assert_eq!(streams[0].color_primaries.as_deref(), Some("bt2020"));
    assert_eq!(streams[0].frame_rate, Some(24.0));
    assert_eq!(streams[0].dv_profile, None);
    assert_eq!(streams[0].crop_width, Some(3840), "what the analysis found earlier stands");
    assert_eq!(streams[1].pix_fmt, None);
    // Gone from the file: marked as read, so that the backfill does not return.
    assert_eq!(streams[2].pix_fmt.as_deref(), Some("unknown"));
    assert_eq!(streams[2].profile, None);
    assert_eq!(world.media_file(&ctx, &path).await.unwrap().duration_in_milliseconds, Some(0));
    assert!(world.sent().is_empty());
    world.close().await;
}

/// Every text subtitle stream gets its own event. Bitmap streams get none: the transcoder serves
/// those as sprite sheets when they are played.
#[tokio::test]
async fn publishes_one_subtitle_extract_event_per_extractable_stream() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "disk1").await;
    let file = media_support::media_file(&world, &ctx, "/home/path", None, None).await;
    let subtitle = |index: i32, codec: &str| ProbedStream {
        id: Uuid::new_v4(),
        stream_index: index,
        codec_name: codec.to_string(),
        codec_type: "SUBTITLE",
        width: 0,
        height: 0,
        language: None,
        title: None,
        crop: None,
        format: VideoFormat::default(),
    };
    let video = ProbedStream {
        codec_type: "VIDEO",
        width: 720,
        height: 576,
        crop: Some(CropRect::new(0, 74, 720, 428)),
        format: VideoFormat { dv_profile: Some(8), dv_level: Some(6), dv_compatibility: Some(1), ..Default::default() },
        ..subtitle(0, "hevc")
    };
    let subrip = subtitle(2, "subrip");
    let analysis = Analysis {
        duration_in_milliseconds: 10,
        streams: vec![video, subrip.clone(), subtitle(3, "hdmv_pgs_subtitle"), subtitle(4, "weird")],
        parts: Vec::new(),
    };

    MediaFileFoundHandler::new(world.deps.clone()).persist(&ctx, &file, &analysis).await.unwrap();

    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, "app.ister.server.SubtitleExtractRequested.disk1");
    let event: SubtitleExtractRequestedData = sent[0].as_message().unwrap();
    assert_eq!(event.subtitle_stream_entity_uuid, Some(subrip.id));
    assert_eq!(event.media_file_entity_uuid, Some(file.id));
    assert_eq!(event.directory_entity_uuid, Some(ctx.directory.id));
    let streams = media_support::streams(world.pool(), file.id).await;
    assert_eq!(streams.len(), 4);
    let crop = (streams[0].crop_x, streams[0].crop_y, streams[0].crop_width, streams[0].crop_height);
    assert_eq!(crop, (Some(0), Some(74), Some(720), Some(428)));
    assert_eq!((streams[0].dv_profile, streams[0].dv_level, streams[0].dv_compatibility), (Some(8), Some(6), Some(1)));
    assert_eq!(streams[1].id, subrip.id, "the row has the id the event names");
    assert_eq!(world.media_file(&ctx, "/home/path").await.unwrap().duration_in_milliseconds, Some(10));
    world.close().await;
}

#[tokio::test]
async fn handle_with_media_file_not_found_skips_processing() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let episode = media_support::episode(&world, &ctx, "Show", 1, 1).await;
    let message = found(&ctx, "/home/path", Some(episode.id), None);
    MediaFileFoundHandler::new(world.deps.clone()).handle(message).await.unwrap();
    assert_eq!(world.count("media_file_stream_entity").await, 0);
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn handle_with_movie_that_has_images() {
    let Some(world) = world().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = path_in(&ctx, "Film (2024)/Film (2024).mkv");
    media_support::video(&path, "1");
    let movie = media_support::movie(&world, &ctx, "Film").await;
    media_support::image(&world, "movie_entity_id", movie).await;
    media_support::media_file(&world, &ctx, &path, None, Some(movie)).await;

    MediaFileFoundHandler::new(world.deps.clone()).handle(found(&ctx, &path, None, Some(movie))).await.unwrap();

    assert_eq!(world.media_file(&ctx, &path).await.unwrap().duration_in_milliseconds, Some(1000));
    assert!(world.sent().is_empty(), "no still, and a movie has no season to look at");
    world.close().await;
}

#[tokio::test]
async fn happy_flow_with_episode_without_images_creates_background() {
    let Some(world) = world().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let path = path_in(&ctx, "Show (2024)/Season 01/s01e01.mkv");
    media_support::video(&path, "2");
    let episode = media_support::episode(&world, &ctx, "Show", 1, 1).await;
    media_support::media_file(&world, &ctx, &path, Some(episode.id), None).await;

    MediaFileFoundHandler::new(world.deps.clone()).handle(found(&ctx, &path, Some(episode.id), None)).await.unwrap();

    assert_eq!(world.media_file(&ctx, &path).await.unwrap().duration_in_milliseconds, Some(2000));
    let sent = world.sent();
    let queues: Vec<_> = sent.iter().map(|m| m.queue.as_str()).collect();
    assert_eq!(queues, [IMAGE_QUEUE, "app.ister.server.DetectSegments.shows"]);
    let image: ImageFoundData = sent[0].as_message().unwrap();
    let still = format!("{}/{}.jpg", world.cache.path, episode.id);
    assert_eq!(image.event_type, Some(EventType::ImageFound));
    assert_eq!(image.path.as_deref(), Some(still.as_str()));
    assert_eq!(image.directory_entity_id, Some(world.cache.id));
    assert_eq!(image.image_type, Some(ister_wire::enums::ImageType::Background));
    assert_eq!(image.source_uri, Some(format!("file://{path}")));
    assert_eq!(image.episode_entity_id, Some(episode.id));
    assert_eq!(image.movie_entity_id, None);
    assert_eq!(&std::fs::read(&still).unwrap()[..2], [0xFF, 0xD8], "a JPEG in the cache");
    // Nothing is left behind in the tmp dir.
    let tmp = world.tmp.path().join("tmp");
    let left: Vec<_> = std::fs::read_dir(tmp).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(left.iter().all(|name| !name.to_string_lossy().starts_with("still-")), "{left:?}");
    world.close().await;
}

#[tokio::test]
async fn happy_flow_with_movie_without_images_creates_background() {
    let Some(world) = world().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = path_in(&ctx, "Film (2024)/Film (2024).mkv");
    media_support::video(&path, "1");
    let movie = media_support::movie(&world, &ctx, "Film").await;
    media_support::media_file(&world, &ctx, &path, None, Some(movie)).await;

    MediaFileFoundHandler::new(world.deps.clone()).handle(found(&ctx, &path, None, Some(movie))).await.unwrap();

    assert_eq!(world.media_file(&ctx, &path).await.unwrap().duration_in_milliseconds, Some(1000));
    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, IMAGE_QUEUE);
    let image: ImageFoundData = sent[0].as_message().unwrap();
    assert_eq!(image.movie_entity_id, Some(movie));
    assert_eq!(image.episode_entity_id, None);
    assert!(std::path::Path::new(&format!("{}/{movie}.jpg", world.cache.path)).is_file());
    world.close().await;
}

/// The end of the upload asks once for the whole season instead.
#[tokio::test]
async fn holds_segment_detection_while_an_upload_into_the_directory_is_active() {
    let Some(world) = world().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let path = path_in(&ctx, "Show (2024)/Season 01/s01e01.mkv");
    media_support::video(&path, "1");
    let episode = media_support::episode(&world, &ctx, "Show", 1, 1).await;
    media_support::media_file(&world, &ctx, &path, Some(episode.id), None).await;
    sqlx::query(
        "insert into upload_session
           (id, date_created, date_updated, directory_entity_id, target_parent, overwrite, status, last_activity_at)
         values ($1, now(), now(), $2, '', false, 'ACTIVE', now())",
    )
    .bind(Uuid::new_v4())
    .bind(ctx.directory.id)
    .execute(world.pool())
    .await
    .unwrap();

    let handler = MediaFileFoundHandler::new(world.deps.clone());
    handler.handle(found(&ctx, &path, Some(episode.id), None)).await.unwrap();
    assert_eq!(world.media_file(&ctx, &path).await.unwrap().duration_in_milliseconds, Some(1000));
    assert_eq!(world.sent_queues(), [IMAGE_QUEUE]);

    // An upload that is over no longer holds it.
    sqlx::query("update upload_session set status = 'COMPLETED'").execute(world.pool()).await.unwrap();
    handler.handle(found(&ctx, &path, Some(episode.id), None)).await.unwrap();
    assert!(world.sent_queues().contains(&"app.ister.server.DetectSegments.shows".to_string()));
    world.close().await;
}

/// A still that cannot be made must not be announced; the season is still looked at.
#[tokio::test]
async fn a_failed_background_is_not_announced() {
    let Some(world) = world().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let path = path_in(&ctx, "Show (2024)/Season 01/s01e01.mkv");
    media_support::audio_only(&path, "1");
    let episode = media_support::episode(&world, &ctx, "Show", 1, 1).await;
    let file = media_support::media_file(&world, &ctx, &path, Some(episode.id), None).await;

    MediaFileFoundHandler::new(world.deps.clone()).handle(found(&ctx, &path, Some(episode.id), None)).await.unwrap();

    let duration = world.media_file(&ctx, &path).await.unwrap().duration_in_milliseconds.unwrap();
    assert!((950..=1100).contains(&duration), "{duration}");
    let streams = media_support::streams(world.pool(), file.id).await;
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0].codec_type, "AUDIO");
    assert_eq!(world.sent_queues(), ["app.ister.server.DetectSegments.shows"]);
    assert!(!std::path::Path::new(&format!("{}/{}.jpg", world.cache.path, episode.id)).exists());
    world.close().await;
}

/// A file that cannot be read fails the message: it is tried again and then dead-lettered.
#[tokio::test]
async fn a_file_ffprobe_cannot_read_is_an_error() {
    let Some(world) = world().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = world.write(&ctx, "Film (2024)/Film (2024).mkv", b"not a film");
    let file = media_support::media_file(&world, &ctx, &path, None, None).await;
    let stale = media_support::stream(world.pool(), &file, 0, "VIDEO", "h264").await;

    let error = MediaFileFoundHandler::new(world.deps.clone()).handle(found(&ctx, &path, None, None)).await.unwrap_err();
    assert!(error.is_retryable(), "{error}");
    assert_eq!(media_support::streams(world.pool(), file.id).await[0].id, stale, "nothing was touched");
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn multi_episode_file_stores_boundaries_and_creates_a_still_per_episode() {
    let Some(world) = world().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let path = path_in(&ctx, "Show (2024)/Season 04/s04e06-e07.mkv");
    media_support::video_with_chapters(&path, "4", &[0, 1500], 4000);
    let episode6 = media_support::episode(&world, &ctx, "Show", 4, 6).await;
    let episode7 = media_support::episode(&world, &ctx, "Show", 4, 7).await;
    let file = media_support::media_file(&world, &ctx, &path, Some(episode6.id), None).await;
    media_support::part(&world, &file, episode6.id, 0).await;
    media_support::part(&world, &file, episode7.id, 1).await;
    let mut message = found(&ctx, &path, Some(episode6.id), None);
    message.episode_entity_uui_ds = Some(vec![episode6.id, episode7.id]);

    MediaFileFoundHandler::new(world.deps.clone()).handle(message).await.unwrap();

    let parts: Vec<(Uuid, i64, i64)> = sqlx::query_as(
        "select episode_entity_id, start_in_milliseconds, duration_in_milliseconds from media_file_episode_entity
         where media_file_entity_id = $1 order by part_number",
    )
    .bind(file.id)
    .fetch_all(world.pool())
    .await
    .unwrap();
    assert_eq!(parts, [(episode6.id, 0, 1500), (episode7.id, 1500, 2500)]);
    // One still per episode, each from its own slice.
    let sent = world.sent();
    let queues: Vec<_> = sent.iter().map(|m| m.queue.as_str()).collect();
    assert_eq!(queues, [IMAGE_QUEUE, IMAGE_QUEUE, "app.ister.server.DetectSegments.shows"]);
    let stills: Vec<_> = sent[..2].iter().map(|m| m.as_message::<ImageFoundData>().unwrap().episode_entity_id).collect();
    assert_eq!(stills, [Some(episode6.id), Some(episode7.id)]);
    for episode in [episode6.id, episode7.id] {
        assert!(std::path::Path::new(&format!("{}/{episode}.jpg", world.cache.path)).is_file());
    }
    world.close().await;
}

/// A video of a photo library belongs to no episode and no movie: its streams and duration are
/// all that is stored, which is what playing it needs.
#[tokio::test]
async fn a_video_of_a_photo_library_gets_streams_and_a_duration_and_nothing_else() {
    let Some(world) = world().await else { return };
    let ctx = world.library_directory("PHOTO", "photos").await;
    let path = path_in(&ctx, "anna/2024/clip.mp4");
    media_support::video(&path, "1");
    let asset = ister_disk::scan::register_photo(&world.deps, &ctx, &path, 10, None).await.unwrap().unwrap();
    world.sent();
    let file = world.media_file(&ctx, &path).await.unwrap();
    assert_eq!(file.photo_asset_entity_id, Some(asset.id));

    MediaFileFoundHandler::new(world.deps.clone()).handle(found(&ctx, &path, None, None)).await.unwrap();

    assert_eq!(world.media_file(&ctx, &path).await.unwrap().duration_in_milliseconds, Some(1000));
    let streams = media_support::streams(world.pool(), file.id).await;
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0].codec_name, "h264");
    assert!(world.sent().is_empty());
    assert_eq!(world.count("image_entity").await, 0);
    world.close().await;
}
