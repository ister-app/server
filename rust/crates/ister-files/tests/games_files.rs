//! The manifest of a game and its files over HTTP.

mod games_support;

use axum::http::StatusCode;
use games_support::{World, user};
use serde_json::json;

fn paths(manifest: &serde_json::Value) -> Vec<(String, bool)> {
    manifest["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| (file["path"].as_str().unwrap().to_string(), file["entry"].as_bool().unwrap()))
        .collect()
}

#[tokio::test]
async fn the_manifest_of_a_single_file_game_lists_its_rows_with_a_version() {
    let Some(world) = World::create().await else { return };
    let anna = user("anna");
    let game = world.rom("Two Discs").await;
    world.game_file(game, "psx/Two Discs/Two Discs.cue", b"cue!", true).await;
    world.game_file(game, "psx/Two Discs/Two Discs.bin", b"binary", false).await;
    world.execute(&format!("update game_entity set size_bytes = 10, file_count = 2 where id = '{game}'")).await;

    let answer = world.get(&format!("/game/{game}/manifest"), Some(&anna), &[]).await;
    assert_eq!(answer.status, StatusCode::OK);
    let manifest = answer.json();
    let version = manifest["version"].as_str().unwrap().to_string();
    assert_eq!(version.len(), 16);
    assert_eq!(answer.header("etag").unwrap(), format!("\"{game}-{version}\""));
    assert_eq!(answer.header("cache-control").unwrap(), "private, no-cache");
    assert_eq!(answer.header("content-type").unwrap(), "application/json");
    assert_eq!(paths(&manifest), [("Two Discs.bin".to_string(), false), ("Two Discs.cue".to_string(), true)]);
    assert_eq!(manifest["gameId"], json!(game.to_string()));
    assert_eq!((&manifest["platform"], &manifest["form"]), (&json!("N64"), &json!("ROM")));
    assert_eq!((&manifest["totalBytes"], &manifest["fileCount"]), (&json!(10), &json!(2)));
    assert_eq!(manifest["files"][0]["size"], json!(6));
    for absent in ["entryPath", "titleId", "steamAppId", "steamInstallDir"] {
        assert!(manifest[absent].is_null() && manifest.get(absent).is_some(), "{absent}");
    }
    // The newest file time of the list.
    let newest = manifest["files"].as_array().unwrap().iter().map(|f| f["lastModified"].as_str().unwrap()).max();
    assert_eq!(manifest["updatedAt"].as_str(), newest);

    let etag = answer.header("etag").unwrap().to_string();
    let same = world.get(&format!("/game/{game}/manifest"), Some(&anna), &[("If-None-Match", &etag)]).await;
    assert_eq!((same.status, same.header("etag"), same.body.len()), (StatusCode::NOT_MODIFIED, Some(etag.as_str()), 0));

    // A changed game is another version: the old ETag no longer matches.
    world.execute(&format!("update game_entity set size_bytes = 11 where id = '{game}'")).await;
    let changed = world.get(&format!("/game/{game}/manifest"), Some(&anna), &[("If-None-Match", &etag)]).await;
    assert_eq!(changed.status, StatusCode::OK);
    assert_ne!(changed.json()["version"], json!(version));

    // Steam's build number is the version when there is one.
    world.execute(&format!("update game_entity set steam_build_id = 987654 where id = '{game}'")).await;
    let built = world.get(&format!("/game/{game}/manifest"), Some(&anna), &[]).await;
    assert_eq!(built.header("etag").unwrap(), format!("\"{game}-987654\""));
    assert_eq!(built.json()["version"], json!("987654"));
    world.close().await;
}

#[tokio::test]
async fn a_game_nobody_showed_the_caller_is_not_found() {
    let Some(world) = World::create().await else { return };
    let anna = user("anna");
    let unknown = uuid::Uuid::new_v4();
    let hidden_library = world.library("hidden", false).await;
    let hidden = world.game(hidden_library, "Secret", "N64", "ROM", "").await;
    for path in [
        format!("/game/{unknown}/manifest"),
        format!("/game/{unknown}/saves"),
        format!("/game/{hidden}/manifest"),
        format!("/game/{hidden}/file/Secret.z64"),
        format!("/game/{hidden}/saves"),
    ] {
        let answer = world.get(&path, Some(&anna), &[]).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(answer.header("content-type").unwrap(), "application/problem+json");
        assert_eq!(answer.json()["detail"], json!("Not found"));
    }
    // Somebody the library was given to does see it, and so does an admin.
    world.get(&format!("/game/{}/saves", world.rom("Open").await), Some(&anna), &[]).await;
    let anna_id = world.user_id("anna").await;
    world
        .execute(&format!(
            "insert into user_library_access (id, date_created, date_updated, user_entity_id, library_entity_id)
             values (gen_random_uuid(), now(), now(), '{anna_id}', '{hidden_library}')"
        ))
        .await;
    world.deps.library_access.invalidate_cache();
    assert_eq!(world.get(&format!("/game/{hidden}/manifest"), Some(&anna), &[]).await.status, StatusCode::OK);
    assert_eq!(world.get(&format!("/game/{hidden}/manifest"), None, &[]).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(world.get("/game/not-a-uuid/manifest", Some(&anna), &[]).await.status, StatusCode::BAD_REQUEST);
    world.close().await;
}

#[tokio::test]
async fn a_folder_game_is_listed_live_from_its_folder_and_kept_per_size_and_count() {
    let Some(world) = World::create().await else { return };
    let anna = user("anna");
    let root = world.write("ps3/Folder Game (2010)/PS3_GAME/PARAM.SFO", b"sfo");
    let root = root.strip_suffix("/PS3_GAME/PARAM.SFO").unwrap().to_string();
    world.write("ps3/Folder Game (2010)/PS3_GAME/USRDIR/EBOOT.BIN", b"eboot data!");
    world.write("ps3/Folder Game (2010)/.ister-upload/part", b"staged");
    let set = format!(
        "directory_entity_id = '{}', root_path = '{root}', entry_path = 'PS3_GAME/USRDIR/EBOOT.BIN', \
         title_id = 'BLUS12345', size_bytes = 14, file_count = 2",
        world.directory.id
    );
    let game = world.game(world.library, "Folder Game", "PS3", "PS3_FOLDER", &set).await;

    let manifest = world.get(&format!("/game/{game}/manifest"), Some(&anna), &[]).await.json();
    assert_eq!(
        paths(&manifest),
        [("PS3_GAME/PARAM.SFO".to_string(), false), ("PS3_GAME/USRDIR/EBOOT.BIN".to_string(), true)]
    );
    assert_eq!((&manifest["totalBytes"], &manifest["fileCount"]), (&json!(14), &json!(2)));
    assert_eq!(
        (&manifest["titleId"], &manifest["entryPath"]),
        (&json!("BLUS12345"), &json!("PS3_GAME/USRDIR/EBOOT.BIN"))
    );
    assert!(manifest["updatedAt"].is_string());

    // Until the scan writes another size or count, the listing is the one that was made.
    world.write("ps3/Folder Game (2010)/PS3_GAME/USRDIR/extra.dat", b"more");
    let again = world.get(&format!("/game/{game}/manifest"), Some(&anna), &[]).await.json();
    assert_eq!(again["fileCount"], json!(2));
    world.execute(&format!("update game_entity set size_bytes = 18, file_count = 3 where id = '{game}'")).await;
    let scanned = world.get(&format!("/game/{game}/manifest"), Some(&anna), &[]).await.json();
    assert_eq!((&scanned["fileCount"], &scanned["totalBytes"]), (&json!(3), &json!(18)));
    world.close().await;
}

#[tokio::test]
async fn a_steam_game_is_listed_from_its_install_folder_with_its_own_manifest_file() {
    let Some(world) = World::create().await else { return };
    let anna = user("anna");
    let acf = world.write("steam/Valve Thing/appmanifest_12345.acf", b"\"AppState\"{}");
    let root = acf.strip_suffix("/appmanifest_12345.acf").unwrap().to_string();
    world.write("steam/Valve Thing/ValveThing/game.bin", b"steam game");
    world.write("steam/Valve Thing/ValveThing/data/a.pak", b"pak");
    let set = format!(
        "directory_entity_id = '{}', root_path = '{root}', steam_app_id = 12345, steam_install_dir = 'ValveThing', \
         entry_path = null, size_bytes = 13, file_count = 2",
        world.directory.id
    );
    let game = world.game(world.library, "Valve Thing", "STEAM", "STEAM", &set).await;

    let manifest = world.get(&format!("/game/{game}/manifest"), Some(&anna), &[]).await.json();
    assert_eq!(
        paths(&manifest).into_iter().map(|(path, _)| path).collect::<Vec<_>>(),
        ["ValveThing/data/a.pak", "ValveThing/game.bin", "appmanifest_12345.acf"]
    );
    assert_eq!((&manifest["steamAppId"], &manifest["steamInstallDir"]), (&json!(12345), &json!("ValveThing")));
    assert_eq!(manifest["files"][2]["size"], json!(12));
    assert_eq!(manifest["totalBytes"], json!(25));

    // A manifest file that is gone is listed without a size.
    std::fs::remove_file(&acf).unwrap();
    world.execute(&format!("update game_entity set file_count = 3 where id = '{game}'")).await;
    let without = world.get(&format!("/game/{game}/manifest"), Some(&anna), &[]).await.json();
    assert_eq!((&without["files"][2]["size"], &without["files"][2]["lastModified"]), (&json!(0), &json!(null)));
    world.close().await;
}

#[tokio::test]
async fn a_file_of_a_game_can_be_checked_again_and_taken_in_parts() {
    let Some(world) = World::create().await else { return };
    let anna = user("anna");
    let game = world.rom("Star Road").await;
    let stored = world.game_file(game, "n64/Star Road (1996)/Star Road.z64", b"hello world!", true).await;
    let modified: chrono::DateTime<chrono::Utc> = std::fs::metadata(&stored).unwrap().modified().unwrap().into();
    let etag = format!("\"12-{}\"", modified.timestamp_millis());
    let path = format!("/game/{game}/file/Star%20Road.z64");

    let whole = world.get(&path, Some(&anna), &[]).await;
    assert_eq!((whole.status, whole.body.as_slice()), (StatusCode::OK, b"hello world!".as_slice()));
    assert_eq!(whole.header("cache-control").unwrap(), "private, no-cache");
    assert_eq!(whole.header("etag").unwrap(), etag);
    assert_eq!(whole.header("accept-ranges").unwrap(), "bytes");
    assert_eq!(whole.header("content-type").unwrap(), "application/octet-stream");
    assert_eq!(whole.header("content-length").unwrap(), "12");
    assert_eq!(whole.header("last-modified").unwrap(), modified.format("%a, %d %b %Y %H:%M:%S GMT").to_string());

    let same = world.get(&path, Some(&anna), &[("If-None-Match", &etag)]).await;
    assert_eq!((same.status, same.body.len()), (StatusCode::NOT_MODIFIED, 0));
    assert_eq!((same.header("etag").unwrap(), same.header("accept-ranges").unwrap()), (etag.as_str(), "bytes"));
    assert_eq!(same.header("cache-control").unwrap(), "private, no-cache");

    let part = world.get(&path, Some(&anna), &[("Range", "bytes=6-10")]).await;
    assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"world".as_slice()));
    assert_eq!(part.header("content-range").unwrap(), "bytes 6-10/12");
    assert_eq!(part.header("content-length").unwrap(), "5");
    assert_eq!(
        (part.header("cache-control").unwrap(), part.header("etag").unwrap()),
        ("private, no-cache", etag.as_str())
    );
    let tail = world.get(&path, Some(&anna), &[("Range", "bytes=-4")]).await;
    assert_eq!((tail.status, tail.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"rld!".as_slice()));
    // A range the file does not have is not refused: the whole file comes.
    for odd in ["bytes=40-", "bytes=0-1,4-5", "lines=1-2"] {
        let answer = world.get(&path, Some(&anna), &[("Range", odd)]).await;
        assert_eq!((answer.status, answer.body.len()), (StatusCode::OK, 12), "{odd}");
    }

    let absent = world.get(&format!("/game/{game}/file/absent.z64"), Some(&anna), &[]).await;
    assert_eq!((absent.status, absent.body.len()), (StatusCode::NOT_FOUND, 0));
    // The path of a file is its name in the manifest, never a path on the disk.
    assert_eq!(
        world
            .get(&format!("/game/{game}/file/n64/Star%20Road%20(1996)/Star%20Road.z64"), Some(&anna), &[])
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        world.get(&format!("/game/{game}/file/..%2Fother"), Some(&anna), &[]).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        world.get(&format!("/game/{game}/file/%2Fetc%2Fpasswd"), Some(&anna), &[]).await.status,
        StatusCode::NOT_FOUND
    );
    // A row whose file is gone.
    std::fs::remove_file(&stored).unwrap();
    assert_eq!(world.get(&path, Some(&anna), &[]).await.status, StatusCode::NOT_FOUND);
    world.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_file_of_a_folder_game_comes_from_its_folder_and_from_nowhere_else() {
    let Some(world) = World::create().await else { return };
    let anna = user("anna");
    let eboot = world.write("ps3/Folder Game (2010)/PS3_GAME/USRDIR/EBOOT.BIN", b"eboot data!");
    let root = eboot.strip_suffix("/PS3_GAME/USRDIR/EBOOT.BIN").unwrap().to_string();
    let outside = world.write("ps3/Other Game (2011)/secret.bin", b"not yours");
    let set = format!("directory_entity_id = '{}', root_path = '{root}'", world.directory.id);
    let game = world.game(world.library, "Folder Game", "PS3", "PS3_FOLDER", &set).await;
    let file = |relative: &str| format!("/game/{game}/file/{relative}");

    let whole = world.get(&file("PS3_GAME/USRDIR/EBOOT.BIN"), Some(&anna), &[]).await;
    assert_eq!((whole.status, whole.body.as_slice()), (StatusCode::OK, b"eboot data!".as_slice()));
    assert_eq!(whole.header("content-length").unwrap(), "11");
    let part = world.get(&file("PS3_GAME/USRDIR/EBOOT.BIN"), Some(&anna), &[("Range", "bytes=6-")]).await;
    assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"data!".as_slice()));
    assert_eq!(part.header("content-range").unwrap(), "bytes 6-10/11");

    assert_eq!(world.get(&file("PS3_GAME/absent"), Some(&anna), &[]).await.status, StatusCode::NOT_FOUND);
    assert_eq!(world.get(&file("PS3_GAME"), Some(&anna), &[]).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        world.get(&file("../Other%20Game%20(2011)/secret.bin"), Some(&anna), &[]).await.status,
        StatusCode::BAD_REQUEST
    );
    // A link that leaves the folder is refused; one that stays inside is a file of the game.
    std::os::unix::fs::symlink(&outside, format!("{root}/PS3_GAME/leak.bin")).unwrap();
    std::os::unix::fs::symlink(&eboot, format!("{root}/PS3_GAME/again.bin")).unwrap();
    assert_eq!(world.get(&file("PS3_GAME/leak.bin"), Some(&anna), &[]).await.status, StatusCode::NOT_FOUND);
    assert_eq!(world.get(&file("PS3_GAME/again.bin"), Some(&anna), &[]).await.body, b"eboot data!");
    world.close().await;
}

