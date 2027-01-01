//! Photos: the timeline, folders, albums, places and what is each user's own (favourites, the
//! trash). The bytes (thumbnails, originals, uploads) are REST.
//!
//! Who may see a photo is decided per photo, not per library, and the admin role opens nothing
//! (`ister_query::photos::access`). A photo or album the caller may not see looks exactly like
//! one that does not exist: null, an empty list, or a mutation that changed nothing. The lists
//! are narrowed in their SQL, and nothing here removes a file: the trash only marks.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, NaiveDateTime, Utc};
use ister_db::rows::User;
use ister_domain::library_access::Allowed;
use ister_query::photos::access::{self, Viewer};
use ister_query::photos::query::{self, Audience};
use ister_query::photos::{PhotoAlbumRole, PhotoFilter, PhotoKind, PhotoScope, library, parse_local, store};
use ister_web::{Principal, Role};
use serde::Deserialize;
use serde_json::json;
use sqlx::PgConnection;
use sqlx::pool::PoolConnection;
use uuid::Uuid;

use super::support::photo_views::{
    album_view, album_views, asset_json, assets_by_id, browser_decodable, directory, local_date_time, photo_directories,
    places_by_id, query_error, root_views, serving_node_urls, shareable_users,
};
use super::{entities, entity};
use crate::app::{self, App};
use crate::gql::{Call, Json, Resolvers};
use crate::time::instant;
use crate::{ApiError, ApiResult};

const DEFAULT_RECENT: i32 = 30;
const MAX_RECENT: i32 = 200;
const DEFAULT_TRASH_RETENTION: Duration = Duration::from_secs(30 * 24 * 60 * 60);

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("photoConfig", photo_config)
        .query("photoTimelineBuckets", photo_timeline_buckets)
        .query("photoTimeline", photo_timeline)
        .query("recentPhotos", recent_photos)
        .query("photo", photo)
        .query("photoFolders", photo_folders)
        .query("photoAlbums", photo_albums)
        .query("photoAlbum", photo_album)
        .query("photoPlaces", photo_places)
        .query("photoMapClusters", photo_map_clusters)
        .query("photoRoots", photo_roots)
        .mutation("setPhotoFavorite", set_photo_favorite)
        .mutation("trashPhotos", trash_photos)
        .mutation("restorePhotos", restore_photos)
        .mutation("purgePhotos", purge_photos)
        .mutation("createPhotoAlbum", create_photo_album)
        .mutation("renamePhotoAlbum", rename_photo_album)
        .mutation("deletePhotoAlbum", delete_photo_album)
        .mutation("setPhotoAlbumCover", set_photo_album_cover)
        .mutation("addPhotosToAlbum", add_photos_to_album)
        .mutation("removePhotosFromAlbum", remove_photos_from_album)
        .mutation("setPhotoAlbumMember", set_photo_album_member)
        .mutation("leavePhotoAlbum", leave_photo_album)
        .mutation("setPhotoRootOwner", set_photo_root_owner)
        .field("Photo", "takenAt", taken_at)
        .field("Photo", "sizeBytes", size_bytes)
        .field("Photo", "durationMs", duration_ms)
        .field("Photo", "hasPreview", has_preview)
        .field("Photo", "browserDecodable", is_browser_decodable)
        .field("Photo", "trashedAt", trashed_at)
        .field("Photo", "canDelete", can_delete)
        .field("Photo", "albums", albums_of_photo)
        .field("Photo", "favorite", favorite)
        .field("Photo", "place", place)
        .field("Photo", "nodeUrl", node_url)
        .field("Photo", "mediaFileId", media_file_id)
        .field("Photo", "uploadedBy", uploaded_by);
}

/// Whoever asks, as the photo services need them: the principal, their row, and a connection.
struct Session<'a> {
    app: &'a App,
    principal: &'a Principal,
    caller: ister_domain::users::Caller,
    user: User,
    conn: PoolConnection<sqlx::Postgres>,
}

impl<'a> Session<'a> {
    /// The caller, who must hold the role of a user; their row is made on their first request.
    async fn of(call: &Call<'a, App>) -> ApiResult<Self> {
        let principal = require_user(call)?;
        Self::with(call.state, principal).await
    }

    async fn with(app: &'a App, principal: &'a Principal) -> ApiResult<Self> {
        let user = app.user(Some(principal)).await?;
        let conn = app.pool.acquire().await?;
        Ok(Self { app, principal, caller: app::caller(principal), user, conn })
    }

