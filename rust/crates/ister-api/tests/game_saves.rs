//! The two mutations on the save cloud: restoring an older snapshot and deleting one.

mod common;

use std::sync::Arc;

use axum::body::Body;
use common::{Api, api, api_built, principal, user};
use ister_files::FilesDeps;
use ister_files::games::GameSettings;
use ister_files::games::saves::{self, Stored, Upload};
use ister_node::NodeTokenManager;
use ister_storage::ObjectStoreRegistry;
use serde_json::json;
use uuid::Uuid;

/// An API with the files of a node behind it: its cache directory is `<tmp>/cache`.
async fn api_with_files(tmp: &tempfile::TempDir) -> Option<(Api, Arc<FilesDeps>)> {
    let staging = tmp.path().join("tmp");
    let api = api_built(
        |config| {
            config.set("app.ister.server.name", "test-node");
            config.set("app.ister.server.url", "http://test-node");
            config.set("app.ister.server.tmp-dir", staging.to_str().unwrap());
            config.set("app.ister.games.save-retention", "1");
        },
        |app| {
            let registry = Arc::new(ObjectStoreRegistry::of([]).unwrap());
            let tokens = Arc::new(NodeTokenManager::fixed(app.pool.clone(), "download-token", "upload-token"));
            let disk = ister_disk::DiskDeps::from_config(
                app.config.clone(),
                app.pool.clone(),
                app.sender.clone(),
                registry,
                tokens,
            )
            .unwrap();
            app.files = Some(FilesDeps::new(disk, app.library_access.clone()));
        },
    )
    .await?;
    let deps = api.app.files.clone().unwrap();
    let node = deps.disk.node.get_or_create(&api.db.pool).await.unwrap();
    let cache = tmp.path().join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    sqlx::query(
        "insert into directory_entity
           (id, date_created, date_updated, node_entity_id, name, path, directory_type, storage_kind)
         values ($1, now(), now(), $2, 'the-cache', $3, 'CACHE', 'LOCAL')",
    )
    .bind(Uuid::new_v4())
    .bind(node.id)
    .bind(cache.to_str().unwrap())
    .execute(&api.db.pool)
    .await
    .unwrap();
    Some((api, deps))
}

async fn game(api: &Api, name: &str, visible_to_all: bool) -> Uuid {
    let (library, game) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        "insert into library_entity (id, date_created, date_updated, library_type, name, visible_to_all)
         values ($1, now(), now(), 'GAME', $2, $3)",
    )
    .bind(library)
    .bind(name)
    .bind(visible_to_all)
    .execute(&api.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "insert into game_entity (id, date_created, date_updated, library_entity_id, platform, form, name)
         values ($1, now(), now(), $2, 'N64', 'ROM', $3)",
    )
    .bind(game)
    .bind(library)
    .bind(name)
    .execute(&api.db.pool)
    .await
    .unwrap();
    game
}

fn restore(game: Uuid, version: i32) -> String {
    format!(
        "mutation {{ restoreGameSave(gameId: \"{game}\", version: {version}) \
         {{ version note deviceName sizeBytes sha256 createdAt }} }}"
    )
}

fn delete(game: Uuid, version: i32) -> String {
    format!("mutation {{ deleteGameSave(gameId: \"{game}\", version: {version}) }}")
}

#[tokio::test]
async fn an_older_snapshot_becomes_the_head_again_and_one_can_be_deleted() {
    let tmp = tempfile::tempdir().unwrap();
    let Some((api, deps)) = api_with_files(&tmp).await else { return };
    let (anna, bob) = (user("anna"), user("bob"));
    let star_road = game(&api, "Star Road", true).await;
    let hidden = game(&api, "Hidden", false).await;
    let anna_id = api.user_id(&anna).await;
    let settings = GameSettings::from_config(&api.app.config).unwrap();
    let upload = Upload { device_name: Some("attic".into()), ..Default::default() };
    let stored = saves::store(&deps, &settings, anna_id, star_road, &upload, Body::from("one"), 3).await.unwrap();
    let Stored::Saved(first) = stored else { panic!("a first save is no conflict") };
    let folder = tmp.path().join(format!("cache/saves/{anna_id}/{star_road}"));

    let restored = &api.data(&restore(star_road, 1), Some(&anna)).await["restoreGameSave"];
    assert_eq!(
        (&restored["version"], &restored["note"], &restored["deviceName"]),
        (&json!(2), &json!("restored from v1"), &json!(null))
    );
    assert_eq!((&restored["sizeBytes"], &restored["sha256"]), (&json!(3.0), &json!(first.sha256)));
    assert!(restored["createdAt"].as_str().unwrap().ends_with('Z'));
    assert_eq!(std::fs::read(folder.join("2.zip")).unwrap(), b"one");
    // The mutation leaves the older versions alone, whatever the retention is.
    assert!(folder.join("1.zip").exists());
    let versions = "{ gameById(id: \"ID\") { saves { version } } }".replace("ID", &star_road.to_string());
    assert_eq!(
        api.data(&versions, Some(&anna)).await["gameById"]["saves"],
        json!([{"version": 2}, {"version": 1}])
    );

    assert_eq!(api.refusal(&restore(star_road, 9), Some(&anna)).await, "NOT_FOUND");
    assert_eq!(api.refusal(&restore(Uuid::new_v4(), 1), Some(&anna)).await, "NOT_FOUND");
    assert_eq!(api.refusal(&restore(hidden, 1), Some(&anna)).await, "NOT_FOUND");
    // The history of somebody else is not there to restore from or to delete.
    assert_eq!(api.refusal(&restore(star_road, 1), Some(&bob)).await, "NOT_FOUND");
    assert_eq!(api.data(&delete(star_road, 1), Some(&bob)).await["deleteGameSave"], json!(false));
    assert_eq!(api.refusal(&delete(hidden, 1), Some(&anna)).await, "NOT_FOUND");

    assert_eq!(api.data(&delete(star_road, 1), Some(&anna)).await["deleteGameSave"], json!(true));
    assert!(!folder.join("1.zip").exists() && folder.join("2.zip").exists());
    assert_eq!(api.data(&delete(star_road, 1), Some(&anna)).await["deleteGameSave"], json!(false));
    // An archive that is gone already does not keep the row.
    std::fs::remove_file(folder.join("2.zip")).unwrap();
    assert_eq!(api.data(&delete(star_road, 2), Some(&anna)).await["deleteGameSave"], json!(true));
    assert_eq!(api.data(&versions, Some(&anna)).await["gameById"]["saves"], json!([]));

    let guest = principal("guest", &[]);
    assert_eq!(api.refusal(&restore(star_road, 1), Some(&guest)).await, "FORBIDDEN");
    assert_eq!(api.refusal(&delete(star_road, 1), Some(&guest)).await, "FORBIDDEN");
    assert_eq!(api.refusal(&delete(star_road, 1), None).await, "UNAUTHORIZED");
    drop(deps);
    api.db.close().await;
}

#[tokio::test]
async fn a_server_without_files_cannot_keep_saves() {
    let Some(api) = api().await else { return };
    let anna = user("anna");
    assert_eq!(api.refusal(&restore(Uuid::new_v4(), 1), Some(&anna)).await, "INTERNAL_ERROR");
    assert_eq!(api.refusal(&delete(Uuid::new_v4(), 1), Some(&anna)).await, "INTERNAL_ERROR");
    api.db.close().await;
}
