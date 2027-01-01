mod browse_media_fixtures;
mod common;

use browse_media_fixtures::{directory, library, person, put, watch_status};
use common::{admin, api, user};
use serde_json::{Value, json};
use uuid::Uuid;

fn names(list: &Value, key: &str) -> Vec<String> {
    list.as_array().unwrap().iter().map(|item| item[key].as_str().unwrap().to_string()).collect()
}

struct Music {
    hidden_library: Uuid,
    miles: Uuid,
    alpha: Uuid,
    hidden: Uuid,
    so_what: Uuid,
    guest: Uuid,
}

async fn music(pool: &sqlx::PgPool) -> Music {
    let open = library(pool, "MUSIC", "Music", true).await;
    let hidden_library = library(pool, "MUSIC", "Private", false).await;
    let miles = person(pool, "Miles Davis").await;
    let various = person(pool, "Various Artists").await;
    let album = |library: Uuid, artist: Uuid, name: &'static str, year: i32, created: &'static str| {
        put(
            pool,
            "album_entity",
            json!({"library_entity_id": library, "person_entity_id": artist, "name": name, "release_year": year,
                   "date_created": created}),
        )
    };
    let alpha = album(open, miles, "Alpha", 0, "2026-01-03T10:00:00.120Z").await;
    album(open, miles, "Beta", 2005, "2026-01-02T10:00:00Z").await;
    let gamma = album(open, various, "Gamma", 1980, "2026-01-01T10:00:00Z").await;
    let hidden = album(hidden_library, miles, "Hidden", 1970, "2026-01-04T10:00:00Z").await;
    for (released, title) in [("2001-05-01", "Alpha (remaster)"), ("1999-03-02", "Alpha")] {
        put(pool, "metadata_entity", json!({"album_entity_id": alpha, "released": released, "title": title})).await;
    }
    let track = |album: Uuid, artist: Uuid, disc: i32, number: i32, created: &'static str| {
        put(
            pool,
            "track_entity",
            json!({"album_entity_id": album, "person_entity_id": artist, "disc_number": disc, "number": number,
                   "date_created": created}),
        )
    };
    let so_what = track(alpha, miles, 1, 2, "2026-02-01T00:00:00Z").await;
    let blue = track(alpha, miles, 1, 1, "2026-02-02T00:00:00Z").await;
    let bonus = track(alpha, miles, 2, 1, "2026-02-03T00:00:00Z").await;
    // On somebody else's album: once as the artist of the track, once as a guest.
    let own = track(gamma, miles, 1, 1, "2026-02-04T00:00:00Z").await;
    let guest = track(gamma, various, 1, 2, "2026-02-05T00:00:00Z").await;
    track(gamma, various, 1, 3, "2026-02-06T00:00:00Z").await;
    track(hidden, miles, 1, 1, "2026-02-07T00:00:00Z").await;
    put(pool, "track_credit_entity", json!({"track_entity_id": guest, "person_entity_id": miles, "credit_type": "FEATURED", "position": 1})).await;
    put(pool, "track_credit_entity", json!({"track_entity_id": guest, "person_entity_id": various, "credit_type": "PRIMARY", "position": 0})).await;
    for (track, title, released) in [
        (so_what, "So What", "1959-08-17"),
        (blue, "Blue in Green", "1959-08-18"),
        (own, "Milestones", "1958-01-01"),
        (guest, "Autumn Leaves", "1958-02-01"),
    ] {
        put(pool, "metadata_entity", json!({"track_entity_id": track, "title": title, "released": released})).await;
    }
    // A second title of the same track: the smallest one sorts.
    put(pool, "metadata_entity", json!({"track_entity_id": so_what, "title": "Zo What", "date_created": "2026-07-01T00:00:00Z"})).await;
    let _ = bonus;
    let directory = directory(pool).await;
    put(pool, "image_entity", json!({"directory_entity_id": directory, "path": "/c/alpha.jpg", "type": "COVER", "album_entity_id": alpha})).await;
    put(pool, "media_file_entity", json!({"directory_entity_id": directory, "path": "/m/so_what.flac", "size": 10, "track_entity_id": so_what})).await;
    Music { hidden_library, miles, alpha, hidden, so_what, guest }
}