    /// The caller with the library answers that go with them, and the connection to ask on.
    fn viewer(&mut self) -> (Viewer<'_>, &User, &mut PgConnection) {
        (Viewer { access: &self.app.library_access, caller: &self.caller }, &self.user, &mut self.conn)
    }

    async fn allowed(&self) -> ApiResult<Allowed> {
        self.app.allowed_libraries(Some(self.principal)).await
    }
}

fn require_user<'a>(call: &Call<'a, App>) -> ApiResult<&'a Principal> {
    match call.principal {
        None => Err(ApiError::Unauthorized),
        Some(principal) if principal.has(Role::User) => Ok(principal),
        Some(_) => Err(ApiError::Forbidden),
    }
}

/// A count as the schema's `Int`.
fn int(count: i64) -> i32 {
    count as i32
}

// ---- the filter -------------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilterInput {
    scope: Option<String>,
    album_id: Option<Uuid>,
    folder: Option<String>,
    directory_id: Option<Uuid>,
    favorite: Option<bool>,
    kind: Option<String>,
    place_id: Option<Uuid>,
    from: Option<String>,
    to: Option<String>,
    file_name: Option<String>,
    south: Option<f64>,
    west: Option<f64>,
    north: Option<f64>,
    east: Option<f64>,
}

fn scope_of(name: &str) -> ApiResult<PhotoScope> {
    match name {
        "MINE" => Ok(PhotoScope::Mine),
        "SHARED" => Ok(PhotoScope::Shared),
        "ALBUM" => Ok(PhotoScope::Album),
        "ALL" => Ok(PhotoScope::All),
        "TRASH" => Ok(PhotoScope::Trash),
        _ => Err(ApiError::bad_request("Invalid argument")),
    }
}

fn kind_of(name: &str) -> ApiResult<PhotoKind> {
    match name {
        "IMAGE" => Ok(PhotoKind::Image),
        "VIDEO" => Ok(PhotoKind::Video),
        "LIVE" => Ok(PhotoKind::Live),
        _ => Err(ApiError::bad_request("Invalid argument")),
    }
}

/// The filter a request means, with its access decided: no filter is the caller's own photos,
/// an album id without a scope is that album, and an album the caller is not in is `None`
/// (the list is empty then). Every other scope can only show what the caller may see.
async fn resolve(conn: &mut PgConnection, input: Option<FilterInput>, user: &User) -> ApiResult<Option<PhotoFilter>> {
    let Some(input) = input else { return Ok(Some(PhotoFilter::of(PhotoScope::Mine))) };
    let scope = match input.scope.as_deref() {
        Some(name) => scope_of(name)?,
        None if input.album_id.is_some() => PhotoScope::Album,
        None => PhotoScope::Mine,
    };
    let mut album_id = None;
    if scope == PhotoScope::Album {
        let Some(id) = input.album_id else { return Ok(None) };
        if access::album_access(&mut *conn, id, user.id).await.map_err(query_error)?.is_none() {
            return Ok(None);
        }
        album_id = Some(id);
    }
    Ok(Some(PhotoFilter {
        scope,
        album_id,
        folder: input.folder,
        directory_id: input.directory_id,
        favorite: input.favorite,
        kind: input.kind.as_deref().map(kind_of).transpose()?,
        place_id: input.place_id,
        from: parse_local(input.from.as_deref()).map_err(query_error)?,
        to: parse_local(input.to.as_deref()).map_err(query_error)?,
        file_name: input.file_name,
        south: input.south,
        west: input.west,
        north: input.north,
        east: input.east,
    }))
}

/// The session of a list query, the filter it asks for and the libraries its caller may see.
async fn listing<'a>(call: &Call<'a, App>) -> ApiResult<(Session<'a>, Option<PhotoFilter>, Allowed)> {
    let mut session = Session::of(call).await?;
    let input: Option<FilterInput> = call.opt("filter")?;
    let filter = resolve(&mut session.conn, input, &session.user).await?;
    let allowed = if filter.is_some() { session.allowed().await? } else { None };
    Ok((session, filter, allowed))
}

// ---- queries ----------------------------------------------------------------------------------

