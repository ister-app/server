
mod common;
mod found_support;

use std::path::Path;
use std::time::Duration;

use common::world::World;
use found_support::{image_by_id, image_row, on_queue, set_blur_hash, write_png};
use ister_core::messaging::Handler;
use ister_disk::found::{
    BlurHashChunks, BlurHashSettings, ImageFoundHandler, UpdateImagesRequestedHandler,
};
use ister_disk::store::{self, DirectoryContext};
use ister_wire::EventType;
use ister_wire::enums::ImageType;
use ister_wire::messages::{ImageFoundData, UpdateImagesRequestedData};
use uuid::Uuid;

const UPDATE_IMAGES: &str = "app.ister.server.UpdateImagesRequested";

fn image_found(ctx: &DirectoryContext, path: &str, image_type: ImageType) -> ImageFoundData {
    ImageFoundData {
        event_type: Some(EventType::ImageFound),
        directory_entity_id: Some(ctx.directory.id),
        path: Some(path.to_string()),
        image_type: Some(image_type),
        ..Default::default()
    }
}

async fn find(world: &World, ctx: &DirectoryContext, path: &str) -> Option<ister_db::rows::Image> {
    let mut conn = world.pool().acquire().await.unwrap();
    store::find_image(&mut conn, ctx.directory.id, path).await.unwrap()
}

fn chunks(world: &World) -> BlurHashChunks {
    BlurHashChunks::new(world.deps.clone(), Duration::from_secs(120))
}

fn sweep_handler(world: &World, chunk_size: i64, budget: Duration) -> UpdateImagesRequestedHandler {
    UpdateImagesRequestedHandler::new(world.deps.clone(), BlurHashSettings { chunk_size, chunk_budget: budget })
}

fn sweep(ctx: &DirectoryContext, after_id: Option<Uuid>) -> UpdateImagesRequestedData {
    UpdateImagesRequestedData {
        event_type: Some(EventType::UpdateImagesRequested),
        directory_entity_id: Some(ctx.directory.id),
        directory_name: Some(ctx.directory.name.clone()),
        after_id,
        ..Default::default()
    }
}

/// "11111111-1111-1111-1111-111111111111" for '1'.
fn id(digit: char) -> Uuid {
    let d = |count: usize| digit.to_string().repeat(count);
    Uuid::parse_str(&format!("{}-{}-{}-{}-{}", d(8), d(4), d(4), d(4), d(12))).unwrap()
}

// ===== IMAGE_FOUND =====

#[tokio::test]
async fn found_image_handles_image_found() {
    let Some(world) = World::create().await else { return };
    assert_eq!(ImageFoundHandler::new(world.deps.clone()).handles(), EventType::ImageFound);
    assert_eq!(
        sweep_handler(&world, 500, Duration::from_secs(120)).handles(),
        EventType::UpdateImagesRequested
    );
    world.close().await;
}

#[tokio::test]
async fn found_image_a_new_image_gets_its_row_and_its_blur_hash_is_asked_for() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "local").await;
    let path = Path::new(&ctx.directory.path).join("test.png");
    write_png(&path);
    let path = path.to_str().unwrap();

    ImageFoundHandler::new(world.deps.clone()).handle(image_found(&ctx, path, ImageType::Background)).await.unwrap();

    let row = find(&world, &ctx, path).await.unwrap();
    assert_eq!(row.r#type, "BACKGROUND");
    assert!(row.file_last_modified_time.is_some());
    assert!(row.file_creation_time.is_some());
    assert_eq!(row.blur_hash, None);
    assert!(!row.selected);
    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, format!("{UPDATE_IMAGES}.local"));
    let request: UpdateImagesRequestedData = sent[0].as_message().unwrap();
    assert_eq!(request.event_type, Some(EventType::UpdateImagesRequested));
    assert_eq!(request.directory_name.as_deref(), Some("local"));
    assert_eq!(request.directory_entity_id, Some(ctx.directory.id));
    assert_eq!(request.image_id, Some(row.id));
    assert_eq!(request.after_id, None);
    world.close().await;
}

