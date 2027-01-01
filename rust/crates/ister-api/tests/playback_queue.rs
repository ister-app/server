mod common;
mod playback_fixtures;

use common::{admin, api, principal, user};
use futures_util::StreamExt;
use ister_web::Role;
use ister_wire::WireMessage;
use ister_wire::enums::PlayState;
use ister_wire::messages::{FollowerStatusData, PlaybackStatusData};
use lapin::options::{BasicGetOptions, QueueDeclareOptions, QueueDeleteOptions};
use lapin::types::FieldTable;
use playback_fixtures::{Seed, eventually, listening};
use serde_json::{Value, json};
use uuid::Uuid;

const QUEUE: &str = "id currentItemId progressInMilliseconds shuffle sourceType sourceExhausted currentMediaFileId
    controlScopeOverride controlAllowedUserIds
    currentItem { id type accessible episode { id number } movie { id } track { id } chapter { id } podcastEpisode { id } }
    playQueueItems { id position type episode { number } }";

fn numbers(items: &Value) -> Vec<i64> {
    items.as_array().unwrap().iter().map(|item| item["episode"]["number"].as_i64().unwrap()).collect()
}

#[tokio::test]
async fn a_queue_is_made_and_read_as_a_window_around_its_current_item() {
    let Some(api) = api().await else { return };
    let seed = Seed::of(&api);
    let library = seed.library("SHOW", true).await;
    let (show, episodes) = seed.show(library, "Seinfeld", 30).await;
    let me = user("me");
    let create = format!(
        "mutation {{ createPlayQueue(input: {{sourceType: SHOW, sourceId: \"{show}\", startId: \"{}\"}}) {{ {QUEUE} }} }}",
        episodes[14]
    );
    assert_eq!(api.refusal(&create, None).await, "UNAUTHORIZED");
    assert_eq!(api.refusal(&create, Some(&principal("n", &[Role::Node]))).await, "FORBIDDEN");

    let created = api.data(&create, Some(&me)).await["createPlayQueue"].clone();
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["currentItem"]["episode"], json!({"id": episodes[14].to_string(), "number": 15}));
    assert_eq!(created["currentItem"]["type"], "EPISODE");
    assert_eq!(created["currentItem"]["accessible"], true);
    assert_eq!(created["currentItem"]["movie"], Value::Null);
    assert_eq!(created["currentItem"]["track"], Value::Null);
    assert_eq!(created["currentItem"]["chapter"], Value::Null);
    assert_eq!(created["currentItem"]["podcastEpisode"], Value::Null);
    assert_eq!(created["currentItemId"], created["currentItem"]["id"]);
    assert_eq!(created["progressInMilliseconds"], 0);
    assert_eq!(created["shuffle"], false);
    assert_eq!(created["sourceType"], "SHOW");
    assert_eq!(created["sourceExhausted"], true);
    assert_eq!(created["controlScopeOverride"], Value::Null);
    assert_eq!(created["controlAllowedUserIds"], json!([]));
    // Ten before the current item, the item itself, ten after it.
    assert_eq!(numbers(&created["playQueueItems"]), (5..=25).collect::<Vec<i64>>());

    let get = format!("{{ getPlayQueue(id: \"{id}\") {{ {QUEUE} }} }}");
    assert_eq!(api.data(&get, Some(&me)).await["getPlayQueue"], created);
    // Somebody else's queue is no queue, and so is one that does not exist.
    assert_eq!(api.data(&get, Some(&user("other"))).await["getPlayQueue"], Value::Null);
    let missing = format!("{{ getPlayQueue(id: \"{}\") {{ id }} }}", Uuid::new_v4());
    assert_eq!(api.data(&missing, Some(&me)).await["getPlayQueue"], Value::Null);
    assert_eq!(api.refusal(&get, None).await, "UNAUTHORIZED");

    // Near the ends the window is cut off; without a current item it is the first 21.
    for (current, expected) in [(Some(2), (1..=13).collect::<Vec<i64>>()), (Some(28), (19..=30).collect()), (None, (1..=21).collect())] {
        let item: Option<Uuid> = match current {
            Some(index) => sqlx::query_scalar(
                "select id from play_queue_item_entity where play_queue_entity_id = $1 and episode_entity_id = $2",
            )
            .bind(Uuid::parse_str(&id).unwrap())
            .bind(episodes[index])
            .fetch_one(&api.db.pool)
            .await
            .unwrap(),
            None => None,
        };
        sqlx::query("update play_queue_entity set current_item = $2 where id = $1")
            .bind(Uuid::parse_str(&id).unwrap())
            .bind(item)
            .execute(&api.db.pool)
            .await
            .unwrap();
        let read = api.data(&get, Some(&me)).await["getPlayQueue"].clone();
        assert_eq!(numbers(&read["playQueueItems"]), expected);
        assert_eq!(read["currentItem"].is_null(), current.is_none());
    }
    // A current item that is not in the queue counts as none.
    sqlx::query("update play_queue_entity set current_item = $2 where id = $1")
        .bind(Uuid::parse_str(&id).unwrap())
        .bind(Uuid::new_v4())
        .execute(&api.db.pool)
        .await
        .unwrap();
    let read = api.data(&get, Some(&me)).await["getPlayQueue"].clone();
    assert_eq!(read["currentItem"], Value::Null);
    assert_eq!(numbers(&read["playQueueItems"]).len(), 21);

    // A refusal of the service reads as a bad request with its reason.
    let answer = api
        .run(&format!("mutation {{ createPlayQueue(input: {{sourceType: LIBRARY, sourceId: \"{library}\"}}) {{ id }} }}"), Some(&me))
        .await;
    assert_eq!(answer["errors"][0]["extensions"]["classification"], "BAD_REQUEST", "{answer}");
    let answer = api.run("mutation { createPlayQueue(input: {sourceType: SHOW, sourceId: \"nonsense\"}) { id } }", Some(&me)).await;
    assert_eq!(answer["errors"][0]["message"], "Invalid argument", "{answer}");
    api.db.close().await;
}

