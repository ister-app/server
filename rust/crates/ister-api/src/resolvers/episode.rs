//! Episodes: the feed of a library, one episode, what hangs under an episode, and the
//! episodes and streams of a file.

use std::collections::HashMap;

use ister_db::rows::{Episode, Image, MediaFile, MediaFileStream, Metadata, Season, Show, WatchStatus};
use serde_json::json;
use sqlx::{FromRow, Row};
use uuid::Uuid;

use super::support::video_browse::{
    self as browse, PageRequest, Sorting, allowed_libraries, ascending, children,
    may_access, parent_row, prefixed, require_user, signed_in,
};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::{entities, entity};
use crate::ApiResult;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("episodeById", episode_by_id)
        .query("episodes", episodes)
        .field("Episode", "show", show)
        .field("Episode", "season", season)
        .field("Episode", "metadata", metadata)
        .field("Episode", "images", images)
        .field("Episode", "watchStatus", watch_status)
        .field("Episode", "mediaFile", media_file)
        .field("Episode", "mediaFileParts", media_file_parts)
        .field("MediaFile", "mediaFileStreams", media_file_streams)
        .field("MediaFile", "episodes", episodes_of_file);
}

async fn episode_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let id: Uuid = call.arg("id")?;
    let pool = &call.state.pool;
    let Some(episode) = sqlx::query_as::<_, Episode>(ister_db::sql(format!(
        "select {} from episode_entity where id = $1",
        Episode::COLUMNS
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(Json::Null);
    };
    let library: Option<Uuid> = sqlx::query_scalar("select library_entity_id from show_entity where id = $1")
        .bind(episode.show_entity_id)
        .fetch_optional(pool)
        .await?;
    if !may_access(&allowed_libraries(call.state, principal).await?, library) {
        return Ok(Json::Null);
    }
    entity(&episode)
}

/// The newest additions first unless asked otherwise: the list reads as a feed of arrivals.
/// By name is by title and by release year is by air date, both of the metadata; an episode
/// without either comes last in both directions.
async fn episodes(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let page = PageRequest::of(&call, 20, browse::MAX_PAGE_SIZE)?;
    let sorting = Sorting::of(&call, Sorting::DateCreated)?;
    let ascending = ascending(&call, false)?;
    if let Some(filtered) = browse::filtered_page::<Episode>(&call, principal, sorting, ascending, page).await? {
        return Ok(filtered);
    }
    let direction = if ascending { "asc" } else { "desc" };
    let allowed = allowed_libraries(call.state, principal).await?;
    let Ok(libraries) = browse::scope(&allowed, call.opt("libraryId")?) else { return Ok(page.empty()) };
    let columns = prefixed(Episode::COLUMNS, "e");
    let from = "from episode_entity e join show_entity s on s.id = e.show_entity_id";
    let narrowed = "where ($1::uuid[] is null or s.library_entity_id = any($1))";
    let by_metadata = "left join metadata_entity m on m.episode_entity_id = e.id";
    let sql = match sorting {
        Sorting::DateCreated => format!("select {columns} {from} {narrowed} order by e.date_created {direction}, e.id"),
        Sorting::Name => format!(
            "select {columns} {from} {by_metadata} {narrowed} group by e.id
             order by min(m.title) {direction} nulls last, e.id"
        ),
        Sorting::ReleaseYear => format!(
            "select {columns} {from} {by_metadata} {narrowed} group by e.id
             order by min(m.released) {direction} nulls last, e.id"
        ),
    };
    let pool = &call.state.pool;
    let rows: Vec<Episode> = sqlx::query_as(ister_db::sql(format!("{sql} limit $2 offset $3")))
        .bind(&libraries)
        .bind(page.size)
        .bind(page.offset())
        .fetch_all(pool)
        .await?;
    let total: i64 = sqlx::query_scalar(ister_db::sql(format!("select count(*) {from} {narrowed}")))
        .bind(&libraries)
        .fetch_one(pool)
        .await?;
    Ok(page.json(entities(&rows)?, total))
}

async fn show(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Show>(&call, Show::TABLE, Show::COLUMNS, "showEntityId").await
}

async fn season(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Season>(&call, Season::TABLE, Season::COLUMNS, "seasonEntityId").await
}

async fn metadata(call: Call<'_, App>) -> ApiResult<Json> {
    let sql = format!("select {} from metadata_entity where episode_entity_id = any($1) order by id", Metadata::COLUMNS);
    children::<Metadata>(&call, "Episode.metadata", sql, None, |row| row.episode_entity_id).await
}

/// Those without a source first, then by source, the last one first.
async fn images(call: Call<'_, App>) -> ApiResult<Json> {
    let sql = format!(
        "select {} from image_entity where episode_entity_id = any($1) order by source_uri desc, id",
        Image::COLUMNS
    );
    children::<Image>(&call, "Episode.images", sql, None, |row| row.episode_entity_id).await
}

/// The caller's own plays of the episode, the last one first.
async fn watch_status(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = signed_in(&call)?;
    let sql = format!(
        "select {} from watch_status_entity w join user_entity u on u.id = w.user_entity_id
         where w.episode_entity_id = any($1) and u.external_id = $2 order by w.date_updated desc",
        prefixed(WatchStatus::COLUMNS, "w")
    );
    children::<WatchStatus>(&call, "Episode.watchStatus", sql, Some(&principal.subject), |row| row.episode_entity_id)
        .await
}

/// The files an episode is in, each with the slice of it that is this episode. A file points
/// at its first episode itself; the other episodes of a file that holds several reach it
/// through the link table, which also knows where each of them starts.
async fn parts(call: &Call<'_, App>) -> ApiResult<Json> {
    let episode: Uuid = call.parent_field("id")?;
    let pool = &call.state.pool;
    let parts = call
        .batch
        .load("Episode.mediaFileParts", episode, |episodes| async move {
            let rows = sqlx::query(ister_db::sql(format!(
                "select k.id as episode_key, l.start_in_milliseconds as part_start,
                        l.duration_in_milliseconds as part_duration, {}
                 from unnest($1::uuid[]) as k(id)
                 join media_file_entity m on m.episode_entity_id = k.id
                   or exists (select 1 from media_file_episode_entity x
                              where x.media_file_entity_id = m.id and x.episode_entity_id = k.id)
                 left join media_file_episode_entity l
                   on l.media_file_entity_id = m.id and l.episode_entity_id = k.id
                 order by m.id",
                prefixed(MediaFile::COLUMNS, "m")
            )))
            .bind(episodes)
            .fetch_all(pool)
            .await?;
            let mut lists: HashMap<Uuid, Vec<Json>> = HashMap::new();
            for row in &rows {
                let file = MediaFile::from_row(row)?;
                let start: Option<i64> = row.try_get("part_start")?;
                let duration: Option<i64> = row.try_get("part_duration")?;
                // Without a slice of its own the episode is the whole file.
                let (start, duration) = match (start, duration) {
                    (Some(start), Some(duration)) => (start, duration),
                    _ => (0, file.duration_in_milliseconds.unwrap_or(0)),
                };
                lists.entry(row.try_get("episode_key")?).or_default().push(json!({
                    "mediaFile": entity(&file)?,
                    "startInMilliseconds": start as f64,
                    "durationInMilliseconds": duration as f64,
                }));
            }
            Ok(lists.into_iter().map(|(episode, list)| (episode, Json::Array(list))).collect())
        })
        .await?;
    Ok(if parts.is_null() { json!([]) } else { parts })
}

async fn media_file_parts(call: Call<'_, App>) -> ApiResult<Json> {
    parts(&call).await
}

async fn media_file(call: Call<'_, App>) -> ApiResult<Json> {
    let parts = parts(&call).await?;
    Ok(parts.as_array().into_iter().flatten().map(|part| part["mediaFile"].clone()).collect())
}

async fn media_file_streams(call: Call<'_, App>) -> ApiResult<Json> {
    let sql = format!(
        "select {} from media_file_stream_entity where media_file_entity_id = any($1)
         order by stream_index nulls last, id",
        MediaFileStream::COLUMNS
    );
    children::<MediaFileStream>(&call, "MediaFile.mediaFileStreams", sql, None, |row| Some(row.media_file_entity_id))
        .await
}

/// The episodes in a file, in the order they are in it; for a file that holds one, that one.
async fn episodes_of_file(call: Call<'_, App>) -> ApiResult<Json> {
    let file: Uuid = call.parent_field("id")?;
    let pool = &call.state.pool;
    let episodes = call
        .batch
        .load("MediaFile.episodes", file, |files| async move {
            let columns = prefixed(Episode::COLUMNS, "e");
            let linked = sqlx::query(ister_db::sql(format!(
                "select l.media_file_entity_id as file_key, {columns}
                 from media_file_episode_entity l join episode_entity e on e.id = l.episode_entity_id
                 where l.media_file_entity_id = any($1) order by l.part_number"
            )))
            .bind(&files)
            .fetch_all(pool)
            .await?;
            let own = sqlx::query(ister_db::sql(format!(
                "select m.id as file_key, {columns}
                 from media_file_entity m join episode_entity e on e.id = m.episode_entity_id
                 where m.id = any($1)"
            )))
            .bind(&files)
            .fetch_all(pool)
            .await?;
            let mut lists: HashMap<Uuid, Vec<Json>> = HashMap::new();
            for row in &linked {
                lists.entry(row.try_get("file_key")?).or_default().push(entity(&Episode::from_row(row)?)?);
            }
            for row in &own {
                let file: Uuid = row.try_get("file_key")?;
                if !lists.contains_key(&file) {
                    lists.insert(file, vec![entity(&Episode::from_row(row)?)?]);
                }
            }
            Ok(lists.into_iter().map(|(file, list)| (file, Json::Array(list))).collect())
        })
        .await?;
    Ok(if episodes.is_null() { json!([]) } else { episodes })
}