#[tokio::test]
async fn found_image_the_blur_hash_of_an_existing_image_that_has_none_is_asked_for() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "local").await;
    let path = Path::new(&ctx.directory.path).join("test.png");
    write_png(&path);
    let path = path.to_str().unwrap();
    let existing = image_row(world.pool(), &ctx, path, None).await;

    ImageFoundHandler::new(world.deps.clone()).handle(image_found(&ctx, path, ImageType::Cover)).await.unwrap();

    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].as_message::<UpdateImagesRequestedData>().unwrap().image_id, Some(existing.id));
    assert_eq!(world.count("image_entity").await, 1);
    world.close().await;
}

#[tokio::test]
async fn found_image_an_existing_image_is_updated_and_keeps_its_blur_hash() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "local").await;
    let path = Path::new(&ctx.directory.path).join("test.png");
    write_png(&path);
    let path = path.to_str().unwrap();
    let existing = image_row(world.pool(), &ctx, path, None).await;
    set_blur_hash(world.pool(), existing.id, "LEHV6nWB2yk8").await;
    let movie_id: Uuid = {
        let mut conn = world.pool().acquire().await.unwrap();
        let mut events = ister_disk::Events::new();
        ister_domain::scanner::get_or_create_movie(&mut conn, events.domain(), ctx.library_id().unwrap(), "Movie", 2024)
            .await
            .unwrap()
            .id
    };
    let mut message = image_found(&ctx, path, ImageType::Background);
    message.movie_entity_id = Some(movie_id);
    let handler = ImageFoundHandler::new(world.deps.clone());

    handler.handle(message.clone()).await.unwrap();

    let row = image_by_id(world.pool(), existing.id).await.unwrap();
    assert_eq!(row.blur_hash.as_deref(), Some("LEHV6nWB2yk8"));
    assert!(row.file_last_modified_time.is_some());
    assert!(row.file_creation_time.is_some());
    assert_eq!(row.movie_entity_id, Some(movie_id));
    // the type an image was registered with stays
    assert_eq!(row.r#type, "COVER");
    assert!(row.date_updated > existing.date_updated);
    assert!(world.sent().is_empty());

    // the same message again finds nothing to write
    handler.handle(message).await.unwrap();
    assert_eq!(image_by_id(world.pool(), existing.id).await.unwrap().date_updated, row.date_updated);
    world.close().await;
}

/// A file that is there but is no picture still gets its row, so that the image shows up; the
/// hash stays empty.
#[tokio::test]
async fn found_image_an_unreadable_image_gets_a_row_without_a_blur_hash() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "local").await;
    let path = world.write(&ctx, "broken.jpg", b"this is not a valid image");

    ImageFoundHandler::new(world.deps.clone()).handle(image_found(&ctx, &path, ImageType::Cover)).await.unwrap();

    let row = find(&world, &ctx, &path).await.unwrap();
    assert_eq!(row.blur_hash, None);
    let sent = world.sent();
    assert_eq!(sent.len(), 1);

    // and the request for its hash leaves it without one
    sweep_handler(&world, 500, Duration::from_secs(120))
        .handle(sent[0].as_message::<UpdateImagesRequestedData>().unwrap())
        .await
        .unwrap();
    assert_eq!(image_by_id(world.pool(), row.id).await.unwrap().blur_hash, None);
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn found_image_a_file_that_is_not_there_fails() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "local").await;
    let mut message = image_found(&ctx, "/nonexistent/path/image.jpg", ImageType::Cover);
    message.image_type = None;

    let error = ImageFoundHandler::new(world.deps.clone()).handle(message).await.unwrap_err();

    assert!(error.is_retryable());
    assert!(error.to_string().contains("Failed to process image at /nonexistent/path/image.jpg"), "{error}");
    assert_eq!(world.count("image_entity").await, 0);
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn found_image_an_image_in_a_bucket_gets_its_row() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MOVIE").await;
    let ctx = world.s3_directory("bucket-movies", &library, "movies").await;
    let path = world.put(&ctx, "Movie (2024)/cover.png", &found_support::png_bytes());
    let mut message = image_found(&ctx, &path, ImageType::Cover);
    message.source_uri = Some(path.clone());

    ImageFoundHandler::new(world.deps.clone()).handle(message).await.unwrap();

    let row = find(&world, &ctx, &path).await.unwrap();
    assert!(row.file_last_modified_time.is_some());
    // object storage has no creation time
    assert_eq!(row.file_creation_time, row.file_last_modified_time);
    assert_eq!(row.source_uri.as_deref(), Some(path.as_str()));
    let sent = world.sent();
    assert_eq!(sent[0].queue, format!("{UPDATE_IMAGES}.bucket-movies"));

    sweep_handler(&world, 500, Duration::from_secs(120))
        .handle(sent[0].as_message::<UpdateImagesRequestedData>().unwrap())
        .await
        .unwrap();
    assert!(image_by_id(world.pool(), row.id).await.unwrap().blur_hash.is_some());
    world.close().await;
}

