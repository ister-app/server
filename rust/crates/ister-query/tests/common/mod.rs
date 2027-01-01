//! Rows the tests of this crate run against.
#![allow(dead_code)]

use chrono::{NaiveDateTime, Utc};
use ister_db::rows::PhotoAsset;
use sqlx::PgPool;
use uuid::Uuid;

pub async fn user(pool: &PgPool, external_id: &str) -> Uuid {
    sqlx::query_scalar(
        "insert into user_entity (id, date_created, date_updated, external_id, name) values ($1, $2, $2, $3, $3)
         returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(external_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

pub async fn library(pool: &PgPool, library_type: &str, name: &str) -> Uuid {
    sqlx::query_scalar(
        "insert into library_entity (id, date_created, date_updated, library_type, name) values ($1, $2, $2, $3, $4)
         returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(library_type)
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap()
}

pub async fn person(pool: &PgPool, name: &str, library: Option<Uuid>) -> Uuid {
    sqlx::query_scalar(
        "insert into person_entity (id, date_created, date_updated, name, library_entity_id)
         values ($1, $2, $2, $3, $4) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(name)
    .bind(library)
    .fetch_one(pool)
    .await
    .unwrap()
}

pub async fn album(pool: &PgPool, library: Uuid, person: Uuid, name: &str, release_year: i32) -> Uuid {
    sqlx::query_scalar(
        "insert into album_entity (id, date_created, date_updated, library_entity_id, person_entity_id, name,
                                   release_year)
         values ($1, $2, $2, $3, $4, $5, $6) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(library)
    .bind(person)
    .bind(name)
    .bind(release_year)
    .fetch_one(pool)
    .await
    .unwrap()
}

pub async fn track(pool: &PgPool, album: Uuid, person: Uuid, number: i32) -> Uuid {
    sqlx::query_scalar(
        "insert into track_entity (id, date_created, date_updated, album_entity_id, person_entity_id, number,
                                   disc_number)
         values ($1, $2, $2, $3, $4, $5, 1) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(album)
    .bind(person)
    .bind(number)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A metadata row for the thing `column` points at (`track_entity_id`, `movie_entity_id`, …).
pub async fn metadata(pool: &PgPool, column: &str, target: Uuid, title: Option<&str>, genre: Option<&str>) {
    sqlx::query(ister_db::sql(format!(
        "insert into metadata_entity (id, date_created, date_updated, {column}, title, genre)
         values ($1, $2, $2, $3, $4, $5)"
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(target)
    .bind(title)
    .bind(genre)
    .execute(pool)
    .await
    .unwrap();
}

/// The user's rating of the thing `column` points at.
pub async fn rating(pool: &PgPool, user: Uuid, column: &str, target: Uuid, value: i32) {
    sqlx::query(ister_db::sql(format!(
        "insert into rating_entity (id, date_created, date_updated, user_entity_id, {column}, value)
         values ($1, $2, $2, $3, $4, $5)"
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(user)
    .bind(target)
    .bind(value)
    .execute(pool)
    .await
    .unwrap();
}

/// A watched watch-status row of the user for the thing `column` points at.
pub async fn watched(pool: &PgPool, user: Uuid, column: &str, target: Uuid) {
    sqlx::query(ister_db::sql(format!(
        "insert into watch_status_entity (id, date_created, date_updated, play_queue_item_id, user_entity_id,
                                          {column}, watched)
         values ($1, $2, $2, $3, $4, $5, true)"
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(Uuid::new_v4())
    .bind(user)
    .bind(target)
    .execute(pool)
    .await
    .unwrap();
}

pub async fn movie(pool: &PgPool, library: Uuid, name: &str, release_year: i32) -> Uuid {
    sqlx::query_scalar(
        "insert into movie_entity (id, date_created, date_updated, library_entity_id, name, release_year)
         values ($1, $2, $2, $3, $4, $5) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(library)
    .bind(name)
    .bind(release_year)
    .fetch_one(pool)
    .await
    .unwrap()
}

pub async fn show(pool: &PgPool, library: Uuid, name: &str, release_year: i32) -> Uuid {
    sqlx::query_scalar(
        "insert into show_entity (id, date_created, date_updated, library_entity_id, name, release_year)
         values ($1, $2, $2, $3, $4, $5) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(library)
    .bind(name)
    .bind(release_year)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// An episode in a season of its own.
pub async fn episode(pool: &PgPool, show: Uuid, number: i32) -> Uuid {
    let season: Uuid = sqlx::query_scalar(
        "insert into season_entity (id, date_created, date_updated, show_entity_id, number)
         values ($1, $2, $2, $3, $4) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(show)
    .bind(number)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query_scalar(
        "insert into episode_entity (id, date_created, date_updated, show_entity_id, season_entity_id, number)
         values ($1, $2, $2, $3, $4, $5) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(show)
    .bind(season)
    .bind(number)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A library directory on a node of its own, optionally of a library.
pub async fn directory(pool: &PgPool, name: &str, library: Option<Uuid>) -> Uuid {
    let node: Uuid = sqlx::query_scalar(
        "insert into node_entity (id, date_created, date_updated, name, url)
         values ($1, $2, $2, $3, 'http://localhost') returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(format!("node-{name}"))
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query_scalar(
        "insert into directory_entity (id, date_created, date_updated, node_entity_id, name, path, directory_type,
                                       library_entity_id)
         values ($1, $2, $2, $3, $4, $5, 'LIBRARY', $6) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(node)
    .bind(name)
    .bind(format!("/data/{name}"))
    .bind(library)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A media file of the thing `column` points at.
pub async fn media_file(pool: &PgPool, directory: Uuid, path: &str, column: &str, target: Uuid, duration: i64) -> Uuid {
    sqlx::query_scalar(ister_db::sql(format!(
        "insert into media_file_entity (id, date_created, date_updated, directory_entity_id, path, size,
                                        duration_in_milliseconds, {column})
         values ($1, $2, $2, $3, $4, 1, $5, $6) returning id"
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(directory)
    .bind(path)
    .bind(duration)
    .bind(target)
    .fetch_one(pool)
    .await
    .unwrap()
}

// ---- photos ---------------------------------------------------------------------------------

pub async fn photo_root(
    pool: &PgPool,
    directory: Uuid,
    name: &str,
    owner: Option<Uuid>,
    visible_to_all: bool,
    album: Option<Uuid>,
) -> Uuid {
    sqlx::query_scalar(
        "insert into photo_root_entity (id, date_created, date_updated, directory_entity_id, name,
                                        owner_user_entity_id, visible_to_all, photo_album_entity_id)
         values ($1, $2, $2, $3, $4, $5, $6, $7) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(directory)
    .bind(name)
    .bind(owner)
    .bind(visible_to_all)
    .bind(album)
    .fetch_one(pool)
    .await
    .unwrap()
}

pub fn local(text: &str) -> NaiveDateTime {
    NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S").unwrap()
}

/// A processed still at `folder/file_name` of the root, taken at the given local time.
pub async fn photo(pool: &PgPool, directory: Uuid, root: Uuid, folder: &str, file_name: &str, taken_at: &str) -> Uuid {
    sqlx::query_scalar(
        "insert into photo_asset_entity (id, date_created, date_updated, directory_entity_id, path,
                                         photo_root_entity_id, folder, file_name, kind, taken_at)
         values ($1, $2, $2, $3, $4, $5, $6, $7, 'IMAGE', $8) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(directory)
    .bind(format!("{folder}/{file_name}"))
    .bind(root)
    .bind(folder)
    .bind(file_name)
    .bind(local(taken_at))
    .fetch_one(pool)
    .await
    .unwrap()
}

pub async fn photo_row(pool: &PgPool, id: Uuid) -> PhotoAsset {
    sqlx::query_as(ister_db::sql(format!("select {} from photo_asset_entity where id = $1", PhotoAsset::COLUMNS)))
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Sets one column of a photo to a value given as SQL text (`'VIDEO'`, `52.1`, `now()`).
pub async fn set_photo(pool: &PgPool, id: Uuid, assignment: &str) {
    sqlx::query(ister_db::sql(format!("update photo_asset_entity set {assignment} where id = $1")))
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

pub async fn photo_album(pool: &PgPool, owner: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "insert into photo_album_entity (id, date_created, date_updated, owner_user_entity_id, name)
         values ($1, $2, $2, $3, $4) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(owner)
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap()
}

pub async fn album_member(pool: &PgPool, album: Uuid, user: Uuid, role: &str) {
    sqlx::query(
        "insert into photo_album_member_entity (id, date_created, date_updated, photo_album_entity_id,
                                                user_entity_id, role)
         values ($1, $2, $2, $3, $4, $5)
         on conflict (photo_album_entity_id, user_entity_id) do update set role = excluded.role",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(album)
    .bind(user)
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
}

pub async fn album_photo(pool: &PgPool, album: Uuid, asset: Uuid, added_by: Option<Uuid>) {
    sqlx::query(
        "insert into photo_album_asset_entity (id, date_created, date_updated, photo_album_entity_id,
                                               photo_asset_entity_id, added_by_user_entity_id)
         values ($1, $2, $2, $3, $4, $5)",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(album)
    .bind(asset)
    .bind(added_by)
    .execute(pool)
    .await
    .unwrap();
}

/// Hides a library from everybody who was not granted it.
pub async fn hide_library(pool: &PgPool, library: Uuid) {
    sqlx::query("update library_entity set visible_to_all = false where id = $1")
        .bind(library)
        .execute(pool)
        .await
        .unwrap();
}

pub async fn user_row(pool: &PgPool, id: Uuid) -> ister_db::rows::User {
    sqlx::query_as(ister_db::sql(format!("select {} from user_entity where id = $1", ister_db::rows::User::COLUMNS)))
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

pub async fn photo_place(pool: &PgPool, name: &str) -> Uuid {
    sqlx::query_scalar(
        "insert into photo_place_entity (id, date_created, date_updated, name, latitude, longitude)
         values ($1, $2, $2, $3, 0, 0) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap()
}

pub async fn favorite(pool: &PgPool, user: Uuid, asset: Uuid) {
    sqlx::query(
        "insert into photo_favorite_entity (id, date_created, date_updated, user_entity_id, photo_asset_entity_id)
         values ($1, $2, $2, $3, $4)",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(user)
    .bind(asset)
    .execute(pool)
    .await
    .unwrap();
}
