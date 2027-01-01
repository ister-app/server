//! The files of an episode, including files that hold several episodes (`s04e06-e07.mkv`).
//!
//! Only the first episode of such a file is referenced by the file's own `episode_entity_id`;
//! the others reach it through `media_file_episode_entity`. Playback therefore asks here.

use ister_db::rows::{MediaFile, MediaFileEpisode};
use sqlx::PgConnection;
use uuid::Uuid;

/// All files that contain the episode: those that point at it and those linked to it, in the
/// order of their id. Callers take the first one.
pub async fn files_for_episode(conn: &mut PgConnection, episode_id: Uuid) -> sqlx::Result<Vec<MediaFile>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from media_file_entity m
         where m.episode_entity_id = $1
            or exists (select 1 from media_file_episode_entity l
                       where l.media_file_entity_id = m.id and l.episode_entity_id = $1)
         order by m.id",
        MediaFile::COLUMNS
    )))
    .bind(episode_id)
    .fetch_all(conn)
    .await
}

/// The time slice of the episode within the file; `None` for a file with one episode.
pub async fn segment_for(
    conn: &mut PgConnection,
    media_file_id: Uuid,
    episode_id: Uuid,
) -> sqlx::Result<Option<MediaFileEpisode>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from media_file_episode_entity where media_file_entity_id = $1 and episode_entity_id = $2",
        MediaFileEpisode::COLUMNS
    )))
    .bind(media_file_id)
    .bind(episode_id)
    .fetch_optional(conn)
    .await
}
