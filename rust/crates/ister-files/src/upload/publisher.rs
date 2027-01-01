//! Hands a file that just landed in a library to the pipeline a scan would have fed it into.
//!
//! A new file is one `FILE_SCAN_REQUESTED`: exactly what the scan walk publishes, so everything
//! downstream is the normal path. A replaced file cannot go that way: the scanners see a row for
//! the path and conclude there is nothing to do. Its analysis event is published directly
//! instead, after throwing away what was derived from the old bytes.

use std::path::Path;

use chrono::Utc;
use ister_db::rows::Image;
use ister_disk::scanner::{GamePathObject, scanners};
use ister_disk::store::{self, DirectoryContext};
use ister_disk::{Events, FileType, LibraryType};
use ister_domain::events::analysis_event;
use ister_storage::{SharedStorageProperties, TmpStoreProvider};
use ister_wire::EventType;
use ister_wire::messages::{DetectSegmentsData, FileScanRequestedData, ImageFoundData};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::FilesDeps;

/// A media file whose bytes were replaced: what was derived from the old ones has to go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replaced {
    pub media_file_id: Uuid,
    pub path: String,
}

/// Whether a completed upload file is a game marker whose scan request waits for the session
/// end: the marker of a folder-form game sizes its tree when scanned.
pub fn is_deferred_game_marker(ctx: &DirectoryContext, path: &str) -> bool {
    ctx.library_type() == Some(LibraryType::Game)
        && GamePathObject::parse(&ctx.scan.path, path, false).file_type == FileType::GameMarker
}

fn scan_request(ctx: &DirectoryContext, path: &str, size: i64) -> FileScanRequestedData {
    FileScanRequestedData {
        event_type: Some(EventType::FileScanRequested),
        path: Some(path.to_string()),
        regular_file: Some(true),
        size,
        last_modified: Some(Utc::now()),
        directory_entity_uuid: Some(ctx.directory.id),
        ..Default::default()
    }
}

/// Raises the events of a file that was put in place. Call it inside the transaction that marks
/// the upload file completed; the events go out after its commit.
///
/// Nothing is raised for a game marker (see [`game_markers`]) nor for the other files of a
/// game's tree, which no scanner takes.
pub async fn published(
    conn: &mut PgConnection,
    ctx: &DirectoryContext,
    path: &str,
    size: i64,
    events: &mut Events,
) -> sqlx::Result<Option<Replaced>> {
    if ctx.library_type() == Some(LibraryType::Game) {
        let file_type = GamePathObject::parse(&ctx.scan.path, path, false).file_type;
        if file_type == FileType::GameMarker
            || file_type == FileType::GameTreeFile
            || scanners::analyzable_by(&ctx.scan, path, true, size).is_empty()
        {
            return Ok(None);
        }
    }
    if let Some(mut media_file) = store::find_media_file(&mut *conn, ctx.directory.id, path).await? {
        tracing::info!("Re-analyzing replaced file {}", media_file.path);
        sqlx::query("update media_file_entity set size = $2, date_updated = $3 where id = $1")
            .bind(media_file.id)
            .bind(size)
            .bind(Utc::now())
            .execute(&mut *conn)
            .await?;
        media_file.size = size;
        let event = analysis_event(&mut *conn, &ctx.directory, &media_file).await?;
        events.domain().push(event);
        return Ok(Some(Replaced { media_file_id: media_file.id, path: media_file.path }));
    }
    if let Some(image) = store::find_image(&mut *conn, ctx.directory.id, path).await? {
        events.push_scoped(EventType::ImageFound, &ctx.directory.name, &image_found(&image));
        return Ok(None);
    }
    // New to the library (or a replaced NFO or subtitle, whose handlers read again on every event).
    events.push_scoped(EventType::FileScanRequested, &ctx.directory.name, &scan_request(ctx, path, size));
    Ok(None)
}

fn image_found(image: &Image) -> ImageFoundData {
    ImageFoundData {
        event_type: Some(EventType::ImageFound),
        directory_entity_id: Some(image.directory_entity_id),
        path: Some(image.path.clone()),
        image_type: serde_json::from_value(serde_json::Value::String(image.r#type.clone())).ok(),
        language: image.language.clone(),
        source_uri: image.source_uri.clone(),
        movie_entity_id: image.movie_entity_id,
        show_entity_id: image.show_entity_id,
        episode_entity_id: image.episode_entity_id,
        season_entity_id: image.season_entity_id,
        person_entity_id: image.person_entity_id,
        album_entity_id: image.album_entity_id,
        book_entity_id: image.book_entity_id,
        series_entity_id: image.series_entity_id,
        podcast_entity_id: image.podcast_entity_id,
        game_entity_id: image.game_entity_id,
        ..Default::default()
    }
}

/// The deferred game markers of a finished session: one scan request each.
pub fn game_markers(ctx: &DirectoryContext, marker_paths: &[String], events: &mut Events) {
    for path in marker_paths {
        events.push_scoped(EventType::FileScanRequested, &ctx.directory.name, &scan_request(ctx, path, 0));
    }
}

/// Intro/outro detection for the seasons a finished session touched: one `DETECT_SEGMENTS` per
/// season. The analysis of an episode holds its own event back while the session is active, so
/// that detection sees the whole season at once.
pub fn segment_detection(ctx: &DirectoryContext, season_ids: &[Uuid], events: &mut Events) {
    let mut seen = Vec::new();
    for season_id in season_ids {
        if seen.contains(season_id) {
            continue;
        }
        seen.push(*season_id);
        let data = DetectSegmentsData {
            event_type: Some(EventType::DetectSegments),
            season_entity_uuid: Some(*season_id),
            directory_entity_uuid: Some(ctx.directory.id),
            ..Default::default()
        };
        events.push_scoped(EventType::DetectSegments, &ctx.directory.name, &data);
    }
}

/// HLS segments and the cached copy of an object were cut from the old bytes; served next to
/// the new stream ids they would play the old file, or nothing. Best effort, after the commit:
/// whatever survives here is also caught by the daily tmp cleanup.
pub async fn drop_derived_state(deps: &FilesDeps, replaced: &Replaced) {
    deps.disk.local_copy.evict(&replaced.path);
    let dropped: anyhow::Result<()> = async {
        let tmp_dir = deps.config().string("app.ister.server.tmp-dir")?;
        let work_dir = Path::new(&tmp_dir).join(replaced.media_file_id.to_string());
        if tokio::fs::metadata(&work_dir).await.is_ok_and(|metadata| metadata.is_dir()) {
            tokio::fs::remove_dir_all(&work_dir).await?;
        }
        let shared = SharedStorageProperties::from_config(deps.config())?;
        if let Some(store) = TmpStoreProvider::new(&shared, &deps.disk.registry)?.shared() {
            store.delete_all(replaced.media_file_id).await?;
        }
        Ok(())
    }
    .await;
    if let Err(error) = dropped {
        tracing::warn!("Could not drop the transcode tmp of replaced file {}: {error:#}", replaced.path);
    }
}
