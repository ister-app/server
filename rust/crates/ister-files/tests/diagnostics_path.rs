//! "Why is this file not (properly) in the library", asked over the route, and the start of
//! the missing-files check.

#[path = "upload_support/mod.rs"]
mod support;

use std::sync::Arc;

use axum::http::StatusCode;
use ister_core::messaging::{Broker, DeadLetters, MessageSender};
use ister_db::rows::Directory;
use ister_disk::upkeep::missing_files::MissingFilesCheck;
use ister_files::diagnostics::{self, Diagnostics};
use serde_json::{Value, json};
use support::{World, admin, user};
use uuid::Uuid;

/// A show library with one season on the disk and one episode in the database.
struct Shows {
    directory: Directory,
    episode: Uuid,
    media_file: Uuid,
    /// The stored path of the episode's file.
    path: String,
}

async fn shows(world: &World) -> Shows {
    let library = world.library("Shows", "SHOW").await;
    let directory = world.local_directory("shows", library).await;
    let (show, season, episode) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    world
        .execute(&format!(
            "insert into show_entity (id, date_created, date_updated, library_entity_id, name, release_year)
             values ('{show}', now(), now(), '{library}', 'Harbour', 2015)"
        ))
        .await;
    world
        .execute(&format!(
            "insert into season_entity (id, date_created, date_updated, show_entity_id, number)
             values ('{season}', now(), now(), '{show}', 3)"
        ))
        .await;
    world
        .execute(&format!(
            "insert into episode_entity (id, date_created, date_updated, show_entity_id, season_entity_id, number)
             values ('{episode}', now(), now(), '{show}', '{season}', 1)"
        ))
        .await;
    let folder = format!("{}/Harbour (2015)/Season 03", directory.path);
    std::fs::create_dir_all(&folder).unwrap();
    let path = format!("{folder}/s03e01.mkv");
    std::fs::write(&path, b"0123456789").unwrap();
    std::fs::write(format!("{folder}/readme.pdf"), b"x").unwrap();
    let media_file = world.media_file(&directory, &path, None, 10).await;
    world
        .execute(&format!(
            "update media_file_entity set episode_entity_id = '{episode}', duration_in_milliseconds = 1500
             where id = '{media_file}'"
        ))
        .await;
    world
        .execute(&format!(
            "insert into media_file_stream_entity
               (id, date_created, date_updated, media_file_entity_id, stream_index, codec_name, codec_type, width,
                height, path)
             values (gen_random_uuid(), now(), now(), '{media_file}', 0, 'h264', 'VIDEO', 0, 0, '')"
        ))
        .await;
    for (language, title, description) in [("eng", "The Quay", "'A ship comes in.'"), ("nld", "De Kade", "null")] {
        world
            .execute(&format!(
                "insert into metadata_entity
                   (id, date_created, date_updated, episode_entity_id, language, title, description, source, source_uri)
                 values (gen_random_uuid(), now(), now(), '{episode}', '{language}', '{title}', {description},
                         'TMDB', 'tmdb://1')"
            ))
            .await;
    }
    world.image("BACKGROUND", &format!("episode_entity_id = '{episode}'")).await;
    world.image("BACKGROUND", &format!("episode_entity_id = '{episode}'")).await;
    world.image("COVER", &format!("episode_entity_id = '{episode}'")).await;
    Shows { directory, episode, media_file, path }
}

async fn diagnose(world: &World, query: &str) -> Value {
    let answer = world.get(&format!("/admin/diagnostics/path?{query}"), Some(&admin())).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    answer.json()
}

fn encoded(path: &str) -> String {
    path.replace('%', "%25").replace(' ', "%20").replace('(', "%28").replace(')', "%29")
}

