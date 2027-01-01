mod browse_media_fixtures;
mod common;

use browse_media_fixtures::{count, directory, library, put};
use common::{admin, api, user};
use serde_json::{Value, json};
use uuid::Uuid;

fn names(list: &Value, key: &str) -> Vec<String> {
    list.as_array().unwrap().iter().map(|item| item[key].as_str().unwrap().to_string()).collect()
}

struct Games {
    library: Uuid,
    hidden_library: Uuid,
    portal: Uuid,
    zelda: Uuid,
    hidden: Uuid,
    directory: Uuid,
}

async fn games(pool: &sqlx::PgPool) -> Games {
    let hidden_library = library(pool, "GAME", "Private games", false).await;
    let library = library(pool, "GAME", "Games", true).await;
    let directory = directory(pool).await;
    let game = |library: Uuid, platform: &'static str, name: &'static str, more: Value| {
        let mut fields = json!({"library_entity_id": library, "platform": platform, "form": "ROM", "name": name});
        for (key, value) in more.as_object().unwrap() {
            fields[key] = value.clone();
        }
        put(pool, "game_entity", fields)
    };
    let portal = game(
        library,
        "STEAM",
        "Portal",
        json!({"form": "STEAM", "title": "Portal™", "release_year": 2007, "steam_app_id": 400, "steam_build_id": 1234567,
               "steam_install_dir": "Portal", "steam_cloud": true, "size_bytes": 4_000_000_000i64, "file_count": 321,
               "manifest_save_paths": r#"[{"path":"<base>/save","os":null},{"path":"<winAppData>/Portal","os":"windows"}]"#,
               "date_updated": "2026-05-05T05:05:05.050Z"}),
    )
    .await;
    let zelda = game(library, "SNES", "Zelda", json!({"title": " ", "release_year": 1991, "size_bytes": 1024, "file_count": 1, "save_paths": "{broken", "date_updated": "2026-05-06T00:00:00Z"})).await;
    game(library, "SNES", "Mario", json!({"release_year": 1990})).await;
    let hidden = game(hidden_library, "PS3", "Secret", json!({"form": "PS3_FOLDER", "title_id": "BLUS12345"})).await;
    put(pool, "image_entity", json!({"directory_entity_id": directory, "path": "/c/portal.jpg", "type": "COVER", "game_entity_id": portal})).await;
    put(pool, "metadata_entity", json!({"game_entity_id": portal, "description": "Now you're thinking."})).await;
    Games { library, hidden_library, portal, zelda, hidden, directory }
}

