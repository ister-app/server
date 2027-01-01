//! The row reads and writes several handlers share: an item's metadata and image rows, and the
//! directories with the nodes that hold them.
//!
//! An `owner` argument is the name of the column that points at the item
//! (`"movie_entity_id"`, `"album_entity_id"`, …): always a constant of the caller.

use std::collections::HashMap;

use chrono::{NaiveDate, Utc};
use ister_db::rows::{Directory, Image, Metadata};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

/// The row with this id. `table` and `columns` are the constants of the row type.
pub async fn find<T>(conn: &mut PgConnection, table: &str, columns: &str, id: Uuid) -> sqlx::Result<Option<T>>
where
    T: for<'r> FromRow<'r, PgRow> + Send + Unpin,
{
    sqlx::query_as(ister_db::sql(format!("select {columns} from {table} where id = $1")))
        .bind(id)
        .fetch_optional(conn)
        .await
}

/// An item's metadata rows, oldest first.
pub async fn metadata_of(conn: &mut PgConnection, owner: &str, id: Uuid) -> sqlx::Result<Vec<Metadata>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from metadata_entity where {owner} = $1 order by date_created, id",
        Metadata::COLUMNS
    )))
    .bind(id)
    .fetch_all(conn)
    .await
}

pub async fn delete_metadata_of(conn: &mut PgConnection, owner: &str, id: Uuid) -> sqlx::Result<u64> {
    let deleted = sqlx::query(ister_db::sql(format!("delete from metadata_entity where {owner} = $1")))
        .bind(id)
        .execute(conn)
        .await?;
    Ok(deleted.rows_affected())
}

pub async fn delete_metadata(conn: &mut PgConnection, ids: &[Uuid]) -> sqlx::Result<u64> {
    let deleted = sqlx::query("delete from metadata_entity where id = any($1)").bind(ids).execute(conn).await?;
    Ok(deleted.rows_affected())
}

/// A metadata row to be written; everything it does not name stays null.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NewMetadata {
    pub movie_entity_id: Option<Uuid>,
    pub show_entity_id: Option<Uuid>,
    pub episode_entity_id: Option<Uuid>,
    pub person_entity_id: Option<Uuid>,
    pub album_entity_id: Option<Uuid>,
    pub book_entity_id: Option<Uuid>,
    pub podcast_entity_id: Option<Uuid>,
    pub podcast_episode_entity_id: Option<Uuid>,
    pub series_entity_id: Option<Uuid>,
    pub source_uri: Option<String>,
    /// ISO 639-3.
    pub language: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub released: Option<NaiveDate>,
    pub genre: Option<String>,
    /// Whose text it is, when that is not what `source_uri` says.
    pub source: Option<String>,
    pub tagline: Option<String>,
}

pub async fn insert_metadata(conn: &mut PgConnection, metadata: &NewMetadata) -> sqlx::Result<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into metadata_entity
           (id, date_created, date_updated, movie_entity_id, show_entity_id, episode_entity_id, person_entity_id,
            album_entity_id, book_entity_id, podcast_entity_id, podcast_episode_entity_id, series_entity_id,
            source_uri, language, title, description, released, genre, source, tagline)
         values ($1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)",
    )
    .bind(id)
    .bind(Utc::now())
    .bind(metadata.movie_entity_id)
    .bind(metadata.show_entity_id)
    .bind(metadata.episode_entity_id)
    .bind(metadata.person_entity_id)
    .bind(metadata.album_entity_id)
    .bind(metadata.book_entity_id)
    .bind(metadata.podcast_entity_id)
    .bind(metadata.podcast_episode_entity_id)
    .bind(metadata.series_entity_id)
    .bind(&metadata.source_uri)
    .bind(&metadata.language)
    .bind(&metadata.title)
    .bind(&metadata.description)
    .bind(metadata.released)
    .bind(&metadata.genre)
    .bind(&metadata.source)
    .bind(&metadata.tagline)
    .execute(conn)
    .await?;
    Ok(id)
}

/// An item's image rows, oldest first.
pub async fn images_of(conn: &mut PgConnection, owner: &str, id: Uuid) -> sqlx::Result<Vec<Image>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from image_entity where {owner} = $1 order by date_created, id",
        Image::COLUMNS
    )))
    .bind(id)
    .fetch_all(conn)
    .await
}

/// Drops an item's images except the one an administrator chose, which a refresh must never undo.
pub async fn delete_unselected_images_of(conn: &mut PgConnection, owner: &str, id: Uuid) -> sqlx::Result<u64> {
    let deleted = sqlx::query(ister_db::sql(format!("delete from image_entity where {owner} = $1 and not selected")))
        .bind(id)
        .execute(conn)
        .await?;
    Ok(deleted.rows_affected())
}

/// Every directory by its id: there are only a handful, and one query spares a lookup per file.
pub async fn directories_by_id(conn: &mut PgConnection) -> sqlx::Result<HashMap<Uuid, Directory>> {
    let directories: Vec<Directory> =
        sqlx::query_as(ister_db::sql(format!("select {} from directory_entity", Directory::COLUMNS)))
            .fetch_all(conn)
            .await?;
    Ok(directories.into_iter().map(|directory| (directory.id, directory)).collect())
}

/// The library directories of one library, by name.
pub async fn library_directories_of(conn: &mut PgConnection, library_id: Uuid) -> sqlx::Result<Vec<Directory>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from directory_entity where library_entity_id = $1 and directory_type = 'LIBRARY' order by name",
        Directory::COLUMNS
    )))
    .bind(library_id)
    .fetch_all(conn)
    .await
}

