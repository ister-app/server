mod common;
mod playback_fixtures;

use common::{Api, admin, api, user};
use futures_util::StreamExt;
use ister_web::Principal;
use playback_fixtures::{Seed, eventually, listening};
use serde_json::{Value, json};
use uuid::Uuid;

/// A queue of an album of `owner` with a first heartbeat, as (queue id, first item id).
async fn playing(api: &Api, owner: &Principal, album: Uuid) -> (Uuid, String) {
    let created = api
        .data(&format!("mutation {{ createPlayQueue(input: {{sourceType: ALBUM, sourceId: \"{album}\"}}) {{ id currentItemId }} }}"), Some(owner))
        .await["createPlayQueue"]
        .clone();
    let (queue, item) = (created["id"].as_str().unwrap(), created["currentItemId"].as_str().unwrap());
    api.data(&format!("mutation {{ updatePlayQueue(id: \"{queue}\", progressInMilliseconds: 1000, playQueueItemId: \"{item}\") {{ id }} }}"), Some(owner))
        .await;
    let queue = Uuid::parse_str(queue).unwrap();
    eventually(|| api.app.status.sessions.find(queue)).await;
    (queue, item.to_string())
}

#[tokio::test]
async fn sharing_settings_are_kept_per_account() {
    let Some(api) = api().await else { return };
    let (me, friend, other) = (user("me"), user("friend"), user("other"));
    let (my_id, friend_id, other_id) = (api.user_id(&me).await, api.user_id(&friend).await, api.user_id(&other).await);
    let fields = "nowPlayingScope controlScope nowPlayingAllowedUserIds controlAllowedUserIds";
    let read = format!("{{ playbackSharingSettings {{ {fields} }} }}");
    assert_eq!(api.refusal(&read, None).await, "UNAUTHORIZED");
    // Seeing is for everyone, steering for the owner, until the account says otherwise.
    assert_eq!(
        api.data(&read, Some(&me)).await["playbackSharingSettings"],
        json!({"nowPlayingScope": "EVERYONE", "controlScope": "PRIVATE", "nowPlayingAllowedUserIds": [], "controlAllowedUserIds": []})
    );
    let users = api.data("{ shareableUsers { id name } }", Some(&me)).await["shareableUsers"].clone();
    let ids: Vec<&str> = users.as_array().unwrap().iter().map(|user| user["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&friend_id.to_string().as_str()) && ids.contains(&other_id.to_string().as_str()));
    assert!(users.as_array().unwrap().iter().any(|user| user["name"] == "Name of friend"));
    assert_eq!(api.refusal("{ shareableUsers { id } }", None).await, "UNAUTHORIZED");

    // The owner themselves, a double and an id that is no user are left out of an allowlist.
    let update = |now_playing: &str, control: &str, view: &[Uuid], steer: &[Uuid]| {
        let list = |ids: &[Uuid]| ids.iter().map(|id| format!("\"{id}\"")).collect::<Vec<_>>().join(", ");
        format!(
            "mutation {{ updatePlaybackSharingSettings(input: {{nowPlayingScope: {now_playing}, controlScope: {control},
                nowPlayingAllowedUserIds: [{}], controlAllowedUserIds: [{}]}}) {{ {fields} }} }}",
            list(view),
            list(steer)
        )
    };
    let first = update("ALLOWLIST", "ALLOWLIST", &[friend_id, my_id, friend_id, Uuid::new_v4(), other_id], &[friend_id]);
    assert_eq!(api.refusal(&first, None).await, "UNAUTHORIZED");
    let saved = api.data(&first, Some(&me)).await["updatePlaybackSharingSettings"].clone();
    let mut both = vec![friend_id.to_string(), other_id.to_string()];
    both.sort();
    assert_eq!(
        saved,
        json!({"nowPlayingScope": "ALLOWLIST", "controlScope": "ALLOWLIST", "nowPlayingAllowedUserIds": both,
               "controlAllowedUserIds": [friend_id.to_string()]})
    );
    assert_eq!(api.data(&read, Some(&me)).await["playbackSharingSettings"], saved);
    // Saving the same again changes nothing; another scope replaces it and the lists.
    assert_eq!(api.data(&first, Some(&me)).await["updatePlaybackSharingSettings"], saved);
    let changed = api.data(&update("PRIVATE", "SAME_AS_NOW_PLAYING", &[], &[]), Some(&me)).await;
    assert_eq!(
        changed["updatePlaybackSharingSettings"],
        json!({"nowPlayingScope": "PRIVATE", "controlScope": "SAME_AS_NOW_PLAYING", "nowPlayingAllowedUserIds": [], "controlAllowedUserIds": []})
    );
    let seed = Seed::of(&api);
    assert_eq!(seed.count("select count(*) from user_sharing_settings").await, 1);
    assert_eq!(seed.count("select count(*) from user_sharing_grant").await, 0);
    // Somebody else's settings are their own.
    assert_eq!(api.data(&read, Some(&friend)).await["playbackSharingSettings"]["controlScope"], "PRIVATE");

    // The override of one session: its owner's only, and a list only under an allowlist.
    let library = seed.library("MUSIC", true).await;
    let (_, album, _) = seed.album(library, "Blue", 1).await;
    let created = api
        .data(&format!("mutation {{ createPlayQueue(input: {{sourceType: ALBUM, sourceId: \"{album}\"}}) {{ id }} }}"), Some(&me))
        .await;
    let queue = created["createPlayQueue"]["id"].as_str().unwrap();
    let share = |scope: &str, ids: &[Uuid]| {
        let ids = ids.iter().map(|id| format!("\"{id}\"")).collect::<Vec<_>>().join(", ");
        format!("mutation {{ setSessionSharing(playQueueId: \"{queue}\"{scope}, allowedUserIds: [{ids}]) }}")
    };
    let get = format!("{{ getPlayQueue(id: \"{queue}\") {{ controlScopeOverride controlAllowedUserIds }} }}");
    assert_eq!(api.refusal(&share(", controlScope: EVERYONE", &[]), Some(&friend)).await, "FORBIDDEN");
    assert_eq!(api.refusal(&share(", controlScope: EVERYONE", &[]), None).await, "UNAUTHORIZED");
    api.data(&share(", controlScope: ALLOWLIST", &[other_id, my_id, other_id, friend_id, Uuid::new_v4()]), Some(&me)).await;
    assert_eq!(
        api.data(&get, Some(&me)).await["getPlayQueue"],
        json!({"controlScopeOverride": "ALLOWLIST", "controlAllowedUserIds": both})
    );
    // Under the override a listed user reads the queue; one who is not listed does not.
    assert_ne!(api.data(&get, Some(&friend)).await["getPlayQueue"], Value::Null);
    api.data(&share(", controlScope: ALLOWLIST", &[other_id]), Some(&me)).await;
    assert_eq!(api.data(&get, Some(&friend)).await["getPlayQueue"], Value::Null);
    api.data(&share(", controlScope: EVERYONE", &[friend_id]), Some(&me)).await;
    assert_eq!(
        api.data(&get, Some(&me)).await["getPlayQueue"],
        json!({"controlScopeOverride": "EVERYONE", "controlAllowedUserIds": []})
    );
    api.data(&share("", &[friend_id]), Some(&me)).await;
    assert_eq!(
        api.data(&get, Some(&me)).await["getPlayQueue"],
        json!({"controlScopeOverride": null, "controlAllowedUserIds": []})
    );
    let unknown = format!("mutation {{ setSessionSharing(playQueueId: \"{}\", controlScope: EVERYONE) }}", Uuid::new_v4());
    let answer = api.run(&unknown, Some(&me)).await;
    assert_eq!(answer["errors"][0]["message"], "Play queue not found");
    assert_eq!(answer["errors"][0]["extensions"]["classification"], "BAD_REQUEST");
    api.db.close().await;
}