#[tokio::test]
async fn games_are_listed_per_platform_and_say_how_they_are_started() {
    let Some(api) = api().await else { return };
    let games = games(&api.db.pool).await;
    let (me, boss) = (user("me"), admin("boss"));

    let data = api.data("{ games { content { name title } totalElements size } }", Some(&me)).await;
    assert_eq!(names(&data["games"]["content"], "name"), ["Mario", "Portal", "Zelda"]);
    // A title that says nothing is no title.
    assert_eq!(names(&data["games"]["content"], "title"), ["Mario", "Portal™", "Zelda"]);
    assert_eq!((&data["games"]["totalElements"], &data["games"]["size"]), (&json!(3), &json!(20)));
    assert_eq!(api.data("{ games { totalElements } }", Some(&boss)).await["games"]["totalElements"], 4);
    let data = api.data("{ games(platform: SNES, sorting: RELEASE_YEAR, sortingOrder: DESCENDING) { content { name } totalElements } }", Some(&me)).await;
    assert_eq!((names(&data["games"]["content"], "name"), &data["games"]["totalElements"]), (vec!["Zelda".to_string(), "Mario".to_string()], &json!(2)));
    assert_eq!(api.data("{ games(platform: PS3) { totalElements } }", Some(&me)).await["games"]["totalElements"], 0);
    assert_eq!(api.data("{ games(platform: PS3) { totalElements } }", Some(&boss)).await["games"]["totalElements"], 1);
    let in_library = |library: Uuid, more: &str| format!("{{ games(libraryId: \"{library}\"{more}) {{ totalElements }} }}");
    assert_eq!(api.data(&in_library(games.library, ", platform: STEAM"), Some(&me)).await["games"]["totalElements"], 1);
    assert_eq!(api.data(&in_library(games.hidden_library, ""), Some(&me)).await["games"]["totalElements"], 0);
    assert_eq!(api.data(&in_library(games.hidden_library, ""), Some(&boss)).await["games"]["totalElements"], 1);
    assert_eq!(api.refusal("{ games { totalElements } }", None).await, "UNAUTHORIZED");

    let query = |id: Uuid| {
        format!(
            "{{ gameById(id: \"{id}\") {{ name title releaseYear platform form entryPath titleId steamAppId steamInstallDir
               steamCloud sizeBytes fileCount version steamBuildId updatedAt launcher {{ kind retroArchCore }}
               savePaths {{ path os }} savePathSource savePathOverride {{ path }} images {{ path }}
               metadata {{ description }} library {{ name }} lastPlayed playTimeMs saves {{ version }}
               achievements {{ total unlocked list {{ name }} }} }} }}"
        )
    };
    assert_eq!(
        api.data(&query(games.portal), Some(&me)).await["gameById"],
        json!({
            "name": "Portal", "title": "Portal™", "releaseYear": 2007, "platform": "STEAM", "form": "STEAM",
            "entryPath": null, "titleId": null, "steamAppId": "400", "steamInstallDir": "Portal", "steamCloud": true,
            "sizeBytes": 4_000_000_000.0, "fileCount": 321, "version": "1234567", "steamBuildId": "1234567",
            "updatedAt": "2026-05-05T05:05:05.050Z", "launcher": {"kind": "STEAM", "retroArchCore": null},
            "savePaths": [{"path": "<base>/save", "os": null}, {"path": "<winAppData>/Portal", "os": "windows"}],
            "savePathSource": "MANIFEST", "savePathOverride": [], "images": [{"path": "/c/portal.jpg"}],
            "metadata": [{"description": "Now you're thinking."}], "library": {"name": "Games"},
            "lastPlayed": null, "playTimeMs": 0.0, "saves": [], "achievements": {"total": 0, "unlocked": 0, "list": []}
        })
    );
    let zelda = api.data(&query(games.zelda), Some(&me)).await["gameById"].clone();
    assert_eq!(zelda["launcher"], json!({"kind": "RETROARCH", "retroArchCore": "snes9x"}));
    // A column nobody can read is no save location.
    assert_eq!((&zelda["savePaths"], &zelda["savePathSource"]), (&json!([]), &json!("NONE")));
    assert_eq!((&zelda["steamAppId"], &zelda["steamBuildId"]), (&Value::Null, &Value::Null));
    // No build number: a digest of size, file count and the moment of the last change.
    let version = zelda["version"].as_str().unwrap();
    assert!(version.len() == 16 && version.chars().all(|c| c.is_ascii_hexdigit()), "{version}");
    assert!(api.data("{ games { content { sizeBytes } } }", Some(&me)).await["games"]["content"].to_string().contains("1024.0"));

    assert_eq!(api.data(&query(games.hidden), Some(&me)).await["gameById"], Value::Null);
    assert_eq!(api.data(&query(games.hidden), Some(&boss)).await["gameById"]["titleId"], "BLUS12345");
    assert_eq!(api.data(&query(Uuid::new_v4()), Some(&me)).await["gameById"], Value::Null);

    let platforms = api.data("{ gamePlatforms { platform folderNames entryExtensions companionExtensions launcher { kind retroArchCore } } }", Some(&me)).await["gamePlatforms"].clone();
    assert_eq!(platforms.as_array().unwrap().len(), 15);
    assert_eq!(platforms[0], json!({"platform": "NES", "folderNames": ["nes"], "entryExtensions": ["nes", "fds"], "companionExtensions": [], "launcher": {"kind": "RETROARCH", "retroArchCore": "mesen"}}));
    assert_eq!(platforms[14]["launcher"], json!({"kind": "STEAM", "retroArchCore": null}));
    assert_eq!(api.refusal("{ gamePlatforms { platform } }", None).await, "UNAUTHORIZED");
    api.db.close().await;
}

