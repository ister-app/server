//! The chores of photo libraries against the real schema: the purge (the one place a photo's
//! file is deleted), the upload cleanup, the periodic rescan and the place backfill.


mod common;
mod photo_library_support;

use std::path::Path;
use std::time::Duration;

use common::world::World;
use ister_db::rows::{Directory, PhotoAsset};
use ister_disk::photo_library::{PURGE_BATCH, PhotoMaintenance, PhotoSettings, PurgeOutcome};
use ister_disk::store::{self, DirectoryContext, NewMediaFile};
use ister_wire::EventType;
use ister_wire::messages::{NewDirectoriesScanRequestedData, PhotoPlaceLookupData};
use photo_library_support::{CONTENT, asset, asset_on_disk, asset_row, directory_of_another_node, photo_root, set, user};
use uuid::Uuid;

const DAY: Duration = Duration::from_secs(24 * 3600);
const HOUR: Duration = Duration::from_secs(3600);

struct Fixture {
    world: World,
    /// "photos-a", of this node.
    mine: DirectoryContext,
    root: Uuid,
}

impl Fixture {
    async fn new() -> Option<Self> {
        let world = World::create().await?;
        let mine = world.library_directory("PHOTO", "photos-a").await;
        let root = photo_root(&world, &mine.directory, "anna").await;
        Some(Self { world, mine, root })
    }

    fn maintenance(&self, settings: PhotoSettings) -> PhotoMaintenance {
        PhotoMaintenance::new(self.world.deps.clone(), settings)
    }

    /// "photos-b", of another node, with a root of its own.
    async fn theirs(&self) -> (Directory, Uuid) {
        let theirs = directory_of_another_node(&self.world, &self.mine, "photos-b").await;
        let root = photo_root(&self.world, &theirs, "anna").await;
        (theirs, root)
    }

    /// A photo on disk whose user emptied the trash.
    async fn trashed(&self, file_name: &str) -> PhotoAsset {
        let photo = asset_on_disk(&self.world, &self.mine, self.root, file_name, "IMAGE").await;
        set(&self.world, photo.id, "trashed_at = now(), purge_requested = true").await;
        photo
    }

    async fn purge(&self) -> PurgeOutcome {
        self.maintenance(PhotoSettings::default()).purge(std::slice::from_ref(&self.mine.directory)).await.unwrap()
    }

    async fn exists(&self, photo: &PhotoAsset) -> bool {
        asset(&self.world, photo.id).await.is_some()
    }

    async fn upload(&self, directory: &Directory, status: &str, idle: Duration) -> Uuid {
        let id = Uuid::new_v4();
        let owner = user(&self.world, &format!("user-{id}")).await;
        sqlx::query(
            "insert into photo_upload_entity
               (id, date_created, date_updated, user_entity_id, directory_entity_id, file_name, target_path, size,
                sha256, received_bytes, status)
             values ($1, now(), now() - make_interval(secs => $2), $3, $4, 'b.jpg', $5, 5, $6, 2, $7)",
        )
        .bind(id)
        .bind(idle.as_secs() as f64)
        .bind(owner)
        .bind(directory.id)
        .bind(format!("{}/anna/b.jpg", directory.path))
        .bind("0".repeat(64))
        .bind(status)
        .execute(self.world.pool())
        .await
        .unwrap();
        id
    }

    async fn upload_status(&self, id: Uuid) -> String {
        sqlx::query_scalar("select status from photo_upload_entity where id = $1")
            .bind(id)
            .fetch_one(self.world.pool())
            .await
            .unwrap()
    }

    async fn claimed_already(&self, job: &str) {
        sqlx::query("insert into scheduled_job_run (name, last_run_at) values ($1, now())")
            .bind(job)
            .execute(self.world.pool())
            .await
            .unwrap();
    }
}

fn geocoder() -> PhotoSettings {
    PhotoSettings { geocoder_enabled: true, ..PhotoSettings::default() }
}

