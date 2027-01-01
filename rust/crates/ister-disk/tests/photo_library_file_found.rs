//! PHOTO_FILE_FOUND against the real schema, with scripted tools in place of exiftool and
//! vipsthumbnail.


mod common;
mod photo_library_support;

use std::path::Path;
use std::sync::Arc;

use chrono::NaiveDate;
use common::world::World;
use ister_core::messaging::Handler;
use ister_db::rows::PhotoAsset;
use ister_disk::photo_library::{LIVE_CLIP_MAX_MS, PhotoFileFoundHandler, ReadResult, sha256_of, sibling_pattern};
use ister_disk::photos::exif::PhotoMetadata;
use ister_disk::store::DirectoryContext;
use ister_wire::EventType;
use ister_wire::messages::{PhotoFileFoundData, PhotoPlaceLookupData};
use photo_library_support::{
    BLUR_HASH, CONTENT, Preview, SHA_OF_ABC, ScriptedTools, asset, asset_on_disk, asset_row, metadata, photo_root,
    provisional_date, set,
};
use uuid::Uuid;

struct Fixture {
    world: World,
    ctx: DirectoryContext,
    root: Uuid,
    tools: Arc<ScriptedTools>,
}

impl Fixture {
    async fn new() -> Option<Self> {
        let world = World::create().await?;
        let ctx = world.library_directory("PHOTO", "photos").await;
        let root = photo_root(&world, &ctx.directory, "anna").await;
        Some(Self { world, ctx, root, tools: Arc::new(ScriptedTools::new()) })
    }

    fn handler(&self, geocoder: bool) -> PhotoFileFoundHandler {
        PhotoFileFoundHandler::with_tools(self.world.deps.clone(), self.tools.clone(), geocoder)
    }

    async fn on_disk(&self, file_name: &str, kind: &str) -> PhotoAsset {
        asset_on_disk(&self.world, &self.ctx, self.root, file_name, kind).await
    }

    /// Handles the event of `asset` and returns its row as it is afterwards.
    async fn handle(&self, asset: &PhotoAsset) -> PhotoAsset {
        self.handler(false).handle(event(asset)).await.unwrap();
        self.reread(asset).await
    }

    async fn reread(&self, before: &PhotoAsset) -> PhotoAsset {
        asset(&self.world, before.id).await.unwrap()
    }

    /// The preview step yields a temp file, in the world's tmp dir.
    fn preview_made(&self) {
        self.tools.preview(Preview::Made(self.world.tmp.path().to_path_buf()));
    }
}

fn event(asset: &PhotoAsset) -> PhotoFileFoundData {
    PhotoFileFoundData {
        event_type: Some(EventType::PhotoFileFound),
        directory_entity_uuid: Some(asset.directory_entity_id),
        photo_asset_entity_uuid: Some(asset.id),
        path: Some(asset.path.clone()),
        ..Default::default()
    }
}

#[tokio::test]
async fn handles_photo_file_found() {
    let Some(fixture) = Fixture::new().await else { return };
    assert_eq!(fixture.handler(false).handles(), EventType::PhotoFileFound);
    fixture.world.close().await;
}