#[tokio::test]
async fn play_time_adds_up_and_save_locations_can_be_overruled() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let games = games(pool).await;
    let (me, other, boss) = (user("me"), user("other"), admin("boss"));
    let played = |game: Uuid, duration: i64| {
        format!("mutation {{ recordGamePlayed(gameId: \"{game}\", durationMs: {duration}) {{ playQueueItemId progressInMilliseconds watched }} }}")
    };
    let status = api.data(&played(games.portal, 90_000), Some(&me)).await["recordGamePlayed"].clone();
    assert_eq!(status, json!({"playQueueItemId": games.portal.to_string(), "progressInMilliseconds": 90_000, "watched": false}));
    // A clock that ran backwards takes nothing away.
    api.data(&played(games.portal, -500), Some(&me)).await;
    assert_eq!(api.data(&played(games.portal, 10_000), Some(&me)).await["recordGamePlayed"]["progressInMilliseconds"], 100_000);
    assert_eq!(count(pool, "select count(*) from watch_status_entity where game_entity_id is not null and play_time_ms = 100000").await, 1);
    assert_eq!(count(pool, "select count(*) from continue_watching where game_entity_id is not null").await, 1);
    let shown = "{ games { content { name lastPlayed playTimeMs } } }";
    let mine = api.data(shown, Some(&me)).await["games"]["content"].clone();
    assert_eq!((&mine[0]["lastPlayed"], &mine[0]["playTimeMs"]), (&Value::Null, &json!(0.0)));
    assert_eq!(mine[1]["playTimeMs"], 100_000.0);
    let last = mine[1]["lastPlayed"].as_str().unwrap();
    assert!(chrono::DateTime::parse_from_rfc3339(last).is_ok() && last.ends_with('Z'), "{last}");
    assert_eq!(api.data(shown, Some(&other)).await["games"]["content"][1]["playTimeMs"], 0.0);
    assert_eq!(api.refusal(&played(games.hidden, 1), Some(&me)).await, "NOT_FOUND");
    assert_eq!(api.refusal(&played(Uuid::new_v4(), 1), Some(&me)).await, "NOT_FOUND");
    assert_eq!(api.refusal(&played(games.portal, 1), None).await, "UNAUTHORIZED");

    let overrule = |game: Uuid, paths: &str| {
        format!(
            "mutation {{ updateGameSavePaths(gameId: \"{game}\", savePaths: {paths}) {{ savePaths {{ path os }} savePathSource
               savePathOverride {{ path }} }} }}"
        )
    };
    assert_eq!(api.refusal(&overrule(games.portal, "[\"x\"]"), Some(&me)).await, "FORBIDDEN");
    let game = api.data(&overrule(games.portal, "[\"  <home>/.portal \", \" \", \"<base>/\\\"q\\\"\"]"), Some(&boss)).await["updateGameSavePaths"].clone();
    assert_eq!(game["savePaths"], json!([{"path": "<home>/.portal", "os": null}, {"path": "<base>/\"q\"", "os": null}]));
    assert_eq!((&game["savePathSource"], &game["savePathOverride"][0]["path"]), (&json!("ADMIN"), &json!("<home>/.portal")));
    let stored: String = sqlx::query_scalar("select save_paths from game_entity where id = $1").bind(games.portal).fetch_one(pool).await.unwrap();
    assert_eq!(stored, r#"[{"path":"<home>/.portal","os":null},{"path":"<base>/\"q\"","os":null}]"#);
    // Nothing left of it: what the manifest says applies again.
    let game = api.data(&overrule(games.portal, "[\" \"]"), Some(&boss)).await["updateGameSavePaths"].clone();
    assert_eq!((&game["savePathSource"], &game["savePathOverride"]), (&json!("MANIFEST"), &json!([])));
    assert_eq!(count(pool, "select count(*) from game_entity where save_paths is null and name = 'Portal'").await, 1);
    assert_eq!(api.refusal(&overrule(Uuid::new_v4(), "[]"), Some(&boss)).await, "NOT_FOUND");
    api.db.close().await;
}

