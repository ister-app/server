//! The admin upload over its routes: the directories, the preview, a file in chunks, what is
//! published when it lands, and every way a request is turned away.

#[path = "upload_support/mod.rs"]
mod support;

use axum::body::Body;
use axum::http::StatusCode;
use ister_wire::messages::{DetectSegmentsData, FileScanRequestedData, MediaFileFoundData};
use serde_json::{Value, json};
use support::{World, admin, principal, user};
use uuid::Uuid;

fn plan(directory: Uuid, entries: &[(&str, usize)], overwrite: bool) -> Value {
    json!({
        "directoryId": directory, "targetParent": "", "rootName": null, "overwrite": overwrite,
        "entries": entries.iter().map(|(path, size)| json!({"relativePath": path, "size": size})).collect::<Vec<_>>(),
    })
}

/// A session of one file, with chunks of four bytes so that a test can send more than one.
async fn session(world: &World, directory: Uuid, name: &str, size: usize, overwrite: bool) -> (String, String) {
    let made = world.post_json(
        "/library-upload/sessions",
        Some(&admin()),
        &plan(directory, &[(name, size)], overwrite),
    ).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text());
    let made = made.json();
    world.execute("update upload_file set chunk_size = 4").await;
    (made["sessionId"].as_str().unwrap().to_string(), made["files"][0]["fileId"].as_str().unwrap().to_string())
}

async fn chunk(world: &World, session: &str, file: &str, offset: usize, bytes: &[u8]) -> support::Answer {
    let path = format!("/library-upload/sessions/{session}/files/{file}/chunk?offset={offset}");
    world.post(&path, Some(&admin()), &[], bytes).await
}

async fn complete(world: &World, session: &str, file: &str) -> support::Answer {
    world.post(&format!("/library-upload/sessions/{session}/files/{file}/complete"), Some(&admin()), &[], b"").await
}

async fn state(world: &World, session: &str) -> Value {
    let answer = world.get(&format!("/library-upload/sessions/{session}"), Some(&admin())).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    answer.json()
}

