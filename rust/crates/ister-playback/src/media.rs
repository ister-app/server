//! The few things asked of the media tables: which files an item has, whether it exists, which
//! library it is in.

use ister_db::rows::Library;
use ister_wire::enums::MediaType;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{Result, prefixed};

/// A media file, as far as playback bookkeeping needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct FileRef {
    pub id: Uuid,
    /// 0 for a file that was never analysed.
    pub duration_in_milliseconds: i64,
}

/// The file the client said it opened, else the first: what "the item's file" means.
pub fn playing_file(files: &[FileRef], chosen_media_file_id: Option<Uuid>) -> Option<&FileRef> {
    files.iter().find(|file| Some(file.id) == chosen_media_file_id).or_else(|| files.first())
}

/// The files that point at one item through `column`, in their stable order: "the first file"
/// of an item with several versions must always be the same one.
pub(crate) async fn files_by(conn: &mut PgConnection, column: &'static str, id: Uuid) -> Result<Vec<FileRef>> {
    Ok(sqlx::query_as(ister_db::sql(format!(
        "select id, coalesce(duration_in_milliseconds, 0) as duration_in_milliseconds
         from media_file_entity where {column} = $1 order by id"
    )))
    .bind(id)
    .fetch_all(conn)
    .await?)
}

/// All files that contain an episode: the ones that point at it and, for an episode further on
/// in a multi-episode file (`s04e06-e07.mkv`), the ones linked to it.
pub(crate) async fn files_for_episode(conn: &mut PgConnection, episode_id: Uuid) -> Result<Vec<FileRef>> {
    Ok(sqlx::query_as(
        "select m.id, coalesce(m.duration_in_milliseconds, 0) as duration_in_milliseconds
         from media_file_entity m
         where m.episode_entity_id = $1
            or m.id in (select l.media_file_entity_id from media_file_episode_entity l where l.episode_entity_id = $1)
         order by m.id",
    )
    .bind(episode_id)
    .fetch_all(conn)
    .await?)
}

/// The part of a file an episode takes, as (start, duration); `None` for a single-episode file.
pub(crate) async fn segment_for(
    conn: &mut PgConnection,
    media_file_id: Uuid,
    episode_id: Uuid,
) -> Result<Option<(i64, i64)>> {
    Ok(sqlx::query_as(
        "select start_in_milliseconds, duration_in_milliseconds from media_file_episode_entity
         where media_file_entity_id = $1 and episode_entity_id = $2",
    )
    .bind(media_file_id)
    .bind(episode_id)
    .fetch_optional(conn)
    .await?)
}

/// The files of something that can sit in a play queue.
pub(crate) async fn files_of(conn: &mut PgConnection, media_type: MediaType, id: Uuid) -> Result<Vec<FileRef>> {
    match media_type {
        MediaType::Movie => files_by(conn, "movie_entity_id", id).await,
        MediaType::Episode => files_for_episode(conn, id).await,
        MediaType::Track => files_by(conn, "track_entity_id", id).await,
        MediaType::Chapter => files_by(conn, "chapter_entity_id", id).await,
        MediaType::PodcastEpisode => files_by(conn, "podcast_episode_entity_id", id).await,
        MediaType::Book | MediaType::Comic | MediaType::Game => Ok(Vec::new()),
    }
}

pub(crate) async fn exists(conn: &mut PgConnection, table: &'static str, id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(ister_db::sql(format!("select exists(select 1 from {table} where id = $1)")))
        .bind(id)
        .fetch_one(conn)
        .await?)
}

/// The library an item belongs to; `None` when the item does not exist.
pub(crate) async fn library_of(conn: &mut PgConnection, media_type: MediaType, id: Uuid) -> Result<Option<Library>> {
    let from = match media_type {
        MediaType::Movie => "movie_entity m join library_entity l on l.id = m.library_entity_id",
        MediaType::Episode => {
            "episode_entity m join show_entity s on s.id = m.show_entity_id
             join library_entity l on l.id = s.library_entity_id"
        }
        MediaType::Track => {
            "track_entity m join album_entity a on a.id = m.album_entity_id
             join library_entity l on l.id = a.library_entity_id"
        }
        MediaType::Chapter => {
            "chapter_entity m join book_entity b on b.id = m.book_entity_id
             join library_entity l on l.id = b.library_entity_id"
        }
        MediaType::Book | MediaType::Comic => "book_entity m join library_entity l on l.id = m.library_entity_id",
        MediaType::Game => "game_entity m join library_entity l on l.id = m.library_entity_id",
        MediaType::PodcastEpisode => {
            "podcast_episode_entity m join podcast_entity p on p.id = m.podcast_entity_id
             join library_entity l on l.id = p.library_entity_id"
        }
    };
    Ok(sqlx::query_as(ister_db::sql(format!(
        "select {} from {from} where m.id = $1",
        prefixed(Library::COLUMNS, "l")
    )))
    .bind(id)
    .fetch_optional(conn)
    .await?)
}

/// A library by its id.
pub(crate) async fn library(conn: &mut PgConnection, id: Uuid) -> Result<Option<Library>> {
    Ok(sqlx::query_as(ister_db::sql(format!("select {} from library_entity where id = $1", Library::COLUMNS)))
        .bind(id)
        .fetch_optional(conn)
        .await?)
}