// ===== the chunks of a blur-hash sweep =====

#[tokio::test]
async fn found_blurhash_without_a_cursor_the_sweep_starts_at_the_beginning_of_the_directory() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "local").await;

    let chunk = chunks(&world).process(ctx.directory.id, None, 500).await.unwrap();

    assert!(chunk.is_empty());
    assert_eq!(chunk.last_id, None);
    assert!(chunk.exhausted);
    world.close().await;
}

#[tokio::test]
async fn found_blurhash_with_a_cursor_the_sweep_resumes_behind_it() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "local").await;
    let first = Path::new(&ctx.directory.path).join("a.png");
    let second = Path::new(&ctx.directory.path).join("b.png");
    write_png(&first);
    write_png(&second);
    image_row(world.pool(), &ctx, first.to_str().unwrap(), Some(id('2'))).await;
    image_row(world.pool(), &ctx, second.to_str().unwrap(), Some(id('3'))).await;

    let chunk = chunks(&world).process(ctx.directory.id, Some(id('2')), 500).await.unwrap();

    assert_eq!(chunk.size, 1);
    assert_eq!(chunk.last_id, Some(id('3')));
    assert_eq!(image_by_id(world.pool(), id('2')).await.unwrap().blur_hash, None);
    assert!(image_by_id(world.pool(), id('3')).await.unwrap().blur_hash.is_some());
    assert!(chunks(&world).process(ctx.directory.id, Some(id('3')), 500).await.unwrap().is_empty());
    world.close().await;
}

#[tokio::test]
async fn found_blurhash_a_chunk_hashes_its_images_and_its_last_id_is_the_next_cursor() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "local").await;
    let cover = Path::new(&ctx.directory.path).join("cover.png");
    write_png(&cover);
    let image = image_row(world.pool(), &ctx, cover.to_str().unwrap(), None).await;

    let chunk = chunks(&world).process(ctx.directory.id, None, 500).await.unwrap();

    assert_eq!(chunk.size, 1);
    assert_eq!(chunk.last_id, Some(image.id));
    assert!(chunk.exhausted, "fewer than a chunk: the directory is done");
    let row = image_by_id(world.pool(), image.id).await.unwrap();
    // four by four components of a black picture
    assert_eq!(row.blur_hash.as_deref().map(str::len), Some(36));
    assert!(row.file_last_modified_time.is_some());
    assert!(row.file_creation_time.is_some());
    world.close().await;
}

/// A sweep has to end also when an image can never be hashed (a corrupt file, one that is gone).
/// Such an image keeps its empty hash, so it is the cursor and not the hash that moves the sweep
/// past it.
#[tokio::test]
async fn found_blurhash_the_cursor_moves_past_an_image_that_cannot_be_hashed() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "local").await;
    let cover = Path::new(&ctx.directory.path).join("cover.png");
    write_png(&cover);
    image_row(world.pool(), &ctx, cover.to_str().unwrap(), Some(id('1'))).await;
    let broken = world.write(&ctx, "broken.jpg", b"this is not a valid image");
    image_row(world.pool(), &ctx, &broken, Some(id('2'))).await;
    let gone = Path::new(&ctx.directory.path).join("does-not-exist.jpg");
    image_row(world.pool(), &ctx, gone.to_str().unwrap(), Some(id('3'))).await;

    let chunk = chunks(&world).process(ctx.directory.id, None, 500).await.unwrap();

    assert_eq!(chunk.size, 3);
    assert_eq!(chunk.last_id, Some(id('3')), "the cursor must move past the image that cannot be hashed");
    assert_eq!(image_by_id(world.pool(), id('2')).await.unwrap().blur_hash, None);
    assert_eq!(image_by_id(world.pool(), id('3')).await.unwrap().blur_hash, None);
    assert!(
        image_by_id(world.pool(), id('1')).await.unwrap().blur_hash.is_some(),
        "one bad image must not fail the rest of the chunk"
    );
    world.close().await;
}