#[tokio::test]
async fn the_directories_an_upload_can_go_to() {
    let Some(world) = World::create().await else { return };
    let podcasts = world.library("Podcasts", "PODCAST").await;
    world.local_directory("podcasts", podcasts).await;
    world.remote_directory("remote", world.library).await;

    let all = world.get("/library-upload/directories", Some(&admin())).await;
    assert_eq!(all.status, StatusCode::OK);
    let all = all.json();
    let names: Vec<&str> = all.as_array().unwrap().iter().map(|d| d["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["movies", "remote"], "a podcast library is fed by its feeds");
    let movies = &all[0];
    assert_eq!(movies["id"], json!(world.movies.id));
    assert_eq!(movies["libraryId"], json!(world.library));
    assert_eq!(movies["libraryName"], "Movies");
    assert_eq!(movies["libraryType"], "MOVIE");
    assert_eq!(movies["storageKind"], "LOCAL");
    assert_eq!(movies["path"], json!(world.movies.path));
    assert_eq!(movies["nodeName"], "test-node");
    assert_eq!(movies["writable"], true);
    assert!(movies["freeBytes"].as_i64().unwrap() > 0);
    // Another node's directory: where to go, and nothing this node cannot know.
    assert_eq!(all[1]["nodeUrl"], "http://node-b:8080/api");
    assert_eq!(all[1]["writable"], true);
    assert!(all[1].get("freeBytes").is_none());

    let other = world.get(&format!("/library-upload/directories?libraryId={podcasts}"), Some(&admin())).await;
    assert_eq!(other.json(), json!([]));
    let wrong = world.get("/library-upload/directories?libraryId=nothing", Some(&admin())).await;
    assert_eq!(wrong.status, StatusCode::BAD_REQUEST);
    world.close().await;
}

#[tokio::test]
async fn every_route_is_for_an_admin_who_signed_in() {
    let Some(world) = World::create().await else { return };
    let id = Uuid::new_v4();
    let mut token = admin();
    token.bearer = false;
    let posts = [
        "/library-upload/preview".to_string(),
        "/library-upload/sessions".to_string(),
        format!("/library-upload/sessions/{id}/files/{id}/chunk?offset=0"),
        format!("/library-upload/sessions/{id}/files/{id}/complete"),
        format!("/library-upload/sessions/{id}/abort"),
    ];
    for path in &posts {
        assert_eq!(world.post(path, None, &[], b"{}").await.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(world.post(path, Some(&user("u")), &[], b"{}").await.status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(world.post(path, Some(&token), &[], b"{}").await.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    for path in ["/library-upload/directories".to_string(), format!("/library-upload/sessions/{id}")] {
        assert_eq!(world.get(&path, None).await.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(world.get(&path, Some(&user("u"))).await.status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(world.get(&path, Some(&token)).await.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    // Only GET and POST: the web player calls cross-origin and may use nothing else.
    let put = world.send("PUT", &posts[1], Some(&admin()), &[], Body::empty()).await;
    assert_eq!(put.status, StatusCode::METHOD_NOT_ALLOWED);
    world.close().await;
}

#[tokio::test]
async fn the_preview_knows_what_is_there_and_what_is_on_its_way() {
    let Some(world) = World::create().await else { return };
    let root = world.movies.path.clone();
    world.media_file(&world.movies, &format!("{root}/Aurora (2024).mkv"), None, 10).await;
    // On the disk, but never scanned.
    std::fs::write(format!("{root}/Unscanned (2020).mkv"), b"x").unwrap();
    std::fs::create_dir_all(format!("{root}/Folder (2019)")).unwrap();
    let entries = [
        ("Aurora (2024).mkv", 10),
        ("Unscanned (2020).mkv", 10),
        ("Fresh (2021).mkv", 10),
        ("Fresh (2021).mkv", 10),
        ("../evil.mkv", 10),
        ("notes.pdf", 10),
        ("Folder (2019)/Folder (2019).mkv", 10),
    ];
    let seen = world.post_json(
        "/library-upload/preview",
        Some(&admin()),
        &plan(world.movies.id, &entries, false),
    ).await;
    assert_eq!(seen.status, StatusCode::OK, "{}", seen.text());
    let seen = seen.json();
    let statuses: Vec<&str> = seen["entries"].as_array().unwrap().iter().map(
        |e| e["status"].as_str().unwrap(),
    ).collect();
    assert_eq!(statuses, ["EXISTS", "EXISTS", "RECOGNISED", "DUPLICATE", "INVALID", "IGNORED", "RECOGNISED"]);
    assert_eq!(seen["libraryType"], "MOVIE");
    assert_eq!(seen["directoryId"], json!(world.movies.id));
    assert_eq!((seen["uploadFiles"].as_i64(), seen["uploadBytes"].as_i64()), (Some(2), Some(20)));
    assert_eq!(seen["entries"][2]["targetPath"], json!(format!("{root}/Fresh (2021).mkv")));
    assert_eq!(seen["entries"][2]["recognition"]["title"], "Fresh");
    assert_eq!(seen["entries"][2]["recognition"]["year"], 2021);
    assert_eq!(seen["entries"][5]["ignoreReason"], "UNSUPPORTED_FILE");
    assert!(seen["entries"][4].get("targetPath").is_none());
    assert_eq!(seen["roots"], json!([{"name": "Folder (2019)", "level": "MOVIE", "existing": true}]));

    // With overwrite the existing ones count as uploads.
    let over = world.post_json("/library-upload/preview", Some(&admin()), &plan(world.movies.id, &entries, true)).await;
    assert_eq!(over.json()["uploadFiles"], 4);

    // A file another session is writing is busy.
    session(&world, world.movies.id, "Fresh (2021).mkv", 10, false).await;
    let busy = world.post_json(
        "/library-upload/preview",
        Some(&admin()),
        &plan(world.movies.id, &entries[2..3], false),
    ).await;
    assert_eq!(busy.json()["entries"][0]["status"], "BUSY");

    // What cannot be previewed at all.
    let cache: Uuid = world.value("select id from directory_entity where directory_type = 'CACHE'").await;
    let refused = world.post_json("/library-upload/preview", Some(&admin()), &plan(cache, &entries, false)).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(refused.json()["detail"], "Directory the-cache is not a library directory");
    let unknown = world.post_json(
        "/library-upload/preview",
        Some(&admin()),
        &plan(Uuid::new_v4(), &entries, false),
    ).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    let nowhere = world.post_json("/library-upload/preview", Some(&admin()), &json!({"entries": []})).await;
    assert_eq!(
        (nowhere.status, nowhere.json()["detail"].clone()),
        (StatusCode::BAD_REQUEST, json!("directoryId is required")),
    );
    let garbage = world.post("/library-upload/preview", Some(&admin()), &[], b"not json").await;
    assert_eq!(garbage.status, StatusCode::BAD_REQUEST);
    let mut bad_root = plan(world.movies.id, &entries, false);
    bad_root["rootName"] = json!("a/b");
    assert_eq!(
        world.post_json("/library-upload/preview", Some(&admin()), &bad_root).await.status,
        StatusCode::BAD_REQUEST,
    );
    world.close().await;
}

#[tokio::test]
async fn a_film_in_pieces_lands_in_the_library_and_is_handed_to_the_scanner() {
    let Some(world) = World::create().await else { return };
    let data = b"0123456789";
    let entries = [("Upload (2021).mkv", data.len()), ("notes.pdf", 5)];
    let made = world.post_json(
        "/library-upload/sessions",
        Some(&admin()),
        &plan(world.movies.id, &entries, false),
    ).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text());
    let made = made.json();
    let target = format!("{}/Upload (2021).mkv", world.movies.path);
    assert_eq!(made["status"], "ACTIVE");
    assert_eq!(made["directoryId"], json!(world.movies.id));
    assert_eq!(made["overwrite"], false);
    assert_eq!(made["files"].as_array().unwrap().len(), 1);
    assert_eq!(made["skipped"][0]["relativePath"], "notes.pdf");
    let file = &made["files"][0];
    assert_eq!(file["relativePath"], "Upload (2021).mkv");
    assert_eq!(file["targetPath"], json!(target));
    assert_eq!((file["size"].as_i64(), file["receivedBytes"].as_i64()), (Some(10), Some(0)));
    assert_eq!(file["chunkSize"], 16 * 1024 * 1024);
    assert_eq!(file["status"], "PENDING");
    assert!(file.get("completedParts").is_none());
    let (session, file) = (made["sessionId"].as_str().unwrap(), file["fileId"].as_str().unwrap());
    let owner: Uuid = world.value("select user_entity_id from upload_session").await;
    assert_eq!(owner, world.value::<Uuid>("select id from user_entity where external_id = 'boss'").await);
    world.execute("update upload_file set chunk_size = 4").await;

    // Too early, and at the wrong place: both say where the file continues.
    let early = complete(&world, session, file).await;
    assert_eq!(early.status, StatusCode::CONFLICT);
    assert_eq!(early.json(), json!({"fileId": file, "receivedBytes": 0, "status": "PENDING"}));
    let wrong = chunk(&world, session, file, 4, &data[4..8]).await;
    assert_eq!(wrong.status, StatusCode::CONFLICT);
    assert_eq!(wrong.json(), json!({"fileId": file, "receivedBytes": 0, "status": "UPLOADING"}));
    // What does not fit the file or its chunks.
    assert_eq!(chunk(&world, session, file, 0, &data[..5]).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(chunk(&world, session, file, 0, b"").await.status, StatusCode::BAD_REQUEST);
    assert_eq!(chunk(&world, session, file, 8, &data[..4]).await.status, StatusCode::BAD_REQUEST);

    let first = chunk(&world, session, file, 0, &data[..4]).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.text());
    assert_eq!(first.json(), json!({"fileId": file, "receivedBytes": 4, "status": "UPLOADING"}));
    assert!(!std::path::Path::new(&target).exists(), "a scan does not see a file that is on its way");
    assert_eq!(state(&world, session).await["files"][0]["receivedBytes"], 4);
    assert_eq!(chunk(&world, session, file, 4, &data[4..8]).await.json()["receivedBytes"], 8);
    // A replay: the answer got lost, the bytes did not.
    let replay = chunk(&world, session, file, 0, &data[..4]).await;
    assert_eq!((replay.status, replay.json()["receivedBytes"].as_i64()), (StatusCode::OK, Some(8)));
    assert_eq!(chunk(&world, session, file, 8, &data[8..]).await.json()["receivedBytes"], 10);
    assert!(world.sent().is_empty());

    let done = complete(&world, session, file).await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.text());
    assert_eq!(done.json(), json!({"fileId": file, "receivedBytes": 10, "status": "COMPLETED"}));
    assert_eq!(std::fs::read(&target).unwrap(), data);
    let after = state(&world, session).await;
    assert_eq!(
        (after["status"].clone(), after["files"][0]["status"].clone()),
        (json!("COMPLETED"), json!("COMPLETED")),
    );
    assert_eq!(after["skipped"], json!([]));
    assert!(!std::path::Path::new(&world.movies.path).join(".ister-upload").join(session).exists());

    // New to the library: exactly what the scan walk publishes.
    let sent = world.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].queue, "app.ister.server.FileScanRequested.movies");
    let scan: FileScanRequestedData = sent[0].as_message().unwrap();
    assert_eq!(scan.path.as_deref(), Some(target.as_str()));
    assert_eq!((scan.regular_file, scan.size), (Some(true), 10));
    assert_eq!(scan.directory_entity_uuid, Some(world.movies.id));

    // Done is done: again answers the same, a chunk is refused.
    assert_eq!(complete(&world, session, file).await.json()["status"], "COMPLETED");
    assert!(world.sent().is_empty());
    let late = chunk(&world, session, file, 0, &data[..4]).await;
    assert_eq!(late.status, StatusCode::CONFLICT);
    assert_eq!(late.json()["detail"], "This file no longer takes chunks (COMPLETED/COMPLETED)");
    world.close().await;
}

#[tokio::test]
async fn a_shortened_part_file_sends_the_client_back_to_the_last_whole_chunk() {
    let Some(world) = World::create().await else { return };
    let (session, file) = session(&world, world.movies.id, "Power (2020).mkv", 12, false).await;
    assert_eq!(chunk(&world, &session, &file, 0, b"aaaa").await.status, StatusCode::OK);
    assert_eq!(chunk(&world, &session, &file, 4, b"bbbb").await.status, StatusCode::OK);
    // A power loss: chunks are not synced one by one, six of the eight bytes made it.
    let part = std::path::Path::new(&world.movies.path).join(".ister-upload").join(
        &session,
    ).join(format!("{file}.part"));
    assert_eq!(std::fs::metadata(&part).unwrap().len(), 8);
    std::fs::OpenOptions::new().write(true).open(&part).unwrap().set_len(6).unwrap();

    assert_eq!(state(&world, &session).await["files"][0]["receivedBytes"], 4, "on the chunk grid");
    let resync = chunk(&world, &session, &file, 8, b"cccc").await;
    assert_eq!(resync.status, StatusCode::CONFLICT);
    assert_eq!(resync.json()["receivedBytes"], 4);
    assert_eq!(chunk(&world, &session, &file, 4, b"bbbb").await.status, StatusCode::OK);
    assert_eq!(chunk(&world, &session, &file, 8, b"cccc").await.status, StatusCode::OK);
    assert_eq!(complete(&world, &session, &file).await.json()["status"], "COMPLETED");
    assert_eq!(std::fs::read(format!("{}/Power (2020).mkv", world.movies.path)).unwrap(), b"aaaabbbbcccc");
    world.close().await;
}

#[tokio::test]
async fn a_chunk_that_breaks_off_does_not_count() {
    let Some(world) = World::create().await else { return };
    let (session, file) = session(&world, world.movies.id, "Broken (2020).mkv", 8, false).await;
    // Four bytes promised, two sent.
    let path = format!("/library-upload/sessions/{session}/files/{file}/chunk?offset=0");
    let broken = world.send("POST", &path, Some(&admin()), &[("Content-Length", "4")], Body::from("ab")).await;
    assert_eq!(broken.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(state(&world, &session).await["files"][0]["receivedBytes"], 0);
    // Without a length nothing is read at all.
    let unsized_ = world.send("POST", &path, Some(&admin()), &[], Body::from("abcd")).await;
    assert_eq!(unsized_.status, StatusCode::LENGTH_REQUIRED);
    assert_eq!(unsized_.json()["detail"], "Content-Length is required");
    assert_eq!(chunk(&world, &session, &file, 0, b"abcd").await.status, StatusCode::OK);
    world.close().await;
}

#[tokio::test]
async fn a_target_that_appeared_is_skipped_unless_the_session_overwrites() {
    let Some(world) = World::create().await else { return };
    let target = format!("{}/Late (2020).mkv", world.movies.path);
    let (session_id, file) = session(&world, world.movies.id, "Late (2020).mkv", 4, false).await;
    assert_eq!(chunk(&world, &session_id, &file, 0, b"new!").await.status, StatusCode::OK);
    std::fs::write(&target, b"old").unwrap();
    let skipped = complete(&world, &session_id, &file).await;
    assert_eq!(skipped.json()["status"], "SKIPPED");
    assert_eq!(std::fs::read(&target).unwrap(), b"old");
    assert_eq!(state(&world, &session_id).await["status"], "COMPLETED");
    assert!(world.sent().is_empty(), "the library has a file there and the next scan knows about it");

    // Replacing a film the library has: its analysis is asked for directly, and what was cut
    // from the old bytes goes.
    let movie = world.movie("Late", 2020).await;
    let media_file = world.media_file(&world.movies, &target, Some(movie), 3).await;
    let transcode = world.tmp.path().join("tmp").join(media_file.to_string());
    std::fs::create_dir_all(&transcode).unwrap();
    std::fs::write(transcode.join("master.m3u8"), b"#EXTM3U").unwrap();
    let (session_id, file) = session(&world, world.movies.id, "Late (2020).mkv", 4, true).await;
    assert_eq!(chunk(&world, &session_id, &file, 0, b"new!").await.status, StatusCode::OK);
    assert_eq!(complete(&world, &session_id, &file).await.json()["status"], "COMPLETED");
    assert_eq!(std::fs::read(&target).unwrap(), b"new!");
    assert_eq!(world.value::<i64>("select size from media_file_entity").await, 4);
    assert!(!transcode.exists());
    let sent = world.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].queue, "app.ister.server.MediaFileFound.movies");
    let found: MediaFileFoundData = sent[0].as_message().unwrap();
    assert_eq!((found.movie_entity_uuid, found.path.as_deref()), (Some(movie), Some(target.as_str())));
    world.close().await;
}

#[tokio::test]
async fn a_finished_session_asks_for_segment_detection_once_per_season() {
    let Some(world) = World::create().await else { return };
    let library = world.library("Shows", "SHOW").await;
    let shows = world.local_directory("shows", library).await;
    let (show, season) = (Uuid::new_v4(), Uuid::new_v4());
    world
        .execute(&format!(
            "insert into show_entity (id, date_created, date_updated, library_entity_id, name, release_year)
             values ('{show}', now(), now(), '{library}', 'Harbour', 2015)"
        ))
        .await;
    world
        .execute(&format!(
            "insert into season_entity (id, date_created, date_updated, show_entity_id, number)
             values ('{season}', now(), now(), '{show}', 1)"
        ))
        .await;
    let mut names = Vec::new();
    for number in 1..=2 {
        let episode = Uuid::new_v4();
        world
            .execute(&format!(
                "insert into episode_entity (id, date_created, date_updated, show_entity_id, season_entity_id, number)
                 values ('{episode}', now(), now(), '{show}', '{season}', {number})"
            ))
            .await;
        let name = format!("Harbour (2015)/Season 01/s01e0{number}.mkv");
        let file = world.media_file(&shows, &format!("{}/{name}", shows.path), None, 1).await;
        world.execute(
            &format!("update media_file_entity set episode_entity_id = '{episode}' where id = '{file}'"),
        ).await;
        names.push(name);
    }
    let entries: Vec<(&str, usize)> = names.iter().map(|name| (name.as_str(), 4)).collect();
    let made = world.post_json("/library-upload/sessions", Some(&admin()), &plan(shows.id, &entries, true)).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text());
    let made = made.json();
    let session = made["sessionId"].as_str().unwrap();
    let files: Vec<&str> = made["files"].as_array().unwrap().iter().map(|f| f["fileId"].as_str().unwrap()).collect();

    assert_eq!(chunk(&world, session, files[0], 0, b"one!").await.status, StatusCode::OK);
    assert_eq!(complete(&world, session, files[0]).await.json()["status"], "COMPLETED");
    let sent = world.sent();
    assert_eq!(sent.iter().map(|s| s.queue.as_str()).collect::<Vec<_>>(), ["app.ister.server.MediaFileFound.shows"]);
    assert_eq!(state(&world, session).await["status"], "ACTIVE");

    assert_eq!(chunk(&world, session, files[1], 0, b"two!").await.status, StatusCode::OK);
    assert_eq!(complete(&world, session, files[1]).await.json()["status"], "COMPLETED");
    let sent = world.sent();
    let detections: Vec<DetectSegmentsData> = sent.iter().filter_map(|s| s.as_message()).collect();
    assert_eq!(detections.len(), 1, "{sent:?}");
    assert_eq!(detections[0].season_entity_uuid, Some(season));
    assert_eq!(detections[0].directory_entity_uuid, Some(shows.id));
    assert_eq!(sent.len(), 2);
    world.close().await;
}

#[tokio::test]
async fn the_marker_of_a_game_folder_waits_for_the_whole_tree() {
    let Some(world) = World::create().await else { return };
    let library = world.library("Games", "GAME").await;
    let games = world.local_directory("games", library).await;
    let entries = [("ps3/Racer (2010)/PS3_GAME/PARAM.SFO", 4), ("ps3/Racer (2010)/PS3_GAME/USRDIR/EBOOT.BIN", 4)];
    let made = world.post_json("/library-upload/sessions", Some(&admin()), &plan(games.id, &entries, false)).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text());
    let made = made.json();
    let session = made["sessionId"].as_str().unwrap();
    assert_eq!(made["files"].as_array().unwrap().len(), 2, "the tree travels with its marker");
    let id_of = |suffix: &str| {
        let files = made["files"].as_array().unwrap();
        let file = files.iter().find(|f| f["targetPath"].as_str().unwrap().ends_with(suffix)).unwrap();
        file["fileId"].as_str().unwrap().to_string()
    };
    let (marker, tree_file) = (id_of("PARAM.SFO"), id_of("EBOOT.BIN"));

    assert_eq!(chunk(&world, session, &marker, 0, b"sfo!").await.status, StatusCode::OK);
    assert_eq!(complete(&world, session, &marker).await.json()["status"], "COMPLETED");
    assert!(world.sent().is_empty(), "the marker sizes its tree when scanned");
    assert_eq!(chunk(&world, session, &tree_file, 0, b"boot").await.status, StatusCode::OK);
    assert_eq!(complete(&world, session, &tree_file).await.json()["status"], "COMPLETED");
    let sent = world.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let scan: FileScanRequestedData = sent[0].as_message().unwrap();
    assert_eq!(scan.path, Some(format!("{}/ps3/Racer (2010)/PS3_GAME/PARAM.SFO", games.path)));
    assert_eq!(scan.size, 0);
    world.close().await;
}

#[tokio::test]
async fn giving_up_removes_what_was_staged_and_releases_the_files() {
    let Some(world) = World::create().await else { return };
    let (session_id, file) = session(&world, world.movies.id, "Never (2021).mkv", 8, false).await;
    assert_eq!(chunk(&world, &session_id, &file, 0, b"xxxx").await.status, StatusCode::OK);
    let staging = std::path::Path::new(&world.movies.path).join(".ister-upload").join(&session_id);
    assert!(staging.exists());

    let aborted = world.post(&format!("/library-upload/sessions/{session_id}/abort"), Some(&admin()), &[], b"").await;
    assert_eq!(aborted.status, StatusCode::OK, "{}", aborted.text());
    let aborted = aborted.json();
    assert_eq!((aborted["status"].clone(), aborted["files"][0]["status"].clone()), (json!("ABORTED"), json!("FAILED")));
    assert!(!staging.exists());
    let again = plan(world.movies.id, &[("Never (2021).mkv", 8)], false);
    let seen = world.post_json("/library-upload/preview", Some(&admin()), &again).await;
    assert_eq!(seen.json()["entries"][0]["status"], "RECOGNISED");
    // Nothing more is taken, and giving up twice changes nothing.
    assert_eq!(chunk(&world, &session_id, &file, 4, b"xxxx").await.status, StatusCode::CONFLICT);
    assert_eq!(complete(&world, &session_id, &file).await.json()["status"], "FAILED");
    let twice = world.post(&format!("/library-upload/sessions/{session_id}/abort"), Some(&admin()), &[], b"").await;
    assert_eq!(twice.json()["status"], "ABORTED");
    let unknown = world.post(
        &format!("/library-upload/sessions/{}/abort", Uuid::new_v4()),
        Some(&admin()),
        &[],
        b"",
    ).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    world.close().await;
}

#[tokio::test]
async fn a_session_is_refused_with_the_status_the_client_acts_on() {
    let Some(world) = World::with(
        |config| config.set("app.ister.upload.max-active-sessions", "1"),
    ).await else { return };
    let create = |body: Value| {
        let world = &world;
        async move { world.post_json("/library-upload/sessions", Some(&admin()), &body).await }
    };
    let nothing = create(plan(world.movies.id, &[], false)).await;
    assert_eq!(
        (nothing.status, nothing.json()["detail"].clone()),
        (StatusCode::BAD_REQUEST, json!("Nothing to upload")),
    );
    let unwanted = create(plan(world.movies.id, &[("notes.pdf", 5)], false)).await;
    assert_eq!(unwanted.status, StatusCode::BAD_REQUEST);
    assert_eq!(unwanted.json()["detail"], "Nothing to upload: no file would be picked up by the library");
    assert_eq!(unwanted.header("content-type"), Some("application/problem+json"));

    // Another node's directory: go there.
    let remote = world.remote_directory("remote", world.library).await;
    let elsewhere = create(plan(remote.id, &[("Elsewhere (2020).mkv", 10)], false)).await;
    assert_eq!(elsewhere.status, StatusCode::MISDIRECTED_REQUEST);
    assert!(elsewhere.json()["detail"].as_str().unwrap().contains("serving node"), "{}", elsewhere.text());
    assert_eq!(
        world.get(&format!("/library-upload/sessions/{}", Uuid::new_v4()), Some(&admin())).await.status,
        StatusCode::NOT_FOUND,
    );

    // One session at a time here; the second is told to come back.
    let (first, _) = session(&world, world.movies.id, "One (2020).mkv", 4, false).await;
    let second = create(plan(world.movies.id, &[("Two (2020).mkv", 4)], false)).await;
    assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(second.header("retry-after"), Some("2"));
    assert_eq!(second.json()["detail"], "Too many uploads are running; finish or cancel one first");
    world.post(&format!("/library-upload/sessions/{first}/abort"), Some(&admin()), &[], b"").await;
    assert_eq!(create(plan(world.movies.id, &[("Two (2020).mkv", 4)], false)).await.status, StatusCode::OK);
    assert_eq!(world.value::<i64>("select count(*) from upload_session").await, 2);
    world.close().await;
}

#[tokio::test]
async fn a_session_that_does_not_fit_the_disk_is_refused() {
    let Some(world) = World::with(
        |config| config.set("app.ister.upload.min-free-space", "8000000GB"),
    ).await else { return };
    let refused = world
        .post_json("/library-upload/sessions", Some(&admin()), &plan(world.movies.id, &[("Big (2020).mkv", 10)], false))
        .await;
    assert_eq!(refused.status, StatusCode::INSUFFICIENT_STORAGE);
    assert_eq!(refused.json()["detail"], "Not enough space on movies: 10 bytes needed, 0 available");
    world.close().await;
}

#[tokio::test]
async fn a_switched_off_upload_refuses_everything_but_the_state() {
    let Some(world) = World::with(|config| config.set("app.ister.upload.enabled", "false")).await else { return };
    let id = Uuid::new_v4();
    let body = plan(world.movies.id, &[("Off (2020).mkv", 10)], false);
    for path in [
        "/library-upload/preview".to_string(),
        "/library-upload/sessions".to_string(),
        format!("/library-upload/sessions/{id}/files/{id}/chunk?offset=0"),
        format!("/library-upload/sessions/{id}/files/{id}/complete"),
    ] {
        let refused = world.post_json(&path, Some(&admin()), &body).await;
        assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(refused.json()["detail"], "Uploads are disabled on this server");
    }
    world.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_the_server_may_not_write_is_a_conflict_not_a_retry() {
    use std::os::unix::fs::PermissionsExt;
    let Some(world) = World::create().await else { return };
    let locked = std::path::Path::new(&world.movies.path).join("Locked (2020)");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    // Root writes anywhere: nothing to see then.
    if std::fs::write(locked.join("probe"), b"x").is_ok() {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        world.close().await;
        return;
    }
    let body = plan(world.movies.id, &[("Locked (2020)/Locked (2020).mkv", 10)], false);
    let refused = world.post_json("/library-upload/sessions", Some(&admin()), &body).await;
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text());
    let detail = refused.json()["detail"].as_str().unwrap().to_string();
    assert!(
        detail.starts_with(&format!("The server has no permission to write {} (owned by ", locked.display())),
        "{detail}",
    );
    assert!(detail.ends_with("Fix the ownership or permissions of that folder on the server."), "{detail}");
    assert_eq!(world.value::<i64>("select count(*) from upload_session").await, 0);
    world.close().await;
}

#[tokio::test]
async fn a_bucket_takes_the_parts_in_any_order_but_only_on_the_grid() {
    let Some(world) = World::create().await else { return };
    let bucket = world.s3_directory("cloud", "films", world.library).await;
    let all = world.get("/library-upload/directories", Some(&admin())).await.json();
    let option = all.as_array().unwrap().iter().find(|d| d["name"] == "cloud").unwrap().clone();
    assert_eq!((option["storageKind"].clone(), option["nodeName"].clone()), (json!("S3"), json!("test-node")));
    assert!(option.get("freeBytes").is_none());

    let (session, file) = session(&world, bucket.id, "Cloud (2022).mkv", 10, false).await;
    // Off the grid, or a part that is not whole.
    assert_eq!(chunk(&world, &session, &file, 2, b"cdef").await.status, StatusCode::BAD_REQUEST);
    assert_eq!(chunk(&world, &session, &file, 0, b"ab").await.status, StatusCode::BAD_REQUEST);
    assert_eq!(chunk(&world, &session, &file, 8, b"ij").await.json()["receivedBytes"], 2);
    assert_eq!(chunk(&world, &session, &file, 0, b"abcd").await.json()["receivedBytes"], 6);
    assert_eq!(state(&world, &session).await["files"][0]["completedParts"], json!([1, 3]));
    let early = complete(&world, &session, &file).await;
    assert_eq!((early.status, early.json()["receivedBytes"].as_i64()), (StatusCode::CONFLICT, Some(6)));
    // A part sent again replaces itself.
    assert_eq!(chunk(&world, &session, &file, 0, b"ABCD").await.json()["receivedBytes"], 6);
    assert_eq!(chunk(&world, &session, &file, 4, b"efgh").await.json()["receivedBytes"], 10);
    assert_eq!(complete(&world, &session, &file).await.json()["status"], "COMPLETED");
    assert_eq!(world.s3.content("films/Cloud (2022).mkv").unwrap(), b"ABCDefghij");
    assert!(world.s3.pending_uploads().is_empty());
    let sent = world.sent();
    let scan: FileScanRequestedData = sent[0].as_message().unwrap();
    assert_eq!(scan.path.as_deref(), Some("s3://media/films/Cloud (2022).mkv"));
    world.close().await;
}

#[tokio::test]
async fn only_an_admin_principal_with_a_role_of_its_own_counts() {
    let Some(world) = World::create().await else { return };
    let node = principal("node", &[ister_web::principal::Role::Node]);
    assert_eq!(world.get("/library-upload/directories", Some(&node)).await.status, StatusCode::FORBIDDEN);
    world.close().await;
}
