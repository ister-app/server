
mod common;
mod upkeep_support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use common::world::World;
use ister_db::rows::Directory;
use ister_disk::upkeep::UploadCleanup;
use ister_storage::STAGING_DIR;
use upkeep_support as support;
use uuid::Uuid;

const IDLE_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

fn cleanup(world: &World) -> UploadCleanup {
    UploadCleanup::new(world.deps.clone(), IDLE_TIMEOUT)
}

async fn session(world: &World, directory: &Directory, status: &str, last_activity: DateTime<Utc>) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into upload_session
           (id, date_created, date_updated, directory_entity_id, target_parent, overwrite, status, last_activity_at)
         values ($1, $2, $2, $3, '', false, $4, $2)",
    )
    .bind(id)
    .bind(last_activity)
    .bind(directory.id)
    .bind(status)
    .execute(world.pool())
    .await
    .unwrap();
    id
}

async fn upload_file(world: &World, session: Uuid, target_path: &str, status: &str, upload_id: Option<&str>) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into upload_file
           (id, date_created, date_updated, upload_session_id, relative_path, target_path, size, chunk_size,
            received_bytes, status, s3_upload_id, version)
         values ($1, now(), now(), $2, $3, $3, 10, 16, 5, $4, $5, 0)",
    )
    .bind(id)
    .bind(session)
    .bind(target_path)
    .bind(status)
    .bind(upload_id)
    .execute(world.pool())
    .await
    .unwrap();
    id
}

async fn session_status(world: &World, id: Uuid) -> String {
    sqlx::query_scalar("select status from upload_session where id = $1").bind(id).fetch_one(world.pool()).await.unwrap()
}

async fn file_state(world: &World, id: Uuid) -> (String, i64) {
    sqlx::query_as("select status, version from upload_file where id = $1").bind(id).fetch_one(world.pool()).await.unwrap()
}

/// A staging folder of this name with something in it.
fn staged(directory: &Directory, name: &str) -> PathBuf {
    let dir = Path::new(&directory.path).join(STAGING_DIR).join(name);
    std::fs::create_dir_all(dir.join("nested")).unwrap();
    std::fs::write(dir.join("nested/part"), "bytes").unwrap();
    dir
}

#[tokio::test]
async fn expires_every_idle_session_even_when_one_fails() {
    let Some(world) = World::create().await else { return };
    let shows = world.library_directory("SHOW", "shows").await.directory;
    let long_ago = Utc::now() - chrono::Duration::hours(25);
    // A session on a directory that takes no uploads: its store cannot be had.
    let broken = session(&world, &world.cache, "ACTIVE", long_ago - chrono::Duration::hours(1)).await;
    let idle = session(&world, &shows, "ACTIVE", long_ago).await;
    let busy = session(&world, &shows, "ACTIVE", Utc::now() - chrono::Duration::hours(23)).await;
    let done = session(&world, &shows, "COMPLETED", long_ago).await;
    let uploading = upload_file(&world, idle, "Show/a.mkv", "UPLOADING", None).await;
    let pending = upload_file(&world, idle, "Show/b.mkv", "PENDING", None).await;
    let completed = upload_file(&world, idle, "Show/c.mkv", "COMPLETED", None).await;
    let part = Path::new(&shows.path).join(STAGING_DIR).join(idle.to_string()).join(format!("{uploading}.part"));
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, "bytes").unwrap();
    let busy_dir = staged(&shows, &busy.to_string());

    cleanup(&world).run().await.unwrap();

    assert_eq!(session_status(&world, idle).await, "EXPIRED");
    assert_eq!(session_status(&world, broken).await, "ACTIVE");
    assert_eq!(session_status(&world, busy).await, "ACTIVE");
    assert_eq!(session_status(&world, done).await, "COMPLETED");
    assert_eq!(file_state(&world, uploading).await, ("FAILED".to_string(), 1));
    assert_eq!(file_state(&world, pending).await, ("FAILED".to_string(), 1));
    assert_eq!(file_state(&world, completed).await, ("COMPLETED".to_string(), 0));
    assert!(!part.parent().unwrap().exists(), "what the session staged goes with it");
    assert!(busy_dir.exists());
    world.close().await;
}

#[tokio::test]
async fn an_idle_session_on_a_bucket_has_its_multipart_uploads_aborted() {
    let Some(world) = World::create().await else { return };
    let library = world.library("SHOW").await;
    let bucket = world.s3_directory("bucket", &library, "shows").await.directory;
    let idle = session(&world, &bucket, "ACTIVE", Utc::now() - chrono::Duration::hours(25)).await;
    let file_id = Uuid::new_v4();
    let target = format!("{}/Show/a.mkv", bucket.path);
    let store = world.deps.write_stores.store_for(&bucket).await.unwrap();
    let begun = store.begin(idle, file_id, &target, 10).await.unwrap();
    assert_eq!(world.s3.pending_uploads().len(), 1);
    let file = upload_file(&world, idle, &target, "UPLOADING", begun.upload_id.as_deref()).await;

    cleanup(&world).expire_idle_sessions(Utc::now()).await.unwrap();

    assert!(world.s3.pending_uploads().is_empty());
    assert_eq!(session_status(&world, idle).await, "EXPIRED");
    assert_eq!(file_state(&world, file).await.0, "FAILED");
    world.close().await;
}

