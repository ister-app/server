
mod common;
mod upkeep_support;

use std::sync::Arc;

use common::world::{NODE, World};
use ister_disk::DiskDeps;
use ister_disk::store::DirectoryContext;
use ister_disk::upkeep::missing_files::{self, MissingFilesCheck, StartError};
use ister_storage::{ObjectStoreRegistry, ThisNode};
use upkeep_support as support;
use uuid::Uuid;

/// `movies-disk` with two films, a cover and a subtitle; rows for all four.
async fn movies(world: &World) -> (DirectoryContext, [String; 4]) {
    let ctx = world.library_directory("MOVIE", "movies-disk").await;
    let pool = world.pool();
    let a = world.write(&ctx, "A (2020)/A.mkv", b"a");
    let b = world.write(&ctx, "B (2021)/B.mkv", b"b");
    let cover = world.write(&ctx, "A (2020)/cover.jpg", b"cover");
    let subtitle = world.write(&ctx, "B (2021)/B.nld.srt", b"subtitle");
    support::media_file(pool, ctx.directory.id, &a, None).await;
    support::media_file(pool, ctx.directory.id, &b, None).await;
    support::image(pool, ctx.directory.id, &cover).await;
    support::other_path_file(pool, ctx.directory.id, &subtitle).await;
    (ctx, [a, b, cover, subtitle])
}

#[tokio::test]
async fn rows_of_every_kind_without_a_file_are_reported_and_nothing_is_deleted() {
    let Some(world) = World::create().await else { return };
    let (ctx, [a, b, cover, subtitle]) = movies(&world).await;
    std::fs::remove_file(&b).unwrap();
    std::fs::remove_file(&subtitle).unwrap();

    let result = MissingFilesCheck::new(world.deps.clone()).check(ctx.directory.id).await.unwrap().unwrap();

    assert_eq!(result.checked, 4);
    assert_eq!(result.missing, [b.clone(), subtitle.clone()]);
    assert_eq!(result.error, None);
    let runs = support::maintenance_runs(world.pool()).await;
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    assert_eq!((run.job.as_str(), run.directory_name.as_str(), run.node_name.as_str()), ("MISSING_FILES", "movies-disk", NODE));
    assert_eq!((run.dry_run, run.affected, run.bytes, run.kept), (true, 2, 0, 2));
    assert_eq!(run.examples, Some(format!("{b}\n{subtitle}")));
    assert_eq!(run.error, None);
    // It reports; the rows and the files that are there stay as they were.
    assert_eq!(world.count("media_file_entity").await, 2);
    assert_eq!(world.count("image_entity").await, 1);
    assert_eq!(world.count("other_path_file_entity").await, 1);
    assert!(std::path::Path::new(&a).exists() && std::path::Path::new(&cover).exists());
    world.close().await;
}

#[tokio::test]
async fn an_unmounted_disk_is_one_error_not_every_row_missing() {
    let Some(world) = World::create().await else { return };
    let (ctx, _) = movies(&world).await;
    std::fs::remove_dir_all(&ctx.directory.path).unwrap();

    let result = MissingFilesCheck::new(world.deps.clone()).check(ctx.directory.id).await.unwrap().unwrap();

    assert!(result.missing.is_empty());
    let error = result.error.unwrap();
    assert!(error.contains(&ctx.directory.path), "{error}");
    let runs = support::maintenance_runs(world.pool()).await;
    assert_eq!((runs[0].dry_run, runs[0].affected, runs[0].bytes, runs[0].kept), (true, 0, 0, 0));
    assert_eq!(runs[0].examples, None);
    assert_eq!(runs[0].error, Some(error));
    world.close().await;
}

/// A bucket directory `shared-bucket` below `films`, with a row for film A (there) and B (gone).
async fn bucket(world: &World) -> (DirectoryContext, String) {
    let library = world.library("MOVIE").await;
    let ctx = world.s3_directory("shared-bucket", &library, "films").await;
    let a = world.put(&ctx, "A (2020)/A.mkv", b"a");
    let b = format!("{}/B (2021)/B.mkv", ctx.directory.path);
    support::media_file(world.pool(), ctx.directory.id, &a, None).await;
    support::media_file(world.pool(), ctx.directory.id, &b, None).await;
    (ctx, b)
}

#[tokio::test]
async fn a_bucket_is_listed_once_and_compared_by_key() {
    let Some(world) = World::create().await else { return };
    let (ctx, b) = bucket(&world).await;
    // An object of another directory in the same bucket is nobody's row here.
    world.s3.insert("series/B (2021)/B.mkv", b"other".to_vec());

    let result = MissingFilesCheck::new(world.deps.clone()).check(ctx.directory.id).await.unwrap().unwrap();

    assert_eq!(result.checked, 2);
    assert_eq!(result.missing, [b]);
    assert_eq!(result.error, None);
    world.close().await;
}

