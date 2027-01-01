mod common;

use common::{Api, admin, api, user};
use lapin::options::{BasicGetOptions, QueueDeclareOptions, QueueDeleteOptions};
use lapin::types::FieldTable;
use serde_json::{Value, json};
use uuid::Uuid;

const STAMP: &str = "gen_random_uuid(), now(), now()";

async fn id(api: &Api, insert: &str, binds: &[Uuid]) -> Uuid {
    let mut query = sqlx::query_scalar(sqlx::AssertSqlSafe(insert.replace("STAMP", STAMP)));
    for bind in binds {
        query = query.bind(*bind);
    }
    query.fetch_one(&api.db.pool).await.unwrap()
}

async fn declare(api: &Api, queue: &str) {
    let channel = api.broker.channel().await.unwrap();
    let options = QueueDeclareOptions { durable: true, ..Default::default() };
    channel.queue_declare(queue.into(), options, FieldTable::default()).await.unwrap();
}

/// Every message waiting in a queue that mentions `needle`; the others are thrown away, which
/// is fine for queues only tests publish to.
async fn messages_about(api: &Api, queue: &str, needle: &str) -> Vec<Value> {
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let channel = api.broker.channel().await.unwrap();
    let mut found = Vec::new();
    while let Some(message) = channel.basic_get(queue.into(), BasicGetOptions { no_ack: true }).await.unwrap() {
        let body = String::from_utf8_lossy(&message.delivery.data).into_owned();
        if body.contains(needle) {
            found.push(serde_json::from_str(&body).unwrap());
        }
    }
    found
}

async fn delete(api: &Api, queue: &str) {
    let channel = api.broker.channel().await.unwrap();
    channel.queue_delete(queue.into(), QueueDeleteOptions::default()).await.unwrap();
}

#[tokio::test]
async fn a_scan_is_requested_per_library_directory() {
    if std::env::var("ISTER_TEST_AMQP").is_err() {
        return;
    }
    let Some(api) = api().await else { return };
    let library = id(&api, "insert into library_entity (id, date_created, date_updated, name, library_type) values (STAMP, 'Films', 'MOVIE') returning id", &[]).await;
    let node = id(&api, "insert into node_entity (id, date_created, date_updated, name, url) values (STAMP, 'a', 'http://a') returning id", &[]).await;
    let name = format!("films-{}", Uuid::new_v4().simple());
    let directory = id(
        &api,
        &format!("insert into directory_entity (id, date_created, date_updated, name, path, directory_type, library_entity_id, node_entity_id) values (STAMP, '{name}', '/media/films', 'LIBRARY', $1, $2) returning id"),
        &[library, node],
    )
    .await;
    id(&api, "insert into directory_entity (id, date_created, date_updated, name, path, directory_type, node_entity_id) values (STAMP, 'a-cache', '/cache', 'CACHE', $1) returning id", &[node]).await;
    let queue = format!("app.ister.server.NewDirectoriesScanRequested.{name}");
    declare(&api, &queue).await;

    let boss = admin("boss");
    assert_eq!(api.refusal("mutation { scanLibraries }", Some(&user("u"))).await, "FORBIDDEN");
    let unknown = format!("mutation {{ scanLibraries(libraryId: \"{}\") }}", Uuid::new_v4());
    assert_eq!(api.refusal(&unknown, Some(&boss)).await, "NOT_FOUND");
    let one = format!("mutation {{ scanLibraries(libraryId: \"{library}\") }}");
    assert_eq!(api.data(&one, Some(&boss)).await, json!({"scanLibraries": true}));

    let requests = messages_about(&api, &queue, &directory.to_string()).await;
    assert_eq!(
        requests,
        vec![json!({"version": 0, "eventType": "NEW_DIRECTORIES_SCAN_REQUEST", "directoryEntityUUID": directory.to_string()})]
    );
    delete(&api, &queue).await;
    api.db.close().await;
}

