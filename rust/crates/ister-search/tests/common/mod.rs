//! A Typesense that is a mock server, and rows to index.

#![allow(dead_code)]

use ister_search::{Languages, SearchIndexService, TypesenseClient, TypesenseProperties};
use sqlx::PgPool;
use uuid::Uuid;
use wiremock::MockServer;

pub fn properties(server: &MockServer, enabled: bool) -> TypesenseProperties {
    let address = server.address();
    TypesenseProperties {
        enabled,
        host: address.ip().to_string(),
        port: address.port(),
        protocol: "http".into(),
        api_key: "test-key".into(),
        collection: "media".into(),
    }
}

pub fn languages() -> Languages {
    Languages::new(["en", "nl"])
}

pub fn client(server: &MockServer) -> TypesenseClient {
    TypesenseClient::new(&properties(server, true), languages())
}

pub fn service(pool: PgPool, server: &MockServer, enabled: bool) -> SearchIndexService {
    let properties = properties(server, enabled);
    SearchIndexService::new(pool, TypesenseClient::new(&properties, languages()), properties, languages())
}

/// A pool that never connects, for what must not touch the database.
pub fn no_database() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(200))
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .unwrap()
}

/// The requests the server received, as `METHOD path?query`.
pub async fn requests(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| match request.url.query() {
            Some(query) => format!("{} {}?{query}", request.method, request.url.path()),
            None => format!("{} {}", request.method, request.url.path()),
        })
        .collect()
}

pub async fn body_of(server: &MockServer, index: usize) -> String {
    String::from_utf8(server.received_requests().await.unwrap()[index].body.clone()).unwrap()
}

pub async fn library(pool: &PgPool, library_type: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into library_entity (id, date_created, date_updated, library_type, name, visible_to_all) \
         values ($1, now(), now(), $2, $3, true)",
    )
    .bind(id)
    .bind(library_type)
    .bind(format!("lib-{id}"))
    .execute(pool)
    .await
    .unwrap();
    id
}

pub async fn movie(pool: &PgPool, library: Uuid, name: &str, year: i32) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into movie_entity (id, date_created, date_updated, library_entity_id, name, release_year) \
         values ($1, now(), now(), $2, $3, $4)",
    )
    .bind(id)
    .bind(library)
    .bind(name)
    .bind(year)
    .execute(pool)
    .await
    .unwrap();
    id
}

pub async fn show(pool: &PgPool, library: Uuid, name: &str, year: i32) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into show_entity (id, date_created, date_updated, library_entity_id, name, release_year) \
         values ($1, now(), now(), $2, $3, $4)",
    )
    .bind(id)
    .bind(library)
    .bind(name)
    .bind(year)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// An episode in a season of its own.
pub async fn episode(pool: &PgPool, show: Uuid, season_number: i32, number: i32) -> Uuid {
    let season = Uuid::new_v4();
    sqlx::query(
        "insert into season_entity (id, date_created, date_updated, show_entity_id, number) \
         values ($1, now(), now(), $2, $3)",
    )
    .bind(season)
    .bind(show)
    .bind(season_number)
    .execute(pool)
    .await
    .unwrap();
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into episode_entity (id, date_created, date_updated, show_entity_id, season_entity_id, number) \
         values ($1, now(), now(), $2, $3, $4)",
    )
    .bind(id)
    .bind(show)
    .bind(season)
    .bind(number)
    .execute(pool)
    .await
    .unwrap();
    id
}

pub async fn person(pool: &PgPool, library: Option<Uuid>, name: &str, birth_year: Option<i32>) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into person_entity (id, date_created, date_updated, library_entity_id, name, birth_year) \
         values ($1, now(), now(), $2, $3, $4)",
    )
    .bind(id)
    .bind(library)
    .bind(name)
    .bind(birth_year)
    .execute(pool)
    .await
    .unwrap();
    id
}

pub async fn album(pool: &PgPool, library: Uuid, artist: Uuid, name: &str, year: i32) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into album_entity (id, date_created, date_updated, library_entity_id, person_entity_id, name, \
         release_year) values ($1, now(), now(), $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(library)
    .bind(artist)
    .bind(name)
    .bind(year)
    .execute(pool)
    .await
    .unwrap();
    id
}

pub async fn track(pool: &PgPool, artist: Uuid, album: Uuid, number: i32) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into track_entity (id, date_created, date_updated, person_entity_id, album_entity_id, number, \
         disc_number) values ($1, now(), now(), $2, $3, $4, 1)",
    )
    .bind(id)
    .bind(artist)
    .bind(album)
    .bind(number)
    .execute(pool)
    .await
    .unwrap();
    id
}

pub async fn series(pool: &PgPool, library: Uuid, name: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into series_entity (id, date_created, date_updated, library_entity_id, name, start_year) \
         values ($1, now(), now(), $2, $3, 0)",
    )
    .bind(id)
    .bind(library)
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
    id
}

pub async fn book(
    pool: &PgPool,
    library: Uuid,
    author: Option<Uuid>,
    series: Option<Uuid>,
    name: &str,
    title: Option<&str>,
    year: i32,
) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into book_entity (id, date_created, date_updated, library_entity_id, person_entity_id, \
         series_entity_id, name, title, release_year, path_year) values ($1, now(), now(), $2, $3, $4, $5, $6, $7, $7)",
    )
    .bind(id)
    .bind(library)
    .bind(author)
    .bind(series)
    .bind(name)
    .bind(title)
    .bind(year)
    .execute(pool)
    .await
    .unwrap();
    id
}

pub async fn podcast(pool: &PgPool, library: Uuid, title: &str, author: Option<&str>) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into podcast_entity (id, date_created, date_updated, library_entity_id, feed_url, title, author, \
         active) values ($1, now(), now(), $2, $3, $4, $5, true)",
    )
    .bind(id)
    .bind(library)
    .bind(format!("https://example.com/{id}.xml"))
    .bind(title)
    .bind(author)
    .execute(pool)
    .await
    .unwrap();
    id
}

pub async fn game(pool: &PgPool, library: Uuid, platform: &str, name: &str, title: Option<&str>, year: i32) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into game_entity (id, date_created, date_updated, library_entity_id, platform, form, name, title, \
         release_year, path_year, steam_cloud, size_bytes, file_count) \
         values ($1, now(), now(), $2, $3, 'ROM', $4, $5, $6, $6, false, 0, 0)",
    )
    .bind(id)
    .bind(library)
    .bind(platform)
    .bind(name)
    .bind(title)
    .bind(year)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// A metadata row of the row `owner` in the table that `key` (`movie_entity_id`, ...) points at.
pub async fn metadata(
    pool: &PgPool,
    key: &str,
    owner: Uuid,
    language: &str,
    title: Option<&str>,
    description: Option<&str>,
    genre: Option<&str>,
) {
    let statement = format!(
        "insert into metadata_entity (id, date_created, date_updated, {key}, language, title, description, genre) \
         values ($1, clock_timestamp(), now(), $2, $3, $4, $5, $6)"
    );
    sqlx::query(ister_db::sql(statement))
        .bind(Uuid::new_v4())
        .bind(owner)
        .bind(language)
        .bind(title)
        .bind(description)
        .bind(genre)
        .execute(pool)
        .await
        .unwrap();
}