#[tokio::test]
async fn a_storage_failure_is_recorded_as_the_runs_error() {
    let Some(world) = World::create().await else { return };
    let (ctx, _) = bucket(&world).await;
    // A node that lost the connection of the bucket cannot list it.
    let deps = DiskDeps { registry: Arc::new(ObjectStoreRegistry::of([]).unwrap()), ..world.deps.clone() };

    let result = MissingFilesCheck::new(deps).check(ctx.directory.id).await.unwrap().unwrap();

    assert!(result.error.is_some());
    assert!(result.missing.is_empty(), "half a sweep is not a finding");
    assert_eq!(result.checked, 0);
    let runs = support::maintenance_runs(world.pool()).await;
    assert_eq!(runs[0].error, result.error);
    world.close().await;
}

#[tokio::test]
async fn a_directory_that_is_not_there_is_not_checked() {
    let Some(world) = World::create().await else { return };

    assert_eq!(MissingFilesCheck::new(world.deps.clone()).check(Uuid::new_v4()).await.unwrap(), None);
    assert!(support::maintenance_runs(world.pool()).await.is_empty());
    world.close().await;
}

/// A local library directory that belongs to another node.
async fn foreign_directory(world: &World) -> Uuid {
    let other = ThisNode::new("other-node", "http://other-node", "0.0.0-test").get_or_create(world.pool()).await.unwrap();
    let foreign = world.library_directory("SHOW", "foreign-disk").await;
    sqlx::query("update directory_entity set node_entity_id = $1 where id = $2")
        .bind(other.id)
        .bind(foreign.directory.id)
        .execute(world.pool())
        .await
        .unwrap();
    support::media_file(world.pool(), foreign.directory.id, "/mnt/elsewhere/a.mkv", None).await;
    foreign.directory.id
}

#[tokio::test]
async fn the_schedule_takes_only_directories_this_node_holds_and_claims_a_shared_bucket() {
    let Some(world) = World::create().await else { return };
    movies(&world).await;
    foreign_directory(&world).await;
    bucket(&world).await;
    // Another node of the bucket was first this week.
    assert!(ister_domain::jobs::claim(world.pool(), "missing-files:shared-bucket", missing_files::CLAIM).await.unwrap());

    MissingFilesCheck::new(world.deps.clone()).run_scheduled().await.unwrap();

    let runs = support::maintenance_runs(world.pool()).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].directory_name, "movies-disk");
    assert_eq!((runs[0].affected, runs[0].kept, runs[0].examples.as_deref(), runs[0].error.as_deref()), (0, 4, None, None));
    world.close().await;
}

#[tokio::test]
async fn the_node_that_claims_a_shared_bucket_checks_it() {
    let Some(world) = World::create().await else { return };
    let (_, b) = bucket(&world).await;
    let check = MissingFilesCheck::new(world.deps.clone());

    check.run_scheduled().await.unwrap();

    let runs = support::maintenance_runs(world.pool()).await;
    assert_eq!(runs.len(), 1);
    assert_eq!((runs[0].directory_name.as_str(), runs[0].affected, runs[0].kept), ("shared-bucket", 1, 1));
    assert_eq!(runs[0].examples, Some(b));
    // The claim stands: a second firing within the interval leaves the bucket alone.
    sqlx::query("delete from maintenance_run").execute(world.pool()).await.unwrap();
    check.run_scheduled().await.unwrap();
    assert!(support::maintenance_runs(world.pool()).await.is_empty());
    world.close().await;
}

#[tokio::test]
async fn a_manual_start_is_refused_on_a_node_without_the_storage() {
    let Some(world) = World::create().await else { return };
    let check = MissingFilesCheck::new(world.deps.clone());
    let foreign = foreign_directory(&world).await;
    assert!(matches!(check.start(foreign).await, Err(StartError::NotHere(id)) if id == foreign));

    let unknown = Uuid::new_v4();
    assert!(matches!(check.start(unknown).await, Err(StartError::NoSuchDirectory(id)) if id == unknown));
    // A cache directory is not a library directory.
    assert!(matches!(check.start(world.cache.id).await, Err(StartError::NoSuchDirectory(_))));
    world.close().await;
}

#[tokio::test]
async fn a_manual_start_checks_the_directory_beside_the_caller() {
    let Some(world) = World::create().await else { return };
    let (ctx, _) = movies(&world).await;

    assert!(MissingFilesCheck::new(world.deps.clone()).start(ctx.directory.id).await.unwrap());

    for _ in 0..200 {
        if !support::maintenance_runs(world.pool()).await.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let runs = support::maintenance_runs(world.pool()).await;
    assert_eq!((runs[0].directory_name.as_str(), runs[0].affected, runs[0].kept), ("movies-disk", 0, 4));
    world.close().await;
}

#[test]
fn a_long_directory_name_still_fits_the_claim_column() {
    assert_eq!(missing_files::claim_name(&"d".repeat(200)).chars().count(), 64);
    assert_eq!(missing_files::claim_name("shared-bucket"), "missing-files:shared-bucket");
}