#[tokio::test]
async fn an_item_of_a_library_the_viewer_may_not_see_is_marked_not_left_out() {
    let Some(api) = api().await else { return };
    let seed = Seed::of(&api);
    let open = seed.library("MUSIC", true).await;
    let closed = seed.library("MOVIE", false).await;
    let (_, album, _) = seed.album(open, "Blue", 2).await;
    let film = seed.movie(closed, "Heat").await;
    let (owner, viewer, boss) = (user("owner"), user("viewer"), admin("boss"));
    let owner_id = api.user_id(&owner).await;
    let created = api
        .data(&format!("mutation {{ createPlayQueue(input: {{sourceType: ALBUM, sourceId: \"{album}\"}}) {{ id }} }}"), Some(&owner))
        .await;
    let id = Uuid::parse_str(created["createPlayQueue"]["id"].as_str().unwrap()).unwrap();
    for (kind, movie, position) in [("MOVIE", Some(film), 5000), ("MOVIE", None, 6000)] {
        sqlx::query(
            "insert into play_queue_item_entity (id, date_created, date_updated, play_queue_entity_id, position, type, movie_entity_id)
             values (gen_random_uuid(), now(), now(), $1, $2, $3, $4)",
        )
        .bind(id)
        .bind(sqlx::types::BigDecimal::from(position))
        .bind(kind)
        .bind(movie)
        .execute(&api.db.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "insert into user_sharing_settings (id, date_created, date_updated, user_entity_id, now_playing_scope, control_scope)
         values (gen_random_uuid(), now(), now(), $1, 'EVERYONE', 'EVERYONE')",
    )
    .bind(owner_id)
    .execute(&api.db.pool)
    .await
    .unwrap();
    let get = format!("{{ getPlayQueue(id: \"{id}\") {{ playQueueItems {{ type accessible movie {{ name }} track {{ number }} }} }} }}");
    let flags = |queue: &Value| -> Vec<bool> {
        queue["getPlayQueue"]["playQueueItems"].as_array().unwrap().iter().map(|item| item["accessible"].as_bool().unwrap()).collect()
    };
    // Whoever may steer the session reads its queue: every item is there, the film marked.
    let seen = api.data(&get, Some(&viewer)).await;
    assert_eq!(flags(&seen), [true, true, false, true]);
    assert_eq!(seen["getPlayQueue"]["playQueueItems"][2]["movie"]["name"], "Heat");
    assert_eq!(seen["getPlayQueue"]["playQueueItems"][0]["track"]["number"], 1);
    assert_eq!(flags(&api.data(&get, Some(&owner)).await), [true, true, false, true]);
    assert_eq!(flags(&api.data(&get, Some(&boss)).await), [true, true, true, true]);
    api.db.close().await;
}

#[tokio::test]
async fn a_heartbeat_writes_progress_and_tells_the_cluster_what_plays() {
    let Some(api) = api().await else { return };
    let Some(listener) = listening(&api).await else {
        api.db.close().await;
        return;
    };
    let seed = Seed::of(&api);
    let library = seed.library("MOVIE", true).await;
    let directory = seed.directory().await;
    let film = seed.movie(library, "Heat").await;
    // The client opened the second, longer version.
    let (short, long) = (Uuid::from_u128(1), Uuid::from_u128(2));
    seed.media_file(directory, short, "movie_entity_id", film, 100_000).await;
    seed.media_file(directory, long, "movie_entity_id", film, 170_000).await;
    seed.image(directory, "movie_entity_id", film, "BACKGROUND", None).await;
    seed.image(directory, "movie_entity_id", film, "COVER", Some("TMDB")).await;
    let cover = seed.image(directory, "movie_entity_id", film, "COVER", Some("LOCAL_FILE")).await;
    let me = user("me");
    let my_id = api.user_id(&me).await;
    let device = Uuid::new_v4();
    let registered = api
        .data(&format!("mutation {{ registerDevice(deviceId: \"{device}\", name: \"Living room\", platform: ANDROID_TV) {{ online }} }}"), Some(&me))
        .await;
    assert_eq!(registered["registerDevice"]["online"], true);

    let created = api
        .data(&format!("mutation {{ createPlayQueue(input: {{sourceType: MOVIE, sourceId: \"{film}\"}}) {{ id currentItemId }} }}"), Some(&me))
        .await["createPlayQueue"]
        .clone();
    let (queue, item) = (created["id"].as_str().unwrap(), created["currentItemId"].as_str().unwrap());
    let queue_id = Uuid::parse_str(queue).unwrap();
    // Somebody listens along: their watch status is written with the owner's.
    let follower = api.user_id(&user("guest")).await;
    let following = FollowerStatusData {
        play_queue_id: Some(queue_id),
        device_id: Some("tv".into()),
        user_id: Some(follower),
        active: true,
        ..Default::default()
    };
    api.app.status.accept(FollowerStatusData::TYPE_ID, &following.to_body()).unwrap();

    let update = format!(
        "mutation {{ updatePlayQueue(id: \"{queue}\", progressInMilliseconds: 61000, playQueueItemId: \"{item}\",
            streamSettings: {{direct: true, transcode: false, subtitleFormat: SRT, mediaFileId: \"{long}\"}},
            playState: PAUSED, deviceId: \"{device}\", anchorPositionMs: 61000, anchorServerTimeMs: 1800000000123.0,
            repeatMode: ALL, volume: 150) {{ id progressInMilliseconds currentMediaFileId currentItem {{ movie {{ name }} }} }} }}"
    );
    assert_eq!(api.refusal(&update, None).await, "UNAUTHORIZED");
    assert_eq!(api.refusal(&update, Some(&user("other"))).await, "FORBIDDEN");
    let updated = api.data(&update, Some(&me)).await["updatePlayQueue"].clone();
    assert_eq!(
        updated,
        json!({"id": queue, "progressInMilliseconds": 61000, "currentMediaFileId": long.to_string(),
               "currentItem": {"movie": {"name": "Heat"}}})
    );
    let session = eventually(|| api.app.status.sessions.find(queue_id)).await;
    assert_eq!(session.user_id, Some(my_id));
    assert_eq!(session.user_external_id.as_deref(), Some("me"));
    assert_eq!(session.user_name.as_deref(), Some("Name of me"));
    assert_eq!(session.play_queue_item_id, Some(Uuid::parse_str(item).unwrap()));
    assert_eq!(session.media_type, Some(ister_wire::enums::MediaType::Movie));
    assert_eq!(session.media_id, Some(film));
    assert_eq!(session.title.as_deref(), Some("Heat"));
    assert_eq!(session.duration_in_milliseconds, Some(170_000));
    assert_eq!(session.artwork_image_id, Some(cover));
    assert_eq!(session.progress_in_milliseconds, 61000);
    assert_eq!(session.play_state, Some(PlayState::Paused));
    assert_eq!(session.device_id, Some(device));
    assert_eq!(session.device_name.as_deref(), Some("Living room"));
    assert_eq!(session.anchor_position_ms, Some(61000));
    assert_eq!(session.anchor_server_time_ms, Some(1_800_000_000_123));
    assert_eq!(session.repeat_mode, Some(ister_wire::enums::RepeatMode::All));
    assert_eq!(session.volume, Some(100));
    assert_eq!(session.media_file_id, Some(long));
    assert_eq!(session.control_scope_override, None);
    assert_eq!(session.control_allowed_user_ids, Some(vec![]));
    assert_eq!(session.node_name.as_deref(), Some("test-node"));
    assert!(session.timestamp.is_some());

    // Progress for the owner and for the follower, and the owner's continue-watching entry.
    let watchers: Vec<Uuid> = sqlx::query_scalar(
        "select user_entity_id from watch_status_entity where movie_entity_id = $1 and progress_in_milliseconds = 61000",
    )
    .bind(film)
    .fetch_all(&api.db.pool)
    .await
    .unwrap();
    assert_eq!(watchers.len(), 2);
    assert!(watchers.contains(&my_id) && watchers.contains(&follower));
    assert_eq!(seed.count("select count(*) from continue_watching where movie_entity_id is not null").await, 2);
    let stored: (Option<bool>, Option<String>) =
        sqlx::query_as("select stream_direct, stream_subtitle_format from play_queue_entity where id = $1")
            .bind(queue_id)
            .fetch_one(&api.db.pool)
            .await
            .unwrap();
    assert_eq!(stored, (Some(true), Some("SRT".to_string())));

    // A queue that does not exist is null, and nothing is said about it.
    let unknown = Uuid::new_v4();
    let nothing = api
        .data(&format!("mutation {{ updatePlayQueue(id: \"{unknown}\", progressInMilliseconds: 1, playQueueItemId: \"{item}\") {{ id }} }}"), Some(&me))
        .await;
    assert_eq!(nothing["updatePlayQueue"], Value::Null);

    // An allowlist override travels with the session.
    let shared = api
        .data(&format!("mutation {{ setSessionSharing(playQueueId: \"{queue}\", controlScope: ALLOWLIST, allowedUserIds: [\"{follower}\"]) }}"), Some(&me))
        .await;
    assert_eq!(shared["setSessionSharing"], true);
    api.data(&format!("mutation {{ updatePlayQueue(id: \"{queue}\", progressInMilliseconds: 62000, playQueueItemId: \"{item}\") {{ id }} }}"), Some(&me))
        .await;
    let session = eventually(|| api.app.status.sessions.find(queue_id).filter(|session| session.progress_in_milliseconds == 62000)).await;
    assert_eq!(session.control_scope_override, Some(ister_wire::enums::RemoteControlScope::Allowlist));
    assert_eq!(session.control_allowed_user_ids, Some(vec![follower]));
    assert_eq!(session.play_state, Some(PlayState::Playing));
    assert_eq!(session.volume, None);

    // Only the one who plays ends the session; ending one that is gone is fine.
    let end = format!("mutation {{ endPlayback(playQueueId: \"{queue}\") }}");
    assert_eq!(api.refusal(&end, Some(&user("other"))).await, "FORBIDDEN");
    assert_eq!(api.data(&end, Some(&me)).await["endPlayback"], true);
    eventually(|| api.app.status.sessions.find(queue_id).is_none().then_some(())).await;
    assert_eq!(api.data(&end, Some(&me)).await["endPlayback"], true);
    assert_eq!(api.refusal(&end, None).await, "UNAUTHORIZED");
    listener.abort();
    api.db.close().await;
}