#[tokio::test]
async fn an_episode_that_exists_is_picked_up_and_its_path_is_read() {
    let Some(world) = World::create().await else { return };
    let shows = shows(&world).await;
    let seen = diagnose(&world, &format!("path={}", encoded(&shows.path))).await;
    assert_eq!(seen["directoryId"], json!(shows.directory.id));
    assert_eq!(seen["directoryName"], "shows");
    assert_eq!(seen["libraryType"], "SHOW");
    assert_eq!(seen["storageKind"], "LOCAL");
    assert_eq!(seen["path"], json!(shows.path));
    assert_eq!(seen["relativePath"], "Harbour (2015)/Season 03/s03e01.mkv");
    assert_eq!((seen["answeredBy"].clone(), seen["servingNode"].clone()), (json!("test-node"), json!("test-node")));
    assert_eq!(seen["storageChecked"], true);
    assert_eq!((seen["file"]["exists"].clone(), seen["file"]["directory"].clone()), (json!(true), json!(false)));
    assert_eq!(seen["file"]["size"], 10);
    assert!(seen["file"]["lastModified"].is_string());
    assert_eq!(seen["scan"]["outcome"], "PICKED_UP");
    assert_eq!(seen["scan"]["scanners"], json!(["MediaFileScanner"]));
    assert_eq!(seen["scan"]["recognition"]["season"], 3);
    assert_eq!(seen["scan"]["recognition"]["episodes"], json!([1]));
    assert!(seen["scan"].get("prunedAt").is_none());
    let row = &seen["rows"]["mediaFile"];
    assert_eq!(row["id"], json!(shows.media_file));
    assert_eq!(
        (row["size"].as_i64(), row["durationInMilliseconds"].as_i64(), row["streams"].as_i64()),
        (Some(10), Some(1500), Some(1)),
    );
    assert!(seen["rows"].get("image").is_none());
    assert_eq!((seen["item"]["type"].clone(), seen["item"]["id"].clone()), (json!("EPISODE"), json!(shows.episode)));
    assert_eq!(
        seen["item"]["metadata"],
        json!([
            {"language": "eng", "title": "The Quay", "description": true, "source": "TMDB", "sourceUri": "tmdb://1"},
            {"language": "nld", "title": "De Kade", "description": false, "source": "TMDB", "sourceUri": "tmdb://1"},
        ])
    );
    assert_eq!(seen["item"]["images"], json!([{"type": "BACKGROUND", "count": 2}, {"type": "COVER", "count": 1}]));
    assert_eq!(seen["deadLetters"], json!([]));

    // The same by the id of the media file, and relative to the directory.
    let by_id = diagnose(&world, &format!("mediaFileId={}", shows.media_file)).await;
    assert_eq!(by_id, seen);
    let relative = format!("directoryId={}&path=Harbour%20(2015)/Season%2003/s03e01.mkv", shows.directory.id);
    assert_eq!(diagnose(&world, &relative).await, seen);
    world.close().await;
}

#[tokio::test]
async fn what_the_scan_does_not_take_says_why() {
    let Some(world) = World::create().await else { return };
    let shows = shows(&world).await;
    let root = &shows.directory.path;
    // A file no scanner takes.
    let pdf = diagnose(
        &world,
        &format!("path={}", encoded(&format!("{root}/Harbour (2015)/Season 03/readme.pdf"))),
    ).await;
    assert_eq!(pdf["scan"], json!({"outcome": "UNSUPPORTED_FILE"}));
    assert!(pdf.get("rows").is_none() && pdf.get("item").is_none());
    // A file that is not there: the scan would take it, the storage does not have it.
    let gone = diagnose(
        &world,
        &format!("path={}", encoded(&format!("{root}/Harbour (2015)/Season 03/s03e02.mkv"))),
    ).await;
    assert_eq!(gone["file"], json!({"exists": false, "directory": false, "size": null, "lastModified": null}));
    assert_eq!(gone["scan"]["outcome"], "PICKED_UP");
    // A file below a folder the scan skips names that folder.
    std::fs::create_dir_all(format!("{root}/Harbour/Season 01")).unwrap();
    let below = diagnose(&world, &format!("path={}", encoded(&format!("{root}/Harbour/Season 01/s01e01.mkv")))).await;
    assert_eq!(below["scan"], json!({"outcome": "FOLDER_NOT_SCANNED", "prunedAt": "Harbour"}));
    // A folder itself is judged by the pruning.
    let skipped = diagnose(&world, &format!("path={}", encoded(&format!("{root}/Harbour")))).await;
    assert_eq!(skipped["file"], json!({"exists": true, "directory": true, "size": null, "lastModified": null}));
    assert_eq!(skipped["scan"], json!({"outcome": "FOLDER_NOT_SCANNED", "prunedAt": "Harbour"}));
    let scanned = diagnose(&world, &format!("path={}", encoded(&format!("{root}/Harbour (2015)")))).await;
    assert_eq!(scanned["scan"], json!({"outcome": "FOLDER_SCANNED"}));
    // An image row says what it is artwork of.
    let cover = format!("{root}/Harbour (2015)/cover.jpg");
    let image = world.image(
        "COVER",
        &format!("episode_entity_id = '{}', source = 'LOCAL_FILE', blur_hash = 'abc'", shows.episode),
    ).await;
    world
        .execute(&format!(
            "update image_entity set path = '{cover}', directory_entity_id = '{}' where id = '{image}'",
            shows.directory.id
        ))
        .await;
    let artwork = diagnose(&world, &format!("path={}", encoded(&cover))).await;
    assert_eq!(
        artwork["rows"],
        json!({"image": {"id": image, "type": "COVER", "source": "LOCAL_FILE", "blurHash": true,
                         "ownerType": "EPISODE", "ownerId": shows.episode}})
    );
    world.close().await;
}

