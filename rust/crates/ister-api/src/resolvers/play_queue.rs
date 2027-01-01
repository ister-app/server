//! Play queues: making one, reporting progress (the heartbeat every now-playing view lives
//! on), editing its items, and the window of items a client gets to see.

use std::collections::HashMap;

use ister_db::rows::{Chapter, Episode, Movie, PodcastEpisode, Track};
use ister_domain::events::Outbox;
use ister_playback::enums::{FilterKind, PlayQueueSourceType, RankKind, SortingEnum, SortingOrder};
use ister_playback::filter::MediaFilter;
use ister_playback::play_queue::{self, CreateRequest, QueueWithItems, StreamSettings};
use ister_playback::sharing;
use ister_wire::enums::{MediaType, PlayState, RemoteControlScope, RepeatMode, SubtitleFormat};
use ister_wire::messages::PlaybackStatusData;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::support::playback_common::{database_trouble, parent_row, playback_error, require_user, seams, who};
use super::support::playback_session::{self, Presentation};
use crate::app::{self, App};
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::{entities, entity};
use crate::{ApiError, ApiResult};

/// How many items a client sees on either side of the current one.
const WINDOW: usize = 10;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("getPlayQueue", get)
        .mutation("createPlayQueue", create)
        .mutation("updatePlayQueue", update)
        .mutation("endPlayback", end_playback)
        .mutation("movePlayQueueItem", move_item)
        .mutation("removePlayQueueItem", remove_item)
        .mutation("addPlayQueueItem", add_item)
        .mutation("addPlayQueueAlbum", add_album)
        .field("PlayQueue", "currentItemId", current_item_id)
        .field("PlayQueue", "controlAllowedUserIds", control_allowed_user_ids)
        .field("PlayQueue", "playQueueItems", items_window)
        .field("PlayQueue", "currentItem", current_item)
        .field("PlayQueueItem", "accessible", accessible)
        .field("PlayQueueItem", "episode", item_episode)
        .field("PlayQueueItem", "movie", item_movie)
        .field("PlayQueueItem", "track", item_track)
        .field("PlayQueueItem", "chapter", item_chapter)
        .field("PlayQueueItem", "podcastEpisode", item_podcast_episode);
}

/// A queue as its fields read it: the row, with all its items under a key no client sees.
fn queue_json(queue: &QueueWithItems) -> ApiResult<Json> {
    let mut json = entity(&queue.queue)?;
    if let Json::Object(fields) = &mut json {
        fields.insert("items".into(), entities(&queue.items)?);
        if fields.get("progressInMilliseconds").is_none_or(Json::is_null) {
            fields.insert("progressInMilliseconds".into(), json!(0));
        }
    }
    Ok(json)
}