#[tokio::test]
async fn a_session_is_steered_by_its_owner_and_by_whom_the_owner_lets() {
    let Some(api) = api().await else { return };
    let Some(listener) = listening(&api).await else {
        api.db.close().await;
        return;
    };
    let seed = Seed::of(&api);
    let library = seed.library("MUSIC", true).await;
    let (_, album, _) = seed.album(library, "Blue", 2).await;
    let (owner, guest) = (user("owner"), user("guest"));
    let guest_id = api.user_id(&guest).await;
    let (queue, item) = playing(&api, &owner, album).await;

    let fields = "playQueueId command positionInMilliseconds playQueueItemId targetDeviceId repeatMode volume timestamp";
    let subscribe = |queue: Uuid, who: &Principal| {
        let query = format!("subscription {{ playbackCommands(playQueueId: \"{queue}\") {{ {fields} }} }}");
        api.engine.schema.execute_stream(async_graphql::Request::new(query).data(who.clone()))
    };
    let mut commands = subscribe(queue, &owner);
    let mut elsewhere = subscribe(Uuid::new_v4(), &owner);
    assert!(futures_util::poll!(commands.next()).is_pending());
    assert!(futures_util::poll!(elsewhere.next()).is_pending());
    let send = |arguments: &str| format!("mutation {{ sendPlaybackCommand(playQueueId: \"{queue}\", {arguments}) }}");

    assert_eq!(api.refusal(&send("command: PAUSE"), None).await, "UNAUTHORIZED");
    assert_eq!(api.data(&send("command: SEEK, positionInMilliseconds: 42000"), Some(&owner)).await["sendPlaybackCommand"], true);
    let told = serde_json::to_value(commands.next().await.unwrap()).unwrap();
    let told = &told["data"]["playbackCommands"];
    assert_eq!(told["playQueueId"], queue.to_string());
    assert_eq!(told["command"], "SEEK");
    assert_eq!(told["positionInMilliseconds"], 42000);
    assert_eq!(told["playQueueItemId"], Value::Null);
    assert!(told["timestamp"].as_str().unwrap().ends_with('Z'));

    // By default only the owner steers: the guest's command is dropped, as is one for a
    // session that is not there.
    assert_eq!(api.data(&send("command: PAUSE"), Some(&guest)).await["sendPlaybackCommand"], false);
    let nowhere = format!("mutation {{ sendPlaybackCommand(playQueueId: \"{}\", command: PAUSE) }}", Uuid::new_v4());
    assert_eq!(api.data(&nowhere, Some(&owner)).await["sendPlaybackCommand"], false);
    // Removing a follower is not a transport command, and a volume needs its value.
    assert_eq!(api.data(&send("command: STOP_FOLLOW"), Some(&owner)).await["sendPlaybackCommand"], false);
    assert_eq!(api.data(&send("command: SET_VOLUME"), Some(&owner)).await["sendPlaybackCommand"], false);

    // The account lets the guest; the next heartbeat carries nothing about it, the account does.
    api.data(
        &format!(
            "mutation {{ updatePlaybackSharingSettings(input: {{nowPlayingScope: EVERYONE, controlScope: ALLOWLIST,
                nowPlayingAllowedUserIds: [], controlAllowedUserIds: [\"{guest_id}\"]}}) {{ controlScope }} }}"
        ),
        Some(&owner),
    )
    .await;
    let skip = send(&format!("command: SKIP_TO_ITEM, playQueueItemId: \"{item}\""));
    assert_eq!(api.data(&skip, Some(&guest)).await["sendPlaybackCommand"], true);
    assert_eq!(api.data(&send("command: SET_REPEAT, repeatMode: ONE"), Some(&guest)).await["sendPlaybackCommand"], true);
    assert_eq!(api.data(&send("command: SET_VOLUME, volume: 250"), Some(&owner)).await["sendPlaybackCommand"], true);
    let mut seen = Vec::new();
    for _ in 0..3 {
        let told = serde_json::to_value(commands.next().await.unwrap()).unwrap();
        seen.push(told["data"]["playbackCommands"].clone());
    }
    assert_eq!((&seen[0]["command"], &seen[0]["playQueueItemId"]), (&json!("SKIP_TO_ITEM"), &json!(item)));
    assert_eq!((&seen[1]["command"], &seen[1]["repeatMode"]), (&json!("SET_REPEAT"), &json!("ONE")));
    assert_eq!((&seen[2]["command"], &seen[2]["volume"]), (&json!("SET_VOLUME"), &json!(100)));
    // Nothing of this reached the subscription of another queue, and a new subscriber does
    // not get the last command again.
    assert!(futures_util::poll!(elsewhere.next()).is_pending());
    let mut late = subscribe(queue, &guest);
    assert!(futures_util::poll!(late.next()).is_pending());
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(futures_util::poll!(late.next()).is_pending());
    let anonymous = api
        .engine
        .schema
        .execute_stream(async_graphql::Request::new(format!("subscription {{ playbackCommands(playQueueId: \"{queue}\") {{ command }} }}")))
        .next()
        .await
        .unwrap();
    assert_eq!(serde_json::to_value(anonymous).unwrap()["errors"][0]["extensions"]["classification"], "UNAUTHORIZED");
    listener.abort();
    api.db.close().await;
}

#[tokio::test]
async fn a_device_listens_along_until_it_leaves_or_is_removed() {
    let Some(api) = api().await else { return };
    let Some(listener) = listening(&api).await else {
        api.db.close().await;
        return;
    };
    let seed = Seed::of(&api);
    let open = seed.library("MUSIC", true).await;
    let closed = seed.library("MUSIC", false).await;
    let (_, album, _) = seed.album(open, "Blue", 1).await;
    let (_, hidden_album, _) = seed.album(closed, "Grey", 1).await;
    let (owner, guest, boss) = (user("owner"), user("guest"), admin("boss"));
    let (guest_id, owner_id) = (api.user_id(&guest).await, api.user_id(&owner).await);
    seed.grant_library(owner_id, closed).await;
    let (queue, _) = playing(&api, &owner, album).await;
    let (hidden_queue, _) = playing(&api, &owner, hidden_album).await;
    let follow = |queue: Uuid, device: &str, active: bool| {
        format!("mutation {{ followPlayQueue(playQueueId: \"{queue}\", deviceId: \"{device}\", active: {active}) }}")
    };
    let followers = |queue: Uuid| format!("{{ sessionFollowers(playQueueId: \"{queue}\") {{ userId userName deviceId deviceName platform since }} }}");
    assert_eq!(api.refusal(&follow(queue, "phone", true), None).await, "UNAUTHORIZED");
    assert_eq!(api.refusal(&followers(queue), None).await, "UNAUTHORIZED");

    // No session, or one the caller may not steer: both are "not found".
    assert_eq!(api.data(&follow(Uuid::new_v4(), "phone", true), Some(&guest)).await["followPlayQueue"], "NOT_FOUND");
    assert_eq!(api.data(&follow(queue, "phone", true), Some(&guest)).await["followPlayQueue"], "NOT_FOUND");
    api.data(
        "mutation { updatePlaybackSharingSettings(input: {nowPlayingScope: EVERYONE, controlScope: EVERYONE,
            nowPlayingAllowedUserIds: [], controlAllowedUserIds: []}) { controlScope } }",
        Some(&owner),
    )
    .await;
    // Only one who may steer is told that the library is closed to them.
    assert_eq!(api.data(&follow(hidden_queue, "phone", true), Some(&guest)).await["followPlayQueue"], "NO_LIBRARY_ACCESS");
    assert_eq!(api.data(&follow(hidden_queue, "desk", true), Some(&boss)).await["followPlayQueue"], "OK");

    // A device the guest registered is named; one that is not a registered device is not.
    let tablet = Uuid::new_v4();
    api.data(&format!("mutation {{ registerDevice(deviceId: \"{tablet}\", name: \"Tablet\", platform: ANDROID) {{ name }} }}"), Some(&guest))
        .await;
    assert_eq!(api.data(&follow(queue, &tablet.to_string(), true), Some(&guest)).await["followPlayQueue"], "OK");
    eventually(|| (api.app.status.followers.followers(queue).len() == 1).then_some(())).await;
    assert_eq!(api.data(&follow(queue, "browser-tab", true), Some(&guest)).await["followPlayQueue"], "OK");
    eventually(|| (api.app.status.followers.followers(queue).len() == 2).then_some(())).await;
    let listed = api.data(&followers(queue), Some(&owner)).await["sessionFollowers"].clone();
    assert_eq!(listed[0]["userId"], guest_id.to_string());
    assert_eq!(listed[0]["userName"], "Name of guest");
    assert_eq!(listed[0]["deviceId"], tablet.to_string());
    assert_eq!(listed[0]["deviceName"], "Tablet");
    assert_eq!(listed[0]["platform"], "ANDROID");
    assert!(listed[0]["since"].as_str().unwrap().ends_with('Z'));
    assert_eq!(listed[1]["deviceId"], "browser-tab");
    assert_eq!(listed[1]["deviceName"], Value::Null);
    assert_eq!(listed[1]["platform"], Value::Null);
    // The list is the owner's to see.
    assert_eq!(api.data(&followers(queue), Some(&guest)).await["sessionFollowers"], json!([]));
    assert_eq!(api.data(&followers(Uuid::new_v4()), Some(&owner)).await["sessionFollowers"], json!([]));

    // Leaving always succeeds, also for a session that is gone.
    assert_eq!(api.data(&follow(queue, "browser-tab", false), Some(&guest)).await["followPlayQueue"], "OK");
    assert_eq!(api.data(&follow(Uuid::new_v4(), "browser-tab", false), Some(&guest)).await["followPlayQueue"], "OK");
    eventually(|| (api.app.status.followers.followers(queue).len() == 1).then_some(())).await;

    // Removing: the owner's, per device or for every device of a user; the device is told and kept out.
    let remove = |who: Uuid, device: &str| format!("mutation {{ removeFollower(playQueueId: \"{queue}\", userId: \"{who}\"{device}) }}");
    assert_eq!(api.refusal(&remove(guest_id, ""), None).await, "UNAUTHORIZED");
    assert_eq!(api.data(&remove(guest_id, ""), Some(&guest)).await["removeFollower"], false);
    assert_eq!(api.data(&remove(guest_id, ", deviceId: \"nothing\""), Some(&owner)).await["removeFollower"], false);
    assert_eq!(api.data(&remove(owner_id, ""), Some(&owner)).await["removeFollower"], false);
    let query = format!("subscription {{ playbackCommands(playQueueId: \"{queue}\") {{ command targetDeviceId }} }}");
    let mut commands = api.engine.schema.execute_stream(async_graphql::Request::new(query).data(guest.clone()));
    assert!(futures_util::poll!(commands.next()).is_pending());
    assert_eq!(api.data(&remove(guest_id, ""), Some(&owner)).await["removeFollower"], true);
    let told = serde_json::to_value(commands.next().await.unwrap()).unwrap();
    assert_eq!(told["data"]["playbackCommands"], json!({"command": "STOP_FOLLOW", "targetDeviceId": tablet.to_string()}));
    eventually(|| api.app.status.followers.followers(queue).is_empty().then_some(())).await;
    eventually(|| api.app.status.followers.is_kicked(queue, &tablet.to_string()).then_some(())).await;
    assert_eq!(api.data(&follow(queue, &tablet.to_string(), true), Some(&guest)).await["followPlayQueue"], "NOT_FOUND");
    listener.abort();
    api.db.close().await;
}

