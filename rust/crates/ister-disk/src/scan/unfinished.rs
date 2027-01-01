//! Asks once more for the analysis of files that have a row but were never analyzed. The row is
//! committed before the event is published; a server killed in between leaves a film that is in
//! the library and cannot be played, and the scanners stop at the row. Every scan ends here.
//!
//! Once per file per run of the server: a file that cannot be read stays unanalyzed however
//! often it is asked for. Recent rows are left out, their event may simply still be waiting.

use chrono::Utc;
use ister_db::rows::{MediaFile, OtherPathFile};
use ister_domain::events::{analysis_event, has_analysis_event};
use ister_wire::EventType;
use ister_wire::messages::{NfoFileFoundData, SubtitleFileFoundData};
use sqlx::PgConnection;

use crate::deps::DiskDeps;
use crate::events::Events;
use crate::store::DirectoryContext;

/// Called inside the transaction of the scan; the events go out after its commit.
pub async fn request_again(
    deps: &DiskDeps,
    conn: &mut PgConnection,
    ctx: &DirectoryContext,
    events: &mut Events,
) -> sqlx::Result<()> {
    let before = Utc::now() - deps.scan.unfinished_analysis_age;
    // Audio and video without a stream of their own (a sidecar subtitle does not count), an
    // epub or comic nobody opened.
    let media_files: Vec<MediaFile> = sqlx::query_as(ister_db::sql(format!(
        "select {} from media_file_entity m
         where m.directory_entity_id = $1 and m.date_created < $2 and (
           ((m.movie_entity_id is not null or m.episode_entity_id is not null or m.track_entity_id is not null
             or m.chapter_entity_id is not null or m.photo_asset_entity_id is not null)
            and not exists (select 1 from media_file_stream_entity st
                            where st.media_file_entity_id = m.id and st.codec_type <> 'EXTERNAL_SUBTITLE'))
           or (m.book_entity_id is not null and m.media_overlays is null and m.page_count is null))
         order by m.path",
        MediaFile::COLUMNS
    )))
    .bind(ctx.directory.id)
    .bind(before)
    .fetch_all(&mut *conn)
    .await?;
    let media_files: Vec<MediaFile> = media_files
        .into_iter()
        .filter(|file| has_analysis_event(file) && deps.scan_state.unfinished().first(file.id))
        .collect();
    // NFO files nothing was read from and subtitles that belong to no media file.
    let other_files: Vec<OtherPathFile> = sqlx::query_as(ister_db::sql(format!(
        "select {} from other_path_file_entity o
         where o.directory_entity_id = $1 and o.date_created < $2 and (
           (o.path_file_type = 'NFO' and o.metadata_entity_id is null)
           or (o.path_file_type = 'SUBTITLE'
               and not exists (select 1 from media_file_stream_entity st where st.path = o.path)))
         order by o.path",
        OtherPathFile::COLUMNS
    )))
    .bind(ctx.directory.id)
    .bind(before)
    .fetch_all(&mut *conn)
    .await?;
    let other_files: Vec<OtherPathFile> =
        other_files.into_iter().filter(|file| deps.scan_state.unfinished().first(file.id)).collect();
    if media_files.is_empty() && other_files.is_empty() {
        return Ok(());
    }
    tracing::info!(
        "{} media files and {} NFO/subtitle files of {} were never analyzed; asking again",
        media_files.len(),
        other_files.len(),
        ctx.directory.name
    );
    for file in &media_files {
        let event = analysis_event(&mut *conn, &ctx.directory, file).await?;
        events.domain().push(event);
    }
    for file in other_files {
        let directory_entity_uuid = Some(ctx.directory.id);
        if file.path_file_type == "NFO" {
            let data = NfoFileFoundData {
                event_type: Some(EventType::NfoFileFound),
                directory_entity_uuid,
                path: Some(file.path),
                ..Default::default()
            };
            events.push_scoped(EventType::NfoFileFound, &ctx.directory.name, &data);
        } else {
            let data = SubtitleFileFoundData {
                event_type: Some(EventType::SubtitleFileFound),
                directory_entity_uuid,
                path: Some(file.path),
                ..Default::default()
            };
            events.push_scoped(EventType::SubtitleFileFound, &ctx.directory.name, &data);
        }
    }
    Ok(())
}
