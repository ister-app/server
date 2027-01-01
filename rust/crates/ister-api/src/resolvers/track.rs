//! Tracks: one, a page of them, who is credited on a track and how often the caller played it.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use ister_db::rows::{Album, Person, Track, TrackCredit};
use ister_domain::enums::SortingEnum;
use serde_json::json;
use uuid::Uuid;

use super::support::media_common::{
    self as common, empty_page, find, load_children, load_media_files, load_metadata, load_parent_row, may_see,
    optional, page, page_args, parent_instant, require_user, scope, signed_in, sort_args,
};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::entities;
use crate::time::instant;
use crate::ApiResult;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("trackById", track_by_id)
        .query("tracks", tracks)
        .field("Track", "artist", artist)
        .field("Track", "artists", artists)
        .field("TrackCredit", "person", artist)
        .field("TrackCredit", "type", credit_type)
        .field("Track", "playCount", play_count)
        .field("Track", "lastPlayedAt", last_played_at)
        .field("Track", "dateAdded", date_added)
        .field("Track", "album", album)
        .field("Track", "metadata", metadata)
        .field("Track", "mediaFile", media_file);
}

async fn track_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let pool = &call.state.pool;
    let Some(track) = find::<Track>(pool, call.arg("id")?).await? else { return Ok(Json::Null) };
    let Some(album) = find::<Album>(pool, track.album_entity_id).await? else { return Ok(Json::Null) };
    let allowed = common::allowed(call.state, principal).await?;
    optional(may_see(&allowed, album.library_entity_id).then_some(&track))
}

/// The title and the release date of a track are in its metadata, of which it may have
/// several rows: those sorts take the smallest per track. A track without one comes last
/// either way.
async fn tracks(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let app = call.state;
    let (number, size) = page_args(&call, 20)?;
    let (sorting, ascending) = sort_args(&call)?;
    let library_id: Option<Uuid> = call.opt("libraryId")?;
    if let Some(filtered) = common::filtered::<Track>(&call, principal, sorting, ascending, (number, size)).await? {
        return Ok(filtered);
    }
    let allowed = common::allowed(app, principal).await?;
    let Some(libraries) = scope(&allowed, library_id) else { return Ok(empty_page(number, size)) };
    let artist: Option<Uuid> = call.opt("artistId")?;

    // Of an artist: credited on the track, as its artist or as a guest, or owner of its album.
    const WHERE: &str = "where ($1::uuid[] is null or a.library_entity_id = any($1))
          and ($2::uuid is null or t.person_entity_id = $2 or a.person_entity_id = $2
               or exists (select 1 from track_credit_entity c
                          where c.track_entity_id = t.id and c.person_entity_id = $2))";
    let direction = if ascending { "asc" } else { "desc" };
    let columns = common::prefixed("t", Track::COLUMNS);
    let select = match sorting {
        SortingEnum::DateCreated => format!(
            "select {columns} from track_entity t join album_entity a on a.id = t.album_entity_id {WHERE}
             order by t.date_created {direction}, t.id asc"
        ),
        SortingEnum::Name | SortingEnum::ReleaseYear => {
            let by = if sorting == SortingEnum::Name { "m.title" } else { "m.released" };
            format!(
                "select {columns} from track_entity t join album_entity a on a.id = t.album_entity_id
                 left join metadata_entity m on m.track_entity_id = t.id {WHERE}
                 group by t.id order by min({by}) {direction} nulls last, t.id asc"
            )
        }
    };
    let found: Vec<Track> = sqlx::query_as(ister_db::sql(format!("{select} limit $3 offset $4")))
        .bind(&libraries)
        .bind(artist)
        .bind(size)
        .bind(number * size)
        .fetch_all(&app.pool)
        .await?;
    let total: i64 = sqlx::query_scalar(ister_db::sql(format!(
        "select count(*) from track_entity t join album_entity a on a.id = t.album_entity_id {WHERE}"
    )))
    .bind(&libraries)
    .bind(artist)
    .fetch_one(&app.pool)
    .await?;
    Ok(page(entities(&found)?, total, number, size))
}

/// The person of a track, and of a credit on one.
async fn artist(call: Call<'_, App>) -> ApiResult<Json> {
    load_parent_row::<Person>(&call, "personEntityId").await
}

async fn artists(call: Call<'_, App>) -> ApiResult<Json> {
    load_children::<TrackCredit>(&call, "Track.artists", "track_entity_id", "position asc, id asc").await
}

async fn credit_type(call: Call<'_, App>) -> ApiResult<Json> {
    call.parent_field("creditType")
}

/// How often the caller played each of these tracks and when last, as `[plays, lastPlayedAt]`.
async fn play_stats(call: &Call<'_, App>) -> ApiResult<Json> {
    let pool = &call.state.pool;
    let external_id = signed_in(call)?.subject.as_str();
    call.batch
        .load("Track.playStats", call.parent_field::<Uuid>("id")?, |ids| async move {
            let rows: Vec<(Uuid, i64, DateTime<Utc>)> = sqlx::query_as(
                "select w.track_entity_id, count(*), max(w.date_updated)
                 from watch_status_entity w join user_entity u on u.id = w.user_entity_id
                 where u.external_id = $1 and w.track_entity_id = any($2)
                 group by w.track_entity_id",
            )
            .bind(external_id)
            .bind(&ids)
            .fetch_all(pool)
            .await?;
            Ok(rows.into_iter().map(|(id, plays, last)| (id, json!([plays, instant(last)]))).collect::<HashMap<_, _>>())
        })
        .await
}

async fn play_count(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(play_stats(&call).await?.get(0).cloned().unwrap_or(Json::Null))
}

async fn last_played_at(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(play_stats(&call).await?.get(1).cloned().unwrap_or(Json::Null))
}

async fn date_added(call: Call<'_, App>) -> ApiResult<Json> {
    parent_instant(&call, "dateCreated")
}

async fn album(call: Call<'_, App>) -> ApiResult<Json> {
    load_parent_row::<Album>(&call, "albumEntityId").await
}

async fn metadata(call: Call<'_, App>) -> ApiResult<Json> {
    load_metadata(&call, "Track.metadata", "track_entity_id").await
}

async fn media_file(call: Call<'_, App>) -> ApiResult<Json> {
    load_media_files(&call, "Track.mediaFile", "track_entity_id").await
}
