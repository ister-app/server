mod common;
#[macro_use]
mod browse_video_fixtures;

use browse_video_fixtures::{ago, episode, grant, insert, library, movie, person, play, pluck, rate, season, show, V};
use common::{admin, api, principal, user};
use ister_web::Role;
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn a_caller_lists_their_libraries_and_sorts_each_their_own_way() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let films = insert(pool, "library_entity", fields!["name" => "Films", "library_type" => "MOVIE", "visible_to_all" => true, "date_created" => ago(30)]).await;
    let music = insert(pool, "library_entity", fields!["name" => "Music", "library_type" => "MUSIC", "visible_to_all" => false, "date_created" => ago(20)]).await;
    let closed = insert(pool, "library_entity", fields!["name" => "Closed", "library_type" => "SHOW", "visible_to_all" => false, "date_created" => ago(10)]).await;
    let (me, other, boss) = (user("me"), user("other"), admin("boss"));
    grant(pool, api.user_id(&me).await, music).await;

    let query = "{ libraries { id name type visibleToAll sorting sortingOrder } }";
    assert_eq!(
        api.data(query, Some(&me)).await["libraries"],
        json!([
            {"id": films.to_string(), "name": "Films", "type": "MOVIE", "visibleToAll": true, "sorting": "NAME", "sortingOrder": "ASCENDING"},
            {"id": music.to_string(), "name": "Music", "type": "MUSIC", "visibleToAll": false, "sorting": "NAME", "sortingOrder": "ASCENDING"}
        ])
    );
    assert_eq!(pluck(&api.data(query, Some(&other)).await["libraries"], "name"), ["Films"]);
    assert_eq!(pluck(&api.data(query, Some(&boss)).await["libraries"], "name"), ["Films", "Music", "Closed"]);
    assert_eq!(api.refusal(query, None).await, "UNAUTHORIZED");
    assert_eq!(api.refusal(query, Some(&principal("n", &[Role::Node]))).await, "FORBIDDEN");

    let set = |library: Uuid, sorting: &str, order: &str| {
        format!("mutation {{ setLibrarySorting(libraryId: \"{library}\", sorting: {sorting}, sortingOrder: {order}) }}")
    };
    assert_eq!(api.data(&set(films, "RELEASE_YEAR", "DESCENDING"), Some(&me)).await["setLibrarySorting"], true);
    assert_eq!(api.data(&set(films, "DATE_CREATED", "DESCENDING"), Some(&me)).await["setLibrarySorting"], true);
    assert_eq!(api.data(&set(closed, "RELEASE_YEAR", "DESCENDING"), Some(&me)).await["setLibrarySorting"], false);
    assert_eq!(api.data(&set(closed, "RELEASE_YEAR", "ASCENDING"), Some(&boss)).await["setLibrarySorting"], true);
    assert_eq!(api.refusal(&set(Uuid::new_v4(), "NAME", "ASCENDING"), Some(&boss)).await, "NOT_FOUND");
    assert_eq!(api.data(&set(Uuid::new_v4(), "NAME", "ASCENDING"), Some(&me)).await["setLibrarySorting"], false);
    assert_eq!(api.refusal(&set(films, "NAME", "ASCENDING"), None).await, "UNAUTHORIZED");

    let mine = api.data(query, Some(&me)).await["libraries"].clone();
    assert_eq!((&mine[0]["sorting"], &mine[0]["sortingOrder"]), (&json!("DATE_CREATED"), &json!("DESCENDING")));
    assert_eq!((&mine[1]["sorting"], &mine[1]["sortingOrder"]), (&json!("NAME"), &json!("ASCENDING")));
    let theirs = api.data(query, Some(&other)).await["libraries"].clone();
    assert_eq!((&theirs[0]["sorting"], &theirs[0]["sortingOrder"]), (&json!("NAME"), &json!("ASCENDING")));

    let one = |id: Uuid| format!("{{ libraryById(id: \"{id}\") {{ name type sorting }} }}");
    assert_eq!(api.data(&one(films), Some(&me)).await["libraryById"], json!({"name": "Films", "type": "MOVIE", "sorting": "DATE_CREATED"}));
    assert_eq!(api.data(&one(closed), Some(&me)).await["libraryById"], json!(null));
    assert_eq!(api.data(&one(closed), Some(&boss)).await["libraryById"]["sorting"], "RELEASE_YEAR");
    assert_eq!(api.data(&one(Uuid::new_v4()), Some(&boss)).await["libraryById"], json!(null));
    assert_eq!(api.refusal(&one(films), None).await, "UNAUTHORIZED");
    api.db.close().await;
}

