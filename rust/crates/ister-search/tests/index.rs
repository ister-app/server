//! The index service against the real schema and a Typesense that is a mock server.

mod common;

use common::{body_of, requests, service};
use ister_db::testing::TestDb;
use ister_search::document::{
    AlbumSource, BookSource, EpisodeSource, GameSource, MetadataText, MovieSource, PersonSource, PodcastSource,
    ShowSource, TrackSource,
};
use ister_search::source::{self, Source};
use ister_wire::enums::SearchEntityType;
use serde_json::{Value, json};
use uuid::Uuid;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw("{}", "application/json")
}

fn not_found() -> ResponseTemplate {
    ResponseTemplate::new(404).set_body_raw("{\"message\": \"Not Found\"}", "application/json")
}

async fn document(pool: &sqlx::PgPool, entity_type: SearchEntityType, id: Uuid) -> Value {
    let document = source::find_document(pool, entity_type, id, &common::languages()).await.unwrap().unwrap();
    serde_json::to_value(&document).unwrap()
}

#[tokio::test]
async fn every_type_is_read_into_its_document() {
    let Some(db) = TestDb::create().await else { return };
    let pool = &db.pool;
    let films = common::library(pool, "MOVIE").await;
    let shows = common::library(pool, "SHOW").await;
    let music = common::library(pool, "MUSIC").await;
    let books = common::library(pool, "BOOK").await;
    let podcasts = common::library(pool, "PODCAST").await;
    let games = common::library(pool, "GAME").await;

    let movie = common::movie(pool, films, "The Matrix", 1999).await;
    common::metadata(pool, "movie_entity_id", movie, "nld", Some("De Matrix"), Some("nl-beschrijving"), None).await;
    let (description, genre) = (Some("english description"), Some("Drama"));
    common::metadata(pool, "movie_entity_id", movie, "eng", Some("The Matrix"), description, genre).await;
    common::metadata(pool, "movie_entity_id", movie, "eng", Some("A later row"), None, None).await;
    assert_eq!(
        document(pool, SearchEntityType::Movie, movie).await,
        json!({
            "id": movie.to_string(), "type": "MOVIE", "title": "The Matrix", "year": 1999,
            "libraryId": films.to_string(),
            "title_en": "The Matrix", "description_en": "english description", "genre_en": "Drama",
            "title_nl": "De Matrix", "description_nl": "nl-beschrijving",
        })
    );
    let read = source::find::<MovieSource>(pool, movie).await.unwrap().unwrap();
    assert_eq!(read.metadata.len(), 3);
    assert_eq!(
        read.metadata[0],
        MetadataText {
            language: Some("nld".into()),
            title: Some("De Matrix".into()),
            description: Some("nl-beschrijving".into()),
            genre: None,
        }
    );

    let show = common::show(pool, shows, "All in the Family", 1971).await;
    assert_eq!(
        document(pool, SearchEntityType::Show, show).await,
        json!({
            "id": show.to_string(), "type": "SHOW", "title": "All in the Family", "year": 1971,
            "libraryId": shows.to_string(),
        })
    );
    assert_eq!(source::find::<ShowSource>(pool, show).await.unwrap().unwrap().metadata, []);

    let episode = common::episode(pool, show, 1, 2).await;
    assert_eq!(
        document(pool, SearchEntityType::Episode, episode).await,
        json!({
            "id": episode.to_string(), "type": "EPISODE", "title": "All in the Family S1E2",
            "context": "All in the Family", "number": 2, "seasonNumber": 1, "libraryId": shows.to_string(),
        })
    );
    common::metadata(pool, "episode_entity_id", episode, "eng", Some("Meet the Bunkers"), None, None).await;
    let titled = source::find::<EpisodeSource>(pool, episode).await.unwrap().unwrap();
    assert_eq!(titled.document(&common::languages()).get("title"), Some(&json!("Meet the Bunkers")));

    let actor = common::person(pool, None, "Carroll O'Connor", Some(1924)).await;
    assert_eq!(
        document(pool, SearchEntityType::Person, actor).await,
        json!({"id": actor.to_string(), "type": "PERSON", "title": "Carroll O'Connor", "year": 1924})
    );
    let artist = common::person(pool, Some(music), "The Beatles", None).await;
    assert_eq!(
        document(pool, SearchEntityType::Person, artist).await,
        json!({"id": artist.to_string(), "type": "PERSON", "title": "The Beatles", "libraryId": music.to_string()})
    );
    assert_eq!(source::find::<PersonSource>(pool, artist).await.unwrap().unwrap().birth_year, None);

    let album = common::album(pool, music, artist, "Abbey Road", 1969).await;
    assert_eq!(
        document(pool, SearchEntityType::Album, album).await,
        json!({
            "id": album.to_string(), "type": "ALBUM", "title": "Abbey Road", "context": "The Beatles",
            "year": 1969, "libraryId": music.to_string(),
        })
    );
    assert_eq!(source::find::<AlbumSource>(pool, album).await.unwrap().unwrap().artist_name, "The Beatles");

    let guest = common::person(pool, Some(music), "Billy Preston", None).await;
    let track = common::track(pool, guest, album, 1).await;
    common::metadata(pool, "track_entity_id", track, "eng", Some("Come Together"), None, None).await;
    assert_eq!(
        document(pool, SearchEntityType::Track, track).await,
        json!({
            "id": track.to_string(), "type": "TRACK", "title": "Come Together",
            "context": "Billy Preston – Abbey Road", "number": 1, "libraryId": music.to_string(),
            "title_en": "Come Together",
        })
    );
    assert_eq!(source::find::<TrackSource>(pool, track).await.unwrap().unwrap().album_name, "Abbey Road");

    let author = common::person(pool, Some(books), "J.K. Rowling", None).await;
    let potter = common::series(pool, books, "Harry Potter").await;
    let book = common::book(
        pool,
        books,
        Some(author),
        Some(potter),
        "Harry Potter 1 - The Philosopher's Stone",
        Some("The Philosopher's Stone"),
        1997,
    )
    .await;
    common::metadata(pool, "book_entity_id", book, "eng", None, Some("A boy wizard."), Some("Fantasy")).await;
    assert_eq!(
        document(pool, SearchEntityType::Book, book).await,
        json!({
            "id": book.to_string(), "type": "BOOK", "title": "The Philosopher's Stone",
            "context": "J.K. Rowling – Harry Potter", "year": 1997, "libraryId": books.to_string(),
            "description_en": "A boy wizard.", "genre_en": "Fantasy",
        })
    );
    let comic = common::book(pool, books, None, None, "Volume 1", None, 2001).await;
    let read = source::find::<BookSource>(pool, comic).await.unwrap().unwrap();
    assert_eq!((read.title, read.author_name, read.series_name), (None, None, None));
    assert_eq!(document(pool, SearchEntityType::Book, comic).await["context"], json!(""));
    assert_eq!(document(pool, SearchEntityType::Book, comic).await["title"], json!("Volume 1"));

    let podcast = common::podcast(pool, podcasts, "Sample Podcast", Some("Some Publisher")).await;
    common::metadata(pool, "podcast_entity_id", podcast, "nld", None, Some("Een podcast"), None).await;
    assert_eq!(
        document(pool, SearchEntityType::Podcast, podcast).await,
        json!({
            "id": podcast.to_string(), "type": "PODCAST", "title": "Sample Podcast", "context": "Some Publisher",
            "libraryId": podcasts.to_string(), "description_nl": "Een podcast",
        })
    );
    let anonymous = common::podcast(pool, podcasts, "Anonymous", None).await;
    assert_eq!(source::find::<PodcastSource>(pool, anonymous).await.unwrap().unwrap().author, None);

    let game = common::game(pool, games, "N64", "Super Mario 64 (1996)", Some("Super Mario 64"), 1996).await;
    common::metadata(pool, "game_entity_id", game, "eng", None, Some("A plumber."), None).await;
    assert_eq!(
        document(pool, SearchEntityType::Game, game).await,
        json!({
            "id": game.to_string(), "type": "GAME", "title": "Super Mario 64", "context": "N64", "year": 1996,
            "libraryId": games.to_string(), "description_en": "A plumber.",
        })
    );
    assert_eq!(source::find::<GameSource>(pool, game).await.unwrap().unwrap().platform, "N64");

    // An id of another type is no row of this one.
    for entity_type in ister_search::document::ALL_TYPES {
        let missing = source::find_document(pool, entity_type, Uuid::new_v4(), &common::languages()).await.unwrap();
        assert_eq!(missing, None);
    }
    assert!(source::find::<ShowSource>(pool, movie).await.unwrap().is_none());
    db.close().await;
}