#[tokio::test]
async fn a_photo_is_hashed_read_and_given_a_preview() {
    let Some(fixture) = Fixture::new().await else { return };
    let before = fixture.on_disk("a.jpg", "IMAGE").await;
    let shot = NaiveDate::from_ymd_opt(2024, 5, 1).unwrap().and_hms_opt(12, 0, 0).unwrap();
    fixture.tools.answer(metadata(Some(shot), None, None, None, None));
    fixture.preview_made();

    let asset = fixture.handle(&before).await;

    assert_eq!(asset.sha256.as_deref(), Some(SHA_OF_ABC));
    assert_eq!(asset.taken_at, shot);
    assert_eq!(asset.taken_at_offset_minutes, Some(120));
    assert_eq!((asset.width, asset.height), (Some(4000), Some(3000)));
    assert_eq!(asset.make.as_deref(), Some("Apple"));
    assert_eq!(asset.model.as_deref(), Some("iPhone 15"));
    assert_eq!(asset.lens.as_deref(), Some("Main camera"));
    assert_eq!(asset.f_number, Some(1.8));
    assert_eq!(asset.exposure_time.as_deref(), Some("1/120"));
    assert_eq!(asset.iso, Some(100));
    assert_eq!(asset.focal_length, Some(6.9));
    let id = asset.id.to_string();
    let stored = format!("{}/photos/{}/{id}.jpg", fixture.world.cache.path, &id[..2]);
    assert_eq!(asset.preview_path.as_deref(), Some(stored.as_str()));
    assert_eq!(std::fs::read(&stored).unwrap(), b"jpeg");
    assert_eq!(asset.preview_directory_entity_id, Some(fixture.world.cache.id));
    assert_eq!(asset.blur_hash.as_deref(), Some(BLUR_HASH));
    assert_eq!(asset.kind, "IMAGE");
    assert!(asset.processed);
    assert!(asset.date_updated > before.date_updated);
    // the temp file does not outlive the handler, whatever the store did with it
    let made = fixture.tools.made.lock().unwrap().clone();
    assert_eq!(made.len(), 1);
    assert!(!made[0].exists());
    assert_eq!(
        fixture.tools.calls(),
        [format!("metadata {}", before.path), format!("image {}", before.path), format!("blur {}", made[0].display())]
    );
    assert!(fixture.world.sent().is_empty());
    fixture.world.close().await;
}

#[tokio::test]
async fn a_file_without_a_shot_date_keeps_the_provisional_one() {
    let Some(fixture) = Fixture::new().await else { return };
    let before = fixture.on_disk("scan.png", "IMAGE").await;

    let asset = fixture.handle(&before).await;

    assert_eq!(asset.taken_at, provisional_date());
    assert_eq!(asset.taken_at_offset_minutes, None);
    fixture.world.close().await;
}

#[tokio::test]
async fn a_file_that_cannot_be_decoded_is_still_processed_just_without_a_preview() {
    let Some(fixture) = Fixture::new().await else { return };
    let before = fixture.on_disk("corrupt.jpg", "IMAGE").await;

    let asset = fixture.handle(&before).await;

    assert!(asset.processed);
    assert_eq!(asset.sha256.as_deref(), Some(SHA_OF_ABC));
    assert_eq!(asset.preview_path, None);
    assert_eq!(asset.preview_directory_entity_id, None);
    assert_eq!(asset.blur_hash, None);
    // nothing was put in the cache
    assert!(!Path::new(&fixture.world.cache.path).join("photos").exists());
    fixture.world.close().await;
}

#[tokio::test]
async fn a_missing_tool_fails_the_event_instead_of_marking_every_photo_undecodable() {
    let Some(fixture) = Fixture::new().await else { return };
    let before = fixture.on_disk("a.jpg", "IMAGE").await;
    fixture.tools.preview(Preview::Missing);

    let error = fixture.handler(false).handle(event(&before)).await.unwrap_err();

    assert!(error.is_retryable());
    let message = error.to_string();
    assert!(message.contains(&before.path) && message.contains("Cannot run program"), "{message}");
    let asset = fixture.reread(&before).await;
    assert!(!asset.processed);
    assert_eq!(asset, before);
    fixture.world.close().await;
}

#[tokio::test]
async fn a_file_deleted_since_the_scan_is_left_to_the_next_scan() {
    let Some(fixture) = Fixture::new().await else { return };
    let before = fixture.on_disk("gone.jpg", "IMAGE").await;
    std::fs::remove_file(&before.path).unwrap();

    let asset = fixture.handle(&before).await;

    assert!(!asset.processed);
    assert_eq!(asset, before);
    fixture.world.close().await;
}

#[tokio::test]
async fn an_object_deleted_since_the_scan_is_left_to_the_next_scan() {
    let Some(fixture) = Fixture::new().await else { return };
    let library = fixture.world.library("PHOTO").await;
    let s3 = fixture.world.s3_directory("photos-s3", &library, "photos").await;
    let root = photo_root(&fixture.world, &s3.directory, "anna").await;
    let path = format!("{}/anna/gone.jpg", s3.directory.path);
    let before = asset_row(&fixture.world, &s3.directory, root, &path, "IMAGE").await;

    let asset = fixture.handle(&before).await;

    assert!(!asset.processed);
    assert!(fixture.tools.calls().is_empty());
    fixture.world.close().await;
}

