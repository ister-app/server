//! What the photo resolvers show besides the photo rows themselves: the views of albums and
//! roots, the users in them, and the node a photo's bytes are served by.

use std::collections::{HashMap, HashSet};

use chrono::{NaiveDateTime, Timelike};
use ister_db::rows::{Directory, PhotoAlbum, PhotoAlbumMember, PhotoAsset, PhotoPlace, PhotoRoot};
use ister_query::photos::{PhotoAlbumRole, store};
use serde_json::json;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::gql::Json;
use crate::resolvers::entity;
use crate::time::instant;
use crate::{ApiError, ApiResult};

/// What a browser (and Flutter) decodes itself; everything else is shown through a derived JPEG.
const WEB_IMAGE_TYPES: [&str; 6] = ["jpg", "jpeg", "jpe", "png", "webp", "gif"];

/// A failure of the photo services as a client gets to see it.
pub fn query_error(error: ister_query::Error) -> ApiError {
    match error {
        ister_query::Error::InvalidArgument(message) => ApiError::BadRequest(message),
        ister_query::Error::NotFound(_) => ApiError::NotFound,
        ister_query::Error::Database(error) => ApiError::internal(error),
    }
}

/// A local time as `2024-05-17T13:45:10`: always with seconds, and with a fraction only as
/// long as it needs to be.
pub fn local_date_time(moment: NaiveDateTime) -> String {
    let mut text = moment.format("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = moment.nanosecond() % 1_000_000_000;
    if nanos > 0 {
        text.push('.');
        text.push_str(format!("{nanos:09}").trim_end_matches('0'));
    }
    text
}

/// Whether the file at this path is of a type a browser shows without help.
pub fn browser_decodable(path: &str) -> bool {
    let name_start = path.rfind('/').map_or(0, |slash| slash + 1);
    match path.rfind('.') {
        Some(dot) if dot > name_start => WEB_IMAGE_TYPES.contains(&path[dot + 1..].to_lowercase().as_str()),
        _ => false,
    }
}

/// The photos with these ids, by id.
pub async fn assets_by_id(
    conn: &mut PgConnection,
    ids: impl IntoIterator<Item = Uuid>,
) -> ApiResult<HashMap<Uuid, PhotoAsset>> {
    let mut seen = HashSet::new();
    let ids: Vec<Uuid> = ids.into_iter().filter(|id| seen.insert(*id)).collect();
    Ok(store::assets(conn, &ids).await?.into_iter().map(|asset| (asset.id, asset)).collect())
}

/// The photo with this id out of `assets`, as the value of a field.
pub fn asset_json(assets: &HashMap<Uuid, PhotoAsset>, id: Option<Uuid>) -> ApiResult<Json> {
    id.and_then(|id| assets.get(&id)).map_or(Ok(Json::Null), entity)
}

/// Users as others get to see them: id and name, nothing else.
pub async fn shareable_users(
    conn: &mut PgConnection,
    ids: impl IntoIterator<Item = Uuid>,
) -> ApiResult<HashMap<Uuid, Json>> {
    let ids: Vec<Uuid> = ids.into_iter().collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as("select id, name from user_entity where id = any($1)")
        .bind(ids)
        .fetch_all(conn)
        .await?;
    Ok(rows.into_iter().map(|(id, name)| (id, json!({"id": id, "name": name}))).collect())
}

/// A user whose row is gone still has an id.
fn user_or_nameless(users: &HashMap<Uuid, Json>, id: Uuid) -> Json {
    users.get(&id).cloned().unwrap_or_else(|| json!({"id": id, "name": null}))
}

pub async fn places_by_id(conn: &mut PgConnection, ids: Vec<Uuid>) -> ApiResult<HashMap<Uuid, PhotoPlace>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<PhotoPlace> = sqlx::query_as(ister_db::sql(format!(
        "select {} from {} where id = any($1)",
        PhotoPlace::COLUMNS,
        PhotoPlace::TABLE
    )))
    .bind(ids)
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|place| (place.id, place)).collect())
}

/// The newest photo of each of these albums; an album without photos has no entry.
async fn newest_of_albums(conn: &mut PgConnection, album_ids: &[Uuid]) -> ApiResult<HashMap<Uuid, Uuid>> {
    if album_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "select distinct on (aa.photo_album_entity_id) aa.photo_album_entity_id, a.id
         from photo_album_asset_entity aa
         join photo_asset_entity a on a.id = aa.photo_asset_entity_id
         where aa.photo_album_entity_id = any($1) and a.trashed_at is null and a.live_parent_id is null
         order by aa.photo_album_entity_id, a.taken_at desc, a.id desc",
    )
    .bind(album_ids)
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().collect())
}

