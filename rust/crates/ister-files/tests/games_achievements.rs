//! What a client reports of the achievements of a game, and their icons.

mod games_support;

use axum::http::StatusCode;
use games_support::{World, principal, user};
use serde_json::{Value, json};

const JSON: (&str, &str) = ("Content-Type", "application/json");
const PNG: (&str, &str) = ("Content-Type", "image/png");

async fn report(world: &World, game: uuid::Uuid, who: &ister_web::Principal, body: Value) -> games_support::Answer {
    world.post(&format!("/game/{game}/achievements"), Some(who), &[JSON], body.to_string().as_bytes()).await
}

#[tokio::test]
async fn a_report_makes_the_definitions_and_the_callers_unlocks() {
    let Some(world) = World::create().await else { return };
    let (anna, bob) = (user("anna"), user("bob"));
    let game = world.rom("Star Road").await;
    let first = json!({"source": "STEAM", "deviceName": "attic", "complete": true, "achievements": [
        {"externalId": "WIN", "name": "Won", "description": "Win once", "unlockedAt": "2026-01-02T03:04:05Z"},
        {"externalId": "ALL", "name": "Everything", "hidden": true, "sortOrder": 2, "grade": "GOLD"},
        {"externalId": " ", "name": "Blank"},
        {"externalId": "NAMELESS"},
        {"name": "No id"}]});
    let answer = report(&world, game, &anna, first).await;
    assert_eq!((answer.status, answer.json()), (StatusCode::OK, json!({"total": 2, "unlocked": 1})));
    let row: (String, Option<String>, Option<String>, bool, i32) = sqlx::query_as(
        "select name, description, grade, hidden, sort_order from game_achievement_entity where external_id = 'ALL'",
    )
    .fetch_one(world.pool())
    .await
    .unwrap();
    assert_eq!(row, ("Everything".to_string(), None, Some("GOLD".to_string()), true, 2));
    let unlock = "select unlocked_at::text || '|' || device_name from user_game_achievement_entity";
    assert_eq!(world.value::<String>(unlock).await, "2026-01-02 03:04:05+00|attic");

    // A later moment for the same unlock changes nothing; an earlier one is the more precise.
    let later = json!({"source": "STEAM", "achievements": [
        {"externalId": "WIN", "name": "Won!", "unlockedAt": "2026-02-01T00:00:00Z"}]});
    assert_eq!(report(&world, game, &anna, later).await.json(), json!({"total": 2, "unlocked": 1}));
    assert_eq!(world.value::<String>(unlock).await, "2026-01-02 03:04:05+00|attic");
    let name = "select name from game_achievement_entity where external_id = 'WIN'";
    assert_eq!(world.value::<String>(name).await, "Won!");
    let described = "select description is null from game_achievement_entity where external_id = 'WIN'";
    assert!(world.value::<bool>(described).await);
    let earlier = json!({"source": "STEAM", "deviceName": "desk", "achievements": [
        {"externalId": "WIN", "name": "Won!", "unlockedAt": "2026-01-01T00:00:00Z"}]});
    report(&world, game, &anna, earlier).await;
    assert_eq!(world.value::<String>(unlock).await, "2026-01-01 00:00:00+00|attic");

    // Another user has unlocks of their own on the same definitions.
    let of_bob = json!({"source": "STEAM", "achievements": [
        {"externalId": "ALL", "name": "Everything", "hidden": true, "sortOrder": 2, "grade": "GOLD",
         "unlockedAt": "2026-03-01T00:00:00Z"}]});
    assert_eq!(report(&world, game, &bob, of_bob).await.json(), json!({"total": 2, "unlocked": 1}));
    // Another source is another set; the count of the game is over all of them.
    let trophies = json!({"source": "PS3_TROPHY", "achievements": [{"externalId": "WIN", "name": "Platinum"}]});
    assert_eq!(report(&world, game, &anna, trophies).await.json(), json!({"total": 3, "unlocked": 1}));
    world.close().await;
}