async fn photo_config(call: Call<'_, App>) -> ApiResult<Json> {
    require_user(&call)?;
    let app = call.state;
    let config = &app.config;
    let mut conn = app.pool.acquire().await?;
    let directories = photo_directories(&mut conn).await?;
    // Uploads land in the directory that is named, else in the first one.
    let configured = config.non_empty("app.ister.photos.upload-directory").map_err(ApiError::internal)?;
    let target = match &configured {
        Some(name) => directories.iter().find(|directory| directory.name == name.trim()),
        None => directories.first(),
    };
    let upload_node_url = match target {
        Some(target) => serving_node_urls(&app.pool, &app.node_name, &[target.id]).await?.remove(&target.id),
        None => None,
    };
    let retention = config
        .duration_or("app.ister.photos.trash-retention", Duration::from_millis(1), DEFAULT_TRASH_RETENTION)
        .map_err(ApiError::internal)?;
    Ok(json!({
        "available": !directories.is_empty(),
        "uploadNodeUrl": upload_node_url,
        "mapTileUrl": config.non_empty("app.ister.photos.map.tile-url").map_err(ApiError::internal)?,
        "mapAttribution": config.non_empty("app.ister.photos.map.attribution").map_err(ApiError::internal)?,
        "placesEnabled": config.non_empty("app.ister.photos.geocoder.url").map_err(ApiError::internal)?.is_some(),
        "trashRetentionDays": (retention.as_secs() / 86_400) as i32,
    }))
}

async fn photo_timeline_buckets(call: Call<'_, App>) -> ApiResult<Json> {
    let (mut session, filter, allowed) = listing(&call).await?;
    let Some(filter) = filter else { return Ok(json!([])) };
    let audience = Audience { user_id: Some(session.user.id), allowed_library_ids: allowed.as_ref() };
    let buckets = query::buckets(&mut session.conn, &filter, audience).await.map_err(query_error)?;
    Ok(buckets.into_iter().map(|bucket| json!({"month": bucket.month, "count": int(bucket.count)})).collect())
}

async fn photo_timeline(call: Call<'_, App>) -> ApiResult<Json> {
    let (mut session, filter, allowed) = listing(&call).await?;
    let month: String = call.arg("month")?;
    let Some(filter) = filter else { return Ok(json!([])) };
    let audience = Audience { user_id: Some(session.user.id), allowed_library_ids: allowed.as_ref() };
    entities(&query::month(&mut session.conn, &filter, &month, audience).await.map_err(query_error)?)
}

async fn recent_photos(call: Call<'_, App>) -> ApiResult<Json> {
    let (mut session, filter, allowed) = listing(&call).await?;
    let limit = call.opt::<i32>("limit")?.unwrap_or(DEFAULT_RECENT).clamp(1, MAX_RECENT);
    let Some(filter) = filter else { return Ok(json!([])) };
    let audience = Audience { user_id: Some(session.user.id), allowed_library_ids: allowed.as_ref() };
    entities(&query::newest(&mut session.conn, &filter, limit, audience).await.map_err(query_error)?)
}

async fn photo(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let id: Uuid = call.arg("id")?;
    let app = call.state;
    let caller = app::caller(principal);
    let viewer = Viewer { access: &app.library_access, caller: &caller };
    let mut conn = app.pool.acquire().await?;
    let Some(asset) = store::asset(&mut conn, id).await? else { return Ok(Json::Null) };
    if !access::can_view_asset(&mut conn, viewer, &asset).await.map_err(query_error)? {
        return Ok(Json::Null);
    }
    entity(&asset)
}

async fn photo_folders(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let shared = call.opt::<String>("scope")?.as_deref() == Some("SHARED");
    let filter = PhotoFilter::of(if shared { PhotoScope::Shared } else { PhotoScope::Mine });
    let allowed = session.allowed().await?;
    let audience = Audience { user_id: Some(session.user.id), allowed_library_ids: allowed.as_ref() };
    let folders = query::folders(&mut session.conn, &filter, audience).await.map_err(query_error)?;
    let covers = assets_by_id(&mut session.conn, folders.iter().filter_map(|folder| folder.newest_asset_id)).await?;
    folders
        .iter()
        .map(|folder| {
            Ok(json!({
                "directoryId": folder.directory_id,
                "path": folder.folder,
                "count": int(folder.count),
                "cover": asset_json(&covers, folder.newest_asset_id)?,
            }))
        })
        .collect()
}

async fn photo_albums(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let albums = store::albums_visible_to(&mut session.conn, session.user.id).await?;
    Ok(Json::Array(album_views(&mut session.conn, &albums, session.user.id).await?))
}

async fn photo_album(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let id: Uuid = call.arg("id")?;
    let Some(album) = store::album(&mut session.conn, id).await? else { return Ok(Json::Null) };
    let user_id = session.user.id;
    if access::album_access_in(&mut session.conn, &album, user_id).await.map_err(query_error)?.is_none() {
        return Ok(Json::Null);
    }
    album_view(&mut session.conn, album, user_id).await
}