#[tokio::test]
async fn pages_follow_the_ids_and_end() {
    let Some(db) = TestDb::create().await else { return };
    let pool = &db.pool;
    let library = common::library(pool, "MOVIE").await;
    let mut ids = Vec::new();
    for number in 0..5 {
        ids.push(common::movie(pool, library, &format!("Movie {number}"), 2000 + number).await);
    }
    ids.sort();

    let first = source::page::<MovieSource>(pool, None, 2).await.unwrap();
    let second = source::page::<MovieSource>(pool, Some(first[1].id()), 2).await.unwrap();
    let third = source::page::<MovieSource>(pool, Some(second[1].id()), 2).await.unwrap();
    let fourth = source::page::<MovieSource>(pool, Some(third[0].id()), 2).await.unwrap();

    let read: Vec<Uuid> = first.iter().chain(&second).chain(&third).map(Source::id).collect();
    assert_eq!(read, ids);
    assert_eq!(third.len(), 1);
    assert!(fourth.is_empty());
    db.close().await;
}

#[tokio::test]
async fn upsert_indexes_existing_entity() {
    let Some(db) = TestDb::create().await else { return };
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/collections/media/documents")).respond_with(ok()).mount(&server).await;
    let library = common::library(&db.pool, "MOVIE").await;
    let movie = common::movie(&db.pool, library, "The Matrix", 1999).await;

    service(db.pool.clone(), &server, true).upsert(SearchEntityType::Movie, movie).await.unwrap();

    assert_eq!(requests(&server).await, ["POST /collections/media/documents?action=upsert"]);
    let sent: Value = serde_json::from_str(&body_of(&server, 0).await).unwrap();
    assert_eq!(sent["id"], json!(movie.to_string()));
    assert_eq!(sent["type"], json!("MOVIE"));
    db.close().await;
}