#[tokio::test]
async fn a_heartbeat_names_what_plays_for_every_kind_of_item() {
    let Some(api) = api().await else { return };
    let Some(listener) = listening(&api).await else {
        api.db.close().await;
        return;
    };
    let seed = Seed::of(&api);
    let directory = seed.directory().await;
    let me = user("me");
    let shows = seed.library("SHOW", true).await;
    let music = seed.library("MUSIC", true).await;
    let books = seed.library("BOOK", true).await;
    let podcasts = seed.library("PODCAST", true).await;

    // An episode without a still shows its show's cover; its part of a file of two episodes counts.
    let (show, episodes) = seed.show(shows, "Seinfeld", 2).await;
    let file = seed.media_file(directory, Uuid::new_v4(), "episode_entity_id", episodes[0], 2_600_000).await;
    sqlx::query(
        "insert into media_file_episode_entity (id, date_created, date_updated, media_file_entity_id, episode_entity_id,
           part_number, start_in_milliseconds, duration_in_milliseconds)
         values (gen_random_uuid(), now(), now(), $1, $2, 2, 1300000, 1250000)",
    )
    .bind(file)
    .bind(episodes[1])
    .execute(&api.db.pool)
    .await
    .unwrap();
    let show_cover = seed.image(directory, "show_entity_id", show, "COVER", None).await;
    // A track with a title in its metadata and the cover of its album; one without a title.
    let (_, album, tracks) = seed.album(music, "Blue", 2).await;
    seed.metadata_title("track_entity_id", tracks[0], "All Blues").await;
    let album_cover = seed.image(directory, "album_entity_id", album, "COVER", None).await;
    seed.media_file(directory, Uuid::new_v4(), "track_entity_id", tracks[0], 0).await;
    // A chapter without a title, and a podcast episode without one or an image of its own.
    let (book, _) = seed.book(books, "Dune", None, 1).await;
    let book_cover = seed.image(directory, "book_entity_id", book, "COVER", None).await;
    let (podcast, _) = seed.podcast(podcasts, "The Daily").await;
    let podcast_cover = seed.image(directory, "podcast_entity_id", podcast, "COVER", None).await;

    struct Case {
        source: String,
        index: usize,
        title: &'static str,
        duration: Option<i64>,
        artwork: Uuid,
    }
    let cases = [
        Case { source: format!("SHOW, sourceId: \"{show}\""), index: 1, title: "Seinfeld S01E02", duration: Some(1_250_000), artwork: show_cover },
        Case { source: format!("SHOW, sourceId: \"{show}\""), index: 0, title: "Seinfeld S01E01", duration: Some(2_600_000), artwork: show_cover },
        Case { source: format!("ALBUM, sourceId: \"{album}\""), index: 0, title: "All Blues", duration: None, artwork: album_cover },
        Case { source: format!("ALBUM, sourceId: \"{album}\""), index: 1, title: "Blue – track 2", duration: None, artwork: album_cover },
        Case { source: format!("BOOK, sourceId: \"{book}\""), index: 0, title: "Dune – chapter 1", duration: None, artwork: book_cover },
        Case { source: format!("PODCAST, sourceId: \"{podcast}\""), index: 0, title: "The Daily", duration: None, artwork: podcast_cover },
    ];
    for case in cases {
        let created = api
            .data(&format!("mutation {{ createPlayQueue(input: {{sourceType: {}}}) {{ id playQueueItems {{ id }} }} }}", case.source), Some(&me))
            .await["createPlayQueue"]
            .clone();
        let queue = created["id"].as_str().unwrap();
        let item = created["playQueueItems"][case.index]["id"].as_str().unwrap();
        api.data(&format!("mutation {{ updatePlayQueue(id: \"{queue}\", progressInMilliseconds: 10, playQueueItemId: \"{item}\") {{ id }} }}"), Some(&me))
            .await;
        let session = eventually(|| api.app.status.sessions.find(Uuid::parse_str(queue).unwrap())).await;
        assert_eq!(session.title.as_deref(), Some(case.title));
        assert_eq!(session.duration_in_milliseconds, case.duration, "{}", case.title);
        assert_eq!(session.artwork_image_id, Some(case.artwork), "{}", case.title);
        assert!(session.media_id.is_some());
        assert_eq!(session.device_name, None);
    }
    listener.abort();
    api.db.close().await;
}

