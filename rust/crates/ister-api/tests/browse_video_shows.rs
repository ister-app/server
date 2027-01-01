mod common;
#[macro_use]
mod browse_video_fixtures;

use browse_video_fixtures::{ago, directory, episode, insert, library, media_file, movie, node, person, play, pluck, rate, season, show, V};
use common::{admin, api, user};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn shows_are_listed_by_name_and_carry_their_seasons_and_episodes() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let series = library(pool, "Series", "SHOW", true).await;
    let closed = library(pool, "Private series", "SHOW", false).await;
    let me = user("me");
    let my_id = api.user_id(&me).await;
    let disk = directory(pool, "disk", node(pool, "test-node").await, series).await;
    let seinfeld = show(pool, series, "Seinfeld", 1989).await;
    show(pool, series, "Cheers", 1982).await;
    let hidden = show(pool, closed, "Dark", 2017).await;
    let second = season(pool, seinfeld, 2).await;
    let first = season(pool, seinfeld, 1).await;
    let pilot = episode(pool, seinfeld, first, 1, ago(30)).await;
    let stakeout = episode(pool, seinfeld, first, 2, ago(20)).await;
    let ex = episode(pool, seinfeld, second, 1, ago(10)).await;
    let hidden_season = season(pool, hidden, 1).await;
    let hidden_episode = episode(pool, hidden, hidden_season, 1, ago(1)).await;
    insert(pool, "metadata_entity", fields!["show_entity_id" => seinfeld, "language" => "eng", "title" => "Seinfeld", "genre" => "Comedy"]).await;
    insert(pool, "image_entity", fields!["show_entity_id" => seinfeld, "directory_entity_id" => disk, "path" => "/disk/s.jpg", "type" => "COVER"]).await;
    insert(pool, "image_entity", fields!["episode_entity_id" => pilot, "directory_entity_id" => disk, "path" => "/disk/tmdb.jpg", "type" => "BACKGROUND", "source_uri" => "tmdb://1"]).await;
    insert(pool, "image_entity", fields!["episode_entity_id" => pilot, "directory_entity_id" => disk, "path" => "/disk/local.jpg", "type" => "BACKGROUND"]).await;
    insert(pool, "metadata_entity", fields!["episode_entity_id" => pilot, "language" => "eng", "title" => "The Seinfeld Chronicles"]).await;
    let jerry = person(pool, None, "Jerry Seinfeld").await;
    insert(pool, "credit_entity", fields!["person_entity_id" => jerry, "show_entity_id" => seinfeld, "credit_type" => "CAST", "cast_order" => 0i64]).await;
    insert(pool, "credit_entity", fields!["person_entity_id" => jerry, "episode_entity_id" => pilot, "credit_type" => "CAST", "cast_order" => 0i64]).await;
    rate(pool, my_id, ("show_entity_id", seinfeld), 10, 1).await;
    rate(pool, my_id, ("episode_entity_id", pilot), 8, 1).await;
    play(pool, my_id, ("episode_entity_id", pilot), true, 0, 3).await;
    // One file that holds the two episodes of the first season, and one of the pilot alone.
    let double = media_file(pool, disk, "/disk/Seinfeld/s01e01-e02.mkv", ("episode_entity_id", pilot)).await;
    insert(pool, "media_file_episode_entity", fields!["media_file_entity_id" => double, "episode_entity_id" => stakeout, "part_number" => 2i64, "start_in_milliseconds" => 30_000i64, "duration_in_milliseconds" => 30_000i64]).await;
    insert(pool, "media_file_episode_entity", fields!["media_file_entity_id" => double, "episode_entity_id" => pilot, "part_number" => 1i64, "start_in_milliseconds" => 0i64, "duration_in_milliseconds" => 30_000i64]).await;
    let single = media_file(pool, disk, "/disk/Seinfeld/s02e01.mkv", ("episode_entity_id", ex)).await;

    let data = api.data("{ shows { content { name } totalElements totalPages number size } }", Some(&me)).await;
    assert_eq!(data["shows"], json!({"content": [{"name": "Cheers"}, {"name": "Seinfeld"}], "totalElements": 2, "totalPages": 1, "number": 0, "size": 10}));
    let data = api.data("{ shows(sorting: RELEASE_YEAR, sortingOrder: DESCENDING, size: 1) { content { name } totalPages } }", Some(&me)).await;
    assert_eq!(data["shows"], json!({"content": [{"name": "Seinfeld"}], "totalPages": 2}));
    let data = api.data("{ shows(sortingOrder: DESCENDING) { content { name } } }", Some(&admin("boss"))).await;
    assert_eq!(pluck(&data["shows"]["content"], "name"), ["Seinfeld", "Dark", "Cheers"]);
    let data = api.data(&format!("{{ shows(libraryId: \"{closed}\") {{ totalElements }} }}"), Some(&me)).await;
    assert_eq!(data["shows"]["totalElements"], 0);
    let filtered = "{ shows(filter: {match: ALL, conditions: [{field: TITLE, operator: CONTAINS, value: \"ein\"}]}) { content { name } totalElements } }";
    assert_eq!(api.data(filtered, Some(&me)).await["shows"], json!({"content": [{"name": "Seinfeld"}], "totalElements": 1}));
    assert_eq!(api.refusal("{ shows { size } }", None).await, "UNAUTHORIZED");

    let query = format!(
        "{{ showById(id: \"{seinfeld}\") {{
            name releaseYear rating
            seasons {{ number show {{ name }} episodes {{ number }} }}
            episodes {{ id number }}
            metadata {{ title genre }}
            images {{ path show {{ name }} directory {{ name }} }}
            cast {{ person {{ name }} show {{ name }} movie {{ id }} }}
        }} }}"
    );
    let found = api.data(&query, Some(&me)).await["showById"].clone();
    assert_eq!((&found["name"], &found["releaseYear"], &found["rating"]), (&json!("Seinfeld"), &json!(1989), &json!(10)));
    assert_eq!(
        found["seasons"],
        json!([
            {"number": 1, "show": {"name": "Seinfeld"}, "episodes": [{"number": 1}, {"number": 2}]},
            {"number": 2, "show": {"name": "Seinfeld"}, "episodes": [{"number": 1}]}
        ])
    );
    assert_eq!(pluck(&found["episodes"], "number"), [1, 1, 2]);
    assert_eq!(found["metadata"], json!([{"title": "Seinfeld", "genre": "Comedy"}]));
    assert_eq!(found["images"], json!([{"path": "/disk/s.jpg", "show": {"name": "Seinfeld"}, "directory": {"name": "disk"}}]));
    assert_eq!(found["cast"], json!([{"person": {"name": "Jerry Seinfeld"}, "show": {"name": "Seinfeld"}, "movie": null}]));
    assert_eq!(api.data(&format!("{{ showById(id: \"{hidden}\") {{ name }} }}"), Some(&me)).await["showById"], json!(null));

    let found = api.data(&format!("{{ seasonById(id: \"{first}\") {{ number show {{ name }} episodes {{ number }} }} }}"), Some(&me)).await;
    assert_eq!(found["seasonById"], json!({"number": 1, "show": {"name": "Seinfeld"}, "episodes": [{"number": 1}, {"number": 2}]}));
    let query = format!("{{ seasonById(id: \"{hidden_season}\") {{ number }} }}");
    assert_eq!(api.data(&query, Some(&me)).await["seasonById"], json!(null));
    assert_eq!(api.data(&query, Some(&admin("boss"))).await["seasonById"]["number"], 1);
    assert_eq!(api.data(&format!("{{ seasonById(id: \"{}\") {{ number }} }}", Uuid::new_v4()), Some(&me)).await["seasonById"], json!(null));
    assert_eq!(api.refusal(&query, None).await, "UNAUTHORIZED");

    let query = |id: Uuid| {
        format!(
            "{{ episodeById(id: \"{id}\") {{
                number rating show {{ name }} season {{ number }}
                metadata {{ title }} images {{ path sourceUri }}
                watchStatus {{ watched episode {{ number }} movie {{ id }} }}
                cast {{ person {{ name }} episode {{ number }} }}
                mediaFile {{ path episodes {{ number }} }}
                mediaFileParts {{ startInMilliseconds durationInMilliseconds mediaFile {{ id }} }}
            }} }}"
        )
    };
    let found = api.data(&query(pilot), Some(&me)).await["episodeById"].clone();
    assert_eq!((&found["number"], &found["rating"]), (&json!(1), &json!(8)));
    assert_eq!((&found["show"]["name"], &found["season"]["number"]), (&json!("Seinfeld"), &json!(1)));
    assert_eq!(found["metadata"], json!([{"title": "The Seinfeld Chronicles"}]));
    // Those without a source first.
    assert_eq!(pluck(&found["images"], "path"), ["/disk/local.jpg", "/disk/tmdb.jpg"]);
    assert_eq!(found["watchStatus"], json!([{"watched": true, "episode": {"number": 1}, "movie": null}]));
    assert_eq!(found["cast"], json!([{"person": {"name": "Jerry Seinfeld"}, "episode": {"number": 1}}]));
    assert_eq!(found["mediaFile"], json!([{"path": "/disk/Seinfeld/s01e01-e02.mkv", "episodes": [{"number": 1}, {"number": 2}]}]));
    assert_eq!(found["mediaFileParts"], json!([{"startInMilliseconds": 0.0, "durationInMilliseconds": 30000.0, "mediaFile": {"id": double.to_string()}}]));
    // The second episode reaches the file through the link only, and has its own slice of it.
    let found = api.data(&query(stakeout), Some(&me)).await["episodeById"].clone();
    assert_eq!(found["mediaFile"][0]["path"], "/disk/Seinfeld/s01e01-e02.mkv");
    assert_eq!(found["mediaFileParts"], json!([{"startInMilliseconds": 30000.0, "durationInMilliseconds": 30000.0, "mediaFile": {"id": double.to_string()}}]));
    assert_eq!(serde_json::to_string(&found["mediaFileParts"][0]["startInMilliseconds"]).unwrap(), "30000.0");
    assert_eq!(found["watchStatus"], json!([]));
    assert_eq!(found["rating"], json!(null));
    // A file with one episode is that episode from start to end.
    let found = api.data(&query(ex), Some(&me)).await["episodeById"].clone();
    assert_eq!(found["mediaFile"], json!([{"path": "/disk/Seinfeld/s02e01.mkv", "episodes": [{"number": 1}]}]));
    assert_eq!(found["mediaFileParts"], json!([{"startInMilliseconds": 0.0, "durationInMilliseconds": 60000.0, "mediaFile": {"id": single.to_string()}}]));
    assert_eq!(api.data(&query(hidden_episode), Some(&me)).await["episodeById"], json!(null));
    assert_eq!(api.data(&query(hidden_episode), Some(&admin("boss"))).await["episodeById"]["number"], 1);
    assert_eq!(api.data(&query(Uuid::new_v4()), Some(&me)).await["episodeById"], json!(null));
    assert_eq!(api.refusal(&query(pilot), None).await, "UNAUTHORIZED");
    api.db.close().await;
}