fn rescan_every(interval: Duration) -> PhotoSettings {
    PhotoSettings { scan_interval: interval, ..PhotoSettings::default() }
}

#[tokio::test]
async fn a_server_without_photo_libraries_does_nothing() {
    let Some(world) = World::create().await else { return };
    let movies = world.library_directory("MOVIE", "movies").await;
    let settings = PhotoSettings { scan_interval: HOUR, geocoder_enabled: true, ..PhotoSettings::default() };

    PhotoMaintenance::new(world.deps.clone(), settings).run().await.unwrap();

    assert!(world.sent().is_empty());
    assert_eq!(world.count("scheduled_job_run").await, 0);
    assert!(Path::new(&movies.directory.path).exists());
    world.close().await;
}

#[tokio::test]
async fn run_purges_only_the_directories_this_node_can_write() {
    let Some(fixture) = Fixture::new().await else { return };
    let (theirs, their_root) = fixture.theirs().await;
    let old = asset_on_disk(&fixture.world, &fixture.mine, fixture.root, "old.jpg", "IMAGE").await;
    set(&fixture.world, old.id, "trashed_at = now() - interval '7 days 1 minute'").await;
    // inside the retention: still restorable
    let young = asset_on_disk(&fixture.world, &fixture.mine, fixture.root, "young.jpg", "IMAGE").await;
    set(&fixture.world, young.id, "trashed_at = now() - interval '6 days 23 hours'").await;
    let kept = asset_on_disk(&fixture.world, &fixture.mine, fixture.root, "kept.jpg", "IMAGE").await;
    let their_path = format!("{}/anna/old.jpg", theirs.path);
    std::fs::create_dir_all(Path::new(&their_path).parent().unwrap()).unwrap();
    std::fs::write(&their_path, CONTENT).unwrap();
    let elsewhere = asset_row(&fixture.world, &theirs, their_root, &their_path, "IMAGE").await;
    set(&fixture.world, elsewhere.id, "trashed_at = now() - interval '30 days', purge_requested = true").await;
    let idle = fixture.upload(&fixture.mine.directory, "ACTIVE", 2 * DAY).await;
    let settings = PhotoSettings { trash_retention: 7 * DAY, ..PhotoSettings::default() };

    fixture.maintenance(settings).run().await.unwrap();

    assert!(!fixture.exists(&old).await);
    assert!(!Path::new(&old.path).exists());
    assert!(fixture.exists(&young).await && Path::new(&young.path).exists());
    assert!(fixture.exists(&kept).await && Path::new(&kept.path).exists());
    assert!(fixture.exists(&elsewhere).await && Path::new(&their_path).exists());
    // the upload cleanup ran as well
    assert_eq!(fixture.upload_status(idle).await, "ABORTED");
    // no scan interval, no geocoder: neither job is even claimed
    assert_eq!(fixture.world.count("scheduled_job_run").await, 0);
    assert!(fixture.world.sent().is_empty());
    fixture.world.close().await;
}

#[tokio::test]
async fn a_node_that_can_write_nothing_purges_nothing() {
    let Some(world) = World::create().await else { return };
    let library = world.library("PHOTO").await;
    // a library context to hang the other node's directory on
    let ctx = DirectoryContext {
        directory: world.cache.clone(),
        library: Some(library.clone()),
        scan: world.library_directory("MOVIE", "movies").await.scan,
    };
    let mut photo_ctx = ctx;
    photo_ctx.directory.library_entity_id = Some(library.id);
    let theirs = directory_of_another_node(&world, &photo_ctx, "photos-b").await;
    let root = photo_root(&world, &theirs, "anna").await;
    let path = format!("{}/anna/a.jpg", theirs.path);
    std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
    std::fs::write(&path, CONTENT).unwrap();
    let photo = asset_row(&world, &theirs, root, &path, "IMAGE").await;
    set(&world, photo.id, "trashed_at = now(), purge_requested = true").await;

    PhotoMaintenance::new(world.deps.clone(), PhotoSettings::default()).run().await.unwrap();

    assert!(asset(&world, photo.id).await.is_some());
    assert!(Path::new(&path).exists());
    world.close().await;
}