async fn photo_places(call: Call<'_, App>) -> ApiResult<Json> {
    let (mut session, filter, allowed) = listing(&call).await?;
    let Some(filter) = filter else { return Ok(json!([])) };
    let audience = Audience { user_id: Some(session.user.id), allowed_library_ids: allowed.as_ref() };
    let counts = query::places(&mut session.conn, &filter, audience).await.map_err(query_error)?;
    let places = places_by_id(&mut session.conn, counts.iter().map(|count| count.place_id).collect()).await?;
    let covers = assets_by_id(&mut session.conn, counts.iter().filter_map(|count| count.newest_asset_id)).await?;
    counts
        .iter()
        .filter_map(|count| places.get(&count.place_id).map(|place| (count, place)))
        .map(|(count, place)| {
            Ok(json!({
                "place": entity(place)?,
                "count": int(count.count),
                "cover": asset_json(&covers, count.newest_asset_id)?,
            }))
        })
        .collect()
}

async fn photo_map_clusters(call: Call<'_, App>) -> ApiResult<Json> {
    let (mut session, filter, allowed) = listing(&call).await?;
    let zoom: i32 = call.arg("zoom")?;
    let Some(filter) = filter else { return Ok(json!([])) };
    let audience = Audience { user_id: Some(session.user.id), allowed_library_ids: allowed.as_ref() };
    let clusters = query::clusters(&mut session.conn, &filter, zoom, audience).await.map_err(query_error)?;
    let samples = assets_by_id(&mut session.conn, clusters.iter().filter_map(|cluster| cluster.sample_asset_id)).await?;
    clusters
        .iter()
        .map(|cluster| {
            Ok(json!({
                "latitude": cluster.latitude,
                "longitude": cluster.longitude,
                "count": int(cluster.count),
                "sample": asset_json(&samples, cluster.sample_asset_id)?,
            }))
        })
        .collect()
}

/// For the admin: the top-level folders of the photo libraries and who each belongs to. It
/// shows no photo.
async fn photo_roots(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let mut conn = call.state.pool.acquire().await?;
    let directories = photo_directories(&mut conn).await?;
    let mut roots = Vec::new();
    for directory in &directories {
        for root in store::roots_of_directory(&mut conn, directory.id).await? {
            roots.push((root, directory));
        }
    }
    Ok(Json::Array(root_views(&mut conn, &roots).await?))
}

// ---- mutations --------------------------------------------------------------------------------

async fn set_photo_favorite(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let ids: Vec<Uuid> = call.arg("ids")?;
    let favorite: bool = call.arg("favorite")?;
    let (viewer, user, conn) = session.viewer();
    Ok(json!(library::set_favorite(conn, viewer, user, &ids, favorite).await.map_err(query_error)?))
}

async fn trash_photos(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let ids: Vec<Uuid> = call.arg("ids")?;
    let (viewer, user, conn) = session.viewer();
    Ok(json!(library::trash(conn, viewer, user, &ids).await.map_err(query_error)?))
}

async fn restore_photos(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let ids: Vec<Uuid> = call.arg("ids")?;
    let (viewer, user, conn) = session.viewer();
    Ok(json!(library::restore(conn, viewer, user, &ids).await.map_err(query_error)?))
}

/// Asks for trashed photos to be removed for good; the node that can write their directory
/// does that later.
async fn purge_photos(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let ids: Option<Vec<Uuid>> = call.opt("ids")?;
    let (viewer, user, conn) = session.viewer();
    Ok(json!(library::purge(conn, viewer, user, ids.as_deref()).await.map_err(query_error)?))
}

async fn create_photo_album(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let name: String = call.arg("name")?;
    let album = library::create_album(&mut session.conn, &session.user, Some(&name)).await.map_err(query_error)?;
    album_view(&mut session.conn, album, session.user.id).await
}

async fn rename_photo_album(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let id: Uuid = call.arg("id")?;
    let name: String = call.arg("name")?;
    let renamed = library::rename_album(&mut session.conn, &session.user, id, Some(&name)).await.map_err(query_error)?;
    match renamed {
        Some(album) => album_view(&mut session.conn, album, session.user.id).await,
        None => Ok(Json::Null),
    }
}

async fn delete_photo_album(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let id: Uuid = call.arg("id")?;
    Ok(json!(library::delete_album(&mut session.conn, &session.user, id).await.map_err(query_error)?))
}