#[tokio::test]
async fn an_edit_of_the_queue_is_told_to_whoever_plays_it() {
    let Some(api) = api().await else { return };
    let Some(listener) = listening(&api).await else {
        api.db.close().await;
        return;
    };
    let seed = Seed::of(&api);
    let library = seed.library("MUSIC", true).await;
    let (_, album, tracks) = seed.album(library, "Blue", 3).await;
    let (_, other_album, _) = seed.album(library, "Green", 2).await;
    let me = user("me");
    let created = api
        .data(&format!("mutation {{ createPlayQueue(input: {{sourceType: ALBUM, sourceId: \"{album}\"}}) {{ id playQueueItems {{ id }} }} }}"), Some(&me))
        .await["createPlayQueue"]
        .clone();
    let queue = created["id"].as_str().unwrap();
    let items: Vec<&str> = created["playQueueItems"].as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap()).collect();

    let request = async_graphql::Request::new(format!("subscription {{ playbackCommands(playQueueId: \"{queue}\") {{ playQueueId command timestamp }} }}")).data(me.clone());
    let mut commands = api.engine.schema.execute_stream(request);
    let track_numbers = |answer: &Value| -> Vec<i64> {
        answer["playQueueItems"].as_array().unwrap().iter().map(|item| item["track"]["number"].as_i64().unwrap()).collect()
    };
    let fields = "playQueueItems { track { number } }";
    let edits = [
        (format!("movePlayQueueItem(playQueueId: \"{queue}\", playQueueItemId: \"{}\", afterPlayQueueItemId: \"{}\")", items[0], items[2]), "movePlayQueueItem", vec![2, 3, 1]),
        (format!("movePlayQueueItem(playQueueId: \"{queue}\", playQueueItemId: \"{}\")", items[0]), "movePlayQueueItem", vec![1, 2, 3]),
        (format!("removePlayQueueItem(playQueueId: \"{queue}\", playQueueItemId: \"{}\")", items[1]), "removePlayQueueItem", vec![1, 3]),
        (format!("addPlayQueueItem(playQueueId: \"{queue}\", mediaType: TRACK, mediaId: \"{}\", afterPlayQueueItemId: \"{}\")", tracks[1], items[0]), "addPlayQueueItem", vec![1, 2, 3]),
        (format!("addPlayQueueAlbum(playQueueId: \"{queue}\", albumId: \"{other_album}\")"), "addPlayQueueAlbum", vec![1, 2, 3, 1, 2]),
    ];
    // The subscription listens from its first poll on.
    assert!(futures_util::poll!(commands.next()).is_pending());
    for (edit, name, expected) in edits {
        let answer = api.data(&format!("mutation {{ {edit} {{ {fields} }} }}"), Some(&me)).await;
        assert_eq!(track_numbers(&answer[name]), expected, "{edit}");
        let told = commands.next().await;
        let told = serde_json::to_value(told.unwrap()).unwrap();
        assert_eq!(told["data"]["playbackCommands"]["playQueueId"], queue);
        assert_eq!(told["data"]["playbackCommands"]["command"], "QUEUE_CHANGED");
        assert!(told["data"]["playbackCommands"]["timestamp"].as_str().unwrap().ends_with('Z'));
    }
    // Not the owner's to edit, and a refusal says why.
    let foreign = format!("mutation {{ addPlayQueueAlbum(playQueueId: \"{queue}\", albumId: \"{other_album}\") {{ id }} }}");
    assert_ne!(api.run(&foreign, Some(&user("other"))).await["errors"], Value::Null);
    let answer = api
        .run(&format!("mutation {{ movePlayQueueItem(playQueueId: \"{queue}\", playQueueItemId: \"{0}\", afterPlayQueueItemId: \"{0}\") {{ id }} }}", items[0]), Some(&me))
        .await;
    assert_eq!(answer["errors"][0]["message"], "Cannot move an item after itself");
    assert_eq!(answer["errors"][0]["extensions"]["classification"], "BAD_REQUEST");
    assert_eq!(api.refusal(&foreign, None).await, "UNAUTHORIZED");
    listener.abort();
    api.db.close().await;
}

