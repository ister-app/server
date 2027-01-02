
mod common;
mod upkeep_support;

use std::collections::HashSet;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use common::world::{BUCKET, NODE, S3_CONNECTION, World};
use ister_db::rows::Directory;
use ister_disk::DiskDeps;
use ister_disk::upkeep::cache_cleanup::{
    self, CacheCleanup, CacheCleanupSettings, CleanupResult, SHARED_CACHE_CLEANUP_LOCK_NAMESPACE,
};
use ister_storage::{CacheDirectoryResolver, LocalCacheStore, SharedStorageProperties};
use upkeep_support as support;
use uuid::Uuid;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn now() -> DateTime<Utc> {
    "2026-07-11T04:30:00Z".parse().unwrap()
}

fn live() -> CacheCleanupSettings {
    CacheCleanupSettings { enabled: true, dry_run: false, min_age: DAY, podcast_retention_days: 30 }
}

fn cache_root(world: &World) -> PathBuf {
    PathBuf::from(&world.cache.path)
}

// ---- the sweep of one cache ------------------------------------------------------------------

fn local_cache(root: &Path) -> LocalCacheStore {
    LocalCacheStore::new(Directory {
        id: Uuid::new_v4(),
        date_created: Default::default(),
        date_updated: Default::default(),
        node_entity_id: None,
        library_entity_id: None,
        name: "node1-cache-directory".to_string(),
        path: root.to_str().unwrap().to_string(),
        directory_type: "CACHE".to_string(),
        storage_kind: "LOCAL".to_string(),
        s3_connection: None,
        s3_bucket: None,
        s3_prefix: None,
    })
}

async fn sweep(root: &Path, referenced: &[&str], dry_run: bool) -> CleanupResult {
    let referenced: HashSet<String> = referenced.iter().map(|path| path.to_string()).collect();
    let mut result = CleanupResult::default();
    cache_cleanup::sweep(&local_cache(root), &referenced, now() - DAY, dry_run, &mut result).await.unwrap();
    result
}

#[tokio::test]
async fn deletes_old_zombie_but_keeps_referenced_and_fresh_files() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let referenced = support::file_at(&cache.join("referenced.jpg"), &[1, 2, 3], now() - 2 * DAY);
    let zombie_old = support::file_at(&cache.join("zombie-old.jpg"), &[1, 2, 3], now() - 2 * DAY);
    let zombie_fresh = support::file_at(&cache.join("zombie-fresh.jpg"), &[1, 2, 3], now() - Duration::from_secs(3600));
    let album_cover = support::file_at(&cache.join("album-covers/abc/cover.jpg"), &[1, 2, 3], now() - 5 * DAY);

    let result = sweep(&cache, &[&referenced, &album_cover], false).await;

    assert!(Path::new(&referenced).exists(), "referenced file must stay");
    assert!(Path::new(&album_cover).exists(), "referenced album cover must stay");
    assert!(Path::new(&zombie_fresh).exists(), "fresh unreferenced file must stay (grace)");
    assert!(!Path::new(&zombie_old).exists(), "old unreferenced file must be deleted");
    assert_eq!(result.files_deleted, 1);
    assert_eq!(result.files_kept, 3);
    assert_eq!(result.bytes_freed, 3);
}

#[tokio::test]
async fn dry_run_deletes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let zombie_old = support::file_at(&cache.join("zombie-old.jpg"), &[1, 2, 3], now() - 2 * DAY);

    let result = sweep(&cache, &[], true).await;

    assert!(Path::new(&zombie_old).exists(), "dry-run must not delete");
    assert_eq!(result.files_deleted, 1, "dry-run still counts what it would delete");
    assert_eq!(result.examples, [zombie_old], "and names it");
}

#[tokio::test]
async fn a_file_modified_exactly_at_the_cutoff_is_old_enough() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let at_cutoff = support::file_at(&cache.join("at-cutoff.jpg"), &[1], now() - DAY);

    assert_eq!(sweep(&cache, &[], false).await.files_deleted, 1);
    assert!(!Path::new(&at_cutoff).exists());
}

