//! The photo rows the services and a resolver look up by key.

use std::collections::HashMap;

use ister_db::rows::{PhotoAlbum, PhotoAlbumAsset, PhotoAlbumMember, PhotoAsset, PhotoRoot};
use sqlx::PgConnection;
use uuid::Uuid;

fn select(columns: &str, table: &str, rest: &str) -> sqlx::AssertSqlSafe<String> {
    ister_db::sql(format!("select {columns} from {table} {rest}"))
}

pub async fn asset(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<PhotoAsset>> {
    sqlx::query_as(select(PhotoAsset::COLUMNS, PhotoAsset::TABLE, "where id = $1"))
        .bind(id)
        .fetch_optional(conn)
        .await
}

/// The photos with these ids, each once, in the order the ids were given; an id without a row
/// is left out.
pub async fn assets(conn: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<Vec<PhotoAsset>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<PhotoAsset> =
        sqlx::query_as(select(PhotoAsset::COLUMNS, PhotoAsset::TABLE, "where id = any($1)"))
            .bind(ids)
            .fetch_all(conn)
            .await?;
    let mut by_id: HashMap<Uuid, PhotoAsset> = rows.into_iter().map(|row| (row.id, row)).collect();
    Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
}

pub async fn root(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<PhotoRoot>> {
    sqlx::query_as(select(PhotoRoot::COLUMNS, PhotoRoot::TABLE, "where id = $1"))
        .bind(id)
        .fetch_optional(conn)
        .await
}

/// The folders that are an album's own.
pub async fn roots_of_album(conn: &mut PgConnection, album_id: Uuid) -> sqlx::Result<Vec<PhotoRoot>> {
    sqlx::query_as(select(PhotoRoot::COLUMNS, PhotoRoot::TABLE, "where photo_album_entity_id = $1"))
        .bind(album_id)
        .fetch_all(conn)
        .await
}

pub async fn album(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<PhotoAlbum>> {
    sqlx::query_as(select(PhotoAlbum::COLUMNS, PhotoAlbum::TABLE, "where id = $1"))
        .bind(id)
        .fetch_optional(conn)
        .await
}

/// The albums a user owns or is a member of, newest first.
pub async fn albums_visible_to(conn: &mut PgConnection, user_id: Uuid) -> sqlx::Result<Vec<PhotoAlbum>> {
    sqlx::query_as(select(
        PhotoAlbum::COLUMNS,
        PhotoAlbum::TABLE,
        "where owner_user_entity_id = $1 or id in
           (select m.photo_album_entity_id from photo_album_member_entity m where m.user_entity_id = $1)
         order by date_created desc",
    ))
    .bind(user_id)
    .fetch_all(conn)
    .await
}

pub async fn member(
    conn: &mut PgConnection,
    album_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<PhotoAlbumMember>> {
    sqlx::query_as(select(
        PhotoAlbumMember::COLUMNS,
        PhotoAlbumMember::TABLE,
        "where photo_album_entity_id = $1 and user_entity_id = $2",
    ))
    .bind(album_id)
    .bind(user_id)
    .fetch_optional(conn)
    .await
}

/// The members of one album, in the order they joined.
pub async fn members(conn: &mut PgConnection, album_id: Uuid) -> sqlx::Result<Vec<PhotoAlbumMember>> {
    sqlx::query_as(select(
        PhotoAlbumMember::COLUMNS,
        PhotoAlbumMember::TABLE,
        "where photo_album_entity_id = $1 order by date_created",
    ))
    .bind(album_id)
    .fetch_all(conn)
    .await
}

/// The members of several albums at once.
pub async fn members_of_albums(conn: &mut PgConnection, album_ids: &[Uuid]) -> sqlx::Result<Vec<PhotoAlbumMember>> {
    sqlx::query_as(select(
        PhotoAlbumMember::COLUMNS,
        PhotoAlbumMember::TABLE,
        "where photo_album_entity_id = any($1)",
    ))
    .bind(album_ids)
    .fetch_all(conn)
    .await
}

pub async fn album_link(
    conn: &mut PgConnection,
    album_id: Uuid,
    asset_id: Uuid,
) -> sqlx::Result<Option<PhotoAlbumAsset>> {
    sqlx::query_as(select(
        PhotoAlbumAsset::COLUMNS,
        PhotoAlbumAsset::TABLE,
        "where photo_album_entity_id = $1 and photo_asset_entity_id = $2",
    ))
    .bind(album_id)
    .bind(asset_id)
    .fetch_optional(conn)
    .await
}

/// Which of these photos are in the album.
pub async fn album_links(
    conn: &mut PgConnection,
    album_id: Uuid,
    asset_ids: &[Uuid],
) -> sqlx::Result<Vec<PhotoAlbumAsset>> {
    sqlx::query_as(select(
        PhotoAlbumAsset::COLUMNS,
        PhotoAlbumAsset::TABLE,
        "where photo_album_entity_id = $1 and photo_asset_entity_id = any($2)",
    ))
    .bind(album_id)
    .bind(asset_ids)
    .fetch_all(conn)
    .await
}

/// Every album a photo is in, whoever may see those albums.
pub async fn album_links_of_asset(conn: &mut PgConnection, asset_id: Uuid) -> sqlx::Result<Vec<PhotoAlbumAsset>> {
    sqlx::query_as(select(
        PhotoAlbumAsset::COLUMNS,
        PhotoAlbumAsset::TABLE,
        "where photo_asset_entity_id = $1",
    ))
    .bind(asset_id)
    .fetch_all(conn)
    .await
}

/// Photo counts per album, live photo clips and trash left out. An album without photos has
/// no entry.
pub async fn count_by_album(conn: &mut PgConnection, album_ids: &[Uuid]) -> sqlx::Result<HashMap<Uuid, i64>> {
    let rows: Vec<(Uuid, i64)> = sqlx::query_as(
        "select aa.photo_album_entity_id, count(*) from photo_album_asset_entity aa
         join photo_asset_entity a on a.id = aa.photo_asset_entity_id
         where aa.photo_album_entity_id = any($1) and a.trashed_at is null and a.live_parent_id is null
         group by aa.photo_album_entity_id",
    )
    .bind(album_ids)
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().collect())
}

/// The newest photo of an album: its cover when none was picked.
pub async fn newest_asset_id(conn: &mut PgConnection, album_id: Uuid) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        "select a.id from photo_album_asset_entity aa
         join photo_asset_entity a on a.id = aa.photo_asset_entity_id
         where aa.photo_album_entity_id = $1 and a.trashed_at is null and a.live_parent_id is null
         order by a.taken_at desc, a.id desc limit 1",
    )
    .bind(album_id)
    .fetch_optional(conn)
    .await
}

/// Which of these photos the user marked as a favourite.
pub async fn favorite_ids(conn: &mut PgConnection, user_id: Uuid, asset_ids: &[Uuid]) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "select photo_asset_entity_id from photo_favorite_entity
         where user_entity_id = $1 and photo_asset_entity_id = any($2)",
    )
    .bind(user_id)
    .bind(asset_ids)
    .fetch_all(conn)
    .await
}

/// How many photos a root holds, trash included.
pub async fn count_in_root(conn: &mut PgConnection, root_id: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar("select count(*) from photo_asset_entity where photo_root_entity_id = $1")
        .bind(root_id)
        .fetch_one(conn)
        .await
}

/// The roots of a directory, by name.
pub async fn roots_of_directory(conn: &mut PgConnection, directory_id: Uuid) -> sqlx::Result<Vec<PhotoRoot>> {
    sqlx::query_as(select(
        PhotoRoot::COLUMNS,
        PhotoRoot::TABLE,
        "where directory_entity_id = $1 order by name",
    ))
    .bind(directory_id)
    .fetch_all(conn)
    .await
}
