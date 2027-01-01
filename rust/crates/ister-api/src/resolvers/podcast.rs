//! Podcasts: the feeds the server follows, following and leaving one, and the directory a
//! feed can be looked up in.

use std::time::Duration;

use chrono::Utc;
use ister_core::messaging::Outbox;
use ister_db::rows::Podcast;
use ister_domain::enums::SortingEnum;
use ister_wire::EventType;
use ister_wire::enums::{SearchEntityType, SearchIndexAction};
use ister_wire::messages::{PodcastRefreshRequestedData, SearchIndexRequestedData};
use serde_json::json;
use uuid::Uuid;

use super::support::media_common::{
    self as common, Browse, browse, empty_page, find, load_images, load_metadata, may_see, optional, page_args,
    parent_instant, require_user, scope, sort_args,
};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::entity;
use crate::{ApiError, ApiResult};

/// How many feeds a search of the directory answers with at most.
const DIRECTORY_SEARCH_LIMIT: usize = 20;
/// Where the directory is, unless `app.ister.api.podcast.itunes-base` says otherwise.
const ITUNES_BASE: &str = "https://itunes.apple.com";
const USER_AGENT: &str = "IsterServer/1.0 (info@ister.app)";

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("podcastById", podcast_by_id)
        .query("podcasts", podcasts)
        .query("searchPodcastDirectory", search_directory)
        .mutation("subscribePodcast", subscribe)
        .mutation("unsubscribePodcast", unsubscribe)
        .mutation("refreshPodcasts", refresh)
        .field("Podcast", "lastRefreshedAt", last_refreshed_at)
        .field("Podcast", "metadata", metadata)
        .field("Podcast", "images", images);
}

async fn podcast_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let Some(podcast) = find::<Podcast>(&call.state.pool, call.arg("id")?).await? else { return Ok(Json::Null) };
    let allowed = common::allowed(call.state, principal).await?;
    optional(may_see(&allowed, podcast.library_entity_id).then_some(&podcast))
}

/// The podcasts that are followed. A podcast has a title where other things have a name, and
/// no release year: both sort by title.
async fn podcasts(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let app = call.state;
    let paging = page_args(&call, 20)?;
    let (sorting, ascending) = sort_args(&call)?;
    let order = match sorting {
        SortingEnum::Name | SortingEnum::ReleaseYear => "title",
        SortingEnum::DateCreated => "date_created",
    };
    let allowed = common::allowed(app, principal).await?;
    let Some(libraries) = scope(&allowed, call.opt("libraryId")?) else { return Ok(empty_page(paging.0, paging.1)) };
    let mut request = Browse::new(libraries, order, ascending, paging);
    request.fixed = Some("active");
    browse::<Podcast>(&app.pool, request).await
}

/// Looks feeds up in the iTunes directory. Nothing of it is kept; following happens with the
/// feed url of an answer. A directory that cannot be reached has no answers.
async fn search_directory(call: Call<'_, App>) -> ApiResult<Json> {
    require_user(&call)?;
    let term: String = call.arg("term")?;
    let base = call
        .state
        .config
        .string_or("app.ister.api.podcast.itunes-base", ITUNES_BASE)
        .map_err(ApiError::internal)?;
    match search_itunes(&base, &term, DIRECTORY_SEARCH_LIMIT).await {
        Ok(results) => Ok(Json::Array(results)),
        Err(error) => {
            tracing::warn!("iTunes podcast search failed for term={term}: {error:#}");
            Ok(Json::Array(Vec::new()))
        }
    }
}

async fn search_itunes(base: &str, term: &str, limit: usize) -> anyhow::Result<Vec<Json>> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .user_agent(USER_AGENT)
        .build()?;
    let limit = limit.to_string();
    let url = reqwest::Url::parse_with_params(
        &format!("{base}/search"),
        [("media", "podcast"), ("limit", limit.as_str()), ("term", term)],
    )?;
    // Read as text: iTunes answers JSON as "text/javascript".
    let body =
        client.get(url).header("Accept", "application/json").send().await?.error_for_status()?.text().await?;
    if body.trim().is_empty() {
        return Ok(Vec::new());
    }
    let response: Json = serde_json::from_str(&body)?;
    let Some(results) = response.get("results").and_then(Json::as_array) else { return Ok(Vec::new()) };
    let text = |result: &Json, key: &str| result.get(key).and_then(Json::as_str).map(str::to_string);
    Ok(results
        .iter()
        .filter(|result| result.is_object())
        .filter_map(|result| {
            let feed_url = text(result, "feedUrl")?;
            Some(json!({
                "name": text(result, "collectionName"),
                "author": text(result, "artistName"),
                "feedUrl": feed_url,
                "artworkUrl": text(result, "artworkUrl600"),
            }))
        })
        .collect())
}