#[tokio::test]
async fn only_the_first_zombies_are_kept_as_examples() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    for index in 0..cache_cleanup::EXAMPLES + 5 {
        support::file_at(&cache.join(format!("zombie-{index}.jpg")), &[1], now() - 2 * DAY);
    }

    let result = sweep(&cache, &[], true).await;

    assert_eq!(result.files_deleted as usize, cache_cleanup::EXAMPLES + 5);
    assert_eq!(result.examples.len(), cache_cleanup::EXAMPLES);
}

#[tokio::test]
async fn missing_root_is_noop() {
    let tmp = tempfile::tempdir().unwrap();

    let result = sweep(&tmp.path().join("does-not-exist"), &[], false).await;

    assert_eq!(result, CleanupResult::default());
}

// ---- the scheduled run -------------------------------------------------------------------------

#[tokio::test]
async fn disabled_does_nothing() {
    let Some(world) = World::create().await else { return };
    let zombie = support::file_at(&cache_root(&world).join("zombie.jpg"), b"zombie", now() - 2 * DAY);

    CacheCleanup::new(world.deps.clone(), CacheCleanupSettings { enabled: false, ..live() }).run_at(now()).await.unwrap();

    assert!(Path::new(&zombie).exists());
    assert!(support::maintenance_runs(world.pool()).await.is_empty());
    world.close().await;
}

#[tokio::test]
async fn no_cache_directory_does_nothing() {
    let Some(world) = World::create().await else { return };
    let zombie = support::file_at(&cache_root(&world).join("zombie.jpg"), b"zombie", now() - 2 * DAY);
    sqlx::query("delete from directory_entity where id = $1").bind(world.cache.id).execute(world.pool()).await.unwrap();

    CacheCleanup::new(world.deps.clone(), live()).run_at(now()).await.unwrap();

    assert!(Path::new(&zombie).exists());
    assert!(support::maintenance_runs(world.pool()).await.is_empty());
    world.close().await;
}

/// A user, a game and one save snapshot of it at `stored_path`.
async fn game_save(world: &World, stored_path: &str) {
    let pool = world.pool();
    let library = world.library("GAME").await;
    let (user, game) = (support::user(pool).await, Uuid::new_v4());
    sqlx::query(
        "insert into game_entity
           (id, date_created, date_updated, library_entity_id, platform, form, name, release_year, path_year,
            steam_cloud, size_bytes, file_count)
         values ($1, now(), now(), $2, 'SNES', 'ROM', 'Game', 1994, 1994, false, 0, 0)",
    )
    .bind(game)
    .bind(library.id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "insert into game_save_entity
           (id, date_created, date_updated, user_entity_id, game_entity_id, version, cache_directory_entity_id,
            stored_path, size_bytes, sha256)
         values ($1, now(), now(), $2, $3, 1, $4, $5, 3, 'abc')",
    )
    .bind(Uuid::new_v4())
    .bind(user)
    .bind(game)
    .bind(world.cache.id)
    .bind(stored_path)
    .execute(pool)
    .await
    .unwrap();
}