/// Everything a Discover view can rank, with plays and ratings of two users.
#[tokio::test]
async fn discover_ranks_what_the_caller_played_and_rated() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let (me, other) = (user("me"), user("other"));
    let (my_id, other_id) = (api.user_id(&me).await, api.user_id(&other).await);

    // All libraries first: which ones a caller may see is remembered for a few seconds.
    let films = library(pool, "Films", "MOVIE", true).await;
    let series = library(pool, "Series", "SHOW", true).await;
    let music = library(pool, "Music", "MUSIC", true).await;
    let books = library(pool, "Books", "BOOK", true).await;
    let comics = library(pool, "Comics", "COMIC", true).await;
    let feeds = library(pool, "Podcasts", "PODCAST", true).await;
    let mut movies = Vec::new();
    for name in ["A", "B", "C", "D"] {
        movies.push(movie(pool, films, name, 2000, ago(1)).await);
    }
    // A: twice, the last time long ago. B: once, just now. C: started and left. D: somebody else's.
    play(pool, my_id, ("movie_entity_id", movies[0]), true, 0, 90).await;
    play(pool, my_id, ("movie_entity_id", movies[0]), false, 130_000, 60).await;
    play(pool, my_id, ("movie_entity_id", movies[1]), true, 0, 1).await;
    play(pool, my_id, ("movie_entity_id", movies[2]), false, 5_000, 1).await;
    play(pool, other_id, ("movie_entity_id", movies[3]), true, 0, 1).await;
    rate(pool, my_id, ("movie_entity_id", movies[2]), 9, 5).await;
    rate(pool, my_id, ("movie_entity_id", movies[0]), 6, 9).await;
    rate(pool, my_id, ("movie_entity_id", movies[1]), 6, 1).await;
    rate(pool, other_id, ("movie_entity_id", movies[3]), 10, 1).await;

    let page = "content { name } totalElements totalPages number size";
    let query = format!(
        "{{ libraryById(id: \"{films}\") {{
            recentlyPlayedMovies {{ name }} mostPlayedMovies {{ name }} highestRatedMovies {{ name }}
            top: highestRatedMovies(limit: 1) {{ name }}
            recent: rankedMovies(kind: RECENTLY_PLAYED) {{ {page} }}
            most: rankedMovies(kind: MOST_PLAYED, size: 1, page: 1) {{ {page} }}
            rated: rankedMovies(kind: HIGHEST_RATED, size: 2) {{ {page} }}
            added: rankedMovies(kind: RECENTLY_ADDED, size: 500, page: -1) {{ {page} }}
            recentlyPlayedShows {{ name }} recentlyReadBooks {{ id }} recentlyPlayedAlbums {{ id }}
        }} }}"
    );
    let found = api.data(&query, Some(&me)).await["libraryById"].clone();
    assert_eq!(pluck(&found["recentlyPlayedMovies"], "name"), ["B", "A"]);
    assert_eq!(pluck(&found["mostPlayedMovies"], "name"), ["A", "B"]);
    assert_eq!(pluck(&found["highestRatedMovies"], "name"), ["C", "B", "A"]);
    assert_eq!(pluck(&found["top"], "name"), ["C"]);
    assert_eq!(found["recent"], json!({"content": [{"name": "B"}, {"name": "A"}], "totalElements": 2, "totalPages": 1, "number": 0, "size": 15}));
    assert_eq!(found["most"], json!({"content": [{"name": "B"}], "totalElements": 2, "totalPages": 2, "number": 1, "size": 1}));
    assert_eq!(found["rated"], json!({"content": [{"name": "C"}, {"name": "B"}], "totalElements": 3, "totalPages": 2, "number": 0, "size": 2}));
    assert_eq!(found["added"], json!({"content": [], "totalElements": 0, "totalPages": 0, "number": 0, "size": 50}));
    assert_eq!((&found["recentlyPlayedShows"], &found["recentlyReadBooks"], &found["recentlyPlayedAlbums"]), (&json!([]), &json!([]), &json!([])));
    let theirs = api.data(&query, Some(&other)).await["libraryById"].clone();
    assert_eq!(pluck(&theirs["recentlyPlayedMovies"], "name"), ["D"]);
    assert_eq!(pluck(&theirs["highestRatedMovies"], "name"), ["D"]);

    // Shows, through their episodes.
    let mut shows = Vec::new();
    for (name, minutes) in [("S1", 10), ("S2", 5)] {
        let id = show(pool, series, name, 2000).await;
        let season_id = season(pool, id, 1).await;
        for number in 1..=2 {
            let episode_id = episode(pool, id, season_id, number, ago(1)).await;
            if name == "S1" || number == 1 {
                play(pool, my_id, ("episode_entity_id", episode_id), true, 0, minutes + number).await;
            }
        }
        shows.push(id);
    }
    rate(pool, my_id, ("show_entity_id", shows[0]), 3, 1).await;
    rate(pool, my_id, ("show_entity_id", shows[1]), 8, 1).await;
    let query = format!(
        "{{ libraryById(id: \"{series}\") {{
            recentlyPlayedShows {{ name }} mostPlayedShows {{ name }} highestRatedShows {{ name }}
            recent: rankedShows(kind: RECENTLY_PLAYED) {{ {page} }}
            most: rankedShows(kind: MOST_PLAYED) {{ {page} }}
            rated: rankedShows(kind: HIGHEST_RATED) {{ {page} }}
            added: rankedShows(kind: RECENTLY_ADDED) {{ totalElements }}
        }} }}"
    );
    let found = api.data(&query, Some(&me)).await["libraryById"].clone();
    assert_eq!(pluck(&found["recentlyPlayedShows"], "name"), ["S2", "S1"]);
    assert_eq!(pluck(&found["mostPlayedShows"], "name"), ["S1", "S2"]);
    assert_eq!(pluck(&found["highestRatedShows"], "name"), ["S2", "S1"]);
    assert_eq!(pluck(&found["recent"]["content"], "name"), ["S2", "S1"]);
    assert_eq!(pluck(&found["most"]["content"], "name"), ["S1", "S2"]);
    assert_eq!(pluck(&found["rated"]["content"], "name"), ["S2", "S1"]);
    assert_eq!((&found["recent"]["totalElements"], &found["rated"]["totalElements"], &found["added"]["totalElements"]), (&json!(2), &json!(2), &json!(0)));

    // Albums, through their tracks; every start counts.
    let artist = person(pool, Some(music), "Artist").await;
    let mut albums = Vec::new();
    for (name, plays) in [("M1", 2), ("M2", 1)] {
        let id = insert(pool, "album_entity", fields!["library_entity_id" => music, "person_entity_id" => artist, "name" => name, "release_year" => 2000i64]).await;
        let track = insert(pool, "track_entity", fields!["album_entity_id" => id, "person_entity_id" => artist, "number" => 1i64, "disc_number" => 1i64]).await;
        for n in 0..plays {
            play(pool, my_id, ("track_entity_id", track), false, 0, if name == "M1" { 30 + n } else { 2 }).await;
        }
        albums.push(id);
    }
    rate(pool, my_id, ("album_entity_id", albums[0]), 9, 1).await;
    let query = format!(
        "{{ libraryById(id: \"{music}\") {{
            recentlyPlayedAlbums {{ name }} mostPlayedAlbums {{ name rating }} highestRatedAlbums {{ name }}
            recent: rankedAlbums(kind: RECENTLY_PLAYED) {{ {page} }}
            most: rankedAlbums(kind: MOST_PLAYED) {{ {page} }}
            rated: rankedAlbums(kind: HIGHEST_RATED) {{ {page} }}
        }} }}"
    );
    let found = api.data(&query, Some(&me)).await["libraryById"].clone();
    assert_eq!(pluck(&found["recentlyPlayedAlbums"], "name"), ["M2", "M1"]);
    assert_eq!(pluck(&found["mostPlayedAlbums"], "name"), ["M1", "M2"]);
    assert_eq!(pluck(&found["highestRatedAlbums"], "name"), ["M1"]);
    assert_eq!(pluck(&found["mostPlayedAlbums"], "rating"), [json!(9), json!(null)]);
    assert_eq!(pluck(&found["recent"]["content"], "name"), ["M2", "M1"]);
    assert_eq!(pluck(&found["most"]["content"], "name"), ["M1", "M2"]);
    assert_eq!((&found["rated"]["totalElements"], &found["recent"]["totalElements"]), (&json!(1), &json!(2)));

    // Books: read (the book's own row) or listened to (a chapter's row).
    let author = person(pool, Some(books), "Author").await;
    let read = insert(pool, "book_entity", fields!["library_entity_id" => books, "person_entity_id" => author, "name" => "Read", "release_year" => 2000i64]).await;
    let heard = insert(pool, "book_entity", fields!["library_entity_id" => books, "person_entity_id" => author, "name" => "Heard", "release_year" => 2000i64]).await;
    insert(pool, "book_entity", fields!["library_entity_id" => books, "person_entity_id" => author, "name" => "Untouched", "release_year" => 2000i64]).await;
    let chapter = insert(pool, "chapter_entity", fields!["book_entity_id" => heard, "person_entity_id" => author, "number" => 1i64]).await;
    play(pool, my_id, ("book_entity_id", read), false, 0, 20).await;
    play(pool, my_id, ("chapter_entity_id", chapter), false, 0, 10).await;
    rate(pool, my_id, ("book_entity_id", read), 7, 1).await;
    let query = format!(
        "{{ libraryById(id: \"{books}\") {{
            recentlyReadBooks {{ name rating }} highestRatedBooks {{ name }}
            recent: rankedBooks(kind: RECENTLY_PLAYED) {{ {page} }}
            rated: rankedBooks(kind: HIGHEST_RATED) {{ {page} }}
            most: rankedBooks(kind: MOST_PLAYED) {{ totalElements }}
        }} }}"
    );
    let found = api.data(&query, Some(&me)).await["libraryById"].clone();
    assert_eq!(pluck(&found["recentlyReadBooks"], "name"), ["Heard", "Read"]);
    assert_eq!(pluck(&found["highestRatedBooks"], "name"), ["Read"]);
    assert_eq!(pluck(&found["recentlyReadBooks"], "rating"), [json!(null), json!(7)]);
    assert_eq!(pluck(&found["recent"]["content"], "name"), ["Heard", "Read"]);
    assert_eq!((&found["recent"]["totalElements"], &found["rated"]["totalElements"], &found["most"]["totalElements"]), (&json!(2), &json!(1), &json!(0)));

    // Comic series, through their volumes.
    let mut volumes = Vec::new();
    for name in ["Tintin", "Asterix"] {
        let id = insert(pool, "series_entity", fields!["library_entity_id" => comics, "name" => name]).await;
        volumes.push(insert(pool, "book_entity", fields!["library_entity_id" => comics, "series_entity_id" => id, "name" => name, "release_year" => 1960i64]).await);
    }
    play(pool, my_id, ("book_entity_id", volumes[0]), false, 0, 20).await;
    play(pool, my_id, ("book_entity_id", volumes[1]), false, 0, 10).await;
    let query = format!(
        "{{ libraryById(id: \"{comics}\") {{
            recentlyReadSeries {{ name }}
            recent: rankedSeries(kind: RECENTLY_PLAYED, size: 1) {{ {page} }}
            most: rankedSeries(kind: MOST_PLAYED) {{ totalElements }}
            rated: rankedSeries(kind: HIGHEST_RATED) {{ totalElements }}
        }} }}"
    );
    let found = api.data(&query, Some(&me)).await["libraryById"].clone();
    assert_eq!(pluck(&found["recentlyReadSeries"], "name"), ["Asterix", "Tintin"]);
    assert_eq!(found["recent"], json!({"content": [{"name": "Asterix"}], "totalElements": 2, "totalPages": 2, "number": 0, "size": 1}));
    assert_eq!((&found["most"]["totalElements"], &found["rated"]["totalElements"]), (&json!(0), &json!(0)));

    // Podcasts still subscribed to, through their episodes.
    let mut podcasts = Vec::new();
    for (title, active, plays) in [("P1", true, 2), ("P2", true, 1), ("Gone", false, 3)] {
        let id = insert(pool, "podcast_entity", fields!["library_entity_id" => feeds, "feed_url" => format!("http://feed/{title}").as_str(), "title" => title, "active" => active]).await;
        let episode_id = insert(pool, "podcast_episode_entity", fields!["podcast_entity_id" => id, "guid" => "1", "enclosure_url" => "http://feed/1.mp3"]).await;
        for n in 0..plays {
            play(pool, my_id, ("podcast_episode_entity_id", episode_id), true, 0, if title == "P1" { 30 + n } else { 2 }).await;
        }
        rate(pool, my_id, ("podcast_entity_id", id), if title == "P1" { 4 } else { 8 }, 1).await;
        podcasts.push(id);
    }
    let query = format!(
        "{{ libraryById(id: \"{feeds}\") {{
            recentlyPlayedPodcasts {{ title }} mostPlayedPodcasts {{ title rating }} highestRatedPodcasts {{ title }}
            recent: rankedPodcasts(kind: RECENTLY_PLAYED) {{ content {{ title }} totalElements }}
            most: rankedPodcasts(kind: MOST_PLAYED) {{ content {{ title }} totalElements }}
            rated: rankedPodcasts(kind: HIGHEST_RATED) {{ content {{ title }} totalElements }}
        }} }}"
    );
    let found = api.data(&query, Some(&me)).await["libraryById"].clone();
    assert_eq!(pluck(&found["recentlyPlayedPodcasts"], "title"), ["P2", "P1"]);
    assert_eq!(pluck(&found["mostPlayedPodcasts"], "title"), ["P1", "P2"]);
    assert_eq!(pluck(&found["highestRatedPodcasts"], "title"), ["P2", "P1"]);
    assert_eq!(pluck(&found["mostPlayedPodcasts"], "rating"), [4, 8]);
    assert_eq!(found["recent"], json!({"content": [{"title": "P2"}, {"title": "P1"}], "totalElements": 2}));
    assert_eq!(found["most"], json!({"content": [{"title": "P1"}, {"title": "P2"}], "totalElements": 2}));
    assert_eq!(found["rated"], json!({"content": [{"title": "P2"}, {"title": "P1"}], "totalElements": 2}));
    api.db.close().await;
}

