//! What a play of something points at, and when it was.

use chrono::{DateTime, Utc};
use ister_db::rows::{Book, Chapter, Episode, Movie, PodcastEpisode, Track};
use serde_json::json;

use super::support::video_browse::parent_row;
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::time::instant;
use crate::ApiResult;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .field("WatchStatus", "episode", episode)
        .field("WatchStatus", "movie", movie)
        .field("WatchStatus", "chapter", chapter)
        .field("WatchStatus", "book", book)
        .field("WatchStatus", "podcastEpisode", podcast_episode)
        .field("WatchStatus", "track", track)
        .field("WatchStatus", "progressInMilliseconds", progress)
        .field("WatchStatus", "createdAt", created_at)
        .field("WatchStatus", "updatedAt", updated_at);
}

async fn episode(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Episode>(&call, Episode::TABLE, Episode::COLUMNS, "episodeEntityId").await
}

async fn movie(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Movie>(&call, Movie::TABLE, Movie::COLUMNS, "movieEntityId").await
}

async fn chapter(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Chapter>(&call, Chapter::TABLE, Chapter::COLUMNS, "chapterEntityId").await
}

async fn book(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Book>(&call, Book::TABLE, Book::COLUMNS, "bookEntityId").await
}

async fn podcast_episode(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<PodcastEpisode>(&call, PodcastEpisode::TABLE, PodcastEpisode::COLUMNS, "podcastEpisodeEntityId").await
}

async fn track(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Track>(&call, Track::TABLE, Track::COLUMNS, "trackEntityId").await
}

/// A play nothing was recorded of is at the start.
async fn progress(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(call.parent_field::<Option<i64>>("progressInMilliseconds")?.unwrap_or(0)))
}

async fn created_at(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(instant(call.parent_field::<DateTime<Utc>>("dateCreated")?)))
}

async fn updated_at(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(instant(call.parent_field::<DateTime<Utc>>("dateUpdated")?)))
}