/// A photo in a library directory whose stored preview is at `preview_path` in the cache.
async fn photo_preview(world: &World, preview_path: &str) {
    let pool = world.pool();
    let photos = world.library_directory("PHOTO", "photos").await;
    let root = Uuid::new_v4();
    sqlx::query(
        "insert into photo_root_entity (id, date_created, date_updated, directory_entity_id, name, visible_to_all)
         values ($1, now(), now(), $2, 'anna', false)",
    )
    .bind(root)
    .bind(photos.directory.id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "insert into photo_asset_entity
           (id, date_created, date_updated, directory_entity_id, path, photo_root_entity_id, folder, file_name, kind,
            size, taken_at, purge_requested, processed, preview_directory_entity_id, preview_path)
         values ($1, now(), now(), $2, $3, $4, '', 'a.heic', 'PHOTO', 1, now(), false, true, $5, $6)",
    )
    .bind(Uuid::new_v4())
    .bind(photos.directory.id)
    .bind(format!("{}/anna/a.heic", photos.directory.path))
    .bind(root)
    .bind(world.cache.id)
    .bind(preview_path)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn cleans_with_referenced_image_media_and_stream_paths() {
    let Some(world) = World::create().await else { return };
    let pool = world.pool();
    let cache = cache_root(&world);
    let old = now() - 2 * DAY;
    let image = support::file_at(&cache.join("image.jpg"), b"image", old);
    let episode = support::file_at(&cache.join("podcasts/episode.mp3"), b"audio", old);
    let subtitle = support::file_at(&cache.join("subtitle.vtt"), b"subtitle", old);
    let save = support::file_at(&cache.join("saves/u/g/1.zip"), b"zip", old);
    let preview = support::file_at(&cache.join("photo-previews/a.jpg"), b"preview", old);
    // The save-location manifest of the game handler has no row and is always kept.
    let manifest = support::file_at(&cache.join("ludusavi/manifest.yaml"), b"manifest", old);
    let zombie = support::file_at(&cache.join("zombie.jpg"), b"zombie!", old);
    support::image(pool, world.cache.id, &image).await;
    let media_file = support::media_file(pool, world.cache.id, &episode, None).await;
    support::stream(pool, media_file, &subtitle).await;
    support::stream(pool, media_file, "/other-disk/subtitle.vtt").await;
    game_save(&world, &save).await;
    photo_preview(&world, &preview).await;

    let referenced = cache_cleanup::referenced_paths(pool, &world.cache).await.unwrap();
    let expected: HashSet<String> =
        [&image, &episode, &subtitle, &save, &preview, &manifest].into_iter().cloned().collect();
    assert_eq!(referenced, expected);

    CacheCleanup::new(world.deps.clone(), live()).run_at(now()).await.unwrap();

    for kept in [&image, &episode, &subtitle, &save, &preview, &manifest] {
        assert!(Path::new(kept).exists(), "{kept} must stay");
    }
    assert!(!Path::new(&zombie).exists());
    let runs = support::maintenance_runs(pool).await;
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    assert_eq!((run.job.as_str(), run.directory_name.as_str(), run.node_name.as_str()), ("CACHE_CLEANUP", world.cache.name.as_str(), NODE));
    assert_eq!((run.dry_run, run.affected, run.bytes, run.kept), (false, 1, 7, 6));
    assert_eq!(run.examples.as_deref(), Some(zombie.as_str()));
    assert_eq!(run.error, None);
    world.close().await;
}

#[tokio::test]
async fn a_dry_run_is_recorded_as_one_and_deletes_nothing() {
    let Some(world) = World::create().await else { return };
    let zombie = support::file_at(&cache_root(&world).join("zombie.jpg"), b"zombie!", now() - 2 * DAY);

    CacheCleanup::new(world.deps.clone(), CacheCleanupSettings { dry_run: true, ..live() }).run_at(now()).await.unwrap();

    assert!(Path::new(&zombie).exists());
    let runs = support::maintenance_runs(world.pool()).await;
    assert_eq!((runs[0].dry_run, runs[0].affected, runs[0].bytes, runs[0].kept), (true, 1, 7, 0));
    world.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn clean_failure_is_swallowed() {
    let Some(world) = World::create().await else { return };
    let cache = cache_root(&world);
    support::file_at(&cache.join("a-zombie.jpg"), b"zombie", now() - 2 * DAY);
    let unreadable = cache.join("unreadable");
    std::fs::create_dir_all(&unreadable).unwrap();
    std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read_dir(&unreadable).is_ok() {
        // Whoever runs this may read everything: there is no failure to be had.
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o755)).unwrap();
        world.close().await;
        return;
    }

    let ran = CacheCleanup::new(world.deps.clone(), CacheCleanupSettings { dry_run: true, ..live() }).run_at(now()).await;

    std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o755)).unwrap();
    ran.unwrap();
    let runs = support::maintenance_runs(world.pool()).await;
    assert_eq!(runs.len(), 1);
    assert!(runs[0].error.is_some());
    assert_eq!((runs[0].affected, runs[0].bytes, runs[0].kept), (0, 0, 0));
    world.close().await;
}

// ---- podcast downloads -------------------------------------------------------------------------

struct Download {
    id: Uuid,
    episode: Uuid,
    path: String,
}