/// The nodes that hold a directory: its owner, or for an S3 directory every attached node.
pub async fn node_names_of(conn: &mut PgConnection, directory: &Directory) -> sqlx::Result<Vec<String>> {
    if let Some(node_id) = directory.node_entity_id {
        return sqlx::query_scalar("select name from node_entity where id = $1").bind(node_id).fetch_all(conn).await;
    }
    sqlx::query_scalar(
        "select n.name from node_entity n join directory_node dn on dn.node_entity_id = n.id
         where dn.directory_entity_id = $1 order by n.name",
    )
    .bind(directory.id)
    .fetch_all(conn)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{V, World};
    use ister_db::rows::Movie;

    #[tokio::test]
    async fn metadata_and_images_of_an_item_are_read_written_and_deleted() {
        let Some(world) = World::create().await else { return };
        let mut conn = world.conn().await;
        let library = world.library("MOVIE").await;
        let movie = world.movie(library, "Alien", 1979).await;
        let other = world.movie(library, "Aliens", 1986).await;

        let found: Option<Movie> = find(&mut conn, Movie::TABLE, Movie::COLUMNS, movie).await.unwrap();
        assert_eq!(found.map(|movie| movie.name).as_deref(), Some("Alien"));
        let missing: Option<Movie> = find(&mut conn, Movie::TABLE, Movie::COLUMNS, Uuid::new_v4()).await.unwrap();
        assert!(missing.is_none());

        let new = NewMetadata {
            movie_entity_id: Some(movie),
            source_uri: Some("TMDB://1".into()),
            language: Some("eng".into()),
            title: Some("Alien".into()),
            description: Some("In space".into()),
            released: NaiveDate::from_ymd_opt(1979, 5, 25),
            genre: Some("Horror".into()),
            source: Some("TMDB".into()),
            tagline: Some("No one can hear you scream".into()),
            ..Default::default()
        };
        let id = insert_metadata(&mut conn, &new).await.unwrap();
        let second = insert_metadata(&mut conn, &NewMetadata { movie_entity_id: Some(movie), ..Default::default() })
            .await
            .unwrap();
        insert_metadata(&mut conn, &NewMetadata { movie_entity_id: Some(other), ..Default::default() }).await.unwrap();
        let rows = metadata_of(&mut conn, "movie_entity_id", movie).await.unwrap();
        assert_eq!(rows.len(), 2);
        let row = rows.iter().find(|row| row.id == id).unwrap();
        assert_eq!(row.title.as_deref(), Some("Alien"));
        assert_eq!(row.released, NaiveDate::from_ymd_opt(1979, 5, 25));
        assert_eq!(row.tagline.as_deref(), Some("No one can hear you scream"));
        assert_eq!(row.source.as_deref(), Some("TMDB"));

        assert_eq!(delete_metadata(&mut conn, &[second]).await.unwrap(), 1);
        assert_eq!(delete_metadata_of(&mut conn, "movie_entity_id", movie).await.unwrap(), 1);
        assert_eq!(metadata_of(&mut conn, "movie_entity_id", other).await.unwrap().len(), 1);

        let kept = world.image("movie_entity_id", movie, "COVER", true).await;
        world.image("movie_entity_id", movie, "BACKGROUND", false).await;
        assert_eq!(images_of(&mut conn, "movie_entity_id", movie).await.unwrap().len(), 2);
        assert_eq!(delete_unselected_images_of(&mut conn, "movie_entity_id", movie).await.unwrap(), 1);
        let left = images_of(&mut conn, "movie_entity_id", movie).await.unwrap();
        assert_eq!(left.iter().map(|image| image.id).collect::<Vec<_>>(), vec![kept]);
        drop(conn);
        world.close().await;
    }

    #[tokio::test]
    async fn a_directory_is_held_by_its_owner_or_by_every_attached_node() {
        let Some(world) = World::create().await else { return };
        let mut conn = world.conn().await;
        let library = world.library("MUSIC").await;
        let local = world.directory("music-1", Some(library)).await;
        let shared = world
            .insert(
                "directory_entity",
                &[
                    ("library_entity_id", V::from(library)),
                    ("name", V::from("music-s3")),
                    ("path", V::from("s3://bucket/music")),
                    ("directory_type", V::from("LIBRARY")),
                    ("storage_kind", V::from("S3")),
                    ("s3_connection", V::from("main")),
                    ("s3_bucket", V::from("bucket")),
                    ("s3_prefix", V::from("music")),
                ],
            )
            .await;
        for name in ["node-y", "node-x"] {
            let node = world.node(name).await;
            sqlx::query("insert into directory_node (directory_entity_id, node_entity_id) values ($1, $2)")
                .bind(shared)
                .bind(node)
                .execute(world.pool())
                .await
                .unwrap();
        }

        let all = directories_by_id(&mut conn).await.unwrap();
        assert!(all.contains_key(&local) && all.contains_key(&shared) && all.contains_key(&world.cache_directory.id));
        let of_library = library_directories_of(&mut conn, library).await.unwrap();
        assert_eq!(of_library.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["music-1", "music-s3"]);
        assert_eq!(node_names_of(&mut conn, &all[&local]).await.unwrap(), ["node-of-music-1"]);
        assert_eq!(node_names_of(&mut conn, &all[&shared]).await.unwrap(), ["node-x", "node-y"]);
        drop(conn);
        world.close().await;
    }
}