#[tokio::test]
async fn upsert_of_missing_entity_deletes_document() {
    let Some(db) = TestDb::create().await else { return };
    let server = MockServer::start().await;
    Mock::given(method("DELETE")).respond_with(ok()).mount(&server).await;
    let gone = Uuid::new_v4();

    service(db.pool.clone(), &server, true).upsert(SearchEntityType::Movie, gone).await.unwrap();

    assert_eq!(requests(&server).await, [format!("DELETE /collections/media/documents/{gone}")]);
    db.close().await;
}

#[tokio::test]
async fn upsert_into_a_missing_collection_creates_it_and_tries_again() {
    let Some(db) = TestDb::create().await else { return };
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/collections/media/documents"))
        .respond_with(not_found())
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET")).and(path("/aliases/media")).respond_with(not_found()).mount(&server).await;
    Mock::given(method("POST")).respond_with(ok()).mount(&server).await;
    Mock::given(method("PUT")).respond_with(ok()).mount(&server).await;
    let library = common::library(&db.pool, "MOVIE").await;
    let movie = common::movie(&db.pool, library, "The Matrix", 1999).await;

    service(db.pool.clone(), &server, true).upsert(SearchEntityType::Movie, movie).await.unwrap();

    assert_eq!(
        requests(&server).await,
        [
            "POST /collections/media/documents?action=upsert",
            "GET /aliases/media",
            "POST /collections",
            "PUT /aliases/media",
            "POST /collections/media/documents?action=upsert",
        ]
    );
    db.close().await;
}