#[tokio::test]
async fn a_failing_purge_does_not_keep_the_other_chores_from_running() {
    let Some(fixture) = Fixture::new().await else { return };
    // both the purge and the upload cleanup find their table gone
    for table in ["photo_asset_entity", "photo_upload_entity"] {
        sqlx::query(sqlx::AssertSqlSafe(format!("alter table {table} rename to {table}_away")))
            .execute(fixture.world.pool())
            .await
            .unwrap();
    }
    let maintenance = fixture.maintenance(rescan_every(6 * HOUR));
    assert!(maintenance.purge(std::slice::from_ref(&fixture.mine.directory)).await.is_err());
    assert!(maintenance.expire_idle_uploads().await.is_err());

    maintenance.run().await.unwrap();

    assert_eq!(fixture.world.sent_queues(), ["app.ister.server.NewDirectoriesScanRequested.photos-a"]);
    fixture.world.close().await;
}

#[tokio::test]
async fn purge_deletes_the_file_its_preview_and_its_rows() {
    let Some(fixture) = Fixture::new().await else { return };
    let world = &fixture.world;
    let trashed = asset_on_disk(world, &fixture.mine, fixture.root, "a.mp4", "VIDEO").await;
    let preview = format!("{}/photos/ab/a.jpg", world.cache.path);
    std::fs::create_dir_all(Path::new(&preview).parent().unwrap()).unwrap();
    std::fs::write(&preview, b"jpeg").unwrap();
    sqlx::query(
        "update photo_asset_entity set trashed_at = now(), purge_requested = true, preview_path = $2,
           preview_directory_entity_id = $3 where id = $1",
    )
    .bind(trashed.id)
    .bind(&preview)
    .bind(world.cache.id)
    .execute(world.pool())
    .await
    .unwrap();
    // a video has a media file with streams, and the photo is in an album
    let mut conn = world.pool().acquire().await.unwrap();
    let new_file = NewMediaFile {
        directory_id: fixture.mine.directory.id,
        path: &trashed.path,
        size: 3,
        photo_asset_id: Some(trashed.id),
        ..Default::default()
    };
    let media_file = store::insert_media_file(&mut conn, &new_file).await.unwrap();
    sqlx::query(
        "insert into media_file_stream_entity
           (id, date_created, date_updated, media_file_entity_id, stream_index, codec_name, codec_type, width, height, path)
         values ($1, now(), now(), $2, 0, 'h264', 'video', 160, 120, $3)",
    )
    .bind(Uuid::new_v4())
    .bind(media_file.id)
    .bind(&trashed.path)
    .execute(world.pool())
    .await
    .unwrap();
    // a photo that is not trashed, with a media file of its own, is left alone
    let kept = asset_on_disk(world, &fixture.mine, fixture.root, "kept.mp4", "VIDEO").await;
    let kept_file = NewMediaFile { path: &kept.path, photo_asset_id: Some(kept.id), ..new_file.clone() };
    store::insert_media_file(&mut conn, &kept_file).await.unwrap();
    drop(conn);
    // trashed, but neither emptied nor past the retention
    let recent = asset_on_disk(world, &fixture.mine, fixture.root, "recent.jpg", "IMAGE").await;
    set(world, recent.id, "trashed_at = now() - interval '1 day'").await;

    let outcome = fixture.purge().await;

    // one batch, less than full: no second query
    assert_eq!(outcome, PurgeOutcome { purged: 1, rounds: 1 });
    assert!(!Path::new(&trashed.path).exists());
    assert!(!Path::new(&preview).exists());
    assert!(!fixture.exists(&trashed).await);
    assert_eq!(world.count("media_file_stream_entity").await, 0);
    assert_eq!(world.count("media_file_entity").await, 1);
    assert!(fixture.exists(&kept).await && Path::new(&kept.path).exists());
    assert!(fixture.exists(&recent).await && Path::new(&recent.path).exists());
    assert!(world.sent().is_empty());
    fixture.world.close().await;
}

