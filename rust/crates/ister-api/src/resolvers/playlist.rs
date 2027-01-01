//! The caller's playlists: a list of entries put together by hand, or a filter that yields
//! them. A playlist belongs to one user and one library.

use std::collections::HashMap;

use ister_db::rows::{Book, Episode, Movie, Playlist, PlaylistItem, PodcastEpisode, Track};
use ister_playback::enums::{FilterKind, PlaylistType, SortingEnum, SortingOrder};
use ister_playback::filter::MediaFilter;
use ister_playback::playlist::{self, PlaylistSpec, PlaylistWithItems};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::support::playback_common::{
    name, parent_row, playback_error, require_user, seams, stored_filter_tree, who,
};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::{entities, entity};
use crate::ApiResult;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("playlists", playlists)
        .query("playlistById", playlist_by_id)
        .mutation("createPlaylist", create)
        .mutation("updatePlaylist", update)
        .mutation("deletePlaylist", delete)
        .mutation("addPlaylistItem", add_item)
        .mutation("movePlaylistItem", move_item)
        .mutation("removePlaylistItem", remove_item)
        .field("Library", "playlists", library_playlists)
        .field("Playlist", "libraryId", library_id)
        .field("Playlist", "libraryType", library_type)
        .field("Playlist", "itemCount", item_count)
        .field("Playlist", "items", items)
        .field("Playlist", "coverImages", cover_images)
        .field("Playlist", "filter", filter)
        .field("PlaylistItem", "movie", item_movie)
        .field("PlaylistItem", "episode", item_episode)
        .field("PlaylistItem", "track", item_track)
        .field("PlaylistItem", "book", item_book)
        .field("PlaylistItem", "podcastEpisode", item_podcast_episode);
}

/// A playlist that was just read with its entries carries them along.
fn with_items(playlist: &PlaylistWithItems) -> ApiResult<Json> {
    let mut json = entity(&playlist.playlist)?;
    if let Json::Object(fields) = &mut json {
        fields.insert("items".into(), entities(&playlist.items)?);
    }
    Ok(json)
}

async fn playlists(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let library_id: Option<Uuid> = call.opt("libraryId")?;
    entities(&playlist::playlists(&call.state.pool, &who.caller, library_id).await.map_err(playback_error)?)
}

async fn playlist_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let id: Uuid = call.arg("id")?;
    let found = playlist::owned_playlist(&call.state.pool, &who.caller, id).await.map_err(playback_error)?;
    found.as_ref().map_or(Ok(Json::Null), entity)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlaylistInput {
    name: Option<String>,
    library_id: Option<Uuid>,
    r#type: Option<PlaylistType>,
    filter_kind: Option<FilterKind>,
    filter: Option<MediaFilter>,
    sorting: Option<SortingEnum>,
    sorting_order: Option<SortingOrder>,
}

fn spec(call: &Call<'_, App>) -> ApiResult<PlaylistSpec> {
    let input: PlaylistInput = call.arg("input")?;
    Ok(PlaylistSpec {
        name: input.name,
        library_id: input.library_id,
        playlist_type: input.r#type,
        filter_kind: input.filter_kind,
        filter: input.filter,
        sorting: input.sorting,
        sorting_order: input.sorting_order,
    })
}

async fn create(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let spec = spec(&call)?;
    let app = call.state;
    with_items(&playlist::create(&app.pool, &seams(app), &who.caller, &spec).await.map_err(playback_error)?)
}

async fn update(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let id: Uuid = call.arg("id")?;
    let spec = spec(&call)?;
    let app = call.state;
    with_items(&playlist::update(&app.pool, &seams(app), &who.caller, id, &spec).await.map_err(playback_error)?)
}

async fn delete(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let id: Uuid = call.arg("id")?;
    Ok(json!(playlist::delete(&call.state.pool, &who.caller, id).await.map_err(playback_error)?))
}

async fn add_item(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let (playlist_id, media_id): (Uuid, Uuid) = (call.arg("playlistId")?, call.arg("mediaId")?);
    let after: Option<Uuid> = call.opt("afterPlaylistItemId")?;
    let app = call.state;
    let changed = playlist::add_item(&app.pool, &who.caller, playlist_id, media_id, after).await;
    with_items(&changed.map_err(playback_error)?)
}

async fn move_item(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let (playlist_id, item_id): (Uuid, Uuid) = (call.arg("playlistId")?, call.arg("playlistItemId")?);
    let after: Option<Uuid> = call.opt("afterPlaylistItemId")?;
    let changed = playlist::move_item(&call.state.pool, &who.caller, playlist_id, item_id, after).await;
    with_items(&changed.map_err(playback_error)?)
}

async fn remove_item(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let (playlist_id, item_id): (Uuid, Uuid) = (call.arg("playlistId")?, call.arg("playlistItemId")?);
    let changed = playlist::remove_item(&call.state.pool, &who.caller, playlist_id, item_id).await;
    with_items(&changed.map_err(playback_error)?)
}