#[tokio::test]
async fn a_photo_in_a_bucket_is_read_from_a_local_copy() {
    let Some(fixture) = Fixture::new().await else { return };
    let library = fixture.world.library("PHOTO").await;
    let s3 = fixture.world.s3_directory("photos-s3", &library, "photos").await;
    let root = photo_root(&fixture.world, &s3.directory, "anna").await;
    let path = fixture.world.put(&s3, "anna/a.jpg", CONTENT);
    let before = asset_row(&fixture.world, &s3.directory, root, &path, "IMAGE").await;
    fixture.preview_made();

    let asset = fixture.handle(&before).await;

    assert!(asset.processed);
    assert_eq!(asset.sha256.as_deref(), Some(SHA_OF_ABC));
    assert!(asset.preview_path.is_some_and(|preview| Path::new(&preview).is_file()));
    // the tools were handed a file on this machine, not the object's uri
    let calls = fixture.tools.calls();
    assert!(calls[0].starts_with("metadata /") && calls[0].ends_with("a.jpg"), "{}", calls[0]);
    fixture.world.close().await;
}

#[tokio::test]
async fn an_event_for_an_asset_or_directory_that_is_gone_is_skipped() {
    let Some(fixture) = Fixture::new().await else { return };
    let before = fixture.on_disk("a.jpg", "IMAGE").await;
    let handler = fixture.handler(false);

    let mut no_asset = event(&before);
    no_asset.photo_asset_entity_uuid = Some(Uuid::new_v4());
    handler.handle(no_asset).await.unwrap();
    let mut no_directory = event(&before);
    no_directory.directory_entity_uuid = Some(Uuid::new_v4());
    handler.handle(no_directory).await.unwrap();
    let mut nothing = event(&before);
    nothing.directory_entity_uuid = None;
    nothing.photo_asset_entity_uuid = None;
    handler.handle(nothing).await.unwrap();

    assert!(fixture.tools.calls().is_empty());
    assert_eq!(fixture.reread(&before).await, before);
    fixture.world.close().await;
}

#[tokio::test]
async fn a_videos_preview_is_a_frame_one_second_in_but_never_past_the_middle_of_a_short_clip() {
    let Some(fixture) = Fixture::new().await else { return };
    let long_video = fixture.on_disk("long.mp4", "VIDEO").await;
    fixture.tools.answer(metadata(None, Some(60_000), None, None, None));
    let handled = fixture.handle(&long_video).await;
    assert_eq!(handled.duration_ms, Some(60_000));
    assert!(fixture.tools.calls().contains(&format!("video {} 1000", long_video.path)));

    let short_clip = fixture.on_disk("short.mov", "VIDEO").await;
    fixture.tools.answer(metadata(None, Some(600), None, None, None));
    fixture.handle(&short_clip).await;
    assert!(fixture.tools.calls().contains(&format!("video {} 300", short_clip.path)));

    let unknown_length = fixture.on_disk("unknown.mkv", "VIDEO").await;
    fixture.tools.answer(PhotoMetadata::default());
    let handled = fixture.handle(&unknown_length).await;
    assert!(fixture.tools.calls().contains(&format!("video {} 0", unknown_length.path)));
    assert!(handled.processed);
    assert!(fixture.tools.calls().iter().all(|call| !call.starts_with("image ")));
    fixture.world.close().await;
}

#[tokio::test]
async fn a_google_motion_photo_becomes_live_with_the_clip_at_the_end_of_the_file() {
    let Some(fixture) = Fixture::new().await else { return };
    let before = fixture.on_disk("PXL_1.MP.jpg", "IMAGE").await;
    set(&fixture.world, before.id, "size = 1000").await;
    // a short clip of the same name, which a still without a clip of its own would take
    let clip = fixture.on_disk("PXL_1.MP.mov", "VIDEO").await;
    set(&fixture.world, clip.id, "processed = true, duration_ms = 2000").await;
    fixture.tools.answer(metadata(None, None, None, Some(300), None));

    let asset = fixture.handle(&before).await;

    assert_eq!(asset.kind, "LIVE");
    assert_eq!(asset.motion_offset, Some(700));
    assert_eq!(asset.motion_length, Some(300));
    // it carries its own clip: no second file is looked for
    assert_eq!(fixture.reread(&clip).await.live_parent_id, None);
    fixture.world.close().await;
}