#[tokio::test]
async fn purge_takes_the_clip_of_a_live_photo_along() {
    let Some(fixture) = Fixture::new().await else { return };
    let still = fixture.trashed("IMG_1.heic").await;
    let clip = asset_on_disk(&fixture.world, &fixture.mine, fixture.root, "IMG_1.mov", "VIDEO").await;
    sqlx::query("update photo_asset_entity set live_parent_id = $2 where id = $1")
        .bind(clip.id)
        .bind(still.id)
        .execute(fixture.world.pool())
        .await
        .unwrap();

    let outcome = fixture.purge().await;

    assert_eq!(outcome.purged, 1);
    assert!(!Path::new(&clip.path).exists());
    assert!(!Path::new(&still.path).exists());
    assert!(!fixture.exists(&clip).await);
    assert!(!fixture.exists(&still).await);
    fixture.world.close().await;
}

/// A photo whose "file" is a folder with something in it: it will not delete.
async fn stuck(fixture: &Fixture, file_name: &str) -> PhotoAsset {
    let folder = Path::new(&fixture.mine.directory.path).join("anna").join(file_name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("in-the-way"), b"x").unwrap();
    let photo = asset_row(&fixture.world, &fixture.mine.directory, fixture.root, folder.to_str().unwrap(), "IMAGE").await;
    set(&fixture.world, photo.id, "trashed_at = now(), purge_requested = true").await;
    photo
}

#[tokio::test]
async fn a_file_that_will_not_delete_keeps_its_row_for_the_next_run() {
    let Some(fixture) = Fixture::new().await else { return };
    let stuck = stuck(&fixture, "stuck.jpg").await;
    let fine = fixture.trashed("fine.jpg").await;

    let outcome = fixture.purge().await;

    assert_eq!(outcome.purged, 1);
    assert!(fixture.exists(&stuck).await);
    assert!(!fixture.exists(&fine).await);
    fixture.world.close().await;
}

#[tokio::test]
async fn a_preview_that_cannot_be_removed_does_not_keep_the_photo() {
    let Some(fixture) = Fixture::new().await else { return };
    let world = &fixture.world;
    let trashed = fixture.trashed("a.jpg").await;
    let preview = format!("{}/photos/ab/a.jpg", world.cache.path);
    std::fs::create_dir_all(&preview).unwrap();
    std::fs::write(Path::new(&preview).join("in-the-way"), b"x").unwrap();
    sqlx::query("update photo_asset_entity set preview_path = $2, preview_directory_entity_id = $3 where id = $1")
        .bind(trashed.id)
        .bind(&preview)
        .bind(world.cache.id)
        .execute(world.pool())
        .await
        .unwrap();
    // and one whose cache directory this node has no store for
    let foreign = fixture.trashed("b.jpg").await;
    sqlx::query("update photo_asset_entity set preview_path = 's3://elsewhere/b.jpg', preview_directory_entity_id = $2 where id = $1")
        .bind(foreign.id)
        .bind(fixture.mine.directory.id)
        .execute(world.pool())
        .await
        .unwrap();

    let outcome = fixture.purge().await;

    assert_eq!(outcome.purged, 2);
    assert!(!fixture.exists(&trashed).await);
    assert!(!fixture.exists(&foreign).await);
    assert!(Path::new(&preview).exists());
    fixture.world.close().await;
}

#[tokio::test]
async fn purge_goes_on_in_batches_until_nothing_is_due() {
    let Some(fixture) = Fixture::new().await else { return };
    // the files are gone already, which is as good as deleted
    for n in 0..=PURGE_BATCH {
        let path = format!("{}/anna/{n}.jpg", fixture.mine.directory.path);
        let photo = asset_row(&fixture.world, &fixture.mine.directory, fixture.root, &path, "IMAGE").await;
        set(&fixture.world, photo.id, "trashed_at = now(), purge_requested = true").await;
    }

    let outcome = fixture.purge().await;

    assert_eq!(outcome, PurgeOutcome { purged: PURGE_BATCH + 1, rounds: 2 });
    assert_eq!(fixture.world.count("photo_asset_entity").await, 0);
    fixture.world.close().await;
}