/// A downloaded episode in the cache, registered `age` before [`now`]. The file is fresh, so the
/// zombie sweep has no say over it.
async fn download(world: &World, name: &str, age: Duration, with_file: bool) -> Download {
    let pool = world.pool();
    let library = world.library("PODCAST").await;
    let episode = support::podcast_episode(pool, library.id, "https://example.org/e.mp3").await;
    let path = cache_root(world).join(name);
    if with_file {
        support::file_at(&path, b"audio", now());
    }
    let path = path.to_str().unwrap().to_string();
    let id = support::media_file(pool, world.cache.id, &path, Some(episode)).await;
    sqlx::query("update media_file_entity set date_created = $1 where id = $2")
        .bind(now() - age)
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    Download { id, episode, path }
}

async fn has_row(world: &World, download: &Download) -> bool {
    sqlx::query_scalar("select exists (select 1 from media_file_entity where id = $1)")
        .bind(download.id)
        .fetch_one(world.pool())
        .await
        .unwrap()
}

async fn watch_status(world: &World, episode: Uuid, watched: bool, progress: i64) {
    let user = support::user(world.pool()).await;
    sqlx::query(
        "insert into watch_status_entity
           (id, date_created, date_updated, play_queue_item_id, user_entity_id, watched, progress_in_milliseconds,
            podcast_episode_entity_id, play_time_ms)
         values ($1, now(), now(), $2, $3, $4, $5, $6, 0)",
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(user)
    .bind(watched)
    .bind(progress)
    .bind(episode)
    .execute(world.pool())
    .await
    .unwrap();
}

#[tokio::test]
async fn removes_expired_podcast_download() {
    let Some(world) = World::create().await else { return };
    let expired = download(&world, "expired.mp3", 40 * DAY, true).await;
    support::stream(world.pool(), expired.id, "").await;
    // Somebody who finished the episode, and somebody who never began, keep nothing alive.
    watch_status(&world, expired.episode, true, 5_000).await;
    watch_status(&world, expired.episode, false, 0).await;

    CacheCleanup::new(world.deps.clone(), live()).run_at(now()).await.unwrap();

    assert!(!Path::new(&expired.path).exists());
    assert!(!has_row(&world, &expired).await);
    assert_eq!(world.count("media_file_stream_entity").await, 0);
    assert_eq!(world.count("podcast_episode_entity").await, 1, "the episode itself stays");
    world.close().await;
}

#[tokio::test]
async fn dry_run_keeps_expired_podcast_download() {
    let Some(world) = World::create().await else { return };
    let expired = download(&world, "expired.mp3", 40 * DAY, true).await;

    CacheCleanup::new(world.deps.clone(), CacheCleanupSettings { dry_run: true, ..live() }).run_at(now()).await.unwrap();

    assert!(Path::new(&expired.path).exists());
    assert!(has_row(&world, &expired).await);
    world.close().await;
}

#[tokio::test]
async fn keeps_recent_podcast_download() {
    let Some(world) = World::create().await else { return };
    let recent = download(&world, "recent.mp3", DAY, true).await;

    CacheCleanup::new(world.deps.clone(), live()).run_at(now()).await.unwrap();

    assert!(Path::new(&recent.path).exists());
    assert!(has_row(&world, &recent).await);
    world.close().await;
}

#[tokio::test]
async fn keeps_expired_download_when_someone_is_mid_episode() {
    let Some(world) = World::create().await else { return };
    let expired = download(&world, "in-progress.mp3", 40 * DAY, true).await;
    watch_status(&world, expired.episode, false, 90_000).await;

    CacheCleanup::new(world.deps.clone(), live()).run_at(now()).await.unwrap();

    assert!(Path::new(&expired.path).exists());
    assert!(has_row(&world, &expired).await);
    world.close().await;
}

#[tokio::test]
async fn missing_file_of_expired_download_still_deletes_row() {
    let Some(world) = World::create().await else { return };
    let expired = download(&world, "gone.mp3", 40 * DAY, false).await;

    CacheCleanup::new(world.deps.clone(), live()).run_at(now()).await.unwrap();

    assert!(!has_row(&world, &expired).await);
    world.close().await;
}

// ---- the cluster-shared cache ------------------------------------------------------------------

const SHARED: &str = "test-cluster-s3-cache";

/// The node as it is with `cache-s3-connection` set.
fn with_shared_cache(world: &World) -> DiskDeps {
    let shared = SharedStorageProperties {
        cache_s3_connection: Some(S3_CONNECTION.to_string()),
        ..SharedStorageProperties::default()
    };
    let resolver = CacheDirectoryResolver::new(
        world.pool().clone(),
        world.deps.node.clone(),
        shared,
        world.deps.registry.clone(),
        "test-cluster",
    );
    DiskDeps { cache: Arc::new(resolver), ..world.deps.clone() }
}

#[tokio::test]
async fn the_shared_cache_is_swept_by_the_same_rules() {
    let Some(world) = World::create().await else { return };
    let pool = world.pool();
    let shared = support::shared_cache_directory(&world, SHARED).await;
    let old = now() - 2 * DAY;
    world.s3.insert_at("cache/image.jpg", b"image".to_vec(), old);
    world.s3.insert_at("cache/ludusavi/manifest.yaml", b"manifest".to_vec(), old);
    world.s3.insert_at("cache/zombie.jpg", b"zombie!".to_vec(), old);
    world.s3.insert_at("cache/fresh.jpg", b"fresh".to_vec(), now() - Duration::from_secs(3600));
    // Below another prefix of the same bucket: not the cache's to judge.
    world.s3.insert_at("library/film.mkv", b"film".to_vec(), old);
    support::image(pool, shared.id, &format!("s3://{BUCKET}/cache/image.jpg")).await;
    // An expired download in the bucket goes through the same storage seam.
    let library = world.library("PODCAST").await;
    let episode = support::podcast_episode(pool, library.id, "https://example.org/e.mp3").await;
    world.s3.insert_at("cache/podcasts/old.mp3", b"audio".to_vec(), now());
    let expired =
        support::media_file(pool, shared.id, &format!("s3://{BUCKET}/cache/podcasts/old.mp3"), Some(episode)).await;
    sqlx::query("update media_file_entity set date_created = $1 where id = $2")
        .bind(now() - 40 * DAY)
        .bind(expired)
        .execute(pool)
        .await
        .unwrap();

    CacheCleanup::new(with_shared_cache(&world), live()).run_at(now()).await.unwrap();

    assert_eq!(world.s3.keys(), ["cache/fresh.jpg", "cache/image.jpg", "cache/ludusavi/manifest.yaml", "library/film.mkv"]);
    assert_eq!(world.count("media_file_entity").await, 0);
    let runs = support::maintenance_runs(pool).await;
    let run = runs.iter().find(|run| run.directory_name == SHARED).unwrap();
    assert_eq!((run.dry_run, run.affected, run.bytes, run.kept), (false, 1, 7, 3));
    assert_eq!(run.examples.as_deref(), Some(format!("s3://{BUCKET}/cache/zombie.jpg").as_str()));
    assert_eq!(run.error, None);
    // The node's own (retired) cache directory was swept as well.
    assert!(runs.iter().any(|run| run.directory_name == world.cache.name));
    world.close().await;
}

#[tokio::test]
async fn the_shared_cache_is_left_alone_while_another_node_sweeps_it() {
    let Some(world) = World::create().await else { return };
    let shared = support::shared_cache_directory(&world, SHARED).await;
    world.s3.insert_at("cache/zombie.jpg", b"zombie!".to_vec(), now() - 2 * DAY);
    let mut other_node = world.pool().begin().await.unwrap();
    let locked: bool = sqlx::query_scalar("select pg_try_advisory_xact_lock($1, hashtext(cast($2 as text)))")
        .bind(SHARED_CACHE_CLEANUP_LOCK_NAMESPACE)
        .bind(shared.id)
        .fetch_one(&mut *other_node)
        .await
        .unwrap();
    assert!(locked);

    CacheCleanup::new(with_shared_cache(&world), live()).run_at(now()).await.unwrap();

    assert!(world.s3.contains("cache/zombie.jpg"));
    assert!(support::maintenance_runs(world.pool()).await.iter().all(|run| run.directory_name != SHARED));
    other_node.rollback().await.unwrap();

    // The lock went with the other node's transaction, and with this node's own after its turn.
    for _ in 0..2 {
        CacheCleanup::new(with_shared_cache(&world), CacheCleanupSettings { dry_run: true, ..live() })
            .run_at(now())
            .await
            .unwrap();
    }
    assert!(support::maintenance_runs(world.pool()).await.iter().any(|run| run.directory_name == SHARED));
    world.close().await;
}