async fn set_photo_album_cover(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let id: Uuid = call.arg("id")?;
    let photo_id: Option<Uuid> = call.opt("photoId")?;
    let changed =
        library::set_album_cover(&mut session.conn, &session.user, id, photo_id).await.map_err(query_error)?;
    match changed {
        Some(album) => album_view(&mut session.conn, album, session.user.id).await,
        None => Ok(Json::Null),
    }
}

async fn add_photos_to_album(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let album_id: Uuid = call.arg("albumId")?;
    let photo_ids: Vec<Uuid> = call.arg("photoIds")?;
    let (viewer, user, conn) = session.viewer();
    Ok(json!(library::add_to_album(conn, viewer, user, album_id, &photo_ids).await.map_err(query_error)?))
}

async fn remove_photos_from_album(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let album_id: Uuid = call.arg("albumId")?;
    let photo_ids: Vec<Uuid> = call.arg("photoIds")?;
    let removed = library::remove_from_album(&mut session.conn, &session.user, album_id, &photo_ids).await;
    Ok(json!(removed.map_err(query_error)?))
}

async fn set_photo_album_member(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let album_id: Uuid = call.arg("albumId")?;
    let user_id: Uuid = call.arg("userId")?;
    let role = match call.opt::<String>("role")? {
        Some(name) => Some(name.parse::<PhotoAlbumRole>().map_err(|_| ApiError::bad_request("Invalid argument"))?),
        None => None,
    };
    let changed = library::set_member(&mut session.conn, &session.user, album_id, user_id, role).await;
    Ok(json!(changed.map_err(query_error)?))
}

async fn leave_photo_album(call: Call<'_, App>) -> ApiResult<Json> {
    let mut session = Session::of(&call).await?;
    let album_id: Uuid = call.arg("albumId")?;
    Ok(json!(library::leave_album(&mut session.conn, &session.user, album_id).await.map_err(query_error)?))
}

async fn set_photo_root_owner(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let root_id: Uuid = call.arg("rootId")?;
    let user_id: Option<Uuid> = call.opt("userId")?;
    let visible_to_all = call.opt::<bool>("visibleToAll")?.unwrap_or(false);
    let mut conn = call.state.pool.acquire().await?;
    let root = library::assign_root(&mut conn, root_id, user_id, visible_to_all).await.map_err(query_error)?;
    let directory = directory(&mut conn, root.directory_entity_id).await?.ok_or(ApiError::NotFound)?;
    Ok(root_views(&mut conn, &[(root, &directory)]).await?.pop().unwrap_or(Json::Null))
}

// ---- the fields of a photo --------------------------------------------------------------------

async fn taken_at(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(local_date_time(call.parent_field::<NaiveDateTime>("takenAt")?)))
}

/// The schema has the size as a float: a video is larger than an `Int` can say.
async fn size_bytes(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(call.parent_field::<i64>("size")? as f64))
}

async fn duration_ms(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(call.parent_field::<Option<i64>>("durationMs")?.map(|duration| duration as f64)))
}

async fn has_preview(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(call.parent_field::<Option<String>>("previewPath")?.is_some()))
}

async fn is_browser_decodable(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(browser_decodable(&call.parent_field::<String>("path")?)))
}

async fn trashed_at(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(call.parent_field::<Option<DateTime<Utc>>>("trashedAt")?.map(instant)))
}

/// Whether the caller may move the photo to the trash. That depends on the root of the photo
/// and on whether the caller uploaded it, so it is asked once for each such pair of a page.
async fn can_delete(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let id: Uuid = call.parent_field("id")?;
    let app = call.state;
    call.batch
        .load("Photo.canDelete", id, |ids| async move {
            let mut session = Session::with(app, principal).await?;
            let (viewer, user, conn) = session.viewer();
            let mut answers: HashMap<(Uuid, bool), bool> = HashMap::new();
            let mut result: HashMap<Uuid, Json> = ids.iter().map(|id| (*id, json!(false))).collect();
            for asset in store::assets(&mut *conn, &ids).await? {
                let key = (asset.photo_root_entity_id, asset.uploaded_by_user_entity_id == Some(user.id));
                let answer = match answers.get(&key) {
                    Some(answer) => *answer,
                    None => {
                        let answer = access::can_delete(&mut *conn, viewer, &asset, user).await.map_err(query_error)?;
                        answers.insert(key, answer);
                        answer
                    }
                };
                result.insert(asset.id, json!(answer));
            }
            Ok(result)
        })
        .await
}