async fn get(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let id: Uuid = call.arg("id")?;
    tracing::debug!("Getting play queue for user: {}, play queue id: {id}", who.caller.external_id);
    let app = call.state;
    let queue = play_queue::get(&app.pool, &seams(app), &who.caller, id).await.map_err(playback_error)?;
    queue.as_ref().map_or(Ok(Json::Null), queue_json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateInput {
    source_type: PlayQueueSourceType,
    source_id: Option<Uuid>,
    start_id: Option<Uuid>,
    shuffle: Option<bool>,
    rank_kind: Option<RankKind>,
    filter: Option<MediaFilter>,
    filter_kind: Option<FilterKind>,
    library_id: Option<Uuid>,
    sorting: Option<SortingEnum>,
    sorting_order: Option<SortingOrder>,
}

async fn create(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let input: CreateInput = call.arg("input")?;
    let request = CreateRequest {
        source_type: input.source_type,
        source_id: input.source_id,
        start_id: input.start_id,
        shuffle: input.shuffle.unwrap_or(false),
        rank_kind: input.rank_kind,
        filter: input.filter,
        filter_kind: input.filter_kind,
        library_id: input.library_id,
        sorting: input.sorting,
        sorting_order: input.sorting_order,
    };
    let app = call.state;
    let queue = play_queue::create(&app.pool, &seams(app), &who.caller, request).await.map_err(playback_error)?;
    queue_json(&queue)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StreamSettingsInput {
    direct: Option<bool>,
    transcode: Option<bool>,
    subtitle_format: Option<SubtitleFormat>,
    media_file_id: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateArguments {
    id: Uuid,
    progress_in_milliseconds: i64,
    play_queue_item_id: Uuid,
    stream_settings: Option<StreamSettingsInput>,
    play_state: Option<PlayState>,
    device_id: Option<Uuid>,
    anchor_position_ms: Option<i64>,
    /// A moment in epoch milliseconds, which does not fit the integer of the schema.
    anchor_server_time_ms: Option<f64>,
    repeat_mode: Option<RepeatMode>,
    volume: Option<i32>,
}

/// The part of a heartbeat that changes all the time: where the client is and how it plays.
struct HeartbeatState {
    progress_in_milliseconds: i64,
    play_state: Option<PlayState>,
    anchor_position_ms: Option<i64>,
    anchor_server_time_ms: Option<i64>,
    repeat_mode: Option<RepeatMode>,
    volume: Option<i32>,
}

async fn update(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let args: UpdateArguments = call.args_as()?;
    let app = call.state;
    let state = HeartbeatState {
        progress_in_milliseconds: args.progress_in_milliseconds,
        play_state: args.play_state,
        anchor_position_ms: args.anchor_position_ms,
        anchor_server_time_ms: args.anchor_server_time_ms.map(|ms| ms as i64),
        repeat_mode: args.repeat_mode,
        volume: args.volume.map(|volume| volume.clamp(0, 100)),
    };
    let settings = args.stream_settings.as_ref().map(|settings| StreamSettings {
        direct: settings.direct,
        transcode: settings.transcode,
        subtitle_format: settings.subtitle_format,
        media_file_id: settings.media_file_id,
    });
    // The followers never report progress themselves: their watch status is written with
    // the owner's.
    let followers: Vec<Uuid> = app.status.followers.active_user_ids(args.id).into_iter().collect();
    let updated = async {
        let who = who(&call).await?;
        play_queue::update(
            &app.pool,
            &seams(app),
            &who.caller,
            args.id,
            args.progress_in_milliseconds,
            args.play_queue_item_id,
            settings.as_ref(),
            &followers,
        )
        .await
        .map_err(playback_error)
        .map(|queue| queue.map(|queue| (who, queue)))
    }
    .await;
    let (who, queue) = match updated {
        Ok(Some(found)) => found,
        Ok(None) => return Ok(Json::Null),
        Err(error) => {
            if database_trouble(&error) {
                // A database that is out of connections for a moment must not silence the
                // now-playing view: the session as it was last seen goes out again with the
                // new position, and the client tries the update again.
                republish_last_known(app, &principal.subject, args.id, args.play_queue_item_id, &state).await;
            }
            return Err(error);
        }
    };

    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    let mut outbox = Outbox::new();
    app.playback
        .prefetch
        .maybe_prefetch_next(
            &mut connection,
            &mut outbox,
            &queue.queue,
            args.play_queue_item_id,
            args.progress_in_milliseconds,
        )
        .await?;
    outbox.publish(&app.sender).await.map_err(ApiError::Internal)?;

    let item = queue.items.iter().find(|item| item.id == args.play_queue_item_id);
    // What the client said it opened counts for the item it was said about.
    let current_file =
        if queue.queue.current_item == Some(args.play_queue_item_id) { queue.queue.current_media_file_id } else { None };
    let presentation = match item {
        Some(item) => playback_session::of_queue_item(&mut connection, item, current_file).await?,
        None => Presentation::default(),
    };
    let control_scope_override: Option<RemoteControlScope> = match queue.queue.control_scope_override.as_deref() {
        Some(scope) => Some(ister_playback::enums::parse(scope).map_err(playback_error)?),
        None => None,
    };
    // The session's own allowlist travels with it, so that whoever filters the now-playing
    // list can tell who may steer without asking the database.
    let control_allowed_user_ids = if control_scope_override == Some(RemoteControlScope::Allowlist) {
        let grantees = sharing::session_grantee_ids(&mut connection, queue.queue.id).await.map_err(playback_error)?;
        sorted(grantees)
    } else {
        Vec::new()
    };
    let device_name = app.playback.session_device_name(&mut connection, who.user.id, args.device_id).await?;
    drop(connection);
    app.publisher
        .playback(PlaybackStatusData {
            play_queue_id: Some(queue.queue.id),
            play_queue_item_id: Some(args.play_queue_item_id),
            user_id: Some(who.user.id),
            user_external_id: Some(who.user.external_id.clone()),
            user_name: who.user.name.clone(),
            media_type: presentation.media_type,
            media_id: presentation.media_id,
            title: presentation.title,
            duration_in_milliseconds: presentation.duration_in_milliseconds,
            artwork_image_id: presentation.artwork_image_id,
            progress_in_milliseconds: state.progress_in_milliseconds,
            play_state: state.play_state,
            control_scope_override,
            control_allowed_user_ids: Some(control_allowed_user_ids),
            device_id: args.device_id,
            device_name,
            anchor_position_ms: state.anchor_position_ms,
            anchor_server_time_ms: state.anchor_server_time_ms,
            repeat_mode: state.repeat_mode,
            media_file_id: current_file,
            volume: state.volume,
            ..PlaybackStatusData::default()
        })
        .await
        .map_err(ApiError::Internal)?;
    queue_json(&queue)
}

fn sorted(ids: impl IntoIterator<Item = Uuid>) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = ids.into_iter().collect();
    ids.sort();
    ids
}

/// The session as this node last saw it, with the new position and state. Only for the one
/// who claimed it, and only while the client is still on the same item: what the session
/// says about its media would describe the wrong one otherwise.
async fn republish_last_known(
    app: &App,
    subject: &str,
    play_queue_id: Uuid,
    play_queue_item_id: Uuid,
    state: &HeartbeatState,
) {
    let Some(last) = app.status.sessions.find(play_queue_id) else { return };
    if last.user_external_id.as_deref() != Some(subject) || last.play_queue_item_id != Some(play_queue_item_id) {
        return;
    }
    let heartbeat = PlaybackStatusData {
        progress_in_milliseconds: state.progress_in_milliseconds,
        play_state: state.play_state,
        anchor_position_ms: state.anchor_position_ms,
        anchor_server_time_ms: state.anchor_server_time_ms,
        repeat_mode: state.repeat_mode,
        volume: state.volume,
        activity_kind: None,
        progress_fraction: None,
        progress_label: None,
        ..last
    };
    if let Err(error) = app.publisher.playback(heartbeat).await {
        tracing::warn!("Could not republish the session of play queue {play_queue_id}: {error:#}");
    }
}

/// The player closed: every node drops the session at once, which lets the transcoder stop
/// what it ran for this viewer. Asks nothing of the database: the session knows the login
/// it was claimed with.
async fn end_playback(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let play_queue_id: Uuid = call.arg("playQueueId")?;
    let app = call.state;
    // Gone already, or never seen by this node: nothing to drop.
    let Some(session) = app.status.sessions.find(play_queue_id) else { return Ok(json!(true)) };
    if session.user_external_id.as_deref() != Some(principal.subject.as_str()) {
        return Err(ApiError::Forbidden);
    }
    app.publisher
        .playback_ended(play_queue_id, session.user_id.unwrap_or_else(Uuid::nil))
        .await
        .map_err(ApiError::Internal)?;
    Ok(json!(true))
}

/// The queue after an edit; whoever plays it or listens along is told to read it again.
async fn edited(app: &App, play_queue_id: Uuid, queue: ister_playback::Result<QueueWithItems>) -> ApiResult<Json> {
    let queue = queue.map_err(playback_error)?;
    app.publisher.queue_changed(play_queue_id).await.map_err(ApiError::Internal)?;
    queue_json(&queue)
}

async fn move_item(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let (queue, item): (Uuid, Uuid) = (call.arg("playQueueId")?, call.arg("playQueueItemId")?);
    let after: Option<Uuid> = call.opt("afterPlayQueueItemId")?;
    let app = call.state;
    edited(app, queue, play_queue::move_item(&app.pool, &seams(app), &who.caller, queue, item, after).await).await
}

async fn remove_item(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let (queue, item): (Uuid, Uuid) = (call.arg("playQueueId")?, call.arg("playQueueItemId")?);
    let app = call.state;
    edited(app, queue, play_queue::remove_item(&app.pool, &seams(app), &who.caller, queue, item).await).await
}

async fn add_item(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let (queue, media_id): (Uuid, Uuid) = (call.arg("playQueueId")?, call.arg("mediaId")?);
    let media_type: MediaType = call.arg("mediaType")?;
    let after: Option<Uuid> = call.opt("afterPlayQueueItemId")?;
    let app = call.state;
    let added = play_queue::add_item(&app.pool, &seams(app), &who.caller, queue, media_type, media_id, after).await;
    edited(app, queue, added).await
}

async fn add_album(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let (queue, album): (Uuid, Uuid) = (call.arg("playQueueId")?, call.arg("albumId")?);
    let app = call.state;
    edited(app, queue, play_queue::add_album(&app.pool, &seams(app), &who.caller, queue, album).await).await
}

async fn current_item_id(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(call.parent.get("currentItem").cloned().unwrap_or(Json::Null))
}

/// In a fixed order; the table keeps none.
async fn control_allowed_user_ids(call: Call<'_, App>) -> ApiResult<Json> {
    let id: Uuid = call.parent_field("id")?;
    let mut connection = call.state.pool.acquire().await.map_err(ApiError::internal)?;
    let grantees = sharing::session_grantee_ids(&mut connection, id).await.map_err(playback_error)?;
    Ok(json!(sorted(grantees)))
}

fn items_of<'a>(call: &Call<'a, App>) -> &'a [Json] {
    call.parent.get("items").and_then(Json::as_array).map_or(&[], Vec::as_slice)
}

/// Where the current item is among the items; `None` without one and for one that is gone.
fn current_index(call: &Call<'_, App>) -> Option<usize> {
    let current = call.parent.get("currentItem").filter(|current| !current.is_null())?;
    items_of(call).iter().position(|item| item.get("id") == Some(current))
}

/// The current item with ten items before and after it; the first twenty-one without one.
async fn items_window(call: Call<'_, App>) -> ApiResult<Json> {
    let items = items_of(&call);
    let window = match current_index(&call) {
        Some(index) => &items[index.saturating_sub(WINDOW)..items.len().min(index + WINDOW + 1)],
        None => &items[..items.len().min(2 * WINDOW + 1)],
    };
    Ok(Json::Array(window.to_vec()))
}

async fn current_item(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(current_index(&call).map_or(Json::Null, |index| items_of(&call)[index].clone()))
}

/// Whether the caller's own libraries include the one this item is from. An item is never
/// left out for a viewer who may not play it (a follower's queue must line up with the
/// owner's), only marked. An item whose media is gone counts as accessible.
async fn accessible(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = call.principal.ok_or(ApiError::Unauthorized)?;
    let item = MediaRef::of(call.parent);
    let Some(key) = item else { return Ok(json!(true)) };
    let app = call.state;
    let accessible = call
        .batch
        .load("PlayQueueItem.accessible", key, |keys| async move {
            let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
            let Some(allowed) = app.library_access.allowed_library_ids(&mut connection, &app::caller(principal)).await?
            else {
                return Ok(HashMap::new());
            };
            let ids: Vec<Uuid> = keys.iter().map(|key| key.id).collect();
            let libraries: Vec<(String, Uuid, Uuid)> = sqlx::query_as(
                "select 'MOVIE', m.id, m.library_entity_id from movie_entity m where m.id = any($1)
                 union all
                 select 'EPISODE', e.id, s.library_entity_id from episode_entity e
                 join show_entity s on s.id = e.show_entity_id where e.id = any($1)
                 union all
                 select 'TRACK', t.id, a.library_entity_id from track_entity t
                 join album_entity a on a.id = t.album_entity_id where t.id = any($1)
                 union all
                 select 'CHAPTER', c.id, b.library_entity_id from chapter_entity c
                 join book_entity b on b.id = c.book_entity_id where c.id = any($1)
                 union all
                 select 'PODCAST_EPISODE', e.id, p.library_entity_id from podcast_episode_entity e
                 join podcast_entity p on p.id = e.podcast_entity_id where e.id = any($1)",
            )
            .bind(&ids)
            .fetch_all(&mut *connection)
            .await?;
            Ok(libraries
                .into_iter()
                .map(|(kind, id, library)| (MediaRef { kind, id }, json!(allowed.contains(&library))))
                .collect())
        })
        .await?;
    // No answer: an admin, or media that is gone.
    Ok(if accessible.is_null() { json!(true) } else { accessible })
}

/// What an item plays: the kind it says it is and the id under that kind's key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MediaRef {
    kind: String,
    id: Uuid,
}

impl MediaRef {
    fn of(item: &Json) -> Option<Self> {
        let kind = item.get("type")?.as_str()?;
        let key = match kind {
            "MOVIE" => "movieEntityId",
            "EPISODE" => "episodeEntityId",
            "TRACK" => "trackEntityId",
            "CHAPTER" => "chapterEntityId",
            "PODCAST_EPISODE" => "podcastEpisodeEntityId",
            _ => return None,
        };
        let id = Uuid::parse_str(item.get(key)?.as_str()?).ok()?;
        Some(Self { kind: kind.to_string(), id })
    }
}

async fn item_episode(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Episode>(&call, Episode::TABLE, Episode::COLUMNS, "episodeEntityId").await
}

async fn item_movie(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Movie>(&call, Movie::TABLE, Movie::COLUMNS, "movieEntityId").await
}

async fn item_track(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Track>(&call, Track::TABLE, Track::COLUMNS, "trackEntityId").await
}

async fn item_chapter(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Chapter>(&call, Chapter::TABLE, Chapter::COLUMNS, "chapterEntityId").await
}

async fn item_podcast_episode(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<PodcastEpisode>(&call, PodcastEpisode::TABLE, PodcastEpisode::COLUMNS, "podcastEpisodeEntityId").await
}
