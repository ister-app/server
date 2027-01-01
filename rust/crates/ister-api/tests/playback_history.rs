mod common;
mod playback_fixtures;

use common::{admin, api, user};
use playback_fixtures::Seed;
use serde_json::{Value, json};
use uuid::Uuid;

#[tokio::test]
async fn plays_are_marked_listed_and_taken_back() {
    let Some(api) = api().await else { return };
    let seed = Seed::of(&api);
    let open = seed.library("MUSIC", true).await;
    let closed = seed.library("MUSIC", false).await;
    let films = seed.library("MOVIE", true).await;
    let film = seed.movie(films, "Heat").await;
    let (artist, album, tracks) = seed.album(open, "Blue", 2).await;
    let (_, hidden_album, hidden_tracks) = seed.album(closed, "Grey", 1).await;
    // The artist also plays on the hidden album's track.
    sqlx::query("update track_entity set person_entity_id = $2 where id = $1")
        .bind(hidden_tracks[0])
        .bind(artist)
        .execute(&api.db.pool)
        .await
        .unwrap();
    let (me, other, boss) = (user("me"), user("other"), admin("boss"));

    let mark = |kind: &str, media: Uuid| format!("mutation {{ markPlayed(mediaType: {kind}, mediaId: \"{media}\") {{ id watched progressInMilliseconds track {{ id }} }} }}");
    assert_eq!(api.refusal(&mark("TRACK", tracks[0]), None).await, "UNAUTHORIZED");
    let first = api.data(&mark("TRACK", tracks[0]), Some(&me)).await["markPlayed"].clone();
    assert_eq!(first["watched"], true);
    assert_eq!(first["track"]["id"], tracks[0].to_string());
    let second = api.data(&mark("TRACK", tracks[0]), Some(&me)).await["markPlayed"].clone();
    assert_ne!(first["id"], second["id"]);
    api.data(&mark("TRACK", tracks[1]), Some(&me)).await;
    // What is hidden from the caller or is not there is not found.
    assert_eq!(api.refusal(&mark("TRACK", hidden_tracks[0]), Some(&me)).await, "NOT_FOUND");
    assert_eq!(api.refusal(&mark("TRACK", Uuid::new_v4()), Some(&me)).await, "NOT_FOUND");
    let hidden_play = api.data(&mark("TRACK", hidden_tracks[0]), Some(&boss)).await["markPlayed"].clone();
    assert_eq!(hidden_play["watched"], true);

    let history = |kind: &str, media: Uuid| format!("{{ playbackHistory(mediaType: {kind}, mediaId: \"{media}\") {{ id watched }} }}");
    assert_eq!(api.refusal(&history("TRACK", tracks[0]), None).await, "UNAUTHORIZED");
    let plays = api.data(&history("TRACK", tracks[0]), Some(&me)).await["playbackHistory"].clone();
    // One entry per play, the newest first.
    assert_eq!(plays.as_array().unwrap().len(), 2);
    assert_eq!(plays[0]["id"], second["id"]);
    assert_eq!(plays[1]["id"], first["id"]);
    assert_eq!(api.data(&history("TRACK", tracks[0]), Some(&other)).await["playbackHistory"], json!([]));
    assert_eq!(api.data(&history("TRACK", hidden_tracks[0]), Some(&me)).await["playbackHistory"], json!([]));
    assert_eq!(api.data(&history("TRACK", Uuid::new_v4()), Some(&me)).await["playbackHistory"], json!([]));
    assert_eq!(api.data(&history("TRACK", hidden_tracks[0]), Some(&boss)).await["playbackHistory"].as_array().unwrap().len(), 1);

    let of = |scope: &str, id: Uuid, limit: &str| format!("{{ trackPlaybackHistory(scope: {scope}, id: \"{id}\"{limit}) {{ id track {{ id }} }} }}");
    assert_eq!(api.refusal(&of("ALBUM", album, ""), None).await, "UNAUTHORIZED");
    let on_album = api.data(&of("ALBUM", album, ""), Some(&me)).await["trackPlaybackHistory"].clone();
    assert_eq!(on_album.as_array().unwrap().len(), 3);
    assert_eq!(on_album[0]["track"]["id"], tracks[1].to_string());
    assert_eq!(api.data(&of("ALBUM", album, ", limit: 2"), Some(&me)).await["trackPlaybackHistory"].as_array().unwrap().len(), 2);
    assert_eq!(api.data(&of("ALBUM", hidden_album, ""), Some(&me)).await["trackPlaybackHistory"], json!([]));
    assert_eq!(api.data(&of("ALBUM", Uuid::new_v4(), ""), Some(&me)).await["trackPlaybackHistory"], json!([]));
    assert_eq!(api.data(&of("ALBUM", hidden_album, ""), Some(&boss)).await["trackPlaybackHistory"].as_array().unwrap().len(), 1);
    // By artist: across libraries, but only those the caller may see.
    assert_eq!(api.data(&of("ARTIST", artist, ""), Some(&me)).await["trackPlaybackHistory"].as_array().unwrap().len(), 3);
    assert_eq!(api.data(&of("ARTIST", artist, ""), Some(&boss)).await["trackPlaybackHistory"].as_array().unwrap().len(), 1);
    assert_eq!(api.data(&of("ARTIST", artist, ""), Some(&other)).await["trackPlaybackHistory"], json!([]));

    // Only the caller's own entries go.
    let delete = |id: &Value| format!("mutation {{ deleteWatchStatus(id: \"{}\") }}", id.as_str().unwrap());
    assert_eq!(api.refusal(&delete(&first["id"]), None).await, "UNAUTHORIZED");
    assert_eq!(api.data(&delete(&first["id"]), Some(&other)).await["deleteWatchStatus"], false);
    assert_eq!(api.data(&delete(&first["id"]), Some(&me)).await["deleteWatchStatus"], true);
    assert_eq!(api.data(&delete(&first["id"]), Some(&me)).await["deleteWatchStatus"], false);
    assert_eq!(api.data(&history("TRACK", tracks[0]), Some(&me)).await["playbackHistory"], json!([{"id": second["id"], "watched": true}]));

    // A film, which continue watching keeps a row for.
    let played = api.data(&format!("mutation {{ markPlayed(mediaType: MOVIE, mediaId: \"{film}\") {{ id movie {{ name }} }} }}"), Some(&me)).await;
    assert_eq!(played["markPlayed"]["movie"]["name"], "Heat");
    let kept: i64 = sqlx::query_scalar("select count(*) from continue_watching where group_id = $1")
        .bind(film)
        .fetch_one(&api.db.pool)
        .await
        .unwrap();
    assert_eq!(kept, 1);
    assert_eq!(api.data(&delete(&played["markPlayed"]["id"]), Some(&me)).await["deleteWatchStatus"], true);
    api.db.close().await;
}