/// The caller's albums the photo is in: the ones they own or are a member of, newest first.
async fn albums_of_photo(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let id: Uuid = call.parent_field("id")?;
    let app = call.state;
    call.batch
        .load("Photo.albums", id, |ids| async move {
            let mut session = Session::with(app, principal).await?;
            let user_id = session.user.id;
            let links: Vec<(Uuid, Uuid)> = sqlx::query_as(
                "select photo_asset_entity_id, photo_album_entity_id from photo_album_asset_entity
                 where photo_asset_entity_id = any($1)",
            )
            .bind(&ids)
            .fetch_all(&mut *session.conn)
            .await?;
            let mut result: HashMap<Uuid, Json> = ids.iter().map(|id| (*id, json!([]))).collect();
            if links.is_empty() {
                return Ok(result);
            }
            let linked: HashSet<Uuid> = links.iter().map(|(_, album)| *album).collect();
            let mut visible = store::albums_visible_to(&mut session.conn, user_id).await?;
            visible.retain(|album| linked.contains(&album.id));
            let views = album_views(&mut session.conn, &visible, user_id).await?;
            let links: HashSet<(Uuid, Uuid)> = links.into_iter().collect();
            for id in ids {
                let of_photo = visible
                    .iter()
                    .zip(&views)
                    .filter(|(album, _)| links.contains(&(id, album.id)))
                    .map(|(_, view)| view.clone())
                    .collect();
                result.insert(id, Json::Array(of_photo));
            }
            Ok(result)
        })
        .await
}

async fn favorite(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let id: Uuid = call.parent_field("id")?;
    let app = call.state;
    call.batch
        .load("Photo.favorite", id, |ids| async move {
            let mut session = Session::with(app, principal).await?;
            let favorites: HashSet<Uuid> =
                store::favorite_ids(&mut session.conn, session.user.id, &ids).await?.into_iter().collect();
            Ok(ids.into_iter().map(|id| (id, json!(favorites.contains(&id)))).collect())
        })
        .await
}

async fn place(call: Call<'_, App>) -> ApiResult<Json> {
    let Some(place_id) = call.parent_field::<Option<Uuid>>("photoPlaceEntityId")? else { return Ok(Json::Null) };
    let pool = &call.state.pool;
    call.batch
        .load("Photo.place", place_id, |ids| async move {
            let mut conn = pool.acquire().await?;
            let places = places_by_id(&mut conn, ids).await?;
            places.iter().map(|(id, place)| Ok((*id, entity(place)?))).collect()
        })
        .await
}

/// The node that serves the bytes of the photo; one lookup per directory, of which a page of
/// the timeline has one.
async fn node_url(call: Call<'_, App>) -> ApiResult<Json> {
    let directory_id: Uuid = call.parent_field("directoryEntityId")?;
    let app = call.state;
    call.batch
        .load("Photo.nodeUrl", directory_id, |ids| async move {
            let mut urls = serving_node_urls(&app.pool, &app.node_name, &ids).await?;
            // A directory that is gone has nobody to serve it.
            Ok(ids.into_iter().map(|id| (id, json!(urls.remove(&id).unwrap_or_default()))).collect())
        })
        .await
}

/// The media file a video is streamed through; a still has none.
async fn media_file_id(call: Call<'_, App>) -> ApiResult<Json> {
    if call.parent_field::<String>("kind")? != PhotoKind::Video.name() {
        return Ok(Json::Null);
    }
    let id: Uuid = call.parent_field("id")?;
    let pool = &call.state.pool;
    call.batch
        .load("Photo.mediaFileId", id, |ids| async move {
            let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
                "select distinct on (photo_asset_entity_id) photo_asset_entity_id, id from media_file_entity
                 where photo_asset_entity_id = any($1) order by photo_asset_entity_id, date_created, id",
            )
            .bind(ids)
            .fetch_all(pool)
            .await?;
            Ok(rows.into_iter().map(|(asset, media_file)| (asset, json!(media_file))).collect())
        })
        .await
}

/// Who uploaded the photo; nobody for one the scan found.
async fn uploaded_by(call: Call<'_, App>) -> ApiResult<Json> {
    let Some(user_id) = call.parent_field::<Option<Uuid>>("uploadedByUserEntityId")? else { return Ok(Json::Null) };
    let pool = &call.state.pool;
    call.batch
        .load("Photo.uploadedBy", user_id, |ids| async move {
            let mut conn = pool.acquire().await?;
            shareable_users(&mut conn, ids).await
        })
        .await
}