#[tokio::test]
async fn another_node_answers_from_the_database_and_points_at_the_serving_node() {
    let Some(world) = World::create().await else { return };
    let remote = world.remote_directory("remote", world.library).await;
    let movie = world.movie("Far", 2020).await;
    let path = format!("{}/Far (2020).mkv", remote.path);
    world.media_file(&remote, &path, Some(movie), 77).await;
    let seen = diagnose(&world, &format!("path={}", encoded(&path))).await;
    assert_eq!(seen["storageChecked"], false);
    assert!(seen.get("file").is_none());
    assert_eq!(
        (seen["servingNode"].clone(), seen["servingNodeUrl"].clone()),
        (json!("node-b"), json!("http://node-b:8080/api")),
    );
    assert_eq!(seen["answeredBy"], "test-node");
    assert_eq!(seen["scan"]["outcome"], "PICKED_UP");
    assert_eq!(seen["rows"]["mediaFile"]["size"], 77);
    assert_eq!(seen["item"], json!({"type": "MOVIE", "id": movie, "metadata": [], "images": []}));
    world.close().await;
}

#[tokio::test]
async fn the_directory_of_a_path_is_the_one_with_the_longest_matching_root() {
    let Some(world) = World::create().await else { return };
    let kids = world.library("Kids", "MOVIE").await;
    let inner = world.local_directory("movies/kids", kids).await;
    let inside = diagnose(&world, &format!("path={}", encoded(&format!("{}/Small (2020).mkv", inner.path)))).await;
    assert_eq!(inside["directoryId"], json!(inner.id));
    let outside = diagnose(
        &world,
        &format!("path={}", encoded(&format!("{}/Big (2020).mkv", world.movies.path))),
    ).await;
    assert_eq!(outside["directoryId"], json!(world.movies.id));

    let get = |query: String| {
        let world = &world;
        async move { world.get(&format!("/admin/diagnostics/path?{query}"), Some(&admin())).await }
    };
    let nowhere = get("path=/etc/passwd".to_string()).await;
    assert_eq!(nowhere.status, StatusCode::BAD_REQUEST);
    assert_eq!(nowhere.json()["detail"], "No library directory holds /etc/passwd");
    // A relative path may not climb out of the directory.
    let climbing = get(format!("directoryId={}&path=../evil.mkv", world.movies.id)).await;
    assert_eq!(climbing.status, StatusCode::BAD_REQUEST);
    let pathless = get(String::new()).await;
    assert_eq!(
        (pathless.status, pathless.json()["detail"].clone()),
        (StatusCode::BAD_REQUEST, json!("path is required")),
    );
    let cache: Uuid = world.value("select id from directory_entity where directory_type = 'CACHE'").await;
    assert_eq!(get(format!("directoryId={cache}&path=x.mkv")).await.status, StatusCode::BAD_REQUEST);
    let unknown = Uuid::new_v4();
    let no_directory = get(format!("directoryId={unknown}&path=x.mkv")).await;
    assert_eq!(no_directory.status, StatusCode::NOT_FOUND);
    assert_eq!(no_directory.json()["detail"], json!(format!("No directory {unknown}")));
    let no_file = get(format!("mediaFileId={unknown}")).await;
    assert_eq!(no_file.status, StatusCode::NOT_FOUND);
    assert_eq!(no_file.json()["detail"], json!(format!("No media file {unknown}")));
    assert_eq!(get("mediaFileId=what".to_string()).await.status, StatusCode::BAD_REQUEST);

    assert_eq!(world.get("/admin/diagnostics/path?path=x", None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(world.get("/admin/diagnostics/path?path=x", Some(&user("u"))).await.status, StatusCode::FORBIDDEN);
    world.close().await;
}

#[tokio::test]
async fn dead_letters_that_mention_the_path_are_reported_and_a_broken_queue_is_not() {
    use lapin::BasicProperties;
    use lapin::options::{QueueDeclareOptions, QueueDeleteOptions};
    use lapin::types::{AMQPValue, FieldTable};
    let Ok(amqp) = std::env::var("ISTER_TEST_AMQP") else { return };
    let Some(world) = World::create().await else { return };
    let path = format!("{}/Aurora \"The Film\" (2024).mkv", world.movies.path);
    let media_file = world.media_file(&world.movies, &path, None, 1).await;

    let broker = Broker::from_uri(&amqp);
    let sender = MessageSender::new(broker.clone());
    let queue = format!("test.dead.{}", Uuid::new_v4().simple());
    let channel = broker.channel().await.unwrap();
    let options = QueueDeclareOptions { durable: true, ..Default::default() };
    channel.queue_declare(queue.as_str().into(), options, FieldTable::default()).await.unwrap();
    let payloads = [
        json!({"path": path}).to_string(),
        json!({"mediaFileId": media_file}).to_string(),
        json!({"path": "/somewhere/else.mkv"}).to_string(),
    ];
    for (id, payload) in ["by-path", "by-id", "other"].into_iter().zip(&payloads) {
        let mut headers = FieldTable::default();
        headers.insert(
            "__TypeId__".into(),
            AMQPValue::LongString("app.ister.core.eventdata.MediaFileFoundData".into()),
        );
        headers.insert("x-ister-dead-letter-id".into(), AMQPValue::LongString(id.into()));
        let properties = BasicProperties::default().with_headers(headers);
        sender.publish_raw("", &queue, payload.as_bytes(), properties).await.unwrap();
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let check = MissingFilesCheck::new(world.deps.disk.clone());
    let dead_letters = DeadLetters::of_queue(broker.clone(), sender.clone(), queue.clone());
    let router = diagnostics::routes_of(
        Arc::new(Diagnostics::with(world.deps.clone(), check.clone(), Some(dead_letters))),
    );
    let ask = |router: axum::Router| {
        let query = format!("/admin/diagnostics/path?mediaFileId={media_file}");
        async move {
            use tower::ServiceExt;
            let mut request = axum::http::Request::get(query).body(axum::body::Body::empty()).unwrap();
            request.extensions_mut().insert(admin());
            let response = router.oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        }
    };
    let seen = ask(router).await;
    let ids: Vec<&str> = seen["deadLetters"].as_array().unwrap().iter().map(|l| l["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["by-path", "by-id"]);
    assert_eq!(seen["deadLetters"][0]["eventType"], "MediaFileFoundData");
    channel.queue_delete(queue.as_str().into(), QueueDeleteOptions::default()).await.unwrap();

    // A broker that cannot be reached does not hide what the database says.
    let nowhere = Broker::from_uri("amqp://127.0.0.1:1/%2F");
    let broken = DeadLetters::of_queue(nowhere.clone(), MessageSender::new(nowhere), queue);
    let router = diagnostics::routes_of(Arc::new(Diagnostics::with(world.deps.clone(), check, Some(broken))));
    let seen = ask(router).await;
    assert_eq!(seen["deadLetters"], json!([]));
    assert_eq!(seen["rows"]["mediaFile"]["id"], json!(media_file));
    world.close().await;
}

#[tokio::test]
async fn the_missing_files_check_is_started_on_the_node_that_holds_the_directory() {
    let Some(world) = World::create().await else { return };
    let gone = format!("{}/Gone (2020).mkv", world.movies.path);
    world.media_file(&world.movies, &gone, None, 1).await;
    let start = |query: String| {
        let world = &world;
        async move { world.post(&format!("/admin/diagnostics/missing-files{query}"), Some(&admin()), &[], b"").await }
    };
    let started = start(format!("?directoryId={}", world.movies.id)).await;
    assert_eq!(started.status, StatusCode::ACCEPTED, "{}", started.text());
    assert_eq!(started.json(), json!({"started": true}));
    // Its outcome is the directory's entry of the maintenance runs.
    let mut affected: Option<i64> = None;
    for _ in 0..100 {
        affected = sqlx::query_scalar(
            "select affected from maintenance_run where job = 'MISSING_FILES' and directory_name = 'movies'",
        )
            .fetch_optional(world.pool())
            .await
            .unwrap();
        if affected.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(affected, Some(1));

    let remote = world.remote_directory("remote", world.library).await;
    let elsewhere = start(format!("?directoryId={}", remote.id)).await;
    assert_eq!(elsewhere.status, StatusCode::BAD_REQUEST);
    assert!(elsewhere.json()["detail"].as_str().unwrap().contains("ask its serving node"));
    let unknown = Uuid::new_v4();
    let none = start(format!("?directoryId={unknown}")).await;
    assert_eq!(
        (none.status, none.json()["detail"].clone()),
        (StatusCode::BAD_REQUEST, json!(format!("No library directory {unknown}"))),
    );
    assert_eq!(start(String::new()).await.status, StatusCode::BAD_REQUEST);
    let path = format!("/admin/diagnostics/missing-files?directoryId={}", world.movies.id);
    assert_eq!(world.post(&path, None, &[], b"").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(world.post(&path, Some(&user("u")), &[], b"").await.status, StatusCode::FORBIDDEN);
    world.close().await;
}
