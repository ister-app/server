//! Deleting a row together with what belongs to it, children first.
//!
//! What a user attached to the row (watch status, rating, queue item) is not part of it: the
//! caller moves or deletes that first, and the delete fails on the foreign key when it did not.

use sqlx::PgConnection;
use uuid::Uuid;

/// The media files in `column = id`, with their stream rows.
async fn delete_media_files(conn: &mut PgConnection, column: &'static str, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(ister_db::sql(format!(
        "delete from media_file_stream_entity where media_file_entity_id in
           (select id from media_file_entity where {column} = $1)"
    )))
    .bind(id)
    .execute(&mut *conn)
    .await?;
    sqlx::query(ister_db::sql(format!("delete from media_file_entity where {column} = $1")))
        .bind(id)
        .execute(conn)
        .await?;
    Ok(())
}

async fn delete_owned(conn: &mut PgConnection, table: &'static str, column: &'static str, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(ister_db::sql(format!("delete from {table} where {column} = $1"))).bind(id).execute(conn).await?;
    Ok(())
}

/// A track with the files it still has, its metadata and its credits.
pub(crate) async fn delete_track(conn: &mut PgConnection, track_id: Uuid) -> sqlx::Result<()> {
    delete_media_files(conn, "track_entity_id", track_id).await?;
    delete_owned(conn, "metadata_entity", "track_entity_id", track_id).await?;
    delete_owned(conn, "track_credit_entity", "track_entity_id", track_id).await?;
    delete_owned(conn, "track_entity", "id", track_id).await
}

/// An album with the tracks, images and metadata it still has.
pub(crate) async fn delete_album(conn: &mut PgConnection, album_id: Uuid) -> sqlx::Result<()> {
    let tracks: Vec<Uuid> = sqlx::query_scalar("select id from track_entity where album_entity_id = $1")
        .bind(album_id)
        .fetch_all(&mut *conn)
        .await?;
    for track_id in tracks {
        delete_track(conn, track_id).await?;
    }
    delete_owned(conn, "image_entity", "album_entity_id", album_id).await?;
    delete_owned(conn, "metadata_entity", "album_entity_id", album_id).await?;
    delete_owned(conn, "album_entity", "id", album_id).await
}

/// A person with their albums, images, metadata and film credits.
pub(crate) async fn delete_person(conn: &mut PgConnection, person_id: Uuid) -> sqlx::Result<()> {
    let albums: Vec<Uuid> = sqlx::query_scalar("select id from album_entity where person_entity_id = $1")
        .bind(person_id)
        .fetch_all(&mut *conn)
        .await?;
    for album_id in albums {
        delete_album(conn, album_id).await?;
    }
    delete_owned(conn, "image_entity", "person_entity_id", person_id).await?;
    delete_owned(conn, "metadata_entity", "person_entity_id", person_id).await?;
    delete_owned(conn, "credit_entity", "person_entity_id", person_id).await?;
    delete_owned(conn, "person_entity", "id", person_id).await
}

/// A series with its metadata and artwork.
pub(crate) async fn delete_series(conn: &mut PgConnection, series_id: Uuid) -> sqlx::Result<()> {
    delete_owned(conn, "metadata_entity", "series_entity_id", series_id).await?;
    delete_owned(conn, "image_entity", "series_entity_id", series_id).await?;
    delete_owned(conn, "series_entity", "id", series_id).await
}