#[tokio::test]
async fn a_motion_length_that_does_not_fit_the_file_is_ignored() {
    let Some(fixture) = Fixture::new().await else { return };
    let before = fixture.on_disk("odd.jpg", "IMAGE").await;
    set(&fixture.world, before.id, "size = 300").await;
    fixture.tools.answer(metadata(None, None, None, Some(300), None));

    let asset = fixture.handle(&before).await;

    assert_eq!(asset.kind, "IMAGE");
    assert_eq!(asset.motion_offset, None);
    assert_eq!(asset.motion_length, None);
    fixture.world.close().await;
}

#[tokio::test]
async fn a_photo_with_coordinates_is_queued_for_its_place_name_when_a_geocoder_is_configured() {
    let Some(fixture) = Fixture::new().await else { return };
    let before = fixture.on_disk("geo.jpg", "IMAGE").await;
    fixture.tools.answer(metadata(None, None, Some(52.2), None, None));

    fixture.handler(true).handle(event(&before)).await.unwrap();

    let asset = fixture.reread(&before).await;
    assert_eq!(asset.latitude, Some(52.2));
    assert_eq!(asset.longitude, Some(5.1));
    let sent = fixture.world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, "app.ister.server.PhotoPlaceLookup");
    let lookup: PhotoPlaceLookupData = sent[0].as_message().unwrap();
    assert_eq!(lookup.event_type, Some(EventType::PhotoPlaceLookup));
    assert_eq!(lookup.photo_asset_entity_uuid, Some(asset.id));
    fixture.world.close().await;
}

#[tokio::test]
async fn no_place_lookup_without_a_geocoder_or_when_the_place_is_known() {
    let Some(fixture) = Fixture::new().await else { return };
    let without_geocoder = fixture.on_disk("geo.jpg", "IMAGE").await;
    fixture.tools.answer(metadata(None, None, Some(52.2), None, None));
    let handled = fixture.handle(&without_geocoder).await;
    assert_eq!(handled.latitude, Some(52.2));

    let placed = fixture.on_disk("placed.jpg", "IMAGE").await;
    let place = Uuid::new_v4();
    sqlx::query(
        "insert into photo_place_entity (id, date_created, date_updated, name, latitude, longitude)
         values ($1, now(), now(), 'Hilversum', 52.2, 5.1)",
    )
    .bind(place)
    .execute(fixture.world.pool())
    .await
    .unwrap();
    sqlx::query("update photo_asset_entity set photo_place_entity_id = $2 where id = $1")
        .bind(placed.id)
        .bind(place)
        .execute(fixture.world.pool())
        .await
        .unwrap();
    fixture.handler(true).handle(event(&placed)).await.unwrap();
    assert!(fixture.reread(&placed).await.processed);

    // and a photo without coordinates has no place to ask for
    let nowhere = fixture.on_disk("nowhere.jpg", "IMAGE").await;
    fixture.tools.answer(PhotoMetadata::default());
    fixture.handler(true).handle(event(&nowhere)).await.unwrap();

    assert!(fixture.world.sent().is_empty());
    fixture.world.close().await;
}

// ---- live photos ---------------------------------------------------------------------------