#[tokio::test]
async fn the_episodes_of_a_library_are_a_feed_that_can_be_sorted_on_their_metadata() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let series = library(pool, "Series", "SHOW", true).await;
    let closed = library(pool, "Private series", "SHOW", false).await;
    let me = user("me");
    let one_show = show(pool, series, "A show", 2000).await;
    let one_season = season(pool, one_show, 1).await;
    let hidden = show(pool, closed, "Hidden", 2000).await;
    let hidden_season = season(pool, hidden, 1).await;
    let date = |day| V::At(chrono::NaiveDate::from_ymd_opt(2001, 1, day).unwrap().and_hms_opt(12, 0, 0).unwrap().and_utc());
    // Numbers 1 to 4, made in that order; the titles and air dates run the other way and the
    // last one has neither.
    for (number, title, day) in [(1, Some("Delta"), Some(9)), (2, Some("Charlie"), Some(8)), (3, Some("Bravo"), Some(7)), (4, None, None)] {
        let id = episode(pool, one_show, one_season, number, ago(60 - number)).await;
        if let (Some(title), Some(day)) = (title, day) {
            insert(pool, "metadata_entity", fields!["episode_entity_id" => id, "language" => "eng", "title" => title, "released" => date(day)]).await;
            insert(pool, "metadata_entity", fields!["episode_entity_id" => id, "language" => "nld", "title" => format!("Z {title}").as_str(), "released" => date(day)]).await;
        }
    }
    episode(pool, hidden, hidden_season, 9, ago(1)).await;

    let numbers = |query: &'static str, who: ister_web::Principal| {
        let api = &api;
        async move { pluck(&api.data(query, Some(&who)).await["episodes"]["content"], "number") }
    };
    // The newest arrivals first, twenty to a page.
    let data = api.data("{ episodes { content { number } totalElements totalPages number size } }", Some(&me)).await;
    assert_eq!(pluck(&data["episodes"]["content"], "number"), [4, 3, 2, 1]);
    assert_eq!((&data["episodes"]["totalElements"], &data["episodes"]["size"]), (&json!(4), &json!(20)));
    assert_eq!(numbers("{ episodes(sortingOrder: ASCENDING) { content { number } } }", me.clone()).await, [1, 2, 3, 4]);
    assert_eq!(numbers("{ episodes { content { number } } }", admin("boss")).await, [9, 4, 3, 2, 1]);
    // By title and by air date; an episode without comes last in both directions.
    assert_eq!(numbers("{ episodes(sorting: NAME, sortingOrder: ASCENDING) { content { number } } }", me.clone()).await, [3, 2, 1, 4]);
    assert_eq!(numbers("{ episodes(sorting: NAME, sortingOrder: DESCENDING) { content { number } } }", me.clone()).await, [1, 2, 3, 4]);
    assert_eq!(numbers("{ episodes(sorting: RELEASE_YEAR, sortingOrder: ASCENDING) { content { number } } }", me.clone()).await, [3, 2, 1, 4]);
    assert_eq!(numbers("{ episodes(sorting: RELEASE_YEAR) { content { number } } }", me.clone()).await, [1, 2, 3, 4]);
    let data = api.data("{ episodes(sorting: NAME, sortingOrder: ASCENDING, size: 3, page: 1) { content { number } totalElements totalPages number } }", Some(&me)).await;
    assert_eq!(data["episodes"], json!({"content": [{"number": 4}], "totalElements": 4, "totalPages": 2, "number": 1}));

    let one = |id| format!("{{ episodes(libraryId: \"{id}\") {{ totalElements }} }}");
    assert_eq!(api.data(&one(series), Some(&me)).await["episodes"]["totalElements"], 4);
    assert_eq!(api.data(&one(closed), Some(&me)).await["episodes"]["totalElements"], 0);
    assert_eq!(api.data(&one(closed), Some(&admin("boss"))).await["episodes"]["totalElements"], 1);
    let filtered = "{ episodes(filter: {match: ALL, conditions: [{field: TITLE, operator: CONTAINS, value: \"a\"}]}, sorting: NAME, sortingOrder: ASCENDING) { content { number } totalElements } }";
    let data = api.data(filtered, Some(&me)).await;
    assert_eq!(data["episodes"]["totalElements"], 3);
    assert_eq!(pluck(&data["episodes"]["content"], "number"), [3, 2, 1]);
    assert_eq!(api.refusal("{ episodes { size } }", None).await, "UNAUTHORIZED");
    api.db.close().await;
}