#[tokio::test]
async fn an_event_is_published_again_for_the_rows_that_exist() {
    if std::env::var("ISTER_TEST_AMQP").is_err() {
        return;
    }
    let Some(api) = api().await else { return };
    let library = id(&api, "insert into library_entity (id, date_created, date_updated, name, library_type) values (STAMP, 'Shows', 'SHOW') returning id", &[]).await;
    let node = id(&api, "insert into node_entity (id, date_created, date_updated, name, url) values (STAMP, 'a', 'http://a') returning id", &[]).await;
    let name = format!("shows-{}", Uuid::new_v4().simple());
    let directory = id(
        &api,
        &format!("insert into directory_entity (id, date_created, date_updated, name, path, directory_type, library_entity_id, node_entity_id) values (STAMP, '{name}', '/media/shows', 'LIBRARY', $1, $2) returning id"),
        &[library, node],
    )
    .await;
    let show = id(&api, "insert into show_entity (id, date_created, date_updated, library_entity_id, name, release_year) values (STAMP, $1, 'Harbour', 2020) returning id", &[library]).await;
    let season = id(&api, "insert into season_entity (id, date_created, date_updated, show_entity_id, number) values (STAMP, $1, 1) returning id", &[show]).await;
    let empty_season = id(&api, "insert into season_entity (id, date_created, date_updated, show_entity_id, number) values (STAMP, $1, 2) returning id", &[show]).await;
    let episode = id(&api, "insert into episode_entity (id, date_created, date_updated, show_entity_id, season_entity_id, number) values (STAMP, $1, $2, 1) returning id", &[show, season]).await;
    let file = id(
        &api,
        "insert into media_file_entity (id, date_created, date_updated, directory_entity_id, path, size, episode_entity_id) values (STAMP, $1, '/media/shows/Harbour/s01e01.mkv', 10, $2) returning id",
        &[directory, episode],
    )
    .await;
    let (show_queue, segments_queue, file_queue) = (
        "app.ister.server.ShowFound".to_string(),
        format!("app.ister.server.DetectSegments.{name}"),
        format!("app.ister.server.MediaFileFound.{name}"),
    );
    for queue in [&show_queue, &segments_queue, &file_queue] {
        declare(&api, queue).await;
    }
    let boss = admin("boss");
    let run = |event: &str, ids: Vec<Uuid>| {
        let ids: Vec<String> = ids.iter().map(|id| format!("\"{id}\"")).collect();
        format!("mutation {{ republishEvent(eventType: {event}, ids: [{}]) {{ published notFound unsupported }} }}", ids.join(","))
    };
    assert_eq!(api.refusal(&run("SHOW_FOUND", vec![show]), Some(&user("u"))).await, "FORBIDDEN");

    let gone = Uuid::new_v4();
    let shows = api.data(&run("SHOW_FOUND", vec![show, gone, show]), Some(&boss)).await;
    assert_eq!(shows["republishEvent"], json!({"published": 1, "notFound": [gone.to_string()], "unsupported": []}));
    assert_eq!(messages_about(&api, &show_queue, &show.to_string()).await.len(), 1);

    let seasons = api.data(&run("DETECT_SEGMENTS", vec![season, empty_season]), Some(&boss)).await;
    assert_eq!(seasons["republishEvent"], json!({"published": 1, "notFound": [], "unsupported": [empty_season.to_string()]}));
    assert_eq!(
        messages_about(&api, &segments_queue, &season.to_string()).await,
        vec![json!({
            "version": 0, "eventType": "DETECT_SEGMENTS",
            "seasonEntityUUID": season.to_string(), "directoryEntityUUID": directory.to_string()
        })]
    );

    let files = api.data(&run("MEDIA_FILE_FOUND", vec![file]), Some(&boss)).await;
    assert_eq!(files["republishEvent"]["published"], 1);
    assert_eq!(messages_about(&api, &file_queue, "s01e01.mkv").await.len(), 1);

    let many: Vec<Uuid> = (0..1001).map(|_| Uuid::new_v4()).collect();
    let answer = api.run(&run("MOVIE_FOUND", many), Some(&boss)).await;
    assert_eq!(answer["errors"][0]["message"], "At most 1000 ids per call, got 1001");
    assert_eq!(answer["errors"][0]["extensions"]["classification"], "BAD_REQUEST");

    for queue in [&segments_queue, &file_queue] {
        delete(&api, queue).await;
    }
    api.db.close().await;
}