#[tokio::test]
async fn a_complete_set_drops_what_it_does_not_carry_and_nothing_else_does() {
    let Some(world) = World::create().await else { return };
    let (anna, bob) = (user("anna"), user("bob"));
    let game = world.rom("Star Road").await;
    let item = |id: &str| json!({"externalId": id, "name": id, "unlockedAt": "2026-01-02T03:04:05Z"});
    let all = json!({"source": "STEAM", "achievements": [item("A"), item("B"), item("C")]});
    assert_eq!(report(&world, game, &anna, all.clone()).await.json(), json!({"total": 3, "unlocked": 3}));
    assert_eq!(report(&world, game, &bob, all).await.json(), json!({"total": 3, "unlocked": 3}));
    report(&world, game, &anna, json!({"source": "PS3_TROPHY", "achievements": [item("T")]})).await;

    // A part of the set, or a complete set of nothing, takes nothing away.
    let partial = json!({"source": "STEAM", "achievements": [item("A")]});
    assert_eq!(report(&world, game, &anna, partial).await.json(), json!({"total": 4, "unlocked": 4}));
    let nothing = json!({"source": "STEAM", "complete": true, "achievements": []});
    assert_eq!(report(&world, game, &anna, nothing).await.json(), json!({"total": 4, "unlocked": 4}));

    let complete = json!({"source": "STEAM", "complete": true, "achievements": [item("A"), item("D")]});
    assert_eq!(report(&world, game, &anna, complete).await.json(), json!({"total": 3, "unlocked": 3}));
    let left: Vec<String> =
        sqlx::query_scalar("select source || ':' || external_id from game_achievement_entity order by 1")
            .fetch_all(world.pool())
            .await
            .unwrap();
    assert_eq!(left, ["PS3_TROPHY:T", "STEAM:A", "STEAM:D"]);
    // Everybody's unlocks of what went are gone with it.
    let bob_id = world.user_id("bob").await;
    let of_bob = format!("select count(*) from user_game_achievement_entity where user_entity_id = '{bob_id}'");
    assert_eq!(world.value::<i64>(&of_bob).await, 1);
    world.close().await;
}

