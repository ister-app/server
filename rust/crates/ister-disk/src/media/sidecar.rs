//! Linking a sidecar subtitle (`s01e01.nl.srt` next to `s01e01.mkv`) to its media file, as an
//! `EXTERNAL_SUBTITLE` stream row.
//!
//! The subtitle and the media file are scanned by parallel consumers, so neither side can count
//! on the other being there: the subtitle's event may arrive before the media file's row
//! exists, and the analysis of the media file replaces all stream rows of the file when it is
//! stored. Both sides therefore link: the subtitle's own event for a subtitle that arrives after
//! the media file, the analysis for every sidecar already known when it is stored. The link is
//! an upsert, so doing it twice (or at the same time) is harmless.

use chrono::Utc;
use ister_core::HandlerError;
use ister_db::rows::MediaFile;
use sqlx::PgConnection;
use uuid::Uuid;

use super::streams::EXTERNAL_SUBTITLE;
use crate::subtitle_path;

pub const CODEC_NAME: &str = "subtitle srt";

/// Links every sidecar subtitle of the directory that belongs to the media file; returns how
/// many there were.
pub async fn link_all_for(
    conn: &mut PgConnection,
    directory_id: Uuid,
    media_file: &MediaFile,
) -> Result<usize, HandlerError> {
    let without_extension = subtitle_path::remove_extension(&media_file.path);
    let sidecars: Vec<String> = sqlx::query_scalar(
        "select path from other_path_file_entity
         where directory_entity_id = $1 and path_file_type = 'SUBTITLE' and starts_with(path, $2)
         order by path",
    )
    .bind(directory_id)
    .bind(without_extension)
    .fetch_all(&mut *conn)
    .await?;
    let mut linked = 0;
    for sidecar in sidecars {
        if subtitle_path::media_file_and_subtitle_file_belong_together(&media_file.path, &sidecar) {
            link(conn, directory_id, media_file, &sidecar).await?;
            linked += 1;
        }
    }
    Ok(linked)
}

/// Links the sidecar at `subtitle_path` to the media file. Doing it again changes nothing but
/// the row's modification time.
pub async fn link(
    conn: &mut PgConnection,
    directory_id: Uuid,
    media_file: &MediaFile,
    subtitle_path: &str,
) -> Result<(), HandlerError> {
    let language = subtitle_path::lang_code_to_iso3(subtitle_path).map_err(HandlerError::permanent)?;
    let stream_id: Uuid = sqlx::query_scalar(
        "insert into media_file_stream_entity
           (id, codec_name, codec_type, date_created, date_updated, height, language, media_file_entity_id, path,
            stream_index, title, width)
         values ($1, $2, $3, now(), now(), 0, $4, $5, $6, 0, null, 0)
         on conflict (media_file_entity_id, stream_index, path) do update set
           codec_name = excluded.codec_name, codec_type = excluded.codec_type, date_updated = now()
         returning id",
    )
    .bind(Uuid::new_v4())
    .bind(CODEC_NAME)
    .bind(EXTERNAL_SUBTITLE)
    .bind(language)
    .bind(media_file.id)
    .bind(subtitle_path)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query(
        "update other_path_file_entity set media_file_stream_entity_id = $1, date_updated = $2
         where directory_entity_id = $3 and path = $4 and media_file_stream_entity_id is distinct from $1",
    )
    .bind(stream_id)
    .bind(Utc::now())
    .bind(directory_id)
    .bind(subtitle_path)
    .execute(&mut *conn)
    .await?;
    tracing::debug!("Linked sidecar subtitle {subtitle_path} to {}", media_file.path);
    Ok(())
}
