//! The episodes of a podcast, the order the caller wants them in, and fetching one.

use std::collections::HashMap;

use ister_core::messaging::Outbox;
use ister_db::rows::{Podcast, PodcastEpisode};
use ister_domain::enums::SortingOrder;
use ister_domain::preferences;
use ister_wire::EventType;
use ister_wire::messages::PodcastEpisodeDownloadRequestedData;
use serde_json::json;
use uuid::Uuid;

use super::support::media_common::{
    self as common, domain_error, empty_page, find, load_media_files, load_metadata, load_parent_row,
    load_watch_statuses, may_see, optional, order_arg, page, page_args, parent_instant, require_user, signed_in,
};
use crate::app::{self, App};
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::entities;
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("podcastEpisodeById", episode_by_id)
        .query("podcastEpisodes", episodes)
        .mutation("setPodcastEpisodeOrder", set_episode_order)
        .mutation("downloadPodcastEpisode", download)
        .field("Podcast", "episodeOrder", episode_order)
        .field("PodcastEpisode", "podcast", podcast)
        .field("PodcastEpisode", "publishedAt", published_at)
        .field("PodcastEpisode", "metadata", metadata)
        .field("PodcastEpisode", "mediaFile", media_file)
        .field("PodcastEpisode", "downloaded", downloaded)
        .field("PodcastEpisode", "durationInMilliseconds", duration)
        .field("PodcastEpisode", "watchStatus", watch_status);
}

/// The podcast, when it exists and the caller may see its library.
async fn visible_podcast(call: &Call<'_, App>, id: Uuid) -> ApiResult<Option<Podcast>> {
    let principal = require_user(call)?;
    let Some(podcast) = find::<Podcast>(&call.state.pool, id).await? else { return Ok(None) };
    let allowed = common::allowed(call.state, principal).await?;
    Ok(may_see(&allowed, podcast.library_entity_id).then_some(podcast))
}

async fn visible_episode(call: &Call<'_, App>, id: Uuid) -> ApiResult<Option<PodcastEpisode>> {
    require_user(call)?;
    let Some(episode) = find::<PodcastEpisode>(&call.state.pool, id).await? else { return Ok(None) };
    Ok(visible_podcast(call, episode.podcast_entity_id).await?.map(|_| episode))
}

async fn episode_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    optional(visible_episode(&call, call.arg("id")?).await?.as_ref())
}

/// Without a `sortingOrder` the order the caller stored for this podcast decides, so that
/// every client of that user shows the same order without asking for it.
async fn episodes(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let app = call.state;
    let podcast_id: Uuid = call.arg("podcastId")?;
    let (number, size) = page_args(&call, 25)?;
    let order = match order_arg(&call, "sortingOrder")? {
        Some(order) => order,
        None => {
            let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
            preferences::episode_order(&mut connection, &app::caller(principal), podcast_id).await.map_err(domain_error)?
        }
    };
    if visible_podcast(&call, podcast_id).await?.is_none() {
        return Ok(empty_page(number, size));
    }
    let direction = if order == SortingOrder::Ascending { "asc" } else { "desc" };
    let found: Vec<PodcastEpisode> = sqlx::query_as(ister_db::sql(format!(
        "select {} from podcast_episode_entity where podcast_entity_id = $1
         order by published_at {direction}, id asc limit $2 offset $3",
        PodcastEpisode::COLUMNS
    )))
    .bind(podcast_id)
    .bind(size)
    .bind(number * size)
    .fetch_all(&app.pool)
    .await?;
    let total: i64 = sqlx::query_scalar("select count(*) from podcast_episode_entity where podcast_entity_id = $1")
        .bind(podcast_id)
        .fetch_one(&app.pool)
        .await?;
    Ok(page(entities(&found)?, total, number, size))
}

async fn set_episode_order(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let podcast_id: Uuid = call.arg("podcastId")?;
    let order = order_arg(&call, "order")?.ok_or_else(|| ApiError::bad_request("Invalid argument"))?;
    let mut transaction = call.state.pool.begin().await?;
    preferences::set_episode_order(&mut transaction, &app::caller(principal), podcast_id, order)
        .await
        .map_err(domain_error)?;
    transaction.commit().await?;
    Ok(json!(true))
}

/// The caller's order for a podcast; the newest first when they stored none.
async fn episode_order(call: Call<'_, App>) -> ApiResult<Json> {
    let pool = &call.state.pool;
    let external_id = signed_in(&call)?.subject.as_str();
    let stored = call
        .batch
        .load("Podcast.episodeOrder", call.parent_field::<Uuid>("id")?, |ids| async move {
            let rows: Vec<(Uuid, String)> = sqlx::query_as(
                "select p.podcast_entity_id, p.episode_order from user_podcast_preference p
                 join user_entity u on u.id = p.user_entity_id
                 where u.external_id = $1 and p.podcast_entity_id = any($2)",
            )
            .bind(external_id)
            .bind(&ids)
            .fetch_all(pool)
            .await?;
            Ok(rows.into_iter().map(|(podcast, order)| (podcast, json!(order))).collect::<HashMap<_, _>>())
        })
        .await?;
    Ok(if stored.is_null() { json!(preferences::DEFAULT_EPISODE_ORDER.as_str()) } else { stored })
}

/// Has this node fetch the audio of an episode into its cache; `downloaded` tells when it is
/// there.
async fn download(call: Call<'_, App>) -> ApiResult<Json> {
    let app = call.state;
    let episode = visible_episode(&call, call.arg("episodeId")?).await?.ok_or(ApiError::NotFound)?;
    let message = PodcastEpisodeDownloadRequestedData {
        event_type: Some(EventType::PodcastEpisodeDownloadRequested),
        podcast_episode_id: Some(episode.id),
        ..Default::default()
    };
    let mut outbox = Outbox::new();
    outbox.push_scoped(
        EventType::PodcastEpisodeDownloadRequested,
        &format!("{}-cache-directory", app.node_name),
        &message,
    );
    outbox.publish(&app.sender).await.map_err(ApiError::internal)?;
    Ok(json!(true))
}

async fn podcast(call: Call<'_, App>) -> ApiResult<Json> {
    load_parent_row::<Podcast>(&call, "podcastEntityId").await
}

async fn published_at(call: Call<'_, App>) -> ApiResult<Json> {
    parent_instant(&call, "publishedAt")
}

async fn metadata(call: Call<'_, App>) -> ApiResult<Json> {
    load_metadata(&call, "PodcastEpisode.metadata", "podcast_episode_entity_id").await
}

async fn files(call: &Call<'_, App>) -> ApiResult<Json> {
    load_media_files(call, "PodcastEpisode.mediaFile", "podcast_episode_entity_id").await
}

async fn media_file(call: Call<'_, App>) -> ApiResult<Json> {
    files(&call).await
}

/// Whether the audio is in a cache directory and can be played.
async fn downloaded(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(files(&call).await?.as_array().is_some_and(|files| !files.is_empty())))
}

/// What was measured of the download, or before that what the feed says.
async fn duration(call: Call<'_, App>) -> ApiResult<Json> {
    let files = files(&call).await?;
    let measured = files
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| file.get("durationInMilliseconds").and_then(Json::as_i64))
        .find(|duration| *duration > 0);
    let hint: i64 = call.parent_field("durationHintInMilliseconds")?;
    Ok(json!(measured.or((hint > 0).then_some(hint))))
}

async fn watch_status(call: Call<'_, App>) -> ApiResult<Json> {
    load_watch_statuses(&call, "PodcastEpisode.watchStatus", "podcast_episode_entity_id").await
}