/// The albums as `user_id` sees them, in the order given: what they may do in each, its
/// members in the order they joined, its count and its cover (the one picked, else the newest
/// photo; never one in the trash).
pub async fn album_views(conn: &mut PgConnection, albums: &[PhotoAlbum], user_id: Uuid) -> ApiResult<Vec<Json>> {
    if albums.is_empty() {
        return Ok(Vec::new());
    }
    let album_ids: Vec<Uuid> = albums.iter().map(|album| album.id).collect();
    let counts = store::count_by_album(&mut *conn, &album_ids).await?;
    let mut members: HashMap<Uuid, Vec<PhotoAlbumMember>> = HashMap::new();
    for member in store::members_of_albums(&mut *conn, &album_ids).await? {
        members.entry(member.photo_album_entity_id).or_default().push(member);
    }
    let mut user_ids: HashSet<Uuid> = albums.iter().map(|album| album.owner_user_entity_id).collect();
    user_ids.extend(members.values().flatten().map(|member| member.user_entity_id));
    let users = shareable_users(&mut *conn, user_ids).await?;

    let without_cover: Vec<Uuid> =
        albums.iter().filter(|album| album.cover_asset_id.is_none()).map(|album| album.id).collect();
    let newest = newest_of_albums(&mut *conn, &without_cover).await?;
    let cover_ids: HashMap<Uuid, Uuid> = albums
        .iter()
        .filter_map(|album| {
            let cover = album.cover_asset_id.or_else(|| newest.get(&album.id).copied())?;
            Some((album.id, cover))
        })
        .collect();
    let covers = assets_by_id(&mut *conn, cover_ids.values().copied()).await?;

    let mut views = Vec::with_capacity(albums.len());
    for album in albums {
        let owner = album.owner_user_entity_id == user_id;
        let mut album_members: Vec<&PhotoAlbumMember> =
            members.get(&album.id).map(|list| list.iter().collect()).unwrap_or_default();
        album_members.sort_by_key(|member| member.date_created);
        let role = if owner {
            None
        } else {
            // Somebody who is shown an album they are no member of may look, no more.
            let own = album_members.iter().find(|member| member.user_entity_id == user_id);
            Some(own.map_or(Ok(PhotoAlbumRole::Viewer), |member| role_of(member))?)
        };
        let cover = cover_ids.get(&album.id).and_then(|id| covers.get(id)).filter(|cover| cover.trashed_at.is_none());
        let member_views: Vec<Json> = album_members
            .iter()
            .map(|member| json!({"user": user_or_nameless(&users, member.user_entity_id), "role": member.role}))
            .collect();
        views.push(json!({
            "id": album.id,
            "name": album.name,
            "owner": user_or_nameless(&users, album.owner_user_entity_id),
            "isOwner": owner,
            "role": role.map(PhotoAlbumRole::name),
            "canContribute": owner || role.is_some_and(PhotoAlbumRole::can_contribute),
            "canManage": owner || role.is_some_and(PhotoAlbumRole::can_manage),
            "photoCount": counts.get(&album.id).copied().unwrap_or(0) as i32,
            "cover": cover.map_or(Ok(Json::Null), entity)?,
            "members": member_views,
            "createdAt": instant(album.date_created),
        }));
    }
    Ok(views)
}

fn role_of(member: &PhotoAlbumMember) -> ApiResult<PhotoAlbumRole> {
    member.role.parse().map_err(|error: ister_query::Error| ApiError::internal(anyhow::anyhow!("{error}")))
}

/// One album as `user_id` sees it.
pub async fn album_view(conn: &mut PgConnection, album: PhotoAlbum, user_id: Uuid) -> ApiResult<Json> {
    Ok(album_views(conn, &[album], user_id).await?.pop().unwrap_or(Json::Null))
}

/// The roots as an admin sees them, each with its directory: the owner, the album whose folder
/// it is, and how many photos it holds.
pub async fn root_views(conn: &mut PgConnection, roots: &[(PhotoRoot, &Directory)]) -> ApiResult<Vec<Json>> {
    if roots.is_empty() {
        return Ok(Vec::new());
    }
    let owners = shareable_users(&mut *conn, roots.iter().filter_map(|(root, _)| root.owner_user_entity_id)).await?;
    let album_ids: Vec<Uuid> = roots.iter().filter_map(|(root, _)| root.photo_album_entity_id).collect();
    let album_names: HashMap<Uuid, String> =
        sqlx::query_as::<_, (Uuid, String)>("select id, name from photo_album_entity where id = any($1)")
            .bind(album_ids)
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();
    let root_ids: Vec<Uuid> = roots.iter().map(|(root, _)| root.id).collect();
    let counts: HashMap<Uuid, i64> = sqlx::query_as::<_, (Uuid, i64)>(
        "select photo_root_entity_id, count(*) from photo_asset_entity
         where photo_root_entity_id = any($1) group by photo_root_entity_id",
    )
    .bind(root_ids)
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    roots
        .iter()
        .map(|(root, directory)| {
            Ok(json!({
                "id": root.id,
                "name": root.name,
                "directory": entity(*directory)?,
                "owner": root.owner_user_entity_id.and_then(|owner| owners.get(&owner).cloned()),
                "visibleToAll": root.visible_to_all,
                "albumName": root.photo_album_entity_id.and_then(|album| album_names.get(&album).cloned()),
                "photoCount": counts.get(&root.id).copied().unwrap_or(0) as i32,
            }))
        })
        .collect()
}

