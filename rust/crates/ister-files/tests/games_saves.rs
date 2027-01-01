//! The save cloud of a game over HTTP: one history per user.

mod games_support;

use axum::body::Body;
use axum::http::StatusCode;
use games_support::{World, principal, user};
use ister_files::games::saves;
use ister_web::principal::Role;
use serde_json::json;
use sha2::{Digest, Sha256};

const ZIP: (&str, &str) = ("Content-Type", "application/zip");

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

#[tokio::test]
async fn a_snapshot_is_kept_per_user_and_comes_back_as_it_was_sent() {
    let Some(world) = World::create().await else { return };
    let (anna, bob) = (user("anna"), user("bob"));
    let game = world.rom("Star Road").await;
    let base = format!("/game/{game}/saves");
    assert_eq!(world.get(&base, Some(&anna), &[]).await.json(), json!([]));

    let headers = [ZIP, ("X-Content-SHA256", &sha(b"zip one").to_uppercase())];
    let query = "baseVersion=0&device=%20attic%20&note=after%20boss";
    let first = world.post(&format!("{base}?{query}"), Some(&anna), &headers, b"zip one").await;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.text());
    let saved = first.json();
    assert_eq!(
        (&saved["version"], &saved["sizeBytes"], &saved["sha256"]),
        (&json!(1), &json!(7), &json!(sha(b"zip one")))
    );
    assert_eq!((&saved["deviceName"], &saved["note"]), (&json!("attic"), &json!("after boss")));
    assert!(saved["id"].is_string() && saved["createdAt"].as_str().unwrap().ends_with('Z'));
    let anna_id = world.user_id("anna").await;
    let stored = world.cache_dir().join(format!("saves/{anna_id}/{game}/1.zip"));
    assert_eq!(std::fs::read(&stored).unwrap(), b"zip one");
    // Nothing is left of the upload where it was staged.
    assert_eq!(std::fs::read_dir(world.tmp.path().join("tmp")).unwrap().count(), 0);

    // No type named is bytes, which is taken as well; no device and no note is neither.
    let second = world.post(&format!("{base}?baseVersion=1&device=&note=%20"), Some(&anna), &[], b"zip two!").await;
    assert_eq!(second.status, StatusCode::CREATED);
    let second = second.json();
    assert_eq!((&second["version"], &second["deviceName"], &second["note"]), (&json!(2), &json!(null), &json!(null)));

    let list = world.get(&base, Some(&anna), &[]).await.json();
    let versions: Vec<i64> = list.as_array().unwrap().iter().map(|save| save["version"].as_i64().unwrap()).collect();
    assert_eq!(versions, [2, 1]);
    assert_eq!(list[1], saved);

    let download = world.get(&format!("{base}/1"), Some(&anna), &[]).await;
    assert_eq!((download.status, download.body.as_slice()), (StatusCode::OK, b"zip one".as_slice()));
    assert_eq!(download.header("cache-control").unwrap(), "private, max-age=31536000, immutable");
    assert_eq!(download.header("etag").unwrap(), format!("\"{}\"", sha(b"zip one")));
    assert_eq!(download.header("accept-ranges").unwrap(), "bytes");
    assert_eq!(download.header("content-type").unwrap(), "application/zip");
    assert_eq!(download.header("content-length").unwrap(), "7");
    let part = world.get(&format!("{base}/1"), Some(&anna), &[("Range", "bytes=1-3")]).await;
    assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"ip ".as_slice()));
    assert_eq!((part.header("content-range").unwrap(), part.header("content-length").unwrap()), ("bytes 1-3/7", "3"));
    assert_eq!(part.header("cache-control").unwrap(), "private, max-age=31536000, immutable");

    // Somebody else has a history of their own.
    assert_eq!(world.get(&base, Some(&bob), &[]).await.json(), json!([]));
    let of_bob = world.get(&format!("{base}/1"), Some(&bob), &[]).await;
    assert_eq!((of_bob.status, of_bob.body.len()), (StatusCode::NOT_FOUND, 0));
    assert_eq!(world.get(&format!("{base}/9"), Some(&anna), &[]).await.status, StatusCode::NOT_FOUND);
    assert_eq!(world.get(&format!("{base}/one"), Some(&anna), &[]).await.status, StatusCode::BAD_REQUEST);

    // A zip that is in the cache of another node cannot be sent from here.
    std::fs::remove_file(&stored).unwrap();
    assert_eq!(world.get(&format!("{base}/1"), Some(&anna), &[]).await.status, StatusCode::NOT_FOUND);
    world.close().await;
}