fn refresh_requested(outbox: &mut Outbox, podcast_id: Uuid) {
    let message = PodcastRefreshRequestedData {
        event_type: Some(EventType::PodcastRefreshRequested),
        podcast_id: Some(podcast_id),
        ..Default::default()
    };
    outbox.push(EventType::PodcastRefreshRequested, &message);
}

fn search_index(outbox: &mut Outbox, podcast_id: Uuid, action: SearchIndexAction) {
    let message = SearchIndexRequestedData {
        event_type: Some(EventType::SearchIndexRequested),
        entity_type: Some(SearchEntityType::Podcast),
        entity_id: Some(podcast_id),
        action: Some(action),
        ..Default::default()
    };
    outbox.push(EventType::SearchIndexRequested, &message);
}

/// Follows a feed, or follows it again. The title is the url until the feed has been read.
async fn subscribe(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let app = call.state;
    let url = call.arg::<String>("feedUrl")?.trim().to_string();
    let mut outbox = Outbox::new();
    let mut transaction = app.pool.begin().await?;
    let existing: Option<Podcast> = sqlx::query_as(ister_db::sql(format!(
        "update podcast_entity set active = true, date_updated = case when active then date_updated else $2 end
         where feed_url = $1 returning {}",
        Podcast::COLUMNS
    )))
    .bind(&url)
    .bind(Utc::now())
    .fetch_optional(&mut *transaction)
    .await?;
    let podcast = match existing {
        Some(podcast) => podcast,
        None => {
            let library: Option<Uuid> = sqlx::query_scalar(
                "select id from library_entity where library_type = 'PODCAST' order by date_created asc, id asc limit 1",
            )
            .fetch_optional(&mut *transaction)
            .await?;
            let library = library.ok_or_else(|| {
                ApiError::internal(anyhow::anyhow!("No PODCAST library configured; add one via app.ister.disk.libraries"))
            })?;
            let podcast: Podcast = sqlx::query_as(ister_db::sql(format!(
                "insert into podcast_entity (id, date_created, date_updated, library_entity_id, feed_url, title, active)
                 values ($1, $2, $2, $3, $4, $4, true) returning {}",
                Podcast::COLUMNS
            )))
            .bind(Uuid::new_v4())
            .bind(Utc::now())
            .bind(library)
            .bind(&url)
            .fetch_one(&mut *transaction)
            .await?;
            search_index(&mut outbox, podcast.id, SearchIndexAction::Upsert);
            podcast
        }
    };
    transaction.commit().await?;
    refresh_requested(&mut outbox, podcast.id);
    outbox.publish(&app.sender).await.map_err(ApiError::internal)?;
    entity(&podcast)
}

/// Stops following a feed. What was fetched of it stays.
async fn unsubscribe(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let app = call.state;
    let id: Uuid = call.arg("id")?;
    let left = sqlx::query(
        "update podcast_entity set active = false, date_updated = case when active then $2 else date_updated end
         where id = $1",
    )
    .bind(id)
    .bind(Utc::now())
    .execute(&app.pool)
    .await?;
    if left.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    let mut outbox = Outbox::new();
    search_index(&mut outbox, id, SearchIndexAction::Delete);
    outbox.publish(&app.sender).await.map_err(ApiError::internal)?;
    Ok(json!(true))
}

/// Has every followed feed read again.
async fn refresh(call: Call<'_, App>) -> ApiResult<Json> {
    require_user(&call)?;
    let app = call.state;
    let followed: Vec<Uuid> =
        sqlx::query_scalar("select id from podcast_entity where active order by date_created asc, id asc")
            .fetch_all(&app.pool)
            .await?;
    let mut outbox = Outbox::new();
    for podcast in followed {
        refresh_requested(&mut outbox, podcast);
    }
    outbox.publish(&app.sender).await.map_err(ApiError::internal)?;
    Ok(json!(true))
}

async fn last_refreshed_at(call: Call<'_, App>) -> ApiResult<Json> {
    parent_instant(&call, "lastRefreshedAt")
}

async fn metadata(call: Call<'_, App>) -> ApiResult<Json> {
    load_metadata(&call, "Podcast.metadata", "podcast_entity_id").await
}

async fn images(call: Call<'_, App>) -> ApiResult<Json> {
    load_images(&call, "Podcast.images", "podcast_entity_id").await
}