#[tokio::test]
async fn a_folder_game_in_a_bucket_is_listed_and_read_through_the_object_store() {
    let Some(world) = World::create().await else { return };
    let anna = user("anna");
    let directory = world.s3_directory("bucket-games", "games").await;
    world.s3.insert("games/ps3/Cloud Game (2012)/PS3_GAME/USRDIR/EBOOT.BIN", b"s3 eboot".to_vec());
    world.s3.insert("games/ps3/Cloud Game (2012)/PS3_GAME/PARAM.SFO", b"sfo".to_vec());
    world.s3.insert("games/ps3/Cloud Game (2012)/.hidden/x", b"x".to_vec());
    let set = format!(
        "directory_entity_id = '{}', root_path = 's3://media/games/ps3/Cloud Game (2012)', \
         entry_path = 'PS3_GAME/USRDIR/EBOOT.BIN'",
        directory.id
    );
    let game = world.game(world.library, "Cloud Game", "PS3", "PS3_FOLDER", &set).await;

    let manifest = world.get(&format!("/game/{game}/manifest"), Some(&anna), &[]).await.json();
    assert_eq!(
        paths(&manifest),
        [("PS3_GAME/PARAM.SFO".to_string(), false), ("PS3_GAME/USRDIR/EBOOT.BIN".to_string(), true)]
    );
    let path = format!("/game/{game}/file/PS3_GAME/USRDIR/EBOOT.BIN");
    let whole = world.get(&path, Some(&anna), &[]).await;
    assert_eq!((whole.status, whole.body.as_slice()), (StatusCode::OK, b"s3 eboot".as_slice()));
    assert_eq!(whole.header("content-length").unwrap(), "8");
    assert!(whole.header("etag").unwrap().starts_with("\"8-"));
    let part = world.get(&path, Some(&anna), &[("Range", "bytes=3-")]).await;
    assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"eboot".as_slice()));
    assert_eq!(
        world.get(&format!("/game/{game}/file/PS3_GAME/absent"), Some(&anna), &[]).await.status,
        StatusCode::NOT_FOUND
    );
    world.close().await;
}