#[tokio::test]
async fn albums_are_paged_sorted_and_narrowed_to_what_the_caller_may_see() {
    let Some(api) = api().await else { return };
    let music = music(&api.db.pool).await;
    let (me, boss) = (user("me"), admin("boss"));
    let page = "content { name } totalElements totalPages number size";

    assert_eq!(api.refusal("{ albums { totalElements } }", None).await, "UNAUTHORIZED");
    let data = api.data(&format!("{{ albums {{ {page} }} }}"), Some(&me)).await;
    assert_eq!(names(&data["albums"]["content"], "name"), ["Alpha", "Beta", "Gamma"]);
    assert_eq!(data["albums"]["totalElements"], 3);
    assert_eq!((&data["albums"]["totalPages"], &data["albums"]["number"], &data["albums"]["size"]), (&json!(1), &json!(0), &json!(20)));
    assert_eq!(api.data("{ albums { totalElements } }", Some(&boss)).await["albums"]["totalElements"], 4);

    let data = api.data(&format!("{{ albums(page: 1, size: 2) {{ {page} }} }}"), Some(&me)).await;
    assert_eq!(names(&data["albums"]["content"], "name"), ["Gamma"]);
    assert_eq!((&data["albums"]["totalPages"], &data["albums"]["number"], &data["albums"]["size"]), (&json!(2), &json!(1), &json!(2)));
    let data = api.data("{ albums(page: -3, size: 100000) { number size } }", Some(&me)).await;
    assert_eq!(data["albums"], json!({"number": 0, "size": 200}));

    let sorted = api.data("{ albums(sorting: RELEASE_YEAR, sortingOrder: DESCENDING) { content { name } } }", Some(&me)).await;
    assert_eq!(names(&sorted["albums"]["content"], "name"), ["Beta", "Gamma", "Alpha"]);
    let sorted = api.data("{ albums(sorting: DATE_CREATED) { content { name } } }", Some(&me)).await;
    assert_eq!(names(&sorted["albums"]["content"], "name"), ["Gamma", "Beta", "Alpha"]);

    // Of an artist: their own albums, from every library the caller may see.
    let own = format!("{{ albums(artistId: \"{}\") {{ content {{ name }} totalElements }} }}", music.miles);
    assert_eq!(names(&api.data(&own, Some(&me)).await["albums"]["content"], "name"), ["Alpha", "Beta"]);
    assert_eq!(api.data(&own, Some(&boss)).await["albums"]["totalElements"], 3);
    let nobody = format!("{{ albums(artistId: \"{}\") {{ totalElements totalPages }} }}", Uuid::new_v4());
    assert_eq!(api.data(&nobody, Some(&me)).await["albums"], json!({"totalElements": 0, "totalPages": 0}));
    // The albums of others the artist is on.
    let appears = format!("{{ albums(appearsOnArtistId: \"{}\") {{ content {{ name }} totalElements }} }}", music.miles);
    let data = api.data(&appears, Some(&me)).await;
    assert_eq!((names(&data["albums"]["content"], "name"), &data["albums"]["totalElements"]), (vec!["Gamma".to_string()], &json!(1)));

    let closed = format!("{{ albums(libraryId: \"{}\") {{ totalElements }} }}", music.hidden_library);
    assert_eq!(api.data(&closed, Some(&me)).await["albums"]["totalElements"], 0);
    assert_eq!(api.data(&closed, Some(&boss)).await["albums"]["totalElements"], 1);
    let closed = format!("{{ albums(libraryId: \"{}\", appearsOnArtistId: \"{}\") {{ totalElements }} }}", music.hidden_library, music.miles);
    assert_eq!(api.data(&closed, Some(&me)).await["albums"]["totalElements"], 0);
    assert_eq!(api.refusal("{ albums(libraryId: \"nonsense\") { totalElements } }", Some(&me)).await, "BAD_REQUEST");

    // With a filter the list comes from the filter engine, within the same libraries.
    let filtered = |more: &str| {
        format!(
            "{{ albums(filter: {{match: ALL, conditions: [{{field: ARTIST_NAME, operator: CONTAINS, value: \"miles\"}}]}}{more})
               {{ content {{ name }} totalElements size }} }}"
        )
    };
    let data = api.data(&filtered(""), Some(&me)).await;
    assert_eq!(names(&data["albums"]["content"], "name"), ["Alpha", "Beta"]);
    assert_eq!((&data["albums"]["totalElements"], &data["albums"]["size"]), (&json!(2), &json!(20)));
    assert_eq!(api.data(&filtered(""), Some(&boss)).await["albums"]["totalElements"], 3);
    let closed = filtered(&format!(", libraryId: \"{}\"", music.hidden_library));
    assert_eq!(api.data(&closed, Some(&me)).await["albums"]["totalElements"], 0);
    let tracks = "{ tracks(filter: {match: ALL, conditions: [{field: TITLE, operator: CONTAINS, value: \"what\"}]})
        { content { number } totalElements } }";
    assert_eq!(api.data(tracks, Some(&me)).await["tracks"], json!({"content": [{"number": 2}], "totalElements": 1}));
    api.db.close().await;
}