#[tokio::test]
async fn a_refresh_asks_for_what_is_missing_or_wipes_one_library() {
    if std::env::var("ISTER_TEST_AMQP").is_err() {
        return;
    }
    let Some(api) = api().await else { return };
    let library = id(&api, "insert into library_entity (id, date_created, date_updated, name, library_type) values (STAMP, 'Films', 'MOVIE') returning id", &[]).await;
    let node = id(&api, "insert into node_entity (id, date_created, date_updated, name, url) values (STAMP, 'a', 'http://a') returning id", &[]).await;
    let name = format!("films-{}", Uuid::new_v4().simple());
    let directory = id(
        &api,
        &format!("insert into directory_entity (id, date_created, date_updated, name, path, directory_type, library_entity_id, node_entity_id) values (STAMP, '{name}', '/media/films', 'LIBRARY', $1, $2) returning id"),
        &[library, node],
    )
    .await;
    let images = format!("app.ister.server.UpdateImagesRequested.{name}");
    let (backfill, analyze) = ("app.ister.server.MetadataBackfillRequested", "app.ister.server.AnalyzeData");
    for queue in [images.as_str(), backfill, analyze] {
        declare(&api, queue).await;
    }
    let boss = admin("boss");
    assert_eq!(api.refusal("mutation { refreshMetadata(mode: MISSING) }", Some(&user("u"))).await, "FORBIDDEN");
    let answer = api.run("mutation { refreshMetadata(mode: FORCE) }", Some(&boss)).await;
    assert_eq!(
        answer["errors"][0]["message"],
        "FORCE requires libraryId: a full-cluster wipe must be requested per library"
    );

    let missing = format!("mutation {{ refreshMetadata(mode: MISSING, libraryId: \"{library}\") }}");
    assert_eq!(api.data(&missing, Some(&boss)).await, json!({"refreshMetadata": true}));
    let sweeps = messages_about(&api, &images, &directory.to_string()).await;
    assert_eq!(sweeps.len(), 1);
    assert_eq!(sweeps[0]["eventType"], "UPDATE_IMAGES_REQUESTED");
    assert_eq!(sweeps[0]["directoryName"], name);
    let backfills = messages_about(&api, backfill, &library.to_string()).await;
    assert_eq!(backfills.len(), 1);
    assert_eq!(backfills[0]["eventType"], "METADATA_BACKFILL_REQUESTED");

    let force = format!("mutation {{ refreshMetadata(mode: FORCE, libraryId: \"{library}\") }}");
    assert_eq!(api.data(&force, Some(&boss)).await, json!({"refreshMetadata": true}));
    let movie = Uuid::new_v4();
    let one = format!("mutation {{ refreshMovie(movieId: \"{movie}\") }}");
    assert_eq!(api.data(&one, Some(&boss)).await, json!({"refreshMovie": true}));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let channel = api.broker.channel().await.unwrap();
    let mut analyses = Vec::new();
    while let Some(message) = channel.basic_get(analyze.into(), BasicGetOptions { no_ack: true }).await.unwrap() {
        let body: Value = serde_json::from_slice(&message.delivery.data).unwrap();
        if body["libraryId"] == library.to_string() || body["movieId"] == movie.to_string() {
            analyses.push(body);
        }
    }
    assert_eq!(analyses.len(), 2);
    assert!(analyses.iter().all(|analysis| analysis["eventType"] == "ANALYZE_DATA"));
    delete(&api, &images).await;
    api.db.close().await;
}