#[tokio::test]
async fn purge_stops_when_a_full_batch_gets_nowhere() {
    let Some(fixture) = Fixture::new().await else { return };
    for n in 0..PURGE_BATCH {
        stuck(&fixture, &format!("stuck-{n}.jpg")).await;
    }

    let outcome = fixture.purge().await;

    // not fifty rounds over the same undeletable files
    assert_eq!(outcome, PurgeOutcome { purged: 0, rounds: 1 });
    assert_eq!(fixture.world.count("photo_asset_entity").await, PURGE_BATCH as i64);
    fixture.world.close().await;
}

#[tokio::test]
async fn purge_of_no_directories_asks_for_nothing() {
    let Some(fixture) = Fixture::new().await else { return };
    let trashed = fixture.trashed("a.jpg").await;

    let outcome = fixture.maintenance(PhotoSettings::default()).purge(&[]).await.unwrap();

    assert_eq!(outcome, PurgeOutcome::default());
    assert!(fixture.exists(&trashed).await);
    fixture.world.close().await;
}

#[tokio::test]
async fn purge_deletes_an_object_from_the_bucket_of_its_directory() {
    let Some(fixture) = Fixture::new().await else { return };
    let world = &fixture.world;
    let library = world.library("PHOTO").await;
    let s3 = world.s3_directory("photos-s3", &library, "photos").await;
    let root = photo_root(world, &s3.directory, "anna").await;
    let path = world.put(&s3, "anna/a.jpg", CONTENT);
    let photo = asset_row(world, &s3.directory, root, &path, "IMAGE").await;
    set(world, photo.id, "trashed_at = now(), purge_requested = true").await;
    assert!(world.deps.files.exists(&s3.directory, &path).await.unwrap());

    PhotoMaintenance::new(world.deps.clone(), PhotoSettings::default()).run().await.unwrap();

    assert!(!world.deps.files.exists(&s3.directory, &path).await.unwrap());
    assert!(asset(world, photo.id).await.is_none());
    fixture.world.close().await;
}

// ---- upload cleanup ------------------------------------------------------------------------

#[tokio::test]
async fn expire_idle_drops_only_the_uploads_this_node_can_clean() {
    let Some(fixture) = Fixture::new().await else { return };
    let (theirs, _) = fixture.theirs().await;
    let mine = fixture.upload(&fixture.mine.directory, "ACTIVE", 3 * HOUR).await;
    let staging = Path::new(&fixture.mine.directory.path).join(".ister-upload").join(mine.to_string());
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(staging.join(format!("{mine}.part")), b"ab").unwrap();
    let elsewhere = fixture.upload(&theirs, "ACTIVE", 3 * HOUR).await;
    let busy = fixture.upload(&fixture.mine.directory, "ACTIVE", HOUR).await;
    let done = fixture.upload(&fixture.mine.directory, "COMPLETED", 3 * HOUR).await;
    let settings = PhotoSettings { upload_idle_timeout: 2 * HOUR, ..PhotoSettings::default() };

    let expired = fixture.maintenance(settings).expire_idle_uploads().await.unwrap();

    assert_eq!(expired, 1);
    assert_eq!(fixture.upload_status(mine).await, "ABORTED");
    assert!(!staging.exists());
    assert_eq!(fixture.upload_status(elsewhere).await, "ACTIVE");
    assert_eq!(fixture.upload_status(busy).await, "ACTIVE");
    assert_eq!(fixture.upload_status(done).await, "COMPLETED");
    fixture.world.close().await;
}

// ---- rescan and place backfill -------------------------------------------------------------