#[tokio::test]
async fn the_still_of_an_apple_live_photo_finds_its_clip_by_content_identifier() {
    let Some(fixture) = Fixture::new().await else { return };
    let still = fixture.on_disk("IMG_1.heic", "IMAGE").await;
    let clip = fixture.on_disk("IMG_E1.mov", "VIDEO").await;
    set(&fixture.world, clip.id, "content_identifier = 'content-1', processed = true").await;
    let unread = fixture.on_disk("IMG_1 copy.mov", "VIDEO").await;
    set(&fixture.world, unread.id, "content_identifier = 'content-1'").await;
    // the same identifier under another root is somebody else's photo
    let other_root = photo_root(&fixture.world, &fixture.ctx.directory, "bob").await;
    let path = fixture.world.write(&fixture.ctx, "bob/IMG_9.mov", CONTENT);
    let foreign = asset_row(&fixture.world, &fixture.ctx.directory, other_root, &path, "VIDEO").await;
    set(&fixture.world, foreign.id, "content_identifier = 'content-1', processed = true, folder = 'bob'").await;
    fixture.tools.answer(metadata(None, None, None, None, Some("content-1")));

    let handled = fixture.handle(&still).await;

    assert_eq!(handled.kind, "LIVE");
    assert_eq!(handled.content_identifier.as_deref(), Some("content-1"));
    assert_eq!(fixture.reread(&clip).await.live_parent_id, Some(still.id));
    // a clip that was not read yet pairs itself when its own event runs
    assert_eq!(fixture.reread(&unread).await.live_parent_id, None);
    assert_eq!(fixture.reread(&foreign).await.live_parent_id, None);
    fixture.world.close().await;
}

#[tokio::test]
async fn the_clip_of_a_live_photo_finds_its_still_by_name_when_it_is_short_enough() {
    let Some(fixture) = Fixture::new().await else { return };
    let clip = fixture.on_disk("IMG_2.MOV", "VIDEO").await;
    let still = fixture.on_disk("IMG_2.JPG", "IMAGE").await;
    // a same-named file in another folder is not a sibling
    let elsewhere = fixture.on_disk("IMG_2.PNG", "IMAGE").await;
    set(&fixture.world, elsewhere.id, "folder = 'anna/2024'").await;
    fixture.tools.answer(metadata(None, Some(2_800), None, None, None));

    let handled = fixture.handle(&clip).await;

    assert_eq!(handled.live_parent_id, Some(still.id));
    assert_eq!(handled.kind, "VIDEO");
    let still_after = fixture.reread(&still).await;
    assert_eq!(still_after.kind, "LIVE");
    assert!(still_after.date_updated > still.date_updated);
    assert_eq!(fixture.reread(&elsewhere).await.kind, "IMAGE");
    fixture.world.close().await;
}

#[tokio::test]
async fn a_long_video_next_to_a_same_named_photo_stays_a_video_of_its_own() {
    let Some(fixture) = Fixture::new().await else { return };
    let video = fixture.on_disk("IMG_3.MOV", "VIDEO").await;
    let photo = fixture.on_disk("IMG_3.JPG", "IMAGE").await;
    fixture.tools.answer(metadata(None, Some(LIVE_CLIP_MAX_MS + 1), None, None, None));

    let handled = fixture.handle(&video).await;

    assert_eq!(handled.live_parent_id, None);
    assert_eq!(fixture.reread(&photo).await, photo);
    fixture.world.close().await;
}

#[tokio::test]
async fn a_clip_with_another_content_identifier_is_not_paired_by_name_alone() {
    let Some(fixture) = Fixture::new().await else { return };
    let clip = fixture.on_disk("IMG_4.MOV", "VIDEO").await;
    let still = fixture.on_disk("IMG_4.HEIC", "IMAGE").await;
    set(&fixture.world, still.id, "content_identifier = 'content-of-the-still'").await;
    fixture.tools.answer(metadata(None, Some(2_000), None, None, Some("content-of-the-clip")));

    let handled = fixture.handle(&clip).await;

    assert_eq!(handled.live_parent_id, None);
    assert_eq!(fixture.reread(&still).await.kind, "IMAGE");
    fixture.world.close().await;
}