#[tokio::test]
async fn the_next_item_is_prepared_when_the_current_one_is_almost_over() {
    let Some(api) = api().await else { return };
    if std::env::var("ISTER_TEST_AMQP").is_err() {
        api.db.close().await;
        return;
    }
    let seed = Seed::of(&api);
    let library = seed.library("SHOW", true).await;
    let directory = seed.directory().await;
    let (show, episodes) = seed.show(library, "Seinfeld", 2).await;
    seed.media_file(directory, Uuid::new_v4(), "episode_entity_id", episodes[0], 1_000_000).await;
    let next_file = seed.media_file(directory, Uuid::new_v4(), "episode_entity_id", episodes[1], 1_000_000).await;
    sqlx::query(
        "insert into media_file_stream_entity (id, date_created, date_updated, media_file_entity_id, codec_name, codec_type, width, height, path)
         values (gen_random_uuid(), now(), now(), $1, 'h264', 'video', 1920, 1080, '/media/x')",
    )
    .bind(next_file)
    .execute(&api.db.pool)
    .await
    .unwrap();
    let directory_name: String = sqlx::query_scalar("select name from directory_entity where id = $1")
        .bind(directory)
        .fetch_one(&api.db.pool)
        .await
        .unwrap();
    let transcode_queue = format!("app.ister.server.TranscodeRequested.{directory_name}");
    let channel = api.broker.channel().await.unwrap();
    channel.queue_declare(transcode_queue.as_str().into(), QueueDeclareOptions { durable: true, ..Default::default() }, FieldTable::default()).await.unwrap();

    let me = user("me");
    let created = api
        .data(&format!("mutation {{ createPlayQueue(input: {{sourceType: SHOW, sourceId: \"{show}\"}}) {{ id currentItemId }} }}"), Some(&me))
        .await["createPlayQueue"]
        .clone();
    let (queue, item) = (created["id"].as_str().unwrap(), created["currentItemId"].as_str().unwrap());
    let update = |progress: i64| format!("mutation {{ updatePlayQueue(id: \"{queue}\", progressInMilliseconds: {progress}, playQueueItemId: \"{item}\", streamSettings: {{direct: false, transcode: true}}) {{ id }} }}");
    // Halfway: nothing yet. Two minutes before the end: the next episode, once.
    api.data(&update(500_000), Some(&me)).await;
    api.data(&update(900_000), Some(&me)).await;
    api.data(&update(950_000), Some(&me)).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let message = channel.basic_get(transcode_queue.as_str().into(), BasicGetOptions { no_ack: true }).await.unwrap().unwrap();
    let body: Value = serde_json::from_slice(&message.delivery.data).unwrap();
    assert_eq!(body["mediaFileId"], next_file.to_string());
    assert_eq!(body["preTranscode"], true);
    assert_eq!(body["direct"], false);
    assert_eq!(body["transcode"], true);
    assert_eq!(body["audioLanguages"], json!(["en", "nl"]));
    assert!(channel.basic_get(transcode_queue.as_str().into(), BasicGetOptions { no_ack: true }).await.unwrap().is_none());
    channel.queue_delete(transcode_queue.as_str().into(), QueueDeleteOptions::default()).await.unwrap();
    api.db.close().await;
}