#[tokio::test]
async fn a_report_that_cannot_be_read_is_refused() {
    let Some(world) = World::create().await else { return };
    let anna = user("anna");
    let game = world.rom("Star Road").await;
    let path = format!("/game/{game}/achievements");
    let missing = report(&world, game, &anna, json!({"achievements": []})).await;
    assert_eq!(missing.status, StatusCode::BAD_REQUEST);
    assert_eq!(missing.json()["detail"], json!("source and achievements are required"));
    assert_eq!(report(&world, game, &anna, json!({"source": "STEAM"})).await.status, StatusCode::BAD_REQUEST);
    let unknown = report(&world, game, &anna, json!({"source": "XBOX", "achievements": []})).await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
    assert_eq!(world.post(&path, Some(&anna), &[JSON], b"{not json").await.status, StatusCode::BAD_REQUEST);
    assert_eq!(world.post(&path, Some(&anna), &[], b"{}").await.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let guest = principal("guest", &[]);
    assert_eq!(world.post(&path, Some(&guest), &[JSON], b"{}").await.status, StatusCode::FORBIDDEN);
    assert_eq!(world.post(&path, None, &[JSON], b"{}").await.status, StatusCode::UNAUTHORIZED);
    let other = uuid::Uuid::new_v4();
    let body = json!({"source": "STEAM", "achievements": []}).to_string();
    let absent = world.post(&format!("/game/{other}/achievements"), Some(&anna), &[JSON], body.as_bytes()).await;
    assert_eq!(absent.status, StatusCode::NOT_FOUND);
    // An empty report of a game nothing is known of.
    let empty = world.post(&path, Some(&anna), &[JSON], body.as_bytes()).await;
    assert_eq!(empty.json(), json!({"total": 0, "unlocked": 0}));
    world.close().await;
}

#[tokio::test]
async fn an_icon_is_an_image_of_the_game_that_changes_with_its_bytes() {
    let config = |config: &mut ister_config::Config| config.set("app.ister.games.achievement-icon-max-bytes", "64B");
    let Some(world) = World::with(config).await else { return };
    let anna = user("anna");
    let game = world.rom("Star Road").await;
    let definitions = json!({"source": "PS3_TROPHY", "achievements": [{"externalId": "1/a", "name": "First"}]});
    report(&world, game, &anna, definitions).await;
    let path = format!("/game/{game}/achievements/PS3_TROPHY/1%2Fa/icon");
    let icon_of = "select icon_image_entity_id from game_achievement_entity";

    let stored = world.post(&path, Some(&anna), &[PNG], b"png one").await;
    assert_eq!((stored.status, stored.body.len()), (StatusCode::NO_CONTENT, 0), "{}", stored.text());
    let first: uuid::Uuid = world.value(icon_of).await;
    let (image_path, kind, of_game, source_uri): (String, String, uuid::Uuid, String) =
        sqlx::query_as("select path, type, game_entity_id, source_uri from image_entity where id = $1")
            .bind(first)
            .fetch_one(world.pool())
            .await
            .unwrap();
    assert_eq!((kind.as_str(), of_game), ("ICON", game));
    assert_eq!(source_uri, format!("achievement://{game}/PS3_TROPHY/1/a"));
    let folder = world.cache_dir().join(format!("achievements/{game}/ps3_trophy"));
    assert!(image_path.starts_with(&format!("{}/1_a-", folder.display())) && image_path.ends_with(".png"));
    assert_eq!(image_path.len(), folder.display().to_string().len() + "/1_a-".len() + 12 + ".png".len());
    assert_eq!(std::fs::read(&image_path).unwrap(), b"png one");

    // The same bytes again are the same image; other bytes are another one, and the old row goes.
    assert_eq!(world.post(&path, Some(&anna), &[], b"png one").await.status, StatusCode::NO_CONTENT);
    assert_eq!((world.value::<uuid::Uuid>(icon_of).await, world.count("image_entity").await), (first, 1));
    assert_eq!(world.post(&path, Some(&anna), &[PNG], b"png two").await.status, StatusCode::NO_CONTENT);
    let second: uuid::Uuid = world.value(icon_of).await;
    assert_ne!(second, first);
    assert_eq!(world.count("image_entity").await, 1);

    let none = format!("/game/{game}/achievements/PS3_TROPHY/none/icon");
    let unknown = world.post(&none, Some(&anna), &[PNG], b"png").await;
    assert_eq!((unknown.status, unknown.body.len()), (StatusCode::NOT_FOUND, 0));
    // The same id of another source is another achievement.
    let steam = world.post(&format!("/game/{game}/achievements/STEAM/1%2Fa/icon"), Some(&anna), &[PNG], b"png").await;
    assert_eq!(steam.status, StatusCode::NOT_FOUND);
    let odd = world.post(&format!("/game/{game}/achievements/XBOX/1/icon"), Some(&anna), &[PNG], b"png").await;
    assert_eq!(odd.status, StatusCode::BAD_REQUEST);
    let large = world.post(&path, Some(&anna), &[PNG], &[1u8; 65]).await;
    assert_eq!((large.status, &large.json()["detail"]), (StatusCode::BAD_REQUEST, &json!("Icon larger than 64B")));
    let text = world.post(&path, Some(&anna), &[("Content-Type", "text/plain")], b"png").await;
    assert_eq!(text.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(world.post(&path, Some(&principal("guest", &[])), &[PNG], b"png").await.status, StatusCode::FORBIDDEN);
    assert_eq!(world.value::<uuid::Uuid>(icon_of).await, second);
    world.close().await;
}