#[tokio::test]
async fn a_rating_is_set_changed_and_cleared_for_what_the_caller_may_see() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let open = library(pool, "Open", "MOVIE", true).await;
    let closed = library(pool, "Closed", "MOVIE", false).await;
    let (me, other) = (user("me"), user("other"));
    let film = movie(pool, open, "A film", 2000, ago(1)).await;
    let hidden = movie(pool, closed, "Hidden", 2000, ago(1)).await;
    let a_show = show(pool, open, "A show", 2000).await;
    let a_season = season(pool, a_show, 1).await;
    let an_episode = episode(pool, a_show, a_season, 1, ago(1)).await;
    let artist = person(pool, Some(open), "Artist").await;
    let album = insert(pool, "album_entity", fields!["library_entity_id" => open, "person_entity_id" => artist, "name" => "Album", "release_year" => 2000i64]).await;
    let track = insert(pool, "track_entity", fields!["album_entity_id" => album, "person_entity_id" => artist, "number" => 1i64, "disc_number" => 1i64]).await;
    let book = insert(pool, "book_entity", fields!["library_entity_id" => open, "name" => "Book", "release_year" => 2000i64]).await;
    let podcast = insert(pool, "podcast_entity", fields!["library_entity_id" => open, "feed_url" => "http://feed", "title" => "Podcast", "active" => true]).await;
    let game = insert(pool, "game_entity", fields!["library_entity_id" => open, "platform" => "SNES", "form" => "ROM", "name" => "Game"]).await;

    let set = |kind: &str, id: Uuid, rating: &str| format!("mutation {{ setRating(mediaType: {kind}, mediaId: \"{id}\", rating: {rating}) }}");
    let stored = |column: &'static str, id: Uuid| async move {
        sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(format!("select value from rating_entity where {column} = $1")))
            .bind(id)
            .fetch_all(pool)
            .await
            .unwrap()
    };
    let all = [
        ("MOVIE", film, "movie_entity_id"),
        ("SHOW", a_show, "show_entity_id"),
        ("EPISODE", an_episode, "episode_entity_id"),
        ("ALBUM", album, "album_entity_id"),
        ("TRACK", track, "track_entity_id"),
        ("BOOK", book, "book_entity_id"),
        ("PODCAST", podcast, "podcast_entity_id"),
        ("GAME", game, "game_entity_id"),
    ];
    for (n, (kind, id, column)) in all.into_iter().enumerate() {
        let rating = n as i32 + 1;
        assert_eq!(api.data(&set(kind, id, &rating.to_string()), Some(&me)).await["setRating"], true, "{kind}");
        assert_eq!(stored(column, id).await, [rating], "{kind}");
        // Something that is not there is not rated.
        assert_eq!(api.data(&set(kind, Uuid::new_v4(), "5"), Some(&me)).await["setRating"], false, "{kind}");
    }

    let rating = |id: Uuid, who: ister_web::Principal| {
        let api = &api;
        async move { api.data(&format!("{{ movieById(id: \"{id}\") {{ rating }} }}"), Some(&who)).await["movieById"]["rating"].clone() }
    };
    assert_eq!(rating(film, me.clone()).await, 1);
    assert_eq!(rating(film, other.clone()).await, json!(null));
    assert_eq!(api.data(&set("MOVIE", film, "10"), Some(&me)).await["setRating"], true);
    assert_eq!(rating(film, me.clone()).await, 10);
    assert_eq!(api.data(&set("MOVIE", film, "null"), Some(&me)).await["setRating"], true);
    assert_eq!(rating(film, me.clone()).await, json!(null));
    assert_eq!(api.data(&format!("mutation {{ setRating(mediaType: MOVIE, mediaId: \"{film}\") }}"), Some(&me)).await["setRating"], true);

    let answer = api.run(&set("MOVIE", film, "11"), Some(&me)).await;
    assert_eq!(answer["errors"][0]["message"], "Rating must be between 1 and 10, or null to clear it.");
    assert_eq!(answer["errors"][0]["extensions"]["classification"], "BAD_REQUEST");
    assert_eq!(api.refusal(&set("MOVIE", film, "0"), Some(&me)).await, "BAD_REQUEST");
    // A movie of a library the caller may not see: nothing happens.
    assert_eq!(api.data(&set("MOVIE", hidden, "5"), Some(&me)).await["setRating"], false);
    assert!(stored("movie_entity_id", hidden).await.is_empty());
    assert_eq!(api.data(&set("MOVIE", hidden, "5"), Some(&admin("boss"))).await["setRating"], true);
    assert_eq!(api.refusal(&set("MOVIE", film, "5"), None).await, "UNAUTHORIZED");

    // The ratings of the other kinds come back on their own types.
    insert(pool, "continue_watching", &[("user_entity_id", V::Id(api.user_id(&me).await)), ("entry_type", V::from("GAME")), ("group_id", V::Id(game)), ("game_entity_id", V::Id(game)), ("last_watched", V::At(ago(1)))]).await;
    assert_eq!(api.data("{ recentlyWatched { game { rating } } }", Some(&me)).await["recentlyWatched"], json!([{"game": {"rating": 8}}]));
    let data = api.data(&format!("{{ showById(id: \"{a_show}\") {{ rating }} episodeById(id: \"{an_episode}\") {{ rating }} }}"), Some(&me)).await;
    assert_eq!((&data["showById"]["rating"], &data["episodeById"]["rating"]), (&json!(2), &json!(3)));
    api.db.close().await;
}

