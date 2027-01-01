//! The changes to photos that need no file access: albums and their members, favourites, the
//! trash, and which user a photo root belongs to. No bytes are deleted here: a trashed photo is
//! only marked, and the node that owns its directory removes the file in its purge run.
//!
//! Every function that takes ids silently skips the ones the caller may not touch and returns
//! what it did change: a denied photo looks exactly like one that does not exist.
//!
//! Each function is one unit of work: it runs in a transaction of its own on the connection it
//! is given, or in a savepoint when that connection is already in one.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use ister_db::rows::{PhotoAlbum, PhotoAsset, PhotoRoot, User};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use super::access::{self, Viewer};
use super::query::{self, Audience};
use super::{PhotoAlbumRole, PhotoFilter, PhotoScope, store};
use crate::{Error, Result, invalid};

/// The longest name an album keeps, in UTF-16 units.
const MAX_ALBUM_NAME: usize = 200;

// ---- albums ---------------------------------------------------------------------------------

pub async fn create_album(conn: &mut PgConnection, user: &User, name: Option<&str>) -> Result<PhotoAlbum> {
    let name = require_name(name)?;
    Ok(sqlx::query_as(ister_db::sql(format!(
        "insert into photo_album_entity (id, date_created, date_updated, owner_user_entity_id, name)
         values ($1, $2, $2, $3, $4) returning {}",
        PhotoAlbum::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(now())
    .bind(user.id)
    .bind(name)
    .fetch_one(conn)
    .await?)
}

/// `None` when the album does not exist or the caller does not manage it.
pub async fn rename_album(
    conn: &mut PgConnection,
    user: &User,
    album_id: Uuid,
    name: Option<&str>,
) -> Result<Option<PhotoAlbum>> {
    let mut tx = conn.begin().await?;
    let Some(album) = manageable(&mut tx, user, album_id).await? else { return Ok(None) };
    let name = require_name(name)?;
    let album = if album.name == name {
        album
    } else {
        sqlx::query_as(ister_db::sql(format!(
            "update photo_album_entity set name = $2, date_updated = $3 where id = $1 returning {}",
            PhotoAlbum::COLUMNS
        )))
        .bind(album_id)
        .bind(name)
        .bind(now())
        .fetch_one(&mut *tx)
        .await?
    };
    tx.commit().await?;
    Ok(Some(album))
}

/// Only the owner. The photos that live in the album's own folder go to the trash with it (they
/// have no other home); photos that were only referenced stay where they are.
pub async fn delete_album(conn: &mut PgConnection, user: &User, album_id: Uuid) -> Result<bool> {
    let mut tx = conn.begin().await?;
    let owned = store::album(&mut tx, album_id).await?.is_some_and(|album| album.owner_user_entity_id == user.id);
    if !owned {
        return Ok(false);
    }
    let album_roots = album_root_ids(&mut tx, album_id).await?;
    if !album_roots.is_empty() {
        let nobody = Audience { user_id: None, allowed_library_ids: None };
        for asset in query::all(&mut tx, &PhotoFilter::album(album_id), nobody).await? {
            if album_roots.contains(&asset.photo_root_entity_id) && asset.trashed_at.is_none() {
                mark_trashed(&mut tx, asset.id, user).await?;
            }
        }
    }
    sqlx::query("delete from photo_album_entity where id = $1").bind(album_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// Picks the album's cover; a photo that is not in the album (or none) clears it. `None` when
/// the album does not exist or the caller does not manage it.
pub async fn set_album_cover(
    conn: &mut PgConnection,
    user: &User,
    album_id: Uuid,
    asset_id: Option<Uuid>,
) -> Result<Option<PhotoAlbum>> {
    let mut tx = conn.begin().await?;
    let Some(album) = manageable(&mut tx, user, album_id).await? else { return Ok(None) };
    let cover = match asset_id {
        Some(asset_id) => store::album_link(&mut tx, album_id, asset_id).await?.map(|_| asset_id),
        None => None,
    };
    let album = if album.cover_asset_id == cover {
        album
    } else {
        sqlx::query_as(ister_db::sql(format!(
            "update photo_album_entity set cover_asset_id = $2, date_updated = $3 where id = $1 returning {}",
            PhotoAlbum::COLUMNS
        )))
        .bind(album_id)
        .bind(cover)
        .bind(now())
        .fetch_one(&mut *tx)
        .await?
    };
    tx.commit().await?;
    Ok(Some(album))
}

/// Adds references to photos the caller can see; needs contributor rights. Returns how many
/// were new.
pub async fn add_to_album(
    conn: &mut PgConnection,
    viewer: Viewer<'_>,
    user: &User,
    album_id: Uuid,
    asset_ids: &[Uuid],
) -> Result<i32> {
    let mut tx = conn.begin().await?;
    if !access::album_access(&mut tx, album_id, user.id).await?.is_some_and(|access| access.can_contribute()) {
        return Ok(0);
    }
    let present: HashSet<Uuid> =
        store::album_links(&mut tx, album_id, asset_ids).await?.into_iter().map(|link| link.photo_asset_entity_id).collect();
    let mut added = 0;
    for asset in store::assets(&mut tx, &distinct(asset_ids)).await? {
        if present.contains(&asset.id)
            || asset.trashed_at.is_some()
            || asset.live_parent_id.is_some()
            || !access::can_view_asset(&mut tx, viewer, &asset).await?
        {
            continue;
        }
        sqlx::query(
            "insert into photo_album_asset_entity (id, date_created, date_updated, photo_album_entity_id,
                                                   photo_asset_entity_id, added_by_user_entity_id)
             values (gen_random_uuid(), now(), now(), $1, $2, $3)
             on conflict (photo_album_entity_id, photo_asset_entity_id) do nothing",
        )
        .bind(album_id)
        .bind(asset.id)
        .bind(user.id)
        .execute(&mut *tx)
        .await?;
        added += 1;
    }
    tx.commit().await?;
    Ok(added)
}

/// Takes photos out of an album: a manager any, a contributor the ones they added. A photo that
/// lives in the album's own folder has nowhere else to be, so it goes to the trash instead.
/// Returns how many photos that was.
pub async fn remove_from_album(conn: &mut PgConnection, user: &User, album_id: Uuid, asset_ids: &[Uuid]) -> Result<i32> {
    let mut tx = conn.begin().await?;
    let Some(rights) = access::album_access(&mut tx, album_id, user.id).await?.filter(|access| access.can_contribute())
    else {
        return Ok(0);
    };
    let album_roots = album_root_ids(&mut tx, album_id).await?;
    let mut removed = 0;
    for link in store::album_links(&mut tx, album_id, asset_ids).await? {
        if !rights.can_manage() && link.added_by_user_entity_id != Some(user.id) {
            continue;
        }
        let asset = store::asset(&mut tx, link.photo_asset_entity_id).await?;
        if asset.is_some_and(|asset| album_roots.contains(&asset.photo_root_entity_id)) {
            mark_trashed(&mut tx, link.photo_asset_entity_id, user).await?;
        } else {
            sqlx::query("delete from photo_album_asset_entity where id = $1").bind(link.id).execute(&mut *tx).await?;
        }
        removed += 1;
    }
    tx.commit().await?;
    Ok(removed)
}

/// Adds a member, changes their role, or (no role) removes them. Managers and the owner may;
/// the owner is not a member and cannot be given a role. Returns whether anything was there to
/// do it to.
pub async fn set_member(
    conn: &mut PgConnection,
    user: &User,
    album_id: Uuid,
    member_user_id: Uuid,
    role: Option<PhotoAlbumRole>,
) -> Result<bool> {
    let mut tx = conn.begin().await?;
    let Some(album) = manageable(&mut tx, user, album_id).await? else { return Ok(false) };
    if album.owner_user_entity_id == member_user_id || !user_exists(&mut tx, member_user_id).await? {
        return Ok(false);
    }
    let existing = store::member(&mut tx, album_id, member_user_id).await?;
    let changed = match (role, existing) {
        (None, None) => false,
        (None, Some(member)) => {
            sqlx::query("delete from photo_album_member_entity where id = $1").bind(member.id).execute(&mut *tx).await?;
            true
        }
        (Some(role), Some(member)) => {
            if member.role != role.name() {
                sqlx::query("update photo_album_member_entity set role = $2, date_updated = $3 where id = $1")
                    .bind(member.id)
                    .bind(role.name())
                    .bind(now())
                    .execute(&mut *tx)
                    .await?;
            }
            true
        }
        (Some(role), None) => {
            sqlx::query(
                "insert into photo_album_member_entity (id, date_created, date_updated, photo_album_entity_id,
                                                        user_entity_id, role)
                 values ($1, $2, $2, $3, $4, $5)",
            )
            .bind(Uuid::new_v4())
            .bind(now())
            .bind(album_id)
            .bind(member_user_id)
            .bind(role.name())
            .execute(&mut *tx)
            .await?;
            true
        }
    };
    tx.commit().await?;
    Ok(changed)
}

/// Ends the caller's own membership; `false` when they were no member.
pub async fn leave_album(conn: &mut PgConnection, user: &User, album_id: Uuid) -> Result<bool> {
    let left = sqlx::query("delete from photo_album_member_entity where photo_album_entity_id = $1 and user_entity_id = $2")
        .bind(album_id)
        .bind(user.id)
        .execute(conn)
        .await?;
    Ok(left.rows_affected() > 0)
}

// ---- favourites -----------------------------------------------------------------------------

/// Marks the photos the caller can see as favourites and returns how many; unmarking needs no
/// check and returns the number of ids given.
pub async fn set_favorite(
    conn: &mut PgConnection,
    viewer: Viewer<'_>,
    user: &User,
    asset_ids: &[Uuid],
    favorite: bool,
) -> Result<i32> {
    let mut tx = conn.begin().await?;
    if !favorite {
        sqlx::query("delete from photo_favorite_entity where user_entity_id = $1 and photo_asset_entity_id = any($2)")
            .bind(user.id)
            .bind(asset_ids)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(i32::try_from(asset_ids.len()).unwrap_or(i32::MAX));
    }
    let mut marked = 0;
    for asset in store::assets(&mut tx, &distinct(asset_ids)).await? {
        if access::can_view_asset(&mut tx, viewer, &asset).await? {
            sqlx::query(
                "insert into photo_favorite_entity (id, date_created, date_updated, user_entity_id,
                                                    photo_asset_entity_id)
                 values (gen_random_uuid(), now(), now(), $1, $2)
                 on conflict (user_entity_id, photo_asset_entity_id) do nothing",
            )
            .bind(user.id)
            .bind(asset.id)
            .execute(&mut *tx)
            .await?;
            marked += 1;
        }
    }
    tx.commit().await?;
    Ok(marked)
}

// ---- trash ----------------------------------------------------------------------------------

/// Moves the photos the caller may delete to the trash; returns their ids.
pub async fn trash(conn: &mut PgConnection, viewer: Viewer<'_>, user: &User, asset_ids: &[Uuid]) -> Result<Vec<Uuid>> {
    let mut tx = conn.begin().await?;
    let mut trashed = Vec::new();
    for asset in store::assets(&mut tx, &distinct(asset_ids)).await? {
        if asset.trashed_at.is_none() && access::can_delete(&mut tx, viewer, &asset, user).await? {
            mark_trashed(&mut tx, asset.id, user).await?;
            trashed.push(asset.id);
        }
    }
    tx.commit().await?;
    Ok(trashed)
}

/// Takes photos back out of the trash: whoever trashed them, or whoever may delete them. A
/// photo whose purge was asked for stays. Returns the ids that were restored.
pub async fn restore(conn: &mut PgConnection, viewer: Viewer<'_>, user: &User, asset_ids: &[Uuid]) -> Result<Vec<Uuid>> {
    let mut tx = conn.begin().await?;
    let mut restored = Vec::new();
    for asset in store::assets(&mut tx, &distinct(asset_ids)).await? {
        if asset.trashed_at.is_some() && !asset.purge_requested && may_empty(&mut tx, viewer, &asset, user).await? {
            sqlx::query(
                "update photo_asset_entity set trashed_at = null, trashed_by_user_entity_id = null, date_updated = $2
                 where id = $1",
            )
            .bind(asset.id)
            .bind(now())
            .execute(&mut *tx)
            .await?;
            restored.push(asset.id);
        }
    }
    tx.commit().await?;
    Ok(restored)
}

/// Asks for trashed photos to be deleted for good, ahead of the retention. Without ids it is
/// the caller's whole trash. Returns how many were marked.
pub async fn purge(
    conn: &mut PgConnection,
    viewer: Viewer<'_>,
    user: &User,
    asset_ids: Option<&[Uuid]>,
) -> Result<i32> {
    let mut tx = conn.begin().await?;
    let candidates = match asset_ids {
        Some(asset_ids) => store::assets(&mut tx, &distinct(asset_ids)).await?,
        None => {
            let own = Audience { user_id: Some(user.id), allowed_library_ids: None };
            query::all(&mut tx, &PhotoFilter::of(PhotoScope::Trash), own).await?
        }
    };
    let mut requested = 0;
    for asset in candidates {
        if asset.trashed_at.is_some() && !asset.purge_requested && may_empty(&mut tx, viewer, &asset, user).await? {
            sqlx::query("update photo_asset_entity set purge_requested = true, date_updated = $2 where id = $1")
                .bind(asset.id)
                .bind(now())
                .execute(&mut *tx)
                .await?;
            requested += 1;
        }
    }
    tx.commit().await?;
    Ok(requested)
}

// ---- roots ----------------------------------------------------------------------------------

/// The admin's assignment of a scanned folder: to one user, to everybody, or to nobody. An
/// owner wins over "everybody". An album's folder is not assignable: its album decides.
pub async fn assign_root(
    conn: &mut PgConnection,
    root_id: Uuid,
    owner_user_id: Option<Uuid>,
    visible_to_all: bool,
) -> Result<PhotoRoot> {
    let mut tx = conn.begin().await?;
    let root = store::root(&mut tx, root_id).await?.ok_or_else(|| Error::NotFound("No such photo root".to_string()))?;
    if root.photo_album_entity_id.is_some() {
        return Err(invalid("An album folder cannot be assigned"));
    }
    if let Some(owner_user_id) = owner_user_id
        && !user_exists(&mut tx, owner_user_id).await?
    {
        return Err(Error::NotFound("No such user".to_string()));
    }
    let visible_to_all = owner_user_id.is_none() && visible_to_all;
    let root = if root.owner_user_entity_id == owner_user_id && root.visible_to_all == visible_to_all {
        root
    } else {
        sqlx::query_as(ister_db::sql(format!(
            "update photo_root_entity set owner_user_entity_id = $2, visible_to_all = $3, date_updated = $4
             where id = $1 returning {}",
            PhotoRoot::COLUMNS
        )))
        .bind(root_id)
        .bind(owner_user_id)
        .bind(visible_to_all)
        .bind(now())
        .fetch_one(&mut *tx)
        .await?
    };
    tx.commit().await?;
    Ok(root)
}

// ---- helpers --------------------------------------------------------------------------------

/// To the microsecond, which is what the database keeps.
fn now() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp_micros(now.timestamp_micros()).unwrap_or(now)
}

fn distinct(ids: &[Uuid]) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    ids.iter().copied().filter(|id| seen.insert(*id)).collect()
}