#[tokio::test]
async fn a_database_in_trouble_does_not_silence_the_session() {
    let Some(api) = api().await else { return };
    let Some(listener) = listening(&api).await else {
        api.db.close().await;
        return;
    };
    let (queue, item) = (Uuid::new_v4(), Uuid::new_v4());
    let seen = |subject: &str, item: Uuid| PlaybackStatusData {
        play_queue_id: Some(queue),
        play_queue_item_id: Some(item),
        user_id: Some(Uuid::new_v4()),
        user_external_id: Some(subject.into()),
        title: Some("Heat".into()),
        duration_in_milliseconds: Some(170_000),
        progress_in_milliseconds: 1000,
        play_state: Some(PlayState::Playing),
        ..Default::default()
    };
    let me = user("me");
    api.user_id(&me).await;
    api.app.status.accept(PlaybackStatusData::TYPE_ID, &seen("me", item).to_body()).unwrap();
    api.app.pool.close().await;
    let update = |item: Uuid, progress: i64| format!("mutation {{ updatePlayQueue(id: \"{queue}\", progressInMilliseconds: {progress}, playQueueItemId: \"{item}\", playState: PAUSED, volume: 40) {{ id }} }}");
    assert_eq!(api.refusal(&update(item, 5000), Some(&me)).await, "INTERNAL_ERROR");
    let session = eventually(|| api.app.status.sessions.find(queue).filter(|session| session.progress_in_milliseconds == 5000)).await;
    assert_eq!(session.title.as_deref(), Some("Heat"));
    assert_eq!(session.play_state, Some(PlayState::Paused));
    assert_eq!(session.volume, Some(40));
    assert_eq!(session.node_name.as_deref(), Some("test-node"));

    // Not for another item (the session would describe the wrong one), not for another user.
    assert_eq!(api.refusal(&update(Uuid::new_v4(), 6000), Some(&me)).await, "INTERNAL_ERROR");
    assert_eq!(api.refusal(&update(item, 7000), Some(&user("other"))).await, "INTERNAL_ERROR");
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(api.app.status.sessions.find(queue).unwrap().progress_in_milliseconds, 5000);
    listener.abort();
    api.db.close().await;
}