#[tokio::test]
async fn an_album_shows_its_artist_tracks_year_and_artwork() {
    let Some(api) = api().await else { return };
    let music = music(&api.db.pool).await;
    let (me, boss) = (user("me"), admin("boss"));
    let query = |id: Uuid| {
        format!(
            "{{ albumById(id: \"{id}\") {{ name releaseYear dateAdded artist {{ name }} tracks {{ discNumber number }}
               metadata {{ title released }} images {{ path type }} }} }}"
        )
    };
    let album = api.data(&query(music.alpha), Some(&me)).await["albumById"].clone();
    assert_eq!(album["name"], "Alpha");
    // Its own year is unknown: the earliest its metadata names.
    assert_eq!(album["releaseYear"], 1999);
    assert_eq!(album["dateAdded"], "2026-01-03T10:00:00.120Z");
    assert_eq!(album["artist"], json!({"name": "Miles Davis"}));
    assert_eq!(
        album["tracks"],
        json!([{"discNumber": 1, "number": 1}, {"discNumber": 1, "number": 2}, {"discNumber": 2, "number": 1}])
    );
    assert_eq!(album["metadata"].as_array().unwrap().len(), 2);
    assert!(album["metadata"].as_array().unwrap().contains(&json!({"title": "Alpha", "released": "1999-03-02"})));
    assert_eq!(album["images"], json!([{"path": "/c/alpha.jpg", "type": "COVER"}]));

    assert_eq!(api.data(&query(music.hidden), Some(&me)).await["albumById"], Value::Null);
    let hidden = api.data(&query(music.hidden), Some(&boss)).await["albumById"].clone();
    assert_eq!((&hidden["releaseYear"], &hidden["images"], &hidden["metadata"]), (&json!(1970), &json!([]), &json!([])));
    assert_eq!(api.data(&query(Uuid::new_v4()), Some(&me)).await["albumById"], Value::Null);
    assert_eq!(api.refusal(&query(music.alpha), None).await, "UNAUTHORIZED");
    // A list asks each of these once for all its albums.
    let list = api.data("{ albums { content { name releaseYear artist { name } tracks { number } } } }", Some(&me)).await;
    let years: Vec<i64> = list["albums"]["content"].as_array().unwrap().iter().map(|a| a["releaseYear"].as_i64().unwrap()).collect();
    assert_eq!(years, [1999, 2005, 1980]);
    assert_eq!(list["albums"]["content"][2]["artist"]["name"], "Various Artists");
    api.db.close().await;
}