#[tokio::test]
async fn found_blurhash_one_named_image_is_hashed() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "local").await;
    let cover = Path::new(&ctx.directory.path).join("cover.png");
    write_png(&cover);
    let image = image_row(world.pool(), &ctx, cover.to_str().unwrap(), None).await;

    chunks(&world).process_one(image.id).await.unwrap();

    assert!(image_by_id(world.pool(), image.id).await.unwrap().blur_hash.is_some());
    world.close().await;
}

#[tokio::test]
async fn found_blurhash_an_image_that_has_a_hash_or_is_gone_is_left_alone() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "local").await;
    let cover = Path::new(&ctx.directory.path).join("cover.png");
    write_png(&cover);
    let hashed = image_row(world.pool(), &ctx, cover.to_str().unwrap(), None).await;
    set_blur_hash(world.pool(), hashed.id, "LEHV6nWB2yk8").await;
    let before = image_by_id(world.pool(), hashed.id).await.unwrap();

    chunks(&world).process_one(Uuid::new_v4()).await.unwrap();
    chunks(&world).process_one(hashed.id).await.unwrap();

    assert_eq!(image_by_id(world.pool(), hashed.id).await.unwrap(), before);
    world.close().await;
}

/// Without a time budget a chunk stops after its first image and says it is not done.
#[tokio::test]
async fn found_blurhash_a_chunk_stops_when_its_time_is_spent() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "local").await;
    let first = Path::new(&ctx.directory.path).join("a.png");
    let second = Path::new(&ctx.directory.path).join("b.png");
    write_png(&first);
    write_png(&second);
    image_row(world.pool(), &ctx, first.to_str().unwrap(), Some(id('1'))).await;
    image_row(world.pool(), &ctx, second.to_str().unwrap(), Some(id('2'))).await;

    let chunk = BlurHashChunks::new(world.deps.clone(), Duration::ZERO).process(ctx.directory.id, None, 500).await.unwrap();

    assert_eq!(chunk.size, 1);
    assert_eq!(chunk.last_id, Some(id('1')));
    assert!(!chunk.exhausted);
    assert!(image_by_id(world.pool(), id('1')).await.unwrap().blur_hash.is_some());
    assert_eq!(image_by_id(world.pool(), id('2')).await.unwrap().blur_hash, None);
    world.close().await;
}

#[tokio::test]
async fn found_blurhash_the_settings_come_from_the_configuration() {
    let mut config = ister_config::Config::with_defaults([]).unwrap();
    assert_eq!(BlurHashSettings::from_config(&config).unwrap(), BlurHashSettings::default());
    assert_eq!(BlurHashSettings::default().chunk_size, 500);
    assert_eq!(BlurHashSettings::default().chunk_budget, Duration::from_secs(120));
    config.set("app.ister.server.blur-hash.chunk-size", "25");
    config.set("app.ister.server.blur-hash.chunk-seconds", "5");
    let settings = BlurHashSettings::from_config(&config).unwrap();
    assert_eq!(settings, BlurHashSettings { chunk_size: 25, chunk_budget: Duration::from_secs(5) });
    config.set("app.ister.server.blur-hash.chunk-size", "many");
    assert!(BlurHashSettings::from_config(&config).is_err());
}

// ===== UPDATE_IMAGES_REQUESTED =====

/// Three pictures with the ids 1111…, 2222… and 3333….
async fn three_images(world: &World, ctx: &DirectoryContext) {
    for (name, digit) in [("a.png", '1'), ("b.png", '2'), ("c.png", '3')] {
        let path = Path::new(&ctx.directory.path).join(name);
        write_png(&path);
        image_row(world.pool(), ctx, path.to_str().unwrap(), Some(id(digit))).await;
    }
}