#[tokio::test]
async fn reading_and_gaming_show_as_sessions_without_a_queue() {
    let Some(api) = api().await else { return };
    let Some(listener) = listening(&api).await else {
        api.db.close().await;
        return;
    };
    let seed = Seed::of(&api);
    let directory = seed.directory().await;
    let books = seed.library("BOOK", true).await;
    let comics = seed.library("COMIC", true).await;
    let games = seed.library("GAME", true).await;
    let closed = seed.library("BOOK", false).await;
    let (book, _) = seed.book(books, "dune-folder", Some("Dune"), 0).await;
    seed.image(directory, "book_entity_id", book, "BACKGROUND", None).await;
    let book_cover = seed.image(directory, "book_entity_id", book, "COVER", None).await;
    let (hidden_book, _) = seed.book(closed, "Secret", None, 0).await;
    // A volume of a comic without a cover of its own, in a series that has one.
    let (volume, _) = seed.book(comics, "Asterix 01", Some("  "), 0).await;
    let series = Uuid::new_v4();
    sqlx::query("insert into series_entity (id, date_created, date_updated, library_entity_id, name) values ($1, now(), now(), $2, 'Asterix')")
        .bind(series)
        .bind(comics)
        .execute(&api.db.pool)
        .await
        .unwrap();
    sqlx::query("update book_entity set series_entity_id = $2 where id = $1").bind(volume).bind(series).execute(&api.db.pool).await.unwrap();
    let series_cover = seed.image(directory, "series_entity_id", series, "COVER", None).await;
    let game = Uuid::new_v4();
    sqlx::query(
        "insert into game_entity (id, date_created, date_updated, library_entity_id, platform, form, name, title)
         values ($1, now(), now(), $2, 'SNES', 'ROM', 'zelda-folder', 'Zelda')",
    )
    .bind(game)
    .bind(games)
    .execute(&api.db.pool)
    .await
    .unwrap();
    let game_cover = seed.image(directory, "game_entity_id", game, "COVER", None).await;

    let me = user("me");
    let my_id = api.user_id(&me).await;
    let device = Uuid::new_v4();
    api.data(&format!("mutation {{ registerDevice(deviceId: \"{device}\", name: \"E-reader\", platform: ANDROID) {{ name }} }}"), Some(&me))
        .await;
    let report = |session: Uuid, kind: &str, media: Uuid, rest: &str| {
        format!(
            "mutation {{ reportActivity(sessionId: \"{session}\", mediaType: {kind}, mediaId: \"{media}\", playState: PLAYING,
                deviceId: \"{device}\"{rest}) }}"
        )
    };
    let reading = Uuid::new_v4();
    let long_label = format!("  {}  ", "p".repeat(120));
    let first = report(reading, "BOOK", book, &format!(", progressFraction: 1.7, progressLabel: \"{long_label}\", mediaFileId: \"{device}\""));
    assert_eq!(api.refusal(&first, None).await, "UNAUTHORIZED");
    assert_eq!(api.data(&first, Some(&me)).await["reportActivity"], true);
    let session = eventually(|| api.app.status.sessions.find(reading)).await;
    assert_eq!(session.user_id, Some(my_id));
    assert_eq!(session.activity_kind, Some(ister_wire::enums::ActivityKind::Reading));
    assert_eq!(session.media_type, Some(ister_wire::enums::MediaType::Book));
    assert_eq!(session.media_id, Some(book));
    assert_eq!(session.media_file_id, Some(device));
    assert_eq!(session.title.as_deref(), Some("Dune"));
    assert_eq!(session.artwork_image_id, Some(book_cover));
    assert_eq!(session.progress_fraction, Some(1.0));
    assert_eq!(session.progress_label.as_deref(), Some("p".repeat(80).as_str()));
    assert_eq!(session.device_name.as_deref(), Some("E-reader"));
    assert_eq!(session.control_allowed_user_ids, Some(vec![]));
    assert_eq!(session.play_queue_item_id, None);

    // A session id is the first reporter's.
    assert_eq!(api.refusal(&report(reading, "BOOK", book, ""), Some(&user("other"))).await, "FORBIDDEN");
    // The comic borrows the cover of its series and, without a title, goes by its name.
    let comic_session = Uuid::new_v4();
    api.data(&report(comic_session, "COMIC", volume, ", progressFraction: -3, progressLabel: \"   \""), Some(&me)).await;
    let session = eventually(|| api.app.status.sessions.find(comic_session)).await;
    assert_eq!(session.title.as_deref(), Some("Asterix 01"));
    assert_eq!(session.artwork_image_id, Some(series_cover));
    assert_eq!(session.progress_fraction, Some(0.0));
    assert_eq!(session.progress_label, None);
    // A game has no progress to show.
    let game_session = Uuid::new_v4();
    api.data(&report(game_session, "GAME", game, ", progressFraction: 0.5, progressLabel: \"Level 3\""), Some(&me)).await;
    let session = eventually(|| api.app.status.sessions.find(game_session)).await;
    assert_eq!(session.activity_kind, Some(ister_wire::enums::ActivityKind::Game));
    assert_eq!(session.title.as_deref(), Some("Zelda"));
    assert_eq!(session.artwork_image_id, Some(game_cover));
    assert_eq!(session.progress_fraction, None);
    assert_eq!(session.progress_label, None);

    // What is not there, or in a library closed to the caller, is not found.
    assert_eq!(api.refusal(&report(Uuid::new_v4(), "BOOK", hidden_book, ""), Some(&me)).await, "NOT_FOUND");
    assert_eq!(api.refusal(&report(Uuid::new_v4(), "BOOK", Uuid::new_v4(), ""), Some(&me)).await, "NOT_FOUND");
    assert_eq!(api.refusal(&report(Uuid::new_v4(), "GAME", Uuid::new_v4(), ""), Some(&me)).await, "NOT_FOUND");
    let answer = api.run(&report(Uuid::new_v4(), "MOVIE", book, ""), Some(&me)).await;
    assert_eq!(
        answer["errors"][0]["message"],
        "Not an activity media type: MOVIE (playback sessions report through updatePlayQueue)"
    );

    let end = |session: Uuid| format!("mutation {{ endActivity(sessionId: \"{session}\") }}");
    assert_eq!(api.refusal(&end(reading), None).await, "UNAUTHORIZED");
    assert_eq!(api.refusal(&end(reading), Some(&user("other"))).await, "FORBIDDEN");
    assert_eq!(api.data(&end(reading), Some(&me)).await["endActivity"], true);
    eventually(|| api.app.status.sessions.find(reading).is_none().then_some(())).await;
    assert_eq!(api.data(&end(reading), Some(&me)).await["endActivity"], true);
    listener.abort();
    api.db.close().await;
}

