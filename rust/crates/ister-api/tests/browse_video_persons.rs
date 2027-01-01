mod common;
#[macro_use]
mod browse_video_fixtures;

use browse_video_fixtures::{ago, directory, episode, grant, insert, library, movie, node, person, play, pluck, rate, season, show};
use common::{admin, api, user};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn persons_are_seen_through_their_library_or_through_what_they_play_in() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let music = library(pool, "Music", "MUSIC", true).await;
    let books = library(pool, "Books", "BOOK", true).await;
    let closed_music = library(pool, "Private music", "MUSIC", false).await;
    let films = library(pool, "Films", "MOVIE", true).await;
    let closed_series = library(pool, "Private series", "SHOW", false).await;
    let (me, boss, nobody) = (user("me"), admin("boss"), user("nobody"));
    api.user_id(&me).await;
    let disk = directory(pool, "disk", node(pool, "test-node").await, music).await;

    let bowie = person(pool, Some(music), "David Bowie").await;
    insert(pool, "person_entity", fields!["library_entity_id" => music, "name" => "Abba", "birth_year" => 1972i64, "date_created" => ago(5)]).await;
    let guest = person(pool, Some(music), "A guest").await;
    let author = person(pool, Some(books), "Zadie Smith").await;
    let secret = person(pool, Some(closed_music), "Secret artist").await;
    let actor = person(pool, None, "Harrison Ford").await;
    let tv_actor = person(pool, None, "Tv Actor").await;
    let low = insert(pool, "album_entity", fields!["library_entity_id" => music, "person_entity_id" => bowie, "name" => "Low", "release_year" => 1977i64]).await;
    insert(pool, "album_entity", fields!["library_entity_id" => music, "person_entity_id" => bowie, "name" => "Heroes", "release_year" => 1977i64]).await;
    let abba = sqlx::query_scalar::<_, Uuid>("select id from person_entity where name = 'Abba'").fetch_one(pool).await.unwrap();
    insert(pool, "album_entity", fields!["library_entity_id" => music, "person_entity_id" => abba, "name" => "Arrival", "release_year" => 1976i64]).await;
    insert(pool, "album_entity", fields!["library_entity_id" => closed_music, "person_entity_id" => secret, "name" => "Hidden", "release_year" => 2000i64]).await;
    insert(pool, "book_entity", fields!["library_entity_id" => books, "person_entity_id" => author, "name" => "White Teeth", "release_year" => 2000i64]).await;
    insert(pool, "metadata_entity", fields!["person_entity_id" => bowie, "language" => "eng", "description" => "A singer"]).await;
    insert(pool, "image_entity", fields!["person_entity_id" => bowie, "directory_entity_id" => disk, "path" => "/disk/bowie.jpg", "type" => "COVER"]).await;
    // A guest is credited on a track only.
    let track = insert(pool, "track_entity", fields!["person_entity_id" => bowie, "album_entity_id" => low, "number" => 1i64, "disc_number" => 1i64]).await;
    insert(pool, "track_credit_entity", fields!["track_entity_id" => track, "person_entity_id" => guest, "credit_type" => "FEATURED"]).await;
    let film = movie(pool, films, "Blade Runner", 1982, ago(1)).await;
    let hidden_show = show(pool, closed_series, "Hidden show", 2000).await;
    let hidden_season = season(pool, hidden_show, 1).await;
    let hidden_episode = episode(pool, hidden_show, hidden_season, 1, ago(1)).await;
    insert(pool, "credit_entity", fields!["person_entity_id" => actor, "movie_entity_id" => film, "credit_type" => "CAST", "cast_order" => 1i64, "character_name" => "Deckard"]).await;
    insert(pool, "credit_entity", fields!["person_entity_id" => actor, "show_entity_id" => hidden_show, "credit_type" => "CAST", "cast_order" => 0i64]).await;
    insert(pool, "credit_entity", fields!["person_entity_id" => tv_actor, "episode_entity_id" => hidden_episode, "credit_type" => "CAST"]).await;

    // The overview: by name; an artist of a music library without an album of their own and a
    // person of no library are not in it, unless the caller sees everything.
    let data = api.data("{ persons { content { name } totalElements totalPages number size } }", Some(&me)).await;
    assert_eq!(pluck(&data["persons"]["content"], "name"), ["Abba", "David Bowie", "Zadie Smith"]);
    assert_eq!(data["persons"]["totalElements"], 3);
    assert_eq!((&data["persons"]["size"], &data["persons"]["totalPages"]), (&json!(10), &json!(1)));
    let data = api.data("{ persons(sortingOrder: DESCENDING) { content { name } } }", Some(&boss)).await;
    assert_eq!(pluck(&data["persons"]["content"], "name"), ["Zadie Smith", "Tv Actor", "Secret artist", "Harrison Ford", "David Bowie", "Abba"]);
    let data = api.data("{ persons(sorting: DATE_CREATED, sortingOrder: ASCENDING, size: 1) { content { name birthYear } totalPages } }", Some(&me)).await;
    assert_eq!(data["persons"], json!({"content": [{"name": "Abba", "birthYear": 1972}], "totalPages": 3}));
    let one = |id| format!("{{ persons(libraryId: \"{id}\") {{ content {{ name }} totalElements }} }}");
    assert_eq!(pluck(&api.data(&one(books), Some(&me)).await["persons"]["content"], "name"), ["Zadie Smith"]);
    assert_eq!(api.data(&one(closed_music), Some(&me)).await["persons"]["totalElements"], 0);
    assert_eq!(api.data(&one(closed_music), Some(&boss)).await["persons"]["totalElements"], 1);
    assert_eq!(api.refusal("{ persons(sorting: RELEASE_YEAR) { size } }", Some(&me)).await, "INTERNAL_ERROR");
    assert_eq!(api.refusal("{ persons { size } }", None).await, "UNAUTHORIZED");
    let filtered = "{ persons(filter: {match: ALL, conditions: [{field: TITLE, operator: CONTAINS, value: \"bowie\"}]}) { content { name } totalElements } }";
    assert_eq!(api.data(filtered, Some(&me)).await["persons"], json!({"content": [{"name": "David Bowie"}], "totalElements": 1}));

    let query = |id: Uuid| {
        format!(
            "{{ personById(id: \"{id}\") {{
                name albums {{ name }} books {{ name }} metadata {{ description }} images {{ path }}
                credits {{ characterName castOrder movie {{ name }} show {{ name }} }}
            }} }}"
        )
    };
    let found = api.data(&query(bowie), Some(&me)).await["personById"].clone();
    assert_eq!(
        found,
        json!({
            "name": "David Bowie", "albums": [{"name": "Heroes"}, {"name": "Low"}], "books": [],
            "metadata": [{"description": "A singer"}], "images": [{"path": "/disk/bowie.jpg"}], "credits": []
        })
    );
    assert_eq!(api.data(&query(author), Some(&me)).await["personById"]["books"], json!([{"name": "White Teeth"}]));
    assert_eq!(api.data(&query(secret), Some(&me)).await["personById"], json!(null));
    assert_eq!(api.data(&query(secret), Some(&boss)).await["personById"]["name"], "Secret artist");
    assert_eq!(api.data(&query(Uuid::new_v4()), Some(&me)).await["personById"], json!(null));
    assert_eq!(api.refusal(&query(bowie), None).await, "UNAUTHORIZED");

    // An actor is seen by who may see something they play in, and shows only those credits.
    let found = api.data(&query(actor), Some(&me)).await["personById"].clone();
    assert_eq!(found["credits"], json!([{"characterName": "Deckard", "castOrder": 1, "movie": {"name": "Blade Runner"}, "show": null}]));
    let found = api.data(&query(actor), Some(&boss)).await["personById"].clone();
    assert_eq!(
        found["credits"],
        json!([
            {"characterName": null, "castOrder": 0, "movie": null, "show": {"name": "Hidden show"}},
            {"characterName": "Deckard", "castOrder": 1, "movie": {"name": "Blade Runner"}, "show": null}
        ])
    );
    assert_eq!(api.data(&query(tv_actor), Some(&me)).await["personById"], json!(null));
    assert_eq!(api.data(&query(tv_actor), Some(&boss)).await["personById"]["name"], "Tv Actor");
    grant(pool, api.user_id(&nobody).await, closed_series).await;
    let found = api.data(&query(tv_actor), Some(&nobody)).await["personById"].clone();
    assert_eq!(found["credits"], json!([{"characterName": null, "castOrder": null, "movie": null, "show": null}]));
    api.db.close().await;
}