#[tokio::test]
async fn the_rescan_is_queued_for_every_photo_directory_once_claimed() {
    let Some(fixture) = Fixture::new().await else { return };
    let (theirs, _) = fixture.theirs().await;
    let maintenance = fixture.maintenance(rescan_every(6 * HOUR));

    maintenance.run().await.unwrap();

    let sent = fixture.world.sent();
    let queues: Vec<_> = sent.iter().map(|message| message.queue.as_str()).collect();
    // also the directory another node owns: the scan event is routed to that node's queue
    assert_eq!(
        queues,
        [
            "app.ister.server.NewDirectoriesScanRequested.photos-a",
            "app.ister.server.NewDirectoriesScanRequested.photos-b"
        ]
    );
    let request: NewDirectoriesScanRequestedData = sent[0].as_message().unwrap();
    assert_eq!(request.event_type, Some(EventType::NewDirectoriesScanRequest));
    assert_eq!(request.directory_entity_uuid, Some(fixture.mine.directory.id));
    let request: NewDirectoriesScanRequestedData = sent[1].as_message().unwrap();
    assert_eq!(request.directory_entity_uuid, Some(theirs.id));

    // a minute has not passed: the second run does not even ask for the claim, which is free again
    sqlx::query("delete from scheduled_job_run").execute(fixture.world.pool()).await.unwrap();
    maintenance.run().await.unwrap();
    assert!(fixture.world.sent().is_empty());
    assert_eq!(fixture.world.count("scheduled_job_run").await, 0);
    fixture.world.close().await;
}

#[tokio::test]
async fn the_rescan_is_skipped_when_another_node_claimed_it() {
    let Some(fixture) = Fixture::new().await else { return };
    fixture.claimed_already("photo-rescan").await;

    fixture.maintenance(rescan_every(6 * HOUR)).run().await.unwrap();

    assert!(fixture.world.sent().is_empty());
    fixture.world.close().await;
}

#[tokio::test]
async fn photos_without_a_place_are_queued_once_a_day_when_a_geocoder_is_configured() {
    let Some(fixture) = Fixture::new().await else { return };
    let world = &fixture.world;
    let mut waiting = Vec::new();
    for name in ["first.jpg", "second.jpg"] {
        let photo = asset_on_disk(world, &fixture.mine, fixture.root, name, "IMAGE").await;
        set(world, photo.id, "latitude = 52.2, longitude = 5.1").await;
        waiting.push(photo.id);
    }
    waiting.sort();
    let asked = asset_on_disk(world, &fixture.mine, fixture.root, "asked.jpg", "IMAGE").await;
    set(world, asked.id, "latitude = 52.2, longitude = 5.1, place_lookup_at = now()").await;
    asset_on_disk(world, &fixture.mine, fixture.root, "nowhere.jpg", "IMAGE").await;
    let maintenance = fixture.maintenance(geocoder());

    maintenance.run().await.unwrap();

    let sent = world.sent();
    assert!(sent.iter().all(|message| message.queue == "app.ister.server.PhotoPlaceLookup"));
    let lookups: Vec<PhotoPlaceLookupData> = sent.iter().map(|message| message.as_message().unwrap()).collect();
    assert_eq!(lookups.iter().map(|lookup| lookup.photo_asset_entity_uuid.unwrap()).collect::<Vec<_>>(), waiting);
    assert!(lookups.iter().all(|lookup| lookup.event_type == Some(EventType::PhotoPlaceLookup)));

    // the day is claimed: the next run leaves them
    maintenance.run().await.unwrap();
    assert!(world.sent().is_empty());
    fixture.world.close().await;
}

#[tokio::test]
async fn the_place_backfill_is_left_to_the_node_that_claimed_it() {
    let Some(fixture) = Fixture::new().await else { return };
    let photo = asset_on_disk(&fixture.world, &fixture.mine, fixture.root, "geo.jpg", "IMAGE").await;
    set(&fixture.world, photo.id, "latitude = 52.2, longitude = 5.1").await;
    fixture.claimed_already("photo-place-backfill").await;

    fixture.maintenance(geocoder()).run().await.unwrap();

    assert!(fixture.world.sent().is_empty());
    fixture.world.close().await;
}