#[tokio::test]
async fn upsert_fails_when_typesense_refuses() {
    let Some(db) = TestDb::create().await else { return };
    let server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(503)).mount(&server).await;
    let library = common::library(&db.pool, "MOVIE").await;
    let movie = common::movie(&db.pool, library, "The Matrix", 1999).await;

    let error = service(db.pool.clone(), &server, true).upsert(SearchEntityType::Movie, movie).await.unwrap_err();

    assert!(ister_core::HandlerError::from(error).is_retryable());
    assert_eq!(requests(&server).await.len(), 1);
    db.close().await;
}

#[tokio::test]
async fn delete_removes_document() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE")).respond_with(ok()).mount(&server).await;
    let id = Uuid::new_v4();

    service(common::no_database(), &server, true).delete(id).await.unwrap();

    assert_eq!(requests(&server).await, [format!("DELETE /collections/media/documents/{id}")]);
}

#[tokio::test]
async fn reindex_builds_new_collection_swaps_alias_and_drops_old_ones() {
    let Some(db) = TestDb::create().await else { return };
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/collections"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            r#"[{"name": "media_v1"}, {"name": "other"}, {"name": "media"}, {"name": "CURRENT"}]"#,
            "application/json",
        ))
        .mount(&server)
        .await;
    Mock::given(path_regex("^/collections/media_v[0-9]+/documents/import$"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{\"success\":true}"))
        .mount(&server)
        .await;
    Mock::given(method("POST")).and(path("/collections")).respond_with(ok()).mount(&server).await;
    Mock::given(method("PUT")).and(path("/aliases/media")).respond_with(ok()).mount(&server).await;
    Mock::given(method("DELETE")).respond_with(ok()).mount(&server).await;
    let library = common::library(&db.pool, "MOVIE").await;
    let movie = common::movie(&db.pool, library, "The Matrix", 1999).await;
    let person = common::person(&db.pool, None, "Carroll O'Connor", Some(1924)).await;

    service(db.pool.clone(), &server, true).reindex().await.unwrap();

    let sent = requests(&server).await;
    let schema: Value = serde_json::from_str(&body_of(&server, 0).await).unwrap();
    let collection = schema["name"].as_str().unwrap().to_string();
    assert!(collection.starts_with("media_v"), "{collection}");
    assert!(collection["media_v".len()..].parse::<i64>().unwrap() > 1_700_000_000_000);
    assert_eq!(
        sent,
        [
            "POST /collections".to_string(),
            format!("POST /collections/{collection}/documents/import?action=upsert"),
            format!("POST /collections/{collection}/documents/import?action=upsert"),
            "PUT /aliases/media".to_string(),
            "GET /collections".to_string(),
            "DELETE /collections/media_v1".to_string(),
        ]
    );
    // The types without rows are not sent at all; movies come before people.
    assert!(body_of(&server, 1).await.contains(&movie.to_string()));
    assert!(body_of(&server, 2).await.contains(&person.to_string()));
    assert_eq!(body_of(&server, 3).await, format!("{{\"collection_name\": \"{collection}\"}}"));
    db.close().await;
}

