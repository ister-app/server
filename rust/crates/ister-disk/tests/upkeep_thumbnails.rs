
mod common;
mod upkeep_support;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use common::world::World;
use ister_disk::upkeep::thumbnails::{self, CleanupResult, ThumbnailCleanup, ThumbnailCleanupSettings};
use upkeep_support as support;
use uuid::Uuid;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_IDLE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

fn now() -> DateTime<Utc> {
    "2026-07-11T04:30:00Z".parse().unwrap()
}

/// A thumbnail of this image in its shard below `root`, last asked for `idle_for` ago.
fn thumbnail(root: &Path, id: Uuid, suffix: &str, idle_for: Duration) -> PathBuf {
    let path = root.join(&id.to_string()[..2]).join(format!("{id}-1a2b3c-4096-w320.{suffix}"));
    support::file_at(&path, b"thumbnail bytes", now() - idle_for);
    path
}

/// The sweep of the files alone, with the images in `live` still there.
fn clean(root: &Path, live: &[Uuid], dry_run: bool) -> CleanupResult {
    let Some(found) = thumbnails::candidates(root).unwrap() else { return CleanupResult::default() };
    let live: HashSet<Uuid> = thumbnails::image_ids(&found).into_iter().filter(|id| live.contains(id)).collect();
    let cutoff = SystemTime::from(now()) - MAX_IDLE;
    thumbnails::prune(root, &found, &live, cutoff, dry_run).unwrap()
}

#[test]
fn keeps_a_thumbnail_that_was_requested_recently() {
    let tmp = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    let file = thumbnail(tmp.path(), id, "jpg", 3 * DAY);

    let result = clean(tmp.path(), &[id], false);

    assert_eq!(result.files_deleted, 0);
    assert_eq!(result.files_kept, 1);
    assert!(file.exists());
}

#[test]
fn removes_a_thumbnail_nobody_has_asked_for_in_the_idle_window() {
    let tmp = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    let file = thumbnail(tmp.path(), id, "jpg", 31 * DAY);

    let result = clean(tmp.path(), &[id], false);

    assert_eq!(result.files_deleted, 1);
    assert_eq!(result.bytes_freed, 15);
    assert!(!file.exists());
    // The shard that emptied goes with it, so the tree does not gather folders.
    assert!(!file.parent().unwrap().exists());
    assert!(tmp.path().exists());
}

#[test]
fn removes_a_thumbnail_whose_image_is_gone_even_when_it_is_hot() {
    let tmp = tempfile::tempdir().unwrap();
    let file = thumbnail(tmp.path(), Uuid::new_v4(), "png", Duration::from_secs(60));

    let result = clean(tmp.path(), &[], false);

    assert_eq!(result.files_deleted, 1);
    assert!(!file.exists());
}

#[test]
fn removes_leftover_part_files_and_unrecognised_names() {
    let tmp = tempfile::tempdir().unwrap();
    let part_id = Uuid::new_v4();
    let part = tmp.path().join("ab").join(format!("{part_id}-1a-2-w320.jpg.part"));
    support::file_at(&part, b"half written", now());
    let stray = tmp.path().join("ab").join("notathumbnail.txt");
    std::fs::write(&stray, "who put this here").unwrap();

    // Not even a live image keeps a generation that never completed.
    let result = clean(tmp.path(), &[part_id], false);

    assert_eq!(result.files_deleted, 2);
    assert!(!part.exists());
    assert!(!stray.exists());
}

#[test]
fn dry_run_deletes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    let file = thumbnail(tmp.path(), id, "jpg", 90 * DAY);

    let result = clean(tmp.path(), &[id], true);

    assert_eq!(result.files_deleted, 1);
    assert!(file.exists());
}

#[test]
fn an_absent_root_is_not_an_error() {
    let tmp = tempfile::tempdir().unwrap();

    assert!(thumbnails::candidates(&tmp.path().join("never-created")).unwrap().is_none());
}

// ---- the scheduled run -------------------------------------------------------------------------

fn settings(world: &World, dry_run: bool, max_idle: Duration) -> ThumbnailCleanupSettings {
    ThumbnailCleanupSettings { tmp_dir: world.tmp.path().join("tmp"), enabled: true, dry_run, max_idle }
}

