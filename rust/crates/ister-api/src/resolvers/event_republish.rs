//! Runs the handler of one event again for chosen items, without wiping what they have: for
//! the cases a scan (which skips what has its row) or a refresh (which first throws away what
//! is there) does not reach.

use ister_db::rows::{Directory, MediaFile};
use ister_domain::events::{self, Outbox};
use ister_wire::EventType;
use ister_wire::messages::DetectSegmentsData;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::{ApiError, ApiResult};

/// More than this in one call is a job for a metadata refresh or a scan.
pub const MAX_IDS: usize = 1000;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers.mutation("republishEvent", republish);
}

/// What can be published again, with the table its ids are ids of.
const KINDS: &[(&str, &str)] = &[
    ("MOVIE_FOUND", "movie_entity"),
    ("SHOW_FOUND", "show_entity"),
    ("EPISODE_FOUND", "episode_entity"),
    ("PERSON_FOUND", "person_entity"),
    ("ALBUM_FOUND", "album_entity"),
    ("BOOK_FOUND", "book_entity"),
    ("COMIC_SERIES_FOUND", "series_entity"),
    ("GAME_FOUND", "game_entity"),
    ("MEDIA_FILE_FOUND", "media_file_entity"),
    ("DETECT_SEGMENTS", "season_entity"),
];

async fn republish(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let app = call.state;
    let name: String = call.arg("eventType")?;
    let (kind, table) =
        *KINDS.iter().find(|(kind, _)| *kind == name).ok_or_else(|| ApiError::bad_request("Invalid argument"))?;
    let mut wanted: Vec<Uuid> = Vec::new();
    for id in call.opt::<Vec<Uuid>>("ids")?.unwrap_or_default() {
        if !wanted.contains(&id) {
            wanted.push(id);
        }
    }
    tracing::info!("republishEvent {kind} requested for {} id(s)", wanted.len());
    if wanted.len() > MAX_IDS {
        return Err(ApiError::BadRequest(format!("At most {MAX_IDS} ids per call, got {}", wanted.len())));
    }

    let mut connection = app.pool.acquire().await?;
    let mut outbox = Outbox::new();
    let mut detections: Vec<(String, DetectSegmentsData)> = Vec::new();
    let (mut published, mut not_found, mut unsupported) = (0, Vec::new(), Vec::new());
    for id in wanted {
        let exists: bool = sqlx::query_scalar(ister_db::sql(format!("select exists(select 1 from {table} where id = $1)")))
            .bind(id)
            .fetch_one(&mut *connection)
            .await?;
        if !exists {
            // An event for a row that is not there could only fail, three times, and dead-letter.
            not_found.push(id);
            continue;
        }
        let sent = match kind {
            "MOVIE_FOUND" => one(outbox.movie_found(id)),
            "SHOW_FOUND" => one(outbox.show_found(id)),
            "EPISODE_FOUND" => one(outbox.episode_found(id)),
            "PERSON_FOUND" => one(outbox.person_found(id)),
            "ALBUM_FOUND" => one(outbox.album_found(id)),
            "BOOK_FOUND" => one(outbox.book_found(id)),
            "COMIC_SERIES_FOUND" => one(outbox.comic_series_found(id)),
            "GAME_FOUND" => one(outbox.game_found(id)),
            "MEDIA_FILE_FOUND" => media_file(&mut connection, id, &mut outbox).await?,
            _ => detect_segments(&mut connection, id, &mut detections).await?,
        };
        if sent == 0 {
            unsupported.push(id);
        }
        published += sent;
    }
    drop(connection);

    outbox.publish(&app.sender).await.map_err(ApiError::internal)?;
    for (directory_name, data) in &detections {
        app.sender.send_scoped(EventType::DetectSegments, directory_name, data).await.map_err(ApiError::internal)?;
    }
    tracing::info!(
        "Republished {published} {kind} event(s); {} not found, {} unsupported",
        not_found.len(),
        unsupported.len()
    );
    Ok(json!({"published": published, "notFound": not_found, "unsupported": unsupported}))
}

fn one(_pushed: ()) -> usize {
    1
}

async fn directory(connection: &mut PgConnection, id: Uuid) -> ApiResult<Option<Directory>> {
    let query = format!("select {} from {} where id = $1", Directory::COLUMNS, Directory::TABLE);
    Ok(sqlx::query_as(ister_db::sql(query)).bind(id).fetch_optional(connection).await?)
}

/// The file's analysis event, whichever its kind (video, audio, epub, comic archive).
async fn media_file(connection: &mut PgConnection, id: Uuid, outbox: &mut Outbox) -> ApiResult<usize> {
    let query = format!("select {} from {} where id = $1", MediaFile::COLUMNS, MediaFile::TABLE);
    let media_file: MediaFile = sqlx::query_as(ister_db::sql(query)).bind(id).fetch_one(&mut *connection).await?;
    if !events::has_analysis_event(&media_file) {
        return Ok(0);
    }
    let Some(directory) = directory(connection, media_file.directory_entity_id).await? else {
        return Ok(0);
    };
    outbox.push(events::analysis_event(connection, &directory, &media_file).await?);
    Ok(1)
}

/// The detection reads the season's files, so the event goes to each directory that has some.
async fn detect_segments(
    connection: &mut PgConnection,
    season_id: Uuid,
    detections: &mut Vec<(String, DetectSegmentsData)>,
) -> ApiResult<usize> {
    let directory_ids: Vec<Uuid> = sqlx::query_scalar(
        "select distinct m.directory_entity_id from media_file_entity m
         join episode_entity e on e.id = m.episode_entity_id where e.season_entity_id = $1",
    )
    .bind(season_id)
    .fetch_all(&mut *connection)
    .await?;
    let mut published = 0;
    for directory_id in directory_ids {
        let Some(directory) = directory(connection, directory_id).await? else { continue };
        let data = DetectSegmentsData {
            event_type: Some(EventType::DetectSegments),
            season_entity_uuid: Some(season_id),
            directory_entity_uuid: Some(directory_id),
            ..Default::default()
        };
        detections.push((directory.name, data));
        published += 1;
    }
    Ok(published)
}