#[tokio::test]
async fn a_newer_head_is_in_the_way_unless_the_client_insists() {
    let Some(world) = World::create().await else { return };
    let anna = user("anna");
    let game = world.rom("Star Road").await;
    let base = format!("/game/{game}/saves");
    assert_eq!(
        world.post(&format!("{base}?device=attic"), Some(&anna), &[ZIP], b"one").await.status,
        StatusCode::CREATED
    );
    assert_eq!(
        world.post(&format!("{base}?baseVersion=1&device=desk"), Some(&anna), &[ZIP], b"two").await.status,
        StatusCode::CREATED
    );

    // Another computer that did not know of the second one: nothing is overwritten.
    let late = world.post(&format!("{base}?baseVersion=1"), Some(&anna), &[ZIP], b"other").await;
    assert_eq!(late.status, StatusCode::CONFLICT);
    let conflict = late.json();
    assert_eq!(conflict["error"], json!("A newer save (version 2) exists on the server"));
    assert_eq!((&conflict["latestVersion"], &conflict["latestDevice"]), (&json!(2), &json!("desk")));
    assert_eq!(conflict["latestCreatedAt"], world.get(&base, Some(&anna), &[]).await.json()[0]["createdAt"]);
    assert_eq!(world.count("game_save_entity").await, 2);

    let forced = world.post(&format!("{base}?baseVersion=1&force=true"), Some(&anna), &[ZIP], b"other").await;
    assert_eq!((forced.status, &forced.json()["version"]), (StatusCode::CREATED, &json!(3)));
    // Without a base version nothing is compared.
    let blind = world.post(&base, Some(&anna), &[ZIP], b"blind").await;
    assert_eq!((blind.status, &blind.json()["version"]), (StatusCode::CREATED, &json!(4)));
    assert_eq!(
        world.post(&format!("{base}?baseVersion=x"), Some(&anna), &[ZIP], b"z").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        world.post(&format!("{base}?force=perhaps"), Some(&anna), &[ZIP], b"z").await.status,
        StatusCode::BAD_REQUEST
    );
    world.close().await;
}