#[tokio::test]
async fn reindex_sends_a_type_in_pages_of_two_hundred() {
    let Some(db) = TestDb::create().await else { return };
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/collections")).respond_with(ok()).mount(&server).await;
    Mock::given(method("POST")).respond_with(ok()).mount(&server).await;
    Mock::given(method("PUT")).respond_with(ok()).mount(&server).await;
    sqlx::query(
        "insert into person_entity (id, date_created, date_updated, name) \
         select gen_random_uuid(), now(), now(), 'Person ' || n from generate_series(1, 401) n",
    )
    .execute(&db.pool)
    .await
    .unwrap();

    service(db.pool.clone(), &server, true).reindex().await.unwrap();

    let sent = requests(&server).await;
    let imports: Vec<usize> = (0..sent.len()).filter(|index| sent[*index].contains("/documents/import")).collect();
    assert_eq!(imports.len(), 3);
    let mut ids = std::collections::BTreeSet::new();
    let mut sizes = Vec::new();
    for index in imports {
        let body = body_of(&server, index).await;
        sizes.push(body.lines().count());
        for line in body.lines() {
            let document: Value = serde_json::from_str(line).unwrap();
            ids.insert(document["id"].as_str().unwrap().to_string());
        }
    }
    assert_eq!(sizes, [200, 200, 1]);
    assert_eq!(ids.len(), 401);
    db.close().await;
}

#[tokio::test]
async fn reindex_that_fails_leaves_the_alias_alone() {
    let Some(db) = TestDb::create().await else { return };
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/collections")).respond_with(ok()).mount(&server).await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(500)).mount(&server).await;
    let library = common::library(&db.pool, "MOVIE").await;
    common::movie(&db.pool, library, "The Matrix", 1999).await;

    assert!(service(db.pool.clone(), &server, true).reindex().await.is_err());

    assert!(requests(&server).await.iter().all(|request| !request.starts_with("PUT")));
    db.close().await;
}

#[tokio::test]
async fn ensure_collection_creates_collection_and_alias_when_missing() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/aliases/media")).respond_with(not_found()).mount(&server).await;
    Mock::given(method("POST")).and(path("/collections")).respond_with(ok()).mount(&server).await;
    Mock::given(method("PUT")).and(path("/aliases/media")).respond_with(ok()).mount(&server).await;

    service(common::no_database(), &server, true).ensure_collection().await.unwrap();

    assert_eq!(requests(&server).await, ["GET /aliases/media", "POST /collections", "PUT /aliases/media"]);
    let schema: Value = serde_json::from_str(&body_of(&server, 1).await).unwrap();
    let collection = schema["name"].as_str().unwrap();
    assert!(collection.starts_with("media_v"));
    assert_eq!(body_of(&server, 2).await, format!("{{\"collection_name\": \"{collection}\"}}"));
}

#[tokio::test]
async fn ensure_collection_does_nothing_when_alias_exists() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/aliases/media"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(r#"{"name": "media", "collection_name": "media_v1"}"#, "application/json"),
        )
        .mount(&server)
        .await;

    service(common::no_database(), &server, true).ensure_collection().await.unwrap();

    assert_eq!(requests(&server).await, ["GET /aliases/media"]);
}

#[tokio::test]
async fn initialize_ensures_the_collection_only_when_enabled_and_survives_typesense_being_away() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(503)).mount(&server).await;

    service(common::no_database(), &server, false).initialize().await;
    assert!(requests(&server).await.is_empty());

    service(common::no_database(), &server, true).initialize().await;
    assert_eq!(requests(&server).await, ["GET /aliases/media"]);
}

#[tokio::test]
async fn the_service_is_made_from_the_configuration() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE")).respond_with(ok()).mount(&server).await;
    let mut config = ister_config::Config::with_defaults([]).unwrap();
    config.set("app.ister.typesense.enabled", "true");
    config.set("app.ister.typesense.host", server.address().ip().to_string());
    config.set("app.ister.typesense.port", server.address().port().to_string());
    config.set("app.ister.typesense.api-key", "from-config");

    let subject = ister_search::SearchIndexService::from_config(common::no_database(), &config).unwrap();
    assert!(subject.is_enabled());
    subject.delete(Uuid::nil()).await.unwrap();

    let received = server.received_requests().await.unwrap();
    assert_eq!(received[0].url.path(), "/collections/media/documents/00000000-0000-0000-0000-000000000000");
    assert_eq!(received[0].headers["X-TYPESENSE-API-KEY"], "from-config");
}