#[tokio::test]
async fn tracks_are_sorted_by_what_their_metadata_says() {
    let Some(api) = api().await else { return };
    let music = music(&api.db.pool).await;
    let (me, boss) = (user("me"), admin("boss"));
    let titles = |data: &Value| -> Vec<Value> {
        data["tracks"]["content"].as_array().unwrap().iter().map(|t| t["metadata"].get(0).map_or(Value::Null, |m| m["title"].clone())).collect()
    };
    let content = "content { metadata { title } } totalElements";

    // By title; a track without one comes last, whichever way.
    let data = api.data(&format!("{{ tracks {{ {content} size }} }}"), Some(&me)).await;
    assert_eq!(titles(&data), [json!("Autumn Leaves"), json!("Blue in Green"), json!("Milestones"), json!("So What"), Value::Null, Value::Null]);
    assert_eq!((&data["tracks"]["totalElements"], &data["tracks"]["size"]), (&json!(6), &json!(20)));
    assert_eq!(api.data("{ tracks { totalElements } }", Some(&boss)).await["tracks"]["totalElements"], 7);
    let data = api.data(&format!("{{ tracks(sortingOrder: DESCENDING, size: 3) {{ {content} totalPages }} }}"), Some(&me)).await;
    assert_eq!(titles(&data), ["So What", "Milestones", "Blue in Green"]);
    assert_eq!(data["tracks"]["totalPages"], 2);
    let data = api.data(&format!("{{ tracks(sorting: RELEASE_YEAR, size: 2) {{ {content} }} }}"), Some(&me)).await;
    assert_eq!(titles(&data), ["Milestones", "Autumn Leaves"]);
    let data = api.data(&format!("{{ tracks(sorting: DATE_CREATED, sortingOrder: DESCENDING, size: 2, page: 1) {{ {content} }} }}"), Some(&me)).await;
    assert_eq!(titles(&data), [json!("Milestones"), Value::Null]);

    // Of an artist: their tracks, the tracks of their albums, and the ones they are a guest on.
    let of = |sorting: &str| format!("{{ tracks(artistId: \"{}\", sorting: {sorting}) {{ {content} }} }}", music.miles);
    let data = api.data(&of("NAME"), Some(&me)).await;
    assert_eq!(titles(&data), [json!("Autumn Leaves"), json!("Blue in Green"), json!("Milestones"), json!("So What"), Value::Null]);
    assert_eq!(data["tracks"]["totalElements"], 5);
    assert_eq!(api.data(&of("DATE_CREATED"), Some(&boss)).await["tracks"]["totalElements"], 6);
    let closed = format!("{{ tracks(libraryId: \"{}\") {{ totalElements }} }}", music.hidden_library);
    assert_eq!(api.data(&closed, Some(&me)).await["tracks"]["totalElements"], 0);
    assert_eq!(api.data(&closed, Some(&boss)).await["tracks"]["totalElements"], 1);
    assert_eq!(api.refusal("{ tracks { totalElements } }", None).await, "UNAUTHORIZED");
    api.db.close().await;
}

#[tokio::test]
async fn a_track_shows_who_is_on_it_and_how_often_the_caller_played_it() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let music = music(pool).await;
    let (me, other) = (user("me"), user("other"));
    let my_id = api.user_id(&me).await;
    for (item, updated) in [(Uuid::new_v4(), "2026-03-01T08:00:00Z"), (Uuid::new_v4(), "2026-03-02T09:30:00.500Z")] {
        watch_status(pool, my_id, "track_entity_id", music.so_what, json!({"play_queue_item_id": item, "date_updated": updated})).await;
    }
    let query = |id: Uuid| {
        format!(
            "{{ trackById(id: \"{id}\") {{ number discNumber dateAdded playCount lastPlayedAt artist {{ name }}
               artists {{ position type person {{ name }} }} album {{ name }} metadata {{ title }} mediaFile {{ path }} }} }}"
        )
    };
    let track = api.data(&query(music.so_what), Some(&me)).await["trackById"].clone();
    assert_eq!((&track["number"], &track["discNumber"]), (&json!(2), &json!(1)));
    assert_eq!(track["dateAdded"], "2026-02-01T00:00:00Z");
    assert_eq!((&track["playCount"], &track["lastPlayedAt"]), (&json!(2), &json!("2026-03-02T09:30:00.500Z")));
    assert_eq!(track["artist"]["name"], "Miles Davis");
    assert_eq!(track["artists"], json!([]));
    assert_eq!(track["album"]["name"], "Alpha");
    assert_eq!(track["mediaFile"], json!([{"path": "/m/so_what.flac"}]));
    assert_eq!(track["metadata"].as_array().unwrap().len(), 2);
    // Somebody else never played it.
    let theirs = api.data(&query(music.so_what), Some(&other)).await["trackById"].clone();
    assert_eq!((&theirs["playCount"], &theirs["lastPlayedAt"]), (&Value::Null, &Value::Null));

    let guest = api.data(&query(music.guest), Some(&me)).await["trackById"].clone();
    assert_eq!(
        guest["artists"],
        json!([
            {"position": 0, "type": "PRIMARY", "person": {"name": "Various Artists"}},
            {"position": 1, "type": "FEATURED", "person": {"name": "Miles Davis"}}
        ])
    );
    assert_eq!(guest["mediaFile"], json!([]));

    let hidden_track: Uuid = sqlx::query_scalar("select id from track_entity where album_entity_id = $1")
        .bind(music.hidden)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(api.data(&query(hidden_track), Some(&me)).await["trackById"], Value::Null);
    assert_eq!(api.data(&query(hidden_track), Some(&admin("boss"))).await["trackById"]["album"]["name"], "Hidden");
    assert_eq!(api.data(&query(Uuid::new_v4()), Some(&me)).await["trackById"], Value::Null);
    api.db.close().await;
}