#[tokio::test]
async fn a_clip_that_already_has_its_still_is_not_paired_again() {
    let Some(fixture) = Fixture::new().await else { return };
    let clip = fixture.on_disk("IMG_5.MOV", "VIDEO").await;
    let parent = fixture.on_disk("IMG_0005.HEIC", "LIVE").await;
    sqlx::query("update photo_asset_entity set live_parent_id = $2 where id = $1")
        .bind(clip.id)
        .bind(parent.id)
        .execute(fixture.world.pool())
        .await
        .unwrap();
    // a same-named still the clip would take if it looked for one
    let same_name = fixture.on_disk("IMG_5.JPG", "IMAGE").await;
    fixture.tools.answer(metadata(None, Some(2_000), None, None, None));

    let handled = fixture.handle(&clip).await;

    assert_eq!(handled.live_parent_id, Some(parent.id));
    assert_eq!(fixture.reread(&same_name).await, same_name);
    fixture.world.close().await;
}

#[tokio::test]
async fn like_wildcards_in_a_file_name_are_escaped_in_the_sibling_search() {
    let Some(fixture) = Fixture::new().await else { return };
    assert_eq!(sibling_pattern("100%_done\\x.JPG"), "100\\%\\_done\\\\x.%");
    assert_eq!(sibling_pattern("IMG_1.heic"), "img\\_1.%");

    let still = fixture.on_disk("100%_done\\x.JPG", "IMAGE").await;
    // what the unescaped pattern would also match
    let look_alike = fixture.on_disk("100abcXdonex.MOV", "VIDEO").await;
    set(&fixture.world, look_alike.id, "processed = true, content_identifier = null, duration_ms = 1000").await;
    let clip = fixture.on_disk("100%_done\\x.MOV", "VIDEO").await;
    set(&fixture.world, clip.id, "processed = true, duration_ms = 1000").await;

    let handled = fixture.handle(&still).await;

    assert_eq!(handled.kind, "LIVE");
    assert_eq!(fixture.reread(&clip).await.live_parent_id, Some(still.id));
    assert_eq!(fixture.reread(&look_alike).await.live_parent_id, None);
    fixture.world.close().await;
}

#[tokio::test]
async fn persist_of_an_asset_that_was_deleted_meanwhile_does_nothing() {
    let Some(fixture) = Fixture::new().await else { return };
    let kept = fixture.on_disk("kept.jpg", "IMAGE").await;
    let handler = fixture.handler(true);
    let result = ReadResult { sha256: SHA_OF_ABC.to_string(), ..Default::default() };

    handler.persist(Uuid::new_v4(), Some(result)).await.unwrap();
    handler.persist(kept.id, None).await.unwrap();

    assert_eq!(fixture.reread(&kept).await, kept);
    assert!(fixture.world.sent().is_empty());
    fixture.world.close().await;
}

#[tokio::test]
async fn reading_a_file_again_that_says_the_same_writes_nothing() {
    let Some(fixture) = Fixture::new().await else { return };
    let before = fixture.on_disk("a.jpg", "IMAGE").await;
    let first = fixture.handle(&before).await;

    let second = fixture.handle(&before).await;

    assert_eq!(second, first);
    fixture.world.close().await;
}

#[tokio::test]
async fn sha256_hashes_the_file_content() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("abc.bin");
    std::fs::write(&file, CONTENT).unwrap();
    let empty = dir.path().join("empty.bin");
    std::fs::write(&empty, b"").unwrap();

    assert_eq!(sha256_of(file).await.unwrap(), SHA_OF_ABC);
    assert_eq!(
        sha256_of(empty).await.unwrap(),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(sha256_of(dir.path().join("none")).await.unwrap_err().kind(), std::io::ErrorKind::NotFound);
}

#[tokio::test]
async fn the_listener_consumes_the_queues_of_the_own_directories() {
    let Some(fixture) = Fixture::new().await else { return };
    let listeners = ister_disk::photo_library::listeners(&fixture.world.deps);
    assert_eq!(listeners.len(), 1);
    assert_eq!(listeners[0].event(), EventType::PhotoFileFound);
    // the world has no directories of its own in its configuration: only the cache directory's queue
    assert!(listeners[0].queues().iter().all(|queue| queue.starts_with("app.ister.server.PhotoFileFound.")));
    let mut scheduler = ister_core::schedule::Scheduler::new();
    ister_disk::photo_library::schedule(&fixture.world.deps, &mut scheduler).unwrap();
    assert_eq!(scheduler.len(), 1);
    fixture.world.close().await;
}
