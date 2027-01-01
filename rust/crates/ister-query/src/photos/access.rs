//! Who may see and change a photo.
//!
//! A photo is visible to the owner of its root, to everybody with library access when the root
//! is shared with all, and to the owner and members of every album it is in. The admin role
//! gives no way around that: photos are personal, and the role is for running the server. It
//! only counts for deleting from a root that is shared with all.

use ister_db::rows::{PhotoAlbum, PhotoAsset, User};
use ister_domain::library_access::LibraryAccess;
use ister_domain::users::{self, Caller};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{PhotoAlbumRole, store};
use crate::Result;

/// A live photo is a still with one clip; anything deeper is not a shape the scan makes.
const MAX_LIVE_PARENTS: usize = 8;

/// The caller of a request and the library-access answers that go with them.
#[derive(Clone, Copy)]
pub struct Viewer<'a> {
    pub access: &'a LibraryAccess,
    pub caller: &'a Caller,
}

/// What a user may do in an album; the owner may do everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlbumAccess {
    pub owner: bool,
    pub role: PhotoAlbumRole,
}

impl AlbumAccess {
    pub fn can_contribute(&self) -> bool {
        self.owner || self.role.can_contribute()
    }

    pub fn can_manage(&self) -> bool {
        self.owner || self.role.can_manage()
    }
}

/// The caller's row, when they have one.
pub async fn user_of(conn: &mut PgConnection, caller: &Caller) -> Result<Option<User>> {
    Ok(users::find_by_external_id(conn, &caller.external_id).await?)
}

/// Whether this id is a photo the caller may see. An unknown id is not visible.
pub async fn can_view(conn: &mut PgConnection, viewer: Viewer<'_>, asset_id: Uuid) -> Result<bool> {
    match store::asset(&mut *conn, asset_id).await? {
        Some(asset) => can_view_asset(conn, viewer, &asset).await,
        None => Ok(false),
    }
}

/// For a request for a media file: `None` when the file is not a video of a photo library (the
/// library check decides then), else whether the caller may see it.
pub async fn can_view_media_file(
    conn: &mut PgConnection,
    viewer: Viewer<'_>,
    media_file_id: Uuid,
) -> Result<Option<bool>> {
    let asset_id: Option<Uuid> = sqlx::query_scalar(
        "select photo_asset_entity_id from media_file_entity where id = $1 and photo_asset_entity_id is not null",
    )
    .bind(media_file_id)
    .fetch_optional(&mut *conn)
    .await?;
    match asset_id {
        Some(asset_id) => Ok(Some(can_view(conn, viewer, asset_id).await?)),
        None => Ok(None),
    }
}

/// Whether the caller may see this photo.
pub async fn can_view_asset(conn: &mut PgConnection, viewer: Viewer<'_>, asset: &PhotoAsset) -> Result<bool> {
    let Some(user) = user_of(&mut *conn, viewer.caller).await? else { return Ok(false) };
    // The clip of a live photo is seen through its still.
    let mut asset = asset.clone();
    let mut parents = 0;
    while let Some(parent_id) = asset.live_parent_id {
        parents += 1;
        if parents > MAX_LIVE_PARENTS {
            return Ok(false);
        }
        match store::asset(&mut *conn, parent_id).await? {
            Some(parent) => asset = parent,
            None => return Ok(false),
        }
    }
    if let Some(root) = store::root(&mut *conn, asset.photo_root_entity_id).await? {
        if root.owner_user_entity_id == Some(user.id) {
            return Ok(true);
        }
        if root.visible_to_all && library_accessible(&mut *conn, viewer, asset.directory_entity_id).await? {
            return Ok(true);
        }
    }
    visible_through_album(conn, asset.id, user.id).await
}

/// Whether a photo is in any album the user owns or is a member of.
pub async fn visible_through_album(conn: &mut PgConnection, asset_id: Uuid, user_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "select exists (
             select 1 from photo_album_asset_entity aa
             join photo_album_entity al on al.id = aa.photo_album_entity_id
             left join photo_album_member_entity m on m.photo_album_entity_id = al.id and m.user_entity_id = $2
             where aa.photo_asset_entity_id = $1 and (al.owner_user_entity_id = $2 or m.id is not null))",
    )
    .bind(asset_id)
    .bind(user_id)
    .fetch_one(conn)
    .await?)
}

/// Trashing and restoring: the owner of the root; in an album's folder the uploader and whoever
/// manages the album; in a root shared with everybody only an admin.
pub async fn can_delete(conn: &mut PgConnection, viewer: Viewer<'_>, asset: &PhotoAsset, user: &User) -> Result<bool> {
    let Some(root) = store::root(&mut *conn, asset.photo_root_entity_id).await? else { return Ok(false) };
    if root.owner_user_entity_id == Some(user.id) {
        return Ok(true);
    }
    if let Some(album_id) = root.photo_album_entity_id {
        if asset.uploaded_by_user_entity_id == Some(user.id) {
            return Ok(true);
        }
        return Ok(album_access(conn, album_id, user.id).await?.is_some_and(|access| access.can_manage()));
    }
    Ok(root.visible_to_all && viewer.access.is_admin(conn, viewer.caller).await?)
}

/// What the user may do in the album with this id; `None` for an unknown album and for one the
/// user has nothing to do with.
pub async fn album_access(conn: &mut PgConnection, album_id: Uuid, user_id: Uuid) -> Result<Option<AlbumAccess>> {
    match store::album(&mut *conn, album_id).await? {
        Some(album) => album_access_in(conn, &album, user_id).await,
        None => Ok(None),
    }
}

/// What the user may do in this album; `None` for someone who neither owns it nor is a member.
pub async fn album_access_in(conn: &mut PgConnection, album: &PhotoAlbum, user_id: Uuid) -> Result<Option<AlbumAccess>> {
    if album.owner_user_entity_id == user_id {
        return Ok(Some(AlbumAccess { owner: true, role: PhotoAlbumRole::Manager }));
    }
    match store::member(conn, album.id, user_id).await? {
        Some(member) => Ok(Some(AlbumAccess { owner: false, role: member.role.parse()? })),
        None => Ok(None),
    }
}

async fn library_accessible(conn: &mut PgConnection, viewer: Viewer<'_>, directory_id: Uuid) -> Result<bool> {
    let library_id: Option<Option<Uuid>> =
        sqlx::query_scalar("select library_entity_id from directory_entity where id = $1")
            .bind(directory_id)
            .fetch_optional(&mut *conn)
            .await?;
    match library_id.flatten() {
        Some(library_id) => Ok(viewer.access.can_access(conn, Some(library_id), viewer.caller).await?),
        None => Ok(false),
    }
}