#[tokio::test]
async fn somebody_who_sees_no_library_sees_no_actor() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let films = library(pool, "Films", "MOVIE", false).await;
    let film = movie(pool, films, "Blade Runner", 1982, ago(1)).await;
    let actor = person(pool, None, "Harrison Ford").await;
    insert(pool, "credit_entity", fields!["person_entity_id" => actor, "movie_entity_id" => film, "credit_type" => "CAST"]).await;
    let query = format!("{{ personById(id: \"{actor}\") {{ name }} }}");
    assert_eq!(api.data(&query, Some(&user("me"))).await["personById"], json!(null));
    assert_eq!(api.data("{ persons { totalElements } }", Some(&user("me"))).await["persons"]["totalElements"], 0);
    assert_eq!(api.data(&query, Some(&admin("boss"))).await["personById"]["name"], "Harrison Ford");
    api.db.close().await;
}

#[tokio::test]
async fn the_tracks_of_an_artist_are_ranked_for_the_caller() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let music = library(pool, "Music", "MUSIC", true).await;
    let closed = library(pool, "Private music", "MUSIC", false).await;
    let (me, other, boss) = (user("me"), user("other"), admin("boss"));
    let (my_id, other_id, boss_id) = (api.user_id(&me).await, api.user_id(&other).await, api.user_id(&boss).await);
    let bowie = person(pool, Some(music), "David Bowie").await;
    let queen = person(pool, Some(music), "Queen").await;
    let low = insert(pool, "album_entity", fields!["library_entity_id" => music, "person_entity_id" => bowie, "name" => "Low", "release_year" => 1977i64]).await;
    let hot_space = insert(pool, "album_entity", fields!["library_entity_id" => music, "person_entity_id" => queen, "name" => "Hot Space", "release_year" => 1982i64]).await;
    let bootleg = insert(pool, "album_entity", fields!["library_entity_id" => closed, "person_entity_id" => bowie, "name" => "Bootleg", "release_year" => 1978i64]).await;
    let track = |album, artist, number: i64, minutes| async move {
        insert(
            pool,
            "track_entity",
            fields!["album_entity_id" => album, "person_entity_id" => artist, "number" => number, "disc_number" => 1i64, "date_created" => ago(minutes)],
        )
        .await
    };
    // Numbers tell the tracks apart: 1 and 2 are on Bowie's album, 3 is Queen's track he
    // guests on, 4 is in a library only an admin sees, 5 is Queen's alone.
    let one = track(low, bowie, 1, 50).await;
    let two = track(low, bowie, 2, 40).await;
    let three = track(hot_space, queen, 3, 30).await;
    let four = track(bootleg, bowie, 4, 20).await;
    let five = track(hot_space, queen, 5, 10).await;
    insert(pool, "track_credit_entity", fields!["track_entity_id" => three, "person_entity_id" => bowie, "credit_type" => "FEATURED"]).await;
    for (who, what, minutes) in [(my_id, one, 30), (my_id, one, 20), (my_id, two, 5), (my_id, three, 10), (my_id, five, 1), (other_id, two, 2), (other_id, two, 3), (other_id, two, 4), (boss_id, four, 1), (boss_id, one, 2)] {
        play(pool, who, ("track_entity_id", what), true, 0, minutes).await;
    }
    rate(pool, my_id, ("track_entity_id", three), 9, 5).await;
    rate(pool, my_id, ("track_entity_id", one), 7, 2).await;
    rate(pool, my_id, ("track_entity_id", two), 7, 1).await;
    rate(pool, my_id, ("track_entity_id", five), 10, 1).await;
    rate(pool, other_id, ("track_entity_id", one), 1, 1).await;
    rate(pool, boss_id, ("track_entity_id", four), 3, 1).await;

    let query = format!(
        "{{ personById(id: \"{bowie}\") {{
            topPlayedTracks {{ number }} recentlyPlayedTracks {{ number }} topRatedTracks {{ number rating }}
            recentlyAddedTracks {{ number }} short: topPlayedTracks(limit: 1) {{ number }}
            none: recentlyAddedTracks(limit: 0) {{ number }}
        }} }}"
    );
    let mine = api.data(&query, Some(&me)).await["personById"].clone();
    assert_eq!(pluck(&mine["topPlayedTracks"], "number"), [1, 2, 3]);
    assert_eq!(pluck(&mine["recentlyPlayedTracks"], "number"), [2, 3, 1]);
    assert_eq!(pluck(&mine["topRatedTracks"], "number"), [3, 2, 1]);
    assert_eq!(pluck(&mine["topRatedTracks"], "rating"), [9, 7, 7]);
    assert_eq!(pluck(&mine["recentlyAddedTracks"], "number"), [3, 2, 1]);
    assert_eq!(pluck(&mine["short"], "number"), [1]);
    assert_eq!(pluck(&mine["none"], "number"), [3]);
    let theirs = api.data(&query, Some(&other)).await["personById"].clone();
    assert_eq!(pluck(&theirs["topPlayedTracks"], "number"), [2]);
    assert_eq!(pluck(&theirs["topRatedTracks"], "number"), [1]);
    // An admin also gets the tracks of the library nobody else sees.
    let all = api.data(&query, Some(&boss)).await["personById"].clone();
    assert_eq!(pluck(&all["topPlayedTracks"], "number"), [4, 1]);
    assert_eq!(pluck(&all["topRatedTracks"], "number"), [4]);
    assert_eq!(pluck(&all["recentlyAddedTracks"], "number"), [4, 3, 2, 1]);
    api.db.close().await;
}