#[tokio::test]
async fn an_upload_that_cannot_be_right_is_refused_and_leaves_nothing() {
    let Some(world) = World::with(|config| config.set("app.ister.games.save-max-bytes", "16B")).await else { return };
    let anna = user("anna");
    let game = world.rom("Star Road").await;
    let base = format!("/game/{game}/saves");

    let damaged = world.post(&base, Some(&anna), &[ZIP, ("X-Content-SHA256", &"0".repeat(64))], b"three").await;
    assert_eq!(
        (damaged.status, &damaged.json()["detail"]),
        (StatusCode::BAD_REQUEST, &json!("Save snapshot checksum mismatch"))
    );
    let large = world.post(&base, Some(&anna), &[ZIP], &[7u8; 17]).await;
    assert_eq!(
        (large.status, &large.json()["detail"]),
        (StatusCode::BAD_REQUEST, &json!("Save snapshot larger than 16B"))
    );
    // A body that is longer than it said.
    let short = [ZIP, ("Content-Length", "4")];
    let lying = world.send("POST", &base, Some(&anna), &short, Body::from(vec![7u8; 40])).await;
    assert_eq!(
        (lying.status, &lying.json()["detail"]),
        (StatusCode::BAD_REQUEST, &json!("Save snapshot larger than 16 bytes"))
    );
    let unsized_ = world.send("POST", &base, Some(&anna), &[ZIP], Body::from("zip")).await;
    assert_eq!((unsized_.status, unsized_.body.len()), (StatusCode::LENGTH_REQUIRED, 0));
    let text = world.post(&base, Some(&anna), &[("Content-Type", "text/plain")], b"zip").await;
    assert_eq!(text.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

    assert_eq!(world.count("game_save_entity").await, 0);
    assert_eq!(std::fs::read_dir(world.tmp.path().join("tmp")).unwrap().count(), 0);
    assert!(!world.cache_dir().join("saves").exists());

    // Writing is for users; a caller without that role may look only.
    let guest = principal("guest", &[]);
    assert_eq!(world.post(&base, Some(&guest), &[ZIP], b"zip").await.status, StatusCode::FORBIDDEN);
    assert_eq!(world.post(&format!("{base}/1/restore"), Some(&guest), &[], b"").await.status, StatusCode::FORBIDDEN);
    assert_eq!(world.post(&format!("{base}/1/delete"), Some(&guest), &[], b"").await.status, StatusCode::FORBIDDEN);
    assert_eq!(world.post(&base, None, &[ZIP], b"zip").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(world.get(&base, None, &[]).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(world.get(&base, Some(&principal("admin", &[Role::Admin])), &[]).await.status, StatusCode::OK);
    world.close().await;
}

#[tokio::test]
async fn only_the_newest_snapshots_are_kept() {
    let Some(world) = World::with(|config| config.set("app.ister.games.save-retention", "2")).await else { return };
    let anna = user("anna");
    let game = world.rom("Star Road").await;
    let base = format!("/game/{game}/saves");
    for state in ["one", "two", "three"] {
        assert_eq!(world.post(&base, Some(&anna), &[ZIP], state.as_bytes()).await.status, StatusCode::CREATED);
    }
    let versions = |list: serde_json::Value| {
        list.as_array().unwrap().iter().map(|save| save["version"].as_i64().unwrap()).collect::<Vec<_>>()
    };
    assert_eq!(versions(world.get(&base, Some(&anna), &[]).await.json()), [3, 2]);
    let folder = world.cache_dir().join(format!("saves/{}/{game}", world.user_id("anna").await));
    assert!(!folder.join("1.zip").exists() && folder.join("2.zip").exists() && folder.join("3.zip").exists());

    // A restore is a new head, a copy of what it restores, and pushes the oldest out as well.
    let restored = world.post(&format!("{base}/2/restore?device=desk"), Some(&anna), &[], b"").await;
    assert_eq!(restored.status, StatusCode::OK, "{}", restored.text());
    let head = restored.json();
    assert_eq!(
        (&head["version"], &head["note"], &head["deviceName"]),
        (&json!(4), &json!("restored from v2"), &json!("desk"))
    );
    assert_eq!((&head["sha256"], &head["sizeBytes"]), (&json!(sha(b"two")), &json!(3)));
    assert_eq!(std::fs::read(folder.join("4.zip")).unwrap(), b"two");
    assert_eq!(versions(world.get(&base, Some(&anna), &[]).await.json()), [4, 3]);
    assert!(!folder.join("2.zip").exists());

    let unknown = world.post(&format!("{base}/2/restore"), Some(&anna), &[], b"").await;
    assert_eq!((unknown.status, &unknown.json()["detail"]), (StatusCode::NOT_FOUND, &json!("Not found")));
    world.close().await;
}

#[tokio::test]
async fn a_snapshot_is_deleted_with_its_object() {
    let Some(world) = World::create().await else { return };
    let (anna, bob) = (user("anna"), user("bob"));
    let game = world.rom("Star Road").await;
    let base = format!("/game/{game}/saves");
    for (who, state) in [(&anna, "one"), (&anna, "two"), (&bob, "bob's")] {
        assert_eq!(world.post(&base, Some(who), &[ZIP], state.as_bytes()).await.status, StatusCode::CREATED);
    }
    let folder = world.cache_dir().join(format!("saves/{}/{game}", world.user_id("anna").await));

    // Not somebody else's.
    assert_eq!(world.post(&format!("{base}/2/delete"), Some(&bob), &[], b"").await.status, StatusCode::NOT_FOUND);
    let deleted = world.post(&format!("{base}/1/delete"), Some(&anna), &[], b"").await;
    assert_eq!((deleted.status, deleted.body.len()), (StatusCode::NO_CONTENT, 0));
    assert!(!folder.join("1.zip").exists() && folder.join("2.zip").exists());
    assert_eq!(world.post(&format!("{base}/1/delete"), Some(&anna), &[], b"").await.status, StatusCode::NOT_FOUND);
    assert_eq!(world.get(&format!("{base}/1"), Some(&anna), &[]).await.status, StatusCode::NOT_FOUND);
    // The next one does not take the number of the one that went while a newer one is there.
    assert_eq!(world.post(&base, Some(&anna), &[ZIP], b"three").await.json()["version"], json!(3));

    // An object that is gone already does not keep the row.
    std::fs::remove_file(folder.join("2.zip")).unwrap();
    assert_eq!(world.post(&format!("{base}/2/delete"), Some(&anna), &[], b"").await.status, StatusCode::NO_CONTENT);

    // When the game itself goes, so does what everybody saved of it.
    saves::delete_all_for_game(&world.deps, game).await.unwrap();
    assert_eq!(world.count("game_save_entity").await, 0);
    assert!(!folder.join("3.zip").exists());
    world.close().await;
}