#[tokio::test]
async fn saves_and_achievements_are_the_callers_own() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let games = games(pool).await;
    let (me, other) = (user("me"), user("other"));
    let (my_id, their_id) = (api.user_id(&me).await, api.user_id(&other).await);
    for (owner, version, size) in [(my_id, 1, 100), (my_id, 2, 2_000_000), (their_id, 1, 5)] {
        put(
            pool,
            "game_save_entity",
            json!({"user_entity_id": owner, "game_entity_id": games.portal, "version": version,
                   "cache_directory_entity_id": games.directory, "stored_path": format!("/cache/saves/{owner}/{version}.zip"),
                   "size_bytes": size, "sha256": "ab".repeat(32), "device_name": "desk", "note": "n",
                   "date_created": "2026-04-04T04:04:04Z"}),
        )
        .await;
    }
    let icon = put(pool, "image_entity", json!({"directory_entity_id": games.directory, "path": "/cache/icons/cake.png", "type": "ICON", "game_entity_id": games.portal})).await;
    let achievement = |game: Uuid, name: &'static str, order: i32, more: Value| {
        let mut fields = json!({"game_entity_id": game, "source": "STEAM", "external_id": name, "name": name, "sort_order": order});
        for (key, value) in more.as_object().unwrap() {
            fields[key] = value.clone();
        }
        put(pool, "game_achievement_entity", fields)
    };
    let cake = achievement(games.portal, "Cake", 2, json!({"description": "A lie.", "icon_image_entity_id": icon})).await;
    let lab = achievement(games.portal, "Lab Rat", 1, json!({"hidden": true})).await;
    achievement(games.portal, "Aperture", 2, json!({})).await;
    let secret = achievement(games.hidden, "Trophy", 0, json!({"source": "PS3_TROPHY", "grade": "GOLD"})).await;
    let unlock = |owner: Uuid, achievement: Uuid, at: &'static str| {
        put(pool, "user_game_achievement_entity", json!({"user_entity_id": owner, "game_achievement_entity_id": achievement, "unlocked_at": at}))
    };
    unlock(my_id, cake, "2026-06-02T10:00:00Z").await;
    unlock(my_id, lab, "2026-06-03T10:00:00.750Z").await;
    unlock(my_id, secret, "2026-06-04T10:00:00Z").await;
    unlock(their_id, cake, "2026-06-05T10:00:00Z").await;

    let query = format!(
        "{{ gameById(id: \"{}\") {{ saves {{ version sizeBytes sha256 deviceName note createdAt }}
           achievements {{ total unlocked list {{ source externalId name description grade hidden unlockedAt icon {{ path }} game {{ name }} }} }} }} }}",
        games.portal
    );
    let game = api.data(&query, Some(&me)).await["gameById"].clone();
    assert_eq!(
        game["saves"],
        json!([
            {"version": 2, "sizeBytes": 2_000_000.0, "sha256": "ab".repeat(32), "deviceName": "desk", "note": "n", "createdAt": "2026-04-04T04:04:04Z"},
            {"version": 1, "sizeBytes": 100.0, "sha256": "ab".repeat(32), "deviceName": "desk", "note": "n", "createdAt": "2026-04-04T04:04:04Z"}
        ])
    );
    assert_eq!((&game["achievements"]["total"], &game["achievements"]["unlocked"]), (&json!(3), &json!(2)));
    assert_eq!(names(&game["achievements"]["list"], "name"), ["Lab Rat", "Aperture", "Cake"]);
    assert_eq!(
        game["achievements"]["list"][2],
        json!({"source": "STEAM", "externalId": "Cake", "name": "Cake", "description": "A lie.", "grade": null, "hidden": false,
               "unlockedAt": "2026-06-02T10:00:00Z", "icon": {"path": "/cache/icons/cake.png"}, "game": {"name": "Portal"}})
    );
    assert_eq!((&game["achievements"]["list"][0]["hidden"], &game["achievements"]["list"][1]["unlockedAt"]), (&json!(true), &Value::Null));
    let theirs = api.data(&query, Some(&other)).await["gameById"].clone();
    assert_eq!(theirs["saves"].as_array().unwrap().len(), 1);
    assert_eq!(theirs["achievements"]["unlocked"], 1);
    let list = api.data("{ games { content { name saves { version } achievements { total unlocked } } } }", Some(&me)).await;
    assert_eq!(list["games"]["content"][0], json!({"name": "Mario", "saves": [], "achievements": {"total": 0, "unlocked": 0}}));
    assert_eq!(list["games"]["content"][1]["achievements"], json!({"total": 3, "unlocked": 2}));

    // The newest first, and nothing of a game the caller may not see any more.
    let recent = |limit: &str| format!("{{ recentAchievements{limit} {{ name unlockedAt grade game {{ title }} }} }}");
    assert_eq!(
        api.data(&recent(""), Some(&me)).await["recentAchievements"],
        json!([
            {"name": "Lab Rat", "unlockedAt": "2026-06-03T10:00:00.750Z", "grade": null, "game": {"title": "Portal™"}},
            {"name": "Cake", "unlockedAt": "2026-06-02T10:00:00Z", "grade": null, "game": {"title": "Portal™"}}
        ])
    );
    // The limit counts before that: the one newest is of the hidden game.
    assert_eq!(api.data(&recent("(limit: 1)"), Some(&me)).await["recentAchievements"], json!([]));
    assert_eq!(api.data(&recent("(limit: -4)"), Some(&me)).await["recentAchievements"], json!([]));
    assert_eq!(names(&api.data(&recent("(limit: 2)"), Some(&me)).await["recentAchievements"], "name"), ["Lab Rat"]);
    assert_eq!(names(&api.data(&recent(""), Some(&other)).await["recentAchievements"], "name"), ["Cake"]);
    assert_eq!(api.refusal(&recent(""), None).await, "UNAUTHORIZED");
    api.db.close().await;
}