#[tokio::test]
async fn related_shows_share_keywords_genres_or_cast() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let series = library(pool, "Series", "SHOW", true).await;
    let other = library(pool, "Other series", "SHOW", true).await;
    let me = user("me");
    let with = |library, name: &'static str, keywords: &'static str, networks: &'static str| async move {
        insert(
            pool,
            "show_entity",
            fields!["library_entity_id" => library, "name" => name, "release_year" => 1990i64, "keywords" => keywords, "networks" => networks],
        )
        .await
    };
    let seinfeld = with(series, "Seinfeld", "new york, friendship, sitcom", "NBC").await;
    // Two keywords; one keyword and a genre; a cast member only; the network only; another library.
    with(series, "Friends", "new york, friendship", "NBC").await;
    let frasier = with(series, "Frasier", "sitcom, radio", "NBC").await;
    let curb = with(series, "Curb", "los angeles", "HBO").await;
    with(series, "ER", "hospital", "NBC").await;
    with(other, "Elsewhere", "new york, friendship, sitcom", "NBC").await;
    insert(pool, "metadata_entity", fields!["show_entity_id" => seinfeld, "language" => "eng", "genre" => "Comedy, Drama"]).await;
    insert(pool, "metadata_entity", fields!["show_entity_id" => frasier, "language" => "eng", "genre" => "Comedy"]).await;
    let larry = person(pool, None, "Larry David").await;
    insert(pool, "credit_entity", fields!["person_entity_id" => larry, "show_entity_id" => seinfeld, "credit_type" => "CAST"]).await;
    insert(pool, "credit_entity", fields!["person_entity_id" => larry, "show_entity_id" => curb, "credit_type" => "CAST"]).await;

    let query = |limit: &str| format!("{{ showById(id: \"{seinfeld}\") {{ related{limit} {{ name }} }} }}");
    let data = api.data(&query(""), Some(&me)).await;
    assert_eq!(pluck(&data["showById"]["related"], "name"), ["Friends", "Frasier", "Curb"]);
    let data = api.data(&query("(limit: 1)"), Some(&me)).await;
    assert_eq!(pluck(&data["showById"]["related"], "name"), ["Friends"]);
    let data = api.data(&query("(limit: 0)"), Some(&me)).await;
    assert_eq!(pluck(&data["showById"]["related"], "name"), ["Friends"]);
    let data = api.data(&format!("{{ showById(id: \"{curb}\") {{ related {{ name }} }} }}"), Some(&me)).await;
    assert_eq!(pluck(&data["showById"]["related"], "name"), ["Seinfeld"]);
    api.db.close().await;
}

