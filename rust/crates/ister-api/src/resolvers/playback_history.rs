//! The caller's playback history of one item or of the tracks of an album or artist, and its
//! corrections by hand: a play as of now, an entry removed. What is in a library the caller
//! may not see behaves as if it were not there.

use ister_playback::enums::TrackHistoryScope;
use ister_playback::history;
use ister_wire::enums::MediaType;
use serde_json::json;
use uuid::Uuid;

use super::support::playback_common::{Who, playback_error, seams, who};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::{entities, entity};
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("playbackHistory", playback_history)
        .query("trackPlaybackHistory", track_playback_history)
        .mutation("markPlayed", mark_played)
        .mutation("deleteWatchStatus", delete_watch_status);
}

async fn can_access(app: &App, who: &Who, media_type: MediaType, media_id: Uuid) -> ApiResult<bool> {
    let Some(library) = history::library_of(&app.pool, media_type, media_id).await.map_err(playback_error)? else {
        return Ok(false);
    };
    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    Ok(app.library_access.can_access(&mut connection, Some(library.id), &who.domain).await?)
}

async fn playback_history(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let media_type: MediaType = call.arg("mediaType")?;
    let media_id: Uuid = call.arg("mediaId")?;
    let app = call.state;
    if !can_access(app, &who, media_type, media_id).await? {
        return Ok(json!([]));
    }
    entities(&history::history(&app.pool, &who.caller, media_type, media_id).await.map_err(playback_error)?)
}

/// An album is judged by its own library. An artist can be in several, so there the
/// libraries the caller may see are part of the query.
async fn track_playback_history(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let scope: TrackHistoryScope = call.arg("scope")?;
    let id: Uuid = call.arg("id")?;
    let limit: Option<i32> = call.opt("limit")?;
    let app = call.state;
    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    let allowed = app.library_access.allowed_library_ids(&mut connection, &who.domain).await?;
    if scope == TrackHistoryScope::Album {
        let library = history::library_of_album(&app.pool, id).await.map_err(playback_error)?;
        let library_id = library.map(|library| library.id);
        if library_id.is_none() || !app.library_access.can_access(&mut connection, library_id, &who.domain).await? {
            return Ok(json!([]));
        }
    }
    drop(connection);
    let plays = history::track_history(&app.pool, &who.caller, scope, id, limit, allowed.as_ref())
        .await
        .map_err(playback_error)?;
    entities(&plays)
}

async fn mark_played(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let media_type: MediaType = call.arg("mediaType")?;
    let media_id: Uuid = call.arg("mediaId")?;
    let app = call.state;
    if !can_access(app, &who, media_type, media_id).await? {
        return Err(ApiError::NotFound);
    }
    let status = history::mark_played(&app.pool, &seams(app), &who.caller, media_type, media_id)
        .await
        .map_err(playback_error)?;
    entity(&status)
}

/// Only the caller's own entries go, so no library is asked about.
async fn delete_watch_status(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let id: Uuid = call.arg("id")?;
    let app = call.state;
    let deleted = history::delete_watch_status(&app.pool, &seams(app), &who.caller, id).await.map_err(playback_error)?;
    Ok(json!(deleted))
}