#[tokio::test]
async fn the_providers_in_use_are_credited() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let query = "{ attributions { source name url notice license } }";
    // Readable by anybody, as an about page is.
    assert_eq!(api.data(query, None).await["attributions"], json!([]));
    let directory = directory(pool).await;
    for source in ["WIKIPEDIA", "TMDB", "LOCAL_FILE", "PODCAST_FEED", "TMDB"] {
        put(pool, "metadata_entity", json!({"source": source, "title": "t"})).await;
    }
    put(pool, "metadata_entity", json!({"title": "no source"})).await;
    for source in ["WIKIMEDIA_COMMONS", "TMDB", "USER", "STEAM"] {
        put(pool, "image_entity", json!({"directory_entity_id": directory, "path": format!("/c/{source}.jpg"), "type": "COVER", "source": source})).await;
    }
    assert_eq!(
        api.data(query, None).await["attributions"],
        json!([
            {"source": "TMDB", "name": "TMDB", "url": "https://www.themoviedb.org",
             "notice": "This product uses the TMDB API but is not endorsed or certified by TMDB.", "license": null},
            {"source": "WIKIMEDIA_COMMONS", "name": "Wikimedia Commons", "url": "https://commons.wikimedia.org",
             "notice": null, "license": "Varies per file (see Wikimedia Commons)"},
            {"source": "WIKIPEDIA", "name": "Wikipedia", "url": "https://www.wikipedia.org", "notice": null, "license": "CC BY-SA 4.0"},
            {"source": "STEAM", "name": "Steam", "url": "https://store.steampowered.com", "notice": null, "license": null},
            {"source": "USER", "name": "User", "url": null, "notice": null, "license": null}
        ])
    );
    api.db.close().await;
}