#[tokio::test]
async fn found_sweep_a_full_chunk_continues_behind_its_last_image() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "cache-directory").await;
    three_images(&world, &ctx).await;
    let handler = sweep_handler(&world, 2, Duration::from_secs(120));

    handler.handle(sweep(&ctx, None)).await.unwrap();

    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, format!("{UPDATE_IMAGES}.cache-directory"));
    let successor: UpdateImagesRequestedData = sent[0].as_message().unwrap();
    assert_eq!(successor.event_type, Some(EventType::UpdateImagesRequested));
    assert_eq!(successor.directory_entity_id, Some(ctx.directory.id));
    assert_eq!(successor.directory_name.as_deref(), Some("cache-directory"));
    assert_eq!(successor.after_id, Some(id('2')));
    assert_eq!(successor.image_id, None);
    assert_eq!(image_by_id(world.pool(), id('3')).await.unwrap().blur_hash, None);

    // the successor finds the short rest, and that ends the sweep
    handler.handle(successor).await.unwrap();
    assert!(image_by_id(world.pool(), id('3')).await.unwrap().blur_hash.is_some());
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn found_sweep_resumes_from_the_cursor_of_the_message() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "cache-directory").await;
    three_images(&world, &ctx).await;

    sweep_handler(&world, 2, Duration::from_secs(120)).handle(sweep(&ctx, Some(id('1')))).await.unwrap();

    assert_eq!(image_by_id(world.pool(), id('1')).await.unwrap().blur_hash, None);
    assert!(image_by_id(world.pool(), id('2')).await.unwrap().blur_hash.is_some());
    assert!(image_by_id(world.pool(), id('3')).await.unwrap().blur_hash.is_some());
    let sent = world.sent();
    assert_eq!(sent[0].as_message::<UpdateImagesRequestedData>().unwrap().after_id, Some(id('3')));
    world.close().await;
}

#[tokio::test]
async fn found_sweep_an_empty_chunk_ends_the_sweep() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "cache-directory").await;

    sweep_handler(&world, 2, Duration::from_secs(120)).handle(sweep(&ctx, None)).await.unwrap();

    assert!(world.sent().is_empty());
    world.close().await;
}

/// A short chunk says the directory is done; a successor would only come back empty.
#[tokio::test]
async fn found_sweep_a_short_chunk_ends_the_sweep() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "cache-directory").await;
    let path = Path::new(&ctx.directory.path).join("a.png");
    write_png(&path);
    let image = image_row(world.pool(), &ctx, path.to_str().unwrap(), None).await;

    sweep_handler(&world, 2, Duration::from_secs(120)).handle(sweep(&ctx, None)).await.unwrap();

    assert!(image_by_id(world.pool(), image.id).await.unwrap().blur_hash.is_some());
    assert!(world.sent().is_empty());
    world.close().await;
}

/// A chunk that ran out of time is not the end: the sweep continues behind its last image.
#[tokio::test]
async fn found_sweep_a_chunk_cut_short_by_the_clock_continues_the_sweep() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "cache-directory").await;
    three_images(&world, &ctx).await;

    sweep_handler(&world, 5, Duration::ZERO).handle(sweep(&ctx, None)).await.unwrap();

    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].as_message::<UpdateImagesRequestedData>().unwrap().after_id, Some(id('1')));
    world.close().await;
}

/// A message that names an image hashes that one and starts no sweep.
#[tokio::test]
async fn found_sweep_a_message_for_one_image_hashes_only_that_image() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "cache-directory").await;
    three_images(&world, &ctx).await;
    let mut message = sweep(&ctx, None);
    message.image_id = Some(id('2'));

    sweep_handler(&world, 2, Duration::from_secs(120)).handle(message).await.unwrap();

    assert_eq!(image_by_id(world.pool(), id('1')).await.unwrap().blur_hash, None);
    assert!(image_by_id(world.pool(), id('2')).await.unwrap().blur_hash.is_some());
    assert_eq!(image_by_id(world.pool(), id('3')).await.unwrap().blur_hash, None);
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn found_listeners_consume_the_queues_of_this_node() {
    let Some(world) = World::create().await else { return };
    let listeners = ister_disk::found::listeners(&world.deps);
    let events: Vec<EventType> = listeners.iter().map(|listener| listener.event()).collect();
    assert_eq!(
        events,
        [
            EventType::ImageFound,
            EventType::UpdateImagesRequested,
            EventType::NfoFileFound,
            EventType::EpubFileFound,
            EventType::ComicFileFound,
        ]
    );
    for listener in &listeners {
        let base = listener.event().queue_base().unwrap();
        assert_eq!(listener.queues(), [format!("{base}.test-node-cache-directory")]);
    }
    assert!(on_queue(&world.sent(), UPDATE_IMAGES).is_empty());
    world.close().await;
}