/// The caller's playlists of a library, by name; one query for every library that is asked.
async fn library_playlists(call: Call<'_, App>) -> ApiResult<Json> {
    require_user(&call)?;
    let library: Uuid = call.parent_field("id")?;
    let asked = &call;
    let found = call
        .batch
        .load("Library.playlists", library, |libraries| async move {
            let who = who(asked).await?;
            let pool = &asked.state.pool;
            let mut by_library: HashMap<Uuid, Vec<Json>> = HashMap::new();
            let found = playlist::playlists_in_libraries(pool, &who.caller, &libraries).await.map_err(playback_error)?;
            for playlist in &found {
                by_library.entry(playlist.library_entity_id).or_default().push(entity(playlist)?);
            }
            Ok(by_library.into_iter().map(|(library, playlists)| (library, Json::Array(playlists))).collect())
        })
        .await?;
    Ok(if found.is_null() { json!([]) } else { found })
}

async fn library_id(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(call.parent.get("libraryEntityId").cloned().unwrap_or(Json::Null))
}

async fn library_type(call: Call<'_, App>) -> ApiResult<Json> {
    let library: Uuid = call.parent_field("libraryEntityId")?;
    let pool = &call.state.pool;
    call.batch
        .load("Playlist.libraryType", library, |libraries| async move {
            let types: Vec<(Uuid, String)> =
                sqlx::query_as("select id, library_type from library_entity where id = any($1)")
                    .bind(&libraries)
                    .fetch_all(pool)
                    .await?;
            Ok(types.into_iter().map(|(id, library_type)| (id, json!(library_type))).collect())
        })
        .await
}

/// Of a manual playlist only: how many items a filter yields follows from running it.
async fn item_count(call: Call<'_, App>) -> ApiResult<Json> {
    if call.parent_field::<String>("type")? != name(&PlaylistType::Manual) {
        return Ok(Json::Null);
    }
    let playlist: Uuid = call.parent_field("id")?;
    let pool = &call.state.pool;
    let count = call
        .batch
        .load("Playlist.itemCount", playlist, |playlists| async move {
            let counts: Vec<(Uuid, i64)> = sqlx::query_as(
                "select playlist_entity_id, count(*) from playlist_item_entity
                 where playlist_entity_id = any($1) group by playlist_entity_id",
            )
            .bind(&playlists)
            .fetch_all(pool)
            .await?;
            Ok(counts.into_iter().map(|(id, count)| (id, json!(count))).collect())
        })
        .await?;
    Ok(if count.is_null() { json!(0) } else { count })
}

/// The entries in play order; none for a playlist that is a filter.
async fn items(call: Call<'_, App>) -> ApiResult<Json> {
    if let Some(items) = call.parent.get("items") {
        return Ok(items.clone());
    }
    let playlist: Uuid = call.parent_field("id")?;
    let pool = &call.state.pool;
    let found = call
        .batch
        .load("Playlist.items", playlist, |playlists| async move {
            let items: Vec<PlaylistItem> = sqlx::query_as(ister_db::sql(format!(
                "select {} from playlist_item_entity where playlist_entity_id = any($1) order by position asc, id asc",
                PlaylistItem::COLUMNS
            )))
            .bind(&playlists)
            .fetch_all(pool)
            .await?;
            let mut by_playlist: HashMap<Uuid, Vec<Json>> = HashMap::new();
            for item in &items {
                by_playlist.entry(item.playlist_entity_id).or_default().push(entity(item)?);
            }
            Ok(by_playlist.into_iter().map(|(playlist, items)| (playlist, Json::Array(items))).collect())
        })
        .await?;
    Ok(if found.is_null() { json!([]) } else { found })
}

/// Up to four different covers of the first entries, for the mosaic a client draws.
async fn cover_images(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let id: Uuid = call.parent_field("id")?;
    let app = call.state;
    let Some(found): Option<Playlist> =
        playlist::owned_playlist(&app.pool, &who.caller, id).await.map_err(playback_error)?
    else {
        return Ok(json!([]));
    };
    entities(&playlist::cover_images(&app.pool, &seams(app), &who.caller, &found).await.map_err(playback_error)?)
}

async fn filter(call: Call<'_, App>) -> ApiResult<Json> {
    match call.parent_field::<Option<String>>("filter")? {
        Some(stored) => stored_filter_tree(&stored),
        None => Ok(Json::Null),
    }
}

async fn item_movie(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Movie>(&call, Movie::TABLE, Movie::COLUMNS, "movieEntityId").await
}

async fn item_episode(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Episode>(&call, Episode::TABLE, Episode::COLUMNS, "episodeEntityId").await
}

async fn item_track(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Track>(&call, Track::TABLE, Track::COLUMNS, "trackEntityId").await
}

async fn item_book(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Book>(&call, Book::TABLE, Book::COLUMNS, "bookEntityId").await
}

async fn item_podcast_episode(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<PodcastEpisode>(&call, PodcastEpisode::TABLE, PodcastEpisode::COLUMNS, "podcastEpisodeEntityId").await
}