#[tokio::test]
async fn a_disabled_cleanup_touches_nothing() {
    let Some(world) = World::create().await else { return };
    let settings = ThumbnailCleanupSettings { enabled: false, ..settings(&world, false, MAX_IDLE) };
    let file = thumbnail(&settings.root(), Uuid::new_v4(), "jpg", 90 * DAY);
    let cleanup = ThumbnailCleanup::new(world.deps.clone(), settings);

    assert_eq!(cleanup.sweep().await, None);
    cleanup.run().await.unwrap();

    assert!(file.exists());
    world.close().await;
}

#[tokio::test]
async fn sweeps_the_thumbnail_directory_under_the_tmp_dir_with_the_configured_idle_window() {
    let Some(world) = World::create().await else { return };
    // The settings come from the configuration of the node: its tmp dir, a dry run, thirty days.
    let configured = ThumbnailCleanupSettings::from_config(&world.deps.config).unwrap();
    assert_eq!(configured, settings(&world, true, MAX_IDLE));
    assert_eq!(configured.root(), world.tmp.path().join("tmp").join("image-thumbs"));
    let image = support::image(world.pool(), world.cache.id, "/cache/cover.jpg").await;
    let idle = SystemTime::now() - 31 * DAY;
    let cold = thumbnail(&configured.root(), image, "jpg", Duration::ZERO);
    std::fs::File::options().write(true).open(&cold).unwrap().set_modified(idle).unwrap();

    let result = ThumbnailCleanup::new(world.deps.clone(), configured).sweep().await.unwrap();

    assert_eq!(result, CleanupResult { files_deleted: 1, bytes_freed: 15, files_kept: 0 });
    assert!(cold.exists(), "a dry run only counts");
    world.close().await;
}

#[tokio::test]
async fn the_dry_run_flag_is_passed_on_when_switched_off() {
    let Some(world) = World::create().await else { return };
    let settings = settings(&world, false, 7 * DAY);
    let image = support::image(world.pool(), world.cache.id, "/cache/cover.jpg").await;
    let week_old = thumbnail(&settings.root(), image, "jpg", Duration::ZERO);
    std::fs::File::options().write(true).open(&week_old).unwrap().set_modified(SystemTime::now() - 8 * DAY).unwrap();
    let hot = thumbnail(&settings.root(), image, "png", Duration::ZERO);
    std::fs::File::options().write(true).open(&hot).unwrap().set_modified(SystemTime::now()).unwrap();

    let result = ThumbnailCleanup::new(world.deps.clone(), settings).sweep().await.unwrap();

    assert_eq!((result.files_deleted, result.files_kept), (1, 1));
    assert!(!week_old.exists());
    assert!(hot.exists());
    world.close().await;
}

#[tokio::test]
async fn which_thumbnails_still_have_an_image_is_asked_of_the_database_in_one_query() {
    let Some(world) = World::create().await else { return };
    let live = support::image(world.pool(), world.cache.id, "/cache/cover.jpg").await;
    let deleted = Uuid::new_v4();

    let still_there = thumbnails::live_image_ids(world.pool(), &HashSet::from([live, deleted])).await.unwrap();

    assert_eq!(still_there, HashSet::from([live]));
    assert!(thumbnails::live_image_ids(world.pool(), &HashSet::new()).await.unwrap().is_empty());

    // And the sweep acts on the answer: the thumbnail of the image that is gone goes, hot or not.
    let settings = settings(&world, false, MAX_IDLE);
    let kept = thumbnail(&settings.root(), live, "jpg", Duration::ZERO);
    let gone = thumbnail(&settings.root(), deleted, "jpg", Duration::ZERO);
    for file in [&kept, &gone] {
        std::fs::File::options().write(true).open(file).unwrap().set_modified(SystemTime::now()).unwrap();
    }
    let result = ThumbnailCleanup::new(world.deps.clone(), settings).sweep().await.unwrap();
    assert_eq!((result.files_deleted, result.files_kept), (1, 1));
    assert!(kept.exists() && !gone.exists());
    world.close().await;
}

#[tokio::test]
async fn a_failing_sweep_does_not_escape_the_scheduler() {
    let Some(world) = World::create().await else { return };
    let settings = settings(&world, false, MAX_IDLE);
    thumbnail(&settings.root(), Uuid::new_v4(), "jpg", Duration::ZERO);
    let cleanup = ThumbnailCleanup::new(world.deps.clone(), settings);
    // Without a database the sweep cannot ask which images are left.
    world.pool().close().await;

    assert_eq!(cleanup.sweep().await, None);
    cleanup.run().await.unwrap();
}