#[tokio::test]
async fn the_cast_of_one_thing_comes_a_page_at_a_time() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let series = library(pool, "Series", "SHOW", false).await;
    let films = library(pool, "Films", "MOVIE", true).await;
    let me = user("me");
    let boss = admin("boss");
    let one_show = show(pool, series, "A show", 2000).await;
    let one_season = season(pool, one_show, 1).await;
    let one_episode = episode(pool, one_show, one_season, 1, ago(1)).await;
    let film = movie(pool, films, "A film", 2000, ago(1)).await;
    for (name, order) in [("Third", Some(2)), ("Unbilled", None), ("First", Some(0)), ("Second", Some(1))] {
        let actor = person(pool, None, name).await;
        for (column, id) in [("show_entity_id", one_show), ("movie_entity_id", film), ("episode_entity_id", one_episode)] {
            let mut fields = vec![("person_entity_id", V::Id(actor)), (column, V::Id(id)), ("credit_type", V::from("CAST"))];
            if let Some(order) = order {
                fields.push(("cast_order", V::Int(order)));
            }
            insert(pool, "credit_entity", &fields).await;
        }
    }

    let names = |data: &serde_json::Value| -> Vec<serde_json::Value> {
        data["cast"]["content"].as_array().unwrap().iter().map(|credit| credit["person"]["name"].clone()).collect()
    };
    let data = api.data(&format!("{{ cast(movieId: \"{film}\") {{ content {{ person {{ name }} }} totalElements totalPages number size }} }}"), Some(&me)).await;
    assert_eq!(names(&data), ["First", "Second", "Third", "Unbilled"]);
    assert_eq!((&data["cast"]["totalElements"], &data["cast"]["totalPages"], &data["cast"]["size"]), (&json!(4), &json!(1), &json!(20)));
    let data = api.data(&format!("{{ cast(movieId: \"{film}\", size: 3, page: 1) {{ content {{ person {{ name }} }} totalElements totalPages number }} }}"), Some(&me)).await;
    assert_eq!(names(&data), ["Unbilled"]);
    assert_eq!((&data["cast"]["totalPages"], &data["cast"]["number"]), (&json!(2), &json!(1)));

    // The show is in a library this user may not see.
    for argument in [format!("showId: \"{one_show}\""), format!("episodeId: \"{one_episode}\"")] {
        let query = format!("{{ cast({argument}) {{ content {{ person {{ name }} }} totalElements }} }}");
        assert_eq!(api.data(&query, Some(&me)).await["cast"], json!({"content": [], "totalElements": 0}));
        assert_eq!(names(&api.data(&query, Some(&boss)).await), ["First", "Second", "Third", "Unbilled"]);
    }
    let query = format!("{{ cast(movieId: \"{}\") {{ totalElements }} }}", Uuid::new_v4());
    assert_eq!(api.data(&query, Some(&boss)).await["cast"]["totalElements"], 0);

    let answer = api.run("{ cast { totalElements } }", Some(&me)).await;
    assert_eq!(answer["errors"][0]["message"], "Exactly one of showId, movieId or episodeId must be provided.");
    assert_eq!(answer["errors"][0]["extensions"]["classification"], "BAD_REQUEST");
    let both = format!("{{ cast(movieId: \"{film}\", showId: \"{one_show}\") {{ totalElements }} }}");
    assert_eq!(api.refusal(&both, Some(&me)).await, "BAD_REQUEST");
    assert_eq!(api.refusal(&format!("{{ cast(movieId: \"{film}\") {{ totalElements }} }}"), None).await, "UNAUTHORIZED");
    api.db.close().await;
}