#[tokio::test]
async fn continue_watching_lists_what_there_is_to_go_on_with() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let films = library(pool, "Films", "MOVIE", true).await;
    let closed = library(pool, "Closed", "MOVIE", false).await;
    let series = library(pool, "Series", "SHOW", true).await;
    let books = library(pool, "Books", "BOOK", true).await;
    let comics = library(pool, "Comics", "COMIC", true).await;
    let feeds = library(pool, "Podcasts", "PODCAST", true).await;
    let games = library(pool, "Games", "GAME", true).await;
    let (me, other) = (user("me"), user("other"));
    let (my_id, other_id) = (api.user_id(&me).await, api.user_id(&other).await);

    let film = movie(pool, films, "A film", 2000, ago(1)).await;
    let hidden = movie(pool, closed, "Hidden", 2000, ago(1)).await;
    let old = movie(pool, films, "Long ago", 2000, ago(1)).await;
    let a_show = show(pool, series, "A show", 2000).await;
    let a_season = season(pool, a_show, 1).await;
    let an_episode = episode(pool, a_show, a_season, 3, ago(1)).await;
    let author = person(pool, Some(books), "Author").await;
    let read = insert(pool, "book_entity", fields!["library_entity_id" => books, "person_entity_id" => author, "name" => "Read", "release_year" => 2000i64]).await;
    let heard = insert(pool, "book_entity", fields!["library_entity_id" => books, "person_entity_id" => author, "name" => "Heard", "release_year" => 2000i64]).await;
    let chapter = insert(pool, "chapter_entity", fields!["book_entity_id" => heard, "person_entity_id" => author, "number" => 4i64]).await;
    let volume = insert(pool, "book_entity", fields!["library_entity_id" => comics, "name" => "Volume", "release_year" => 1960i64]).await;
    let podcast = insert(pool, "podcast_entity", fields!["library_entity_id" => feeds, "feed_url" => "http://feed", "title" => "Podcast", "active" => true]).await;
    let podcast_episode = insert(pool, "podcast_episode_entity", fields!["podcast_entity_id" => podcast, "guid" => "g", "enclosure_url" => "http://feed/1.mp3"]).await;
    let game = insert(pool, "game_entity", fields!["library_entity_id" => games, "platform" => "SNES", "form" => "ROM", "name" => "Game"]).await;

    let entry = |user: Uuid, kind: &'static str, targets: Vec<(&'static str, Uuid)>, minutes: i64| async move {
        let mut fields = vec![
            ("user_entity_id", V::Id(user)),
            ("entry_type", V::from(kind)),
            ("group_id", V::Id(Uuid::new_v4())),
            ("last_watched", V::At(ago(minutes))),
        ];
        fields.extend(targets.into_iter().map(|(column, id)| (column, V::Id(id))));
        insert(pool, "continue_watching", &fields).await
    };
    entry(my_id, "MOVIE", vec![("movie_entity_id", film)], 10).await;
    entry(my_id, "EPISODE", vec![("episode_entity_id", an_episode)], 20).await;
    entry(my_id, "BOOK", vec![("book_entity_id", read)], 30).await;
    entry(my_id, "BOOK", vec![("chapter_entity_id", chapter)], 40).await;
    entry(my_id, "CHAPTER", vec![("chapter_entity_id", chapter)], 50).await;
    entry(my_id, "COMIC", vec![("book_entity_id", volume)], 60).await;
    entry(my_id, "PODCAST_EPISODE", vec![("podcast_episode_entity_id", podcast_episode)], 70).await;
    entry(my_id, "GAME", vec![("game_entity_id", game)], 80).await;
    // Not listed: a library the caller may not see, nothing left to go on with, too long ago,
    // and somebody else's.
    entry(my_id, "MOVIE", vec![("movie_entity_id", hidden)], 1).await;
    entry(my_id, "EPISODE", vec![], 2).await;
    entry(my_id, "MOVIE", vec![("movie_entity_id", old)], 60 * 24 * 200).await;
    entry(other_id, "MOVIE", vec![("movie_entity_id", old)], 3).await;

    let query = "{ recentlyWatched { type movie { name } episode { number } chapter { number } book { name } podcastEpisode { id } game { name } } }";
    let none = json!(null);
    let row = |kind: &str, fields: serde_json::Value| {
        let mut row = json!({"type": kind, "movie": none, "episode": none, "chapter": none, "book": none, "podcastEpisode": none, "game": none});
        for (key, value) in fields.as_object().unwrap() {
            row[key] = value.clone();
        }
        row
    };
    assert_eq!(
        api.data(query, Some(&me)).await["recentlyWatched"],
        json!([
            row("MOVIE", json!({"movie": {"name": "A film"}})),
            row("EPISODE", json!({"episode": {"number": 3}})),
            row("BOOK", json!({"book": {"name": "Read"}})),
            row("BOOK", json!({"book": {"name": "Heard"}, "chapter": {"number": 4}})),
            row("CHAPTER", json!({"book": {"name": "Heard"}, "chapter": {"number": 4}})),
            row("COMIC", json!({"book": {"name": "Volume"}})),
            row("PODCAST_EPISODE", json!({"podcastEpisode": {"id": podcast_episode.to_string()}})),
            row("GAME", json!({"game": {"name": "Game"}})),
        ])
    );
    assert_eq!(api.data(query, Some(&other)).await["recentlyWatched"], json!([row("MOVIE", json!({"movie": {"name": "Long ago"}}))]));
    let data = api.data(&format!("{{ recentlyWatched(libraryId: \"{books}\") {{ type book {{ name }} }} }}"), Some(&me)).await;
    assert_eq!(pluck(&data["recentlyWatched"], "book"), [json!({"name": "Read"}), json!({"name": "Heard"}), json!({"name": "Heard"})]);
    let data = api.data(&format!("{{ recentlyWatched(libraryId: \"{closed}\") {{ type }} }}"), Some(&me)).await;
    assert_eq!(data["recentlyWatched"], json!([]));
    // An admin sees their own list only, but in every library.
    let boss = admin("boss");
    entry(api.user_id(&boss).await, "MOVIE", vec![("movie_entity_id", hidden)], 1).await;
    assert_eq!(api.data(query, Some(&boss)).await["recentlyWatched"], json!([row("MOVIE", json!({"movie": {"name": "Hidden"}}))]));
    assert_eq!(api.refusal(query, None).await, "UNAUTHORIZED");
    api.db.close().await;
}