#[tokio::test]
async fn devices_are_the_callers_own() {
    let Some(api) = api().await else { return };
    let (me, other) = (user("me"), user("other"));
    let fields = "deviceId name platform online lastSeenAt createdAt";
    assert_eq!(api.refusal("{ myDevices { deviceId } }", None).await, "UNAUTHORIZED");
    assert_eq!(api.data("{ myDevices { deviceId } }", Some(&me)).await["myDevices"], json!([]));
    let phone = Uuid::new_v4();
    let rename = format!("mutation {{ renameDevice(deviceId: \"{phone}\", name: \"Pocket\") {{ {fields} }} }}");
    let ping = format!("mutation {{ pingDevice(deviceId: \"{phone}\") }}");
    let remove = format!("mutation {{ removeDevice(deviceId: \"{phone}\") }}");
    // A device nobody registered: nothing to rename, ping or remove.
    assert_eq!(api.data(&rename, Some(&me)).await["renameDevice"], Value::Null);
    assert_eq!(api.data(&ping, Some(&me)).await["pingDevice"], false);
    assert_eq!(api.data(&remove, Some(&me)).await["removeDevice"], false);
    let command = format!("mutation {{ sendDeviceCommand(deviceId: \"{phone}\", command: PLAY_MEDIA) }}");
    assert_eq!(api.data(&command, Some(&me)).await["sendDeviceCommand"], false);
    for query in [&rename, &ping, &remove, &command] {
        assert_eq!(api.refusal(query, None).await, "UNAUTHORIZED");
    }
    let subscription = format!("subscription {{ deviceCommands(deviceId: \"{phone}\") {{ command }} }}");
    let refused = api.engine.schema.execute_stream(async_graphql::Request::new(subscription.clone()).data(me.clone())).next().await;
    let refused = serde_json::to_value(refused.unwrap()).unwrap();
    assert_eq!(refused["errors"][0]["message"], "Unknown device");
    let refused = api.engine.schema.execute_stream(async_graphql::Request::new(subscription)).next().await;
    assert_eq!(serde_json::to_value(refused.unwrap()).unwrap()["errors"][0]["extensions"]["classification"], "UNAUTHORIZED");

    if std::env::var("ISTER_TEST_AMQP").is_err() {
        api.db.close().await;
        return;
    }
    let listener = listening(&api).await.unwrap();
    let register = format!("mutation {{ registerDevice(deviceId: \"{phone}\", name: \"Phone\", platform: IOS) {{ {fields} }} }}");
    assert_eq!(api.refusal(&register, None).await, "UNAUTHORIZED");
    let registered = api.data(&register, Some(&me)).await["registerDevice"].clone();
    assert_eq!(registered["deviceId"], phone.to_string());
    assert_eq!((&registered["name"], &registered["platform"], &registered["online"]), (&json!("Phone"), &json!("IOS"), &json!(true)));
    assert!(registered["lastSeenAt"].as_str().unwrap().ends_with('Z') && registered["createdAt"].as_str().unwrap().ends_with('Z'));
    let my_id = api.user_id(&me).await;
    eventually(|| api.app.status.devices.is_online(my_id, phone).then_some(())).await;
    // The name the user gave wins over what the client reports later.
    assert_eq!(api.data(&rename, Some(&me)).await["renameDevice"]["name"], "Pocket");
    assert_eq!(api.data(&rename, Some(&me)).await["renameDevice"]["online"], true);
    assert_eq!(api.data(&register, Some(&me)).await["registerDevice"]["name"], "Pocket");
    assert_eq!(api.data(&ping, Some(&me)).await["pingDevice"], true);
    let listed = api.data(&format!("{{ myDevices {{ {fields} }} }}"), Some(&me)).await["myDevices"].clone();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!((&listed[0]["name"], &listed[0]["online"]), (&json!("Pocket"), &json!(true)));
    // To somebody else it is no device at all.
    assert_eq!(api.data("{ myDevices { deviceId } }", Some(&other)).await["myDevices"], json!([]));
    assert_eq!(api.data(&ping, Some(&other)).await["pingDevice"], false);
    assert_eq!(api.data(&rename, Some(&other)).await["renameDevice"], Value::Null);
    assert_eq!(api.data(&command, Some(&other)).await["sendDeviceCommand"], false);
    assert_eq!(api.data(&remove, Some(&other)).await["removeDevice"], false);

    // Commands: to an own device that is online.
    let tv = Uuid::new_v4();
    api.data(&format!("mutation {{ registerDevice(deviceId: \"{tv}\", name: \"TV\", platform: ANDROID_TV) {{ name }} }}"), Some(&me)).await;
    eventually(|| api.app.status.devices.is_online(my_id, tv).then_some(())).await;
    let offline = Uuid::new_v4();
    sqlx::query(
        "insert into device_entity (id, date_created, date_updated, user_entity_id, device_id, name, platform, last_seen_at)
         values (gen_random_uuid(), now(), now(), $1, $2, 'Old', 'WEB', now())",
    )
    .bind(my_id)
    .bind(offline)
    .execute(&api.db.pool)
    .await
    .unwrap();
    // Each subscription is read by a task of its own, as a connection does.
    let listen = |device: Uuid, who: &Principal| {
        let query = format!(
            "subscription {{ deviceCommands(deviceId: \"{device}\") {{ deviceId command mediaType mediaId startId playQueueId
                positionInMilliseconds targetDeviceId timestamp }} }}"
        );
        let mut stream = api.engine.schema.execute_stream(async_graphql::Request::new(query).data(who.clone()));
        let (heard, commands) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(response) = stream.next().await {
                if heard.send(serde_json::to_value(response).unwrap()).is_err() {
                    break;
                }
            }
        });
        commands
    };
    let mut to_phone = listen(phone, &me);
    let mut to_tv = listen(tv, &me);
    // A subscription listens once the device is known to be the caller's, which takes a query.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    async fn next(commands: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> Value {
        tokio::time::timeout(std::time::Duration::from_secs(10), commands.recv()).await.expect("no command came").unwrap()
    }
    let send = |device: Uuid, rest: &str| format!("mutation {{ sendDeviceCommand(deviceId: \"{device}\", {rest}) }}");
    let media = Uuid::new_v4();
    let play = send(tv, &format!("command: PLAY_MEDIA, mediaType: MOVIE, mediaId: \"{media}\", startId: \"{media}\", positionInMilliseconds: 61000.9"));
    assert_eq!(api.data(&play, Some(&me)).await["sendDeviceCommand"], true);
    let told = next(&mut to_tv).await;
    let told = &told["data"]["deviceCommands"];
    assert_eq!(told["deviceId"], tv.to_string());
    assert_eq!(told["command"], "PLAY_MEDIA");
    assert_eq!(told["mediaType"], "MOVIE");
    assert_eq!(told["mediaId"], media.to_string());
    assert_eq!(told["startId"], media.to_string());
    assert_eq!(told["positionInMilliseconds"], 61000.0);
    assert_eq!(told["playQueueId"], Value::Null);
    assert!(told["timestamp"].as_str().unwrap().ends_with('Z'));
    assert!(to_phone.try_recv().is_err());
    assert_eq!(api.data(&send(offline, "command: PLAY_MEDIA"), Some(&me)).await["sendDeviceCommand"], false);

    // Taking over, following and handing on need a live session.
    let gone = Uuid::new_v4();
    for kind in ["TAKEOVER_QUEUE", "START_FOLLOW", "HANDOFF_QUEUE"] {
        assert_eq!(api.data(&send(tv, &format!("command: {kind}, playQueueId: \"{gone}\"")), Some(&me)).await["sendDeviceCommand"], false);
        assert_eq!(api.data(&send(tv, &format!("command: {kind}")), Some(&me)).await["sendDeviceCommand"], false);
    }
    let seed = Seed::of(&api);
    let library = seed.library("MUSIC", true).await;
    let (_, album, _) = seed.album(library, "Blue", 1).await;
    let created = api
        .data(&format!("mutation {{ createPlayQueue(input: {{sourceType: ALBUM, sourceId: \"{album}\"}}) {{ id currentItemId }} }}"), Some(&me))
        .await["createPlayQueue"]
        .clone();
    let (queue, item) = (created["id"].as_str().unwrap(), created["currentItemId"].as_str().unwrap());
    api.data(&format!("mutation {{ updatePlayQueue(id: \"{queue}\", progressInMilliseconds: 1, playQueueItemId: \"{item}\", deviceId: \"{phone}\") {{ id }} }}"), Some(&me))
        .await;
    let queue_id = Uuid::parse_str(queue).unwrap();
    eventually(|| api.app.status.sessions.find(queue_id)).await;
    assert_eq!(api.data(&send(tv, &format!("command: TAKEOVER_QUEUE, playQueueId: \"{queue}\"")), Some(&me)).await["sendDeviceCommand"], true);
    assert_eq!(next(&mut to_tv).await["data"]["deviceCommands"]["playQueueId"], queue);
    // Handing on: asked of the device that plays, to another own device that is online.
    let handoff = |device: Uuid, target: &str| send(device, &format!("command: HANDOFF_QUEUE, playQueueId: \"{queue}\"{target}"));
    assert_eq!(api.data(&handoff(phone, ""), Some(&me)).await["sendDeviceCommand"], false);
    assert_eq!(api.data(&handoff(phone, &format!(", targetDeviceId: \"{phone}\"")), Some(&me)).await["sendDeviceCommand"], false);
    assert_eq!(api.data(&handoff(phone, &format!(", targetDeviceId: \"{offline}\"")), Some(&me)).await["sendDeviceCommand"], false);
    assert_eq!(api.data(&handoff(phone, &format!(", targetDeviceId: \"{gone}\"")), Some(&me)).await["sendDeviceCommand"], false);
    assert_eq!(api.data(&handoff(tv, &format!(", targetDeviceId: \"{phone}\"")), Some(&me)).await["sendDeviceCommand"], false);
    assert_eq!(api.data(&handoff(phone, &format!(", targetDeviceId: \"{tv}\"")), Some(&me)).await["sendDeviceCommand"], true);
    let told = next(&mut to_phone).await;
    assert_eq!(told["data"]["deviceCommands"]["command"], "HANDOFF_QUEUE");
    assert_eq!(told["data"]["deviceCommands"]["targetDeviceId"], tv.to_string());

    assert_eq!(api.data(&remove, Some(&me)).await["removeDevice"], true);
    assert_eq!(api.data(&remove, Some(&me)).await["removeDevice"], false);
    listener.abort();
    api.db.close().await;
}