#[tokio::test]
async fn a_session_of_another_nodes_directory_is_left_to_that_node() {
    let Some(world) = World::create().await else { return };
    let other = ister_storage::ThisNode::new("other-node", "http://other-node", "0.0.0-test")
        .get_or_create(world.pool())
        .await
        .unwrap();
    let foreign = world.library_directory("SHOW", "foreign").await.directory;
    sqlx::query("update directory_entity set node_entity_id = $1 where id = $2")
        .bind(other.id)
        .bind(foreign.id)
        .execute(world.pool())
        .await
        .unwrap();
    let idle = session(&world, &foreign, "ACTIVE", Utc::now() - chrono::Duration::hours(25)).await;
    let orphan = staged(&foreign, &Uuid::new_v4().to_string());

    cleanup(&world).run().await.unwrap();

    assert_eq!(session_status(&world, idle).await, "ACTIVE");
    assert!(orphan.exists(), "nor is its staging this node's to sweep");
    world.close().await;
}

#[tokio::test]
async fn removes_only_staging_folders_without_an_active_session() {
    let Some(world) = World::create().await else { return };
    let library = world.library("SHOW").await;
    // A bucket has no folders, and a directory nobody uploaded to has no staging folder.
    world.s3_directory("bucket", &library, "shows").await;
    world.local_directory("movies", &library).await;
    let shows = world.local_directory("shows", &library).await.directory;
    let now = Utc::now();
    let active = session(&world, &shows, "ACTIVE", now).await;
    let ended = session(&world, &shows, "ABORTED", now).await;
    let photo_upload = Uuid::new_v4();
    let user = support::user(world.pool()).await;
    for (id, status) in [(photo_upload, "ACTIVE"), (Uuid::new_v4(), "COMPLETED")] {
        sqlx::query(
            "insert into photo_upload_entity
               (id, date_created, date_updated, user_entity_id, directory_entity_id, file_name, target_path, size,
                sha256, received_bytes, status)
             values ($1, now(), now(), $2, $3, 'a.jpg', $4, 1, $5, 0, $6)",
        )
        .bind(id)
        .bind(user)
        .bind(shows.id)
        .bind(format!("{}/anna/{id}.jpg", shows.path))
        .bind(id.simple().to_string().repeat(2))
        .bind(status)
        .execute(world.pool())
        .await
        .unwrap();
    }
    let finished_photo_upload: Uuid =
        sqlx::query_scalar("select id from photo_upload_entity where status = 'COMPLETED'").fetch_one(world.pool()).await.unwrap();
    let active_dir = staged(&shows, &active.to_string());
    let photo_dir = staged(&shows, &photo_upload.to_string());
    let ended_dir = staged(&shows, &ended.to_string());
    let finished_photo_dir = staged(&shows, &finished_photo_upload.to_string());
    let unknown_dir = staged(&shows, &Uuid::new_v4().to_string());
    let not_ours = staged(&shows, "not-a-session");
    let loose_file = Path::new(&shows.path).join(STAGING_DIR).join("loose");
    std::fs::write(&loose_file, "x").unwrap();

    cleanup(&world).remove_orphan_staging().await.unwrap();

    for kept in [&active_dir, &photo_dir, &not_ours, &loose_file] {
        assert!(kept.exists(), "{} must stay", kept.display());
    }
    for removed in [&ended_dir, &finished_photo_dir, &unknown_dir] {
        assert!(!removed.exists(), "{} must go", removed.display());
    }
    world.close().await;
}

#[tokio::test]
async fn the_idle_timeout_comes_from_the_configuration() {
    let Some(world) = World::create().await else { return };
    let shows = world.library_directory("SHOW", "shows").await.directory;
    let idle = session(&world, &shows, "ACTIVE", Utc::now() - chrono::Duration::hours(25)).await;
    let busy = session(&world, &shows, "ACTIVE", Utc::now() - chrono::Duration::hours(23)).await;

    UploadCleanup::from_config(world.deps.clone()).unwrap().expire_idle_sessions(Utc::now()).await.unwrap();

    assert_eq!(session_status(&world, idle).await, "EXPIRED");
    assert_eq!(session_status(&world, busy).await, "ACTIVE");
    world.close().await;
}