async fn user_exists(conn: &mut PgConnection, user_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar("select exists (select 1 from user_entity where id = $1)")
        .bind(user_id)
        .fetch_one(conn)
        .await?)
}

async fn album_root_ids(conn: &mut PgConnection, album_id: Uuid) -> Result<HashSet<Uuid>> {
    Ok(store::roots_of_album(conn, album_id).await?.into_iter().map(|root| root.id).collect())
}

/// Emptying the trash of a photo: whoever put it there, or whoever may delete it.
async fn may_empty(conn: &mut PgConnection, viewer: Viewer<'_>, asset: &PhotoAsset, user: &User) -> Result<bool> {
    if asset.trashed_by_user_entity_id == Some(user.id) {
        return Ok(true);
    }
    access::can_delete(conn, viewer, asset, user).await
}

async fn mark_trashed(conn: &mut PgConnection, asset_id: Uuid, user: &User) -> Result<()> {
    sqlx::query(
        "update photo_asset_entity set trashed_at = $2, trashed_by_user_entity_id = $3, date_updated = $2
         where id = $1",
    )
    .bind(asset_id)
    .bind(now())
    .bind(user.id)
    .execute(conn)
    .await?;
    Ok(())
}

async fn manageable(conn: &mut PgConnection, user: &User, album_id: Uuid) -> Result<Option<PhotoAlbum>> {
    let Some(album) = store::album(&mut *conn, album_id).await? else { return Ok(None) };
    let manages = access::album_access_in(conn, &album, user.id).await?.is_some_and(|access| access.can_manage());
    Ok(manages.then_some(album))
}

/// The name without the white space around it, cut to what an album keeps.
fn require_name(name: Option<&str>) -> Result<String> {
    let Some(name) = name.filter(|name| !crate::text::is_blank(name)) else {
        return Err(invalid("An album needs a name"));
    };
    let trimmed = name.trim_matches(|c: char| crate::text::is_blank(c.encode_utf8(&mut [0; 4])));
    let mut units = 0;
    let mut kept = String::new();
    for c in trimmed.chars() {
        units += c.len_utf16();
        if units > MAX_ALBUM_NAME {
            break;
        }
        kept.push(c);
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_album_name_is_trimmed_and_cut_at_200() {
        assert_eq!(require_name(Some("  Summer 2024 \n")).unwrap(), "Summer 2024");
        assert_eq!(require_name(Some(&"a".repeat(250))).unwrap().len(), 200);
        for missing in [None, Some(""), Some(" \t")] {
            assert_eq!(require_name(missing).unwrap_err().to_string(), "An album needs a name");
        }
    }

    #[test]
    fn ids_are_taken_once_in_the_order_given() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(distinct(&[b, a, b, a]), vec![b, a]);
    }
}