/// The library directories of every photo library, by name.
pub async fn photo_directories(conn: &mut PgConnection) -> ApiResult<Vec<Directory>> {
    let columns = Directory::COLUMNS.split(", ").map(|column| format!("d.{column}")).collect::<Vec<_>>().join(", ");
    Ok(sqlx::query_as(ister_db::sql(format!(
        "select {columns} from directory_entity d join library_entity l on l.id = d.library_entity_id
         where d.directory_type = 'LIBRARY' and l.library_type = 'PHOTO' order by d.name"
    )))
    .fetch_all(conn)
    .await?)
}

pub async fn directory(conn: &mut PgConnection, id: Uuid) -> ApiResult<Option<Directory>> {
    Ok(sqlx::query_as(ister_db::sql(format!("select {} from directory_entity where id = $1", Directory::COLUMNS)))
        .bind(id)
        .fetch_optional(conn)
        .await?)
}

/// The URL of the node a client talks to for the files of each directory: the owner of a
/// directory on a disk; of an S3 directory this node when it is attached, else the first node
/// that is, else this node. A directory that does not exist has no entry.
pub async fn serving_node_urls(
    pool: &PgPool,
    this_node: &str,
    directory_ids: &[Uuid],
) -> ApiResult<HashMap<Uuid, String>> {
    let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        "select d.id, owner.url from directory_entity d
         left join node_entity owner on owner.id = d.node_entity_id
         where d.id = any($1)",
    )
    .bind(directory_ids)
    .fetch_all(pool)
    .await?;
    let mut urls = HashMap::new();
    let mut ownerless = Vec::new();
    for (directory, owner_url) in rows {
        match owner_url {
            Some(url) => {
                urls.insert(directory, url);
            }
            None => ownerless.push(directory),
        }
    }
    if ownerless.is_empty() {
        return Ok(urls);
    }
    let attached: Vec<(Uuid, String, String)> = sqlx::query_as(
        "select dn.directory_entity_id, n.name, n.url
         from directory_node dn join node_entity n on n.id = dn.node_entity_id
         where dn.directory_entity_id = any($1) order by n.name, n.id",
    )
    .bind(&ownerless)
    .fetch_all(pool)
    .await?;
    let mut first: HashMap<Uuid, String> = HashMap::new();
    for (directory, name, url) in attached {
        if name == this_node {
            urls.insert(directory, url);
        } else {
            first.entry(directory).or_insert(url);
        }
    }
    let mut own_url = None;
    for directory in ownerless {
        if urls.contains_key(&directory) {
            continue;
        }
        let url = match first.remove(&directory) {
            Some(url) => url,
            None => {
                if own_url.is_none() {
                    let node = ister_domain::nodes::find_by_name(pool, this_node).await?;
                    own_url = Some(
                        node.ok_or_else(|| ApiError::internal(anyhow::anyhow!("node {this_node} has no row")))?.url,
                    );
                }
                own_url.clone().unwrap_or_default()
            }
        };
        urls.insert(directory, url);
    }
    Ok(urls)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_time_always_has_seconds_and_no_more_fraction_than_needed() {
        let at = |text: &str| NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f").unwrap();
        assert_eq!(local_date_time(at("2024-05-17T13:45:10")), "2024-05-17T13:45:10");
        assert_eq!(local_date_time(at("2024-05-17T13:45:00")), "2024-05-17T13:45:00");
        assert_eq!(local_date_time(at("2024-05-17T00:00:00.250")), "2024-05-17T00:00:00.25");
        assert_eq!(local_date_time(at("2024-05-17T00:00:00.000123")), "2024-05-17T00:00:00.000123");
    }

    #[test]
    fn a_browser_shows_the_common_image_types_itself() {
        assert!(browser_decodable("/photos/anna/a.jpg"));
        assert!(browser_decodable("a.JPG"));
        assert!(browser_decodable("s3://bucket/photos/a.webp"));
        assert!(!browser_decodable("/photos/anna/b.HEIC"));
        assert!(!browser_decodable("/photos/anna/a.dng"));
        assert!(!browser_decodable("/photos/an.na/jpg"));
        assert!(!browser_decodable("/photos/anna/.jpg"));
    }
}
