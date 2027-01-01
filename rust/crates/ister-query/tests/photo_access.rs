//! Who may see and delete a photo, and what a user may do in an album.

mod common;

use ister_db::rows::{PhotoAlbum, PhotoAsset, User};
use ister_db::testing::TestDb;
use ister_domain::library_access::LibraryAccess;
use ister_domain::users::{Caller, JwtClaims};
use ister_query::photos::access::{self, AlbumAccess, Viewer};
use ister_query::photos::{PhotoAlbumRole, store};
use sqlx::PgPool;
use uuid::Uuid;

/// A photo library with one directory, the calling user `ext-1` and somebody else.
struct World {
    db: TestDb,
    user: User,
    other: Uuid,
    library: Uuid,
    directory: Uuid,
    access: LibraryAccess,
    caller: Caller,
    roots: std::cell::Cell<u32>,
}

impl World {
    async fn create() -> Option<Self> {
        let db = TestDb::create().await?;
        let user = common::user(&db.pool, "ext-1").await;
        let user = common::user_row(&db.pool, user).await;
        let other = common::user(&db.pool, "ext-2").await;
        let library = common::library(&db.pool, "PHOTO", "Photos").await;
        let directory = common::directory(&db.pool, "photos", Some(library)).await;
        let caller = Caller::jwt("ext-1", JwtClaims::default(), false);
        Some(Self { db, user, other, library, directory, access: LibraryAccess::new(), caller, roots: Default::default() })
    }

    fn pool(&self) -> &PgPool {
        &self.db.pool
    }

    fn viewer(&self) -> Viewer<'_> {
        Viewer { access: &self.access, caller: &self.caller }
    }

    fn admin(&mut self) {
        self.caller = Caller::jwt("ext-1", JwtClaims::default(), true);
    }

    async fn root(&self, owner: Option<Uuid>, visible_to_all: bool, album: Option<Uuid>) -> Uuid {
        self.roots.set(self.roots.get() + 1);
        let name = format!("root-{}", self.roots.get());
        common::photo_root(self.pool(), self.directory, &name, owner, visible_to_all, album).await
    }

    async fn asset_in(&self, root: Uuid) -> PhotoAsset {
        let name = format!("{}.jpg", Uuid::new_v4());
        let id = common::photo(self.pool(), self.directory, root, "folder", &name, "2024-05-01T10:00:00").await;
        common::photo_row(self.pool(), id).await
    }

    /// A photo row that is in no table, in a root that does not exist.
    async fn loose_asset(&self) -> PhotoAsset {
        let root = self.root(Some(self.other), false, None).await;
        let stored = self.asset_in(root).await;
        PhotoAsset { id: Uuid::new_v4(), photo_root_entity_id: Uuid::new_v4(), ..stored }
    }

    async fn album(&self, owner: Uuid) -> PhotoAlbum {
        let id = common::photo_album(self.pool(), owner, "Album").await;
        let mut conn = self.pool().acquire().await.unwrap();
        store::album(&mut conn, id).await.unwrap().unwrap()
    }

    async fn can_view(&self, asset: &PhotoAsset) -> bool {
        let mut conn = self.pool().acquire().await.unwrap();
        access::can_view_asset(&mut conn, self.viewer(), asset).await.unwrap()
    }

    async fn can_view_id(&self, id: Uuid) -> bool {
        let mut conn = self.pool().acquire().await.unwrap();
        access::can_view(&mut conn, self.viewer(), id).await.unwrap()
    }

    async fn can_view_media_file(&self, id: Uuid) -> Option<bool> {
        let mut conn = self.pool().acquire().await.unwrap();
        access::can_view_media_file(&mut conn, self.viewer(), id).await.unwrap()
    }

    async fn can_delete(&self, asset: &PhotoAsset) -> bool {
        let mut conn = self.pool().acquire().await.unwrap();
        access::can_delete(&mut conn, self.viewer(), asset, &self.user).await.unwrap()
    }

    async fn album_access(&self, album: &PhotoAlbum) -> Option<AlbumAccess> {
        let mut conn = self.pool().acquire().await.unwrap();
        access::album_access_in(&mut conn, album, self.user.id).await.unwrap()
    }

    async fn video_of(&self, asset: &PhotoAsset) -> Uuid {
        let path = format!("{}.mp4", asset.id);
        common::media_file(self.pool(), self.directory, &path, "photo_asset_entity_id", asset.id, 1000).await
    }
}

// --- the caller ---

#[tokio::test]
async fn the_caller_is_looked_up_by_external_id() {
    let Some(w) = World::create().await else { return };
    let mut conn = w.pool().acquire().await.unwrap();
    assert_eq!(access::user_of(&mut conn, &w.caller).await.unwrap(), Some(w.user.clone()));
    let stranger = Caller::stream_token("nobody");
    assert_eq!(access::user_of(&mut conn, &stranger).await.unwrap(), None);
    drop(conn);
    w.db.close().await;
}

// --- seeing a photo ---

#[tokio::test]
async fn the_owner_of_the_root_sees_the_photo() {
    let Some(w) = World::create().await else { return };
    // The owner needs neither library access nor an album.
    common::hide_library(w.pool(), w.library).await;
    let asset = w.asset_in(w.root(Some(w.user.id), false, None).await).await;
    assert!(w.can_view(&asset).await);
    w.db.close().await;
}

#[tokio::test]
async fn a_caller_without_a_user_row_sees_nothing() {
    let Some(mut w) = World::create().await else { return };
    let asset = w.asset_in(w.root(None, true, None).await).await;
    w.caller = Caller::jwt("ext-unknown", JwtClaims::default(), true);
    assert!(!w.can_view(&asset).await);
    w.db.close().await;
}

#[tokio::test]
async fn an_unknown_asset_id_is_not_visible() {
    let Some(w) = World::create().await else { return };
    assert!(!w.can_view_id(Uuid::new_v4()).await);
    w.db.close().await;
}

#[tokio::test]
async fn seeing_by_id_applies_the_same_rules_as_by_row() {
    let Some(w) = World::create().await else { return };
    let mine = w.asset_in(w.root(Some(w.user.id), false, None).await).await;
    let theirs = w.asset_in(w.root(Some(w.other), false, None).await).await;
    assert!(w.can_view_id(mine.id).await);
    assert!(!w.can_view_id(theirs.id).await);
    w.db.close().await;
}

#[tokio::test]
async fn a_root_shared_with_all_is_visible_to_whoever_has_library_access() {
    let Some(w) = World::create().await else { return };
    let asset = w.asset_in(w.root(None, true, None).await).await;
    assert!(w.can_view(&asset).await);
    w.db.close().await;
}

#[tokio::test]
async fn a_root_shared_with_all_is_not_visible_without_library_access() {
    let Some(w) = World::create().await else { return };
    common::hide_library(w.pool(), w.library).await;
    let asset = w.asset_in(w.root(None, true, None).await).await;
    assert!(!w.can_view(&asset).await);
    w.db.close().await;
}

#[tokio::test]
async fn a_root_shared_with_all_whose_directory_is_gone_or_has_no_library_is_not_visible() {
    let Some(w) = World::create().await else { return };
    let stored = w.asset_in(w.root(None, true, None).await).await;
    let gone = PhotoAsset { directory_entity_id: Uuid::new_v4(), ..stored.clone() };
    assert!(!w.can_view(&gone).await);
    let loose = common::directory(w.pool(), "no-library", None).await;
    let unattached = PhotoAsset { directory_entity_id: loose, ..stored };
    assert!(!w.can_view(&unattached).await);
    w.db.close().await;
}

#[tokio::test]
async fn someone_elses_private_root_is_not_visible_and_an_admin_gets_no_bypass() {
    let Some(mut w) = World::create().await else { return };
    let asset = w.asset_in(w.root(Some(w.other), false, None).await).await;
    assert!(!w.can_view(&asset).await);
    w.admin();
    assert!(!w.can_view(&asset).await);
    // Nor does a root that belongs to nobody open for an admin.
    let unassigned = w.asset_in(w.root(None, false, None).await).await;
    assert!(!w.can_view(&unassigned).await);
    w.db.close().await;
}

#[tokio::test]
async fn someone_elses_photo_is_visible_through_an_album_the_caller_is_in() {
    let Some(w) = World::create().await else { return };
    let asset = w.asset_in(w.root(Some(w.other), false, None).await).await;
    let album = w.album(w.other).await;
    common::album_photo(w.pool(), album.id, asset.id, Some(w.other)).await;
    assert!(!w.can_view(&asset).await, "the album is not the caller's yet");
    common::album_member(w.pool(), album.id, w.user.id, "VIEWER").await;
    assert!(w.can_view(&asset).await);

    // And through an album the caller owns.
    let second = w.asset_in(w.root(Some(w.other), false, None).await).await;
    let own = w.album(w.user.id).await;
    common::album_photo(w.pool(), own.id, second.id, Some(w.other)).await;
    assert!(w.can_view(&second).await);
    let mut conn = w.pool().acquire().await.unwrap();
    assert!(access::visible_through_album(&mut conn, second.id, w.user.id).await.unwrap());
    assert!(!access::visible_through_album(&mut conn, second.id, Uuid::new_v4()).await.unwrap());
    drop(conn);
    w.db.close().await;
}

#[tokio::test]
async fn a_photo_whose_root_is_gone_is_only_visible_through_an_album() {
    let Some(w) = World::create().await else { return };
    let stored = w.asset_in(w.root(Some(w.other), false, None).await).await;
    let album = w.album(w.user.id).await;
    common::album_photo(w.pool(), album.id, stored.id, None).await;
    let rootless = PhotoAsset { photo_root_entity_id: Uuid::new_v4(), ..stored };
    assert!(w.can_view(&rootless).await);
    assert!(!w.can_view(&w.loose_asset().await).await);
    w.db.close().await;
}

#[tokio::test]
async fn the_clip_of_a_live_photo_is_seen_through_its_still() {
    let Some(w) = World::create().await else { return };
    let still = w.asset_in(w.root(Some(w.user.id), false, None).await).await;
    // The clip itself sits in a root the caller has nothing to do with.
    let clip = PhotoAsset { live_parent_id: Some(still.id), ..w.loose_asset().await };
    assert!(w.can_view(&clip).await);
    w.db.close().await;
}

#[tokio::test]
async fn the_clip_of_a_live_photo_follows_its_still_even_when_the_still_is_denied() {
    let Some(w) = World::create().await else { return };
    let still = w.asset_in(w.root(Some(w.other), false, None).await).await;
    // The caller owns the clip's root and shares an album with the clip, but neither counts:
    // the still decides.
    let clip = w.asset_in(w.root(Some(w.user.id), false, None).await).await;
    let album = w.album(w.user.id).await;
    common::album_photo(w.pool(), album.id, clip.id, None).await;
    common::set_photo(w.pool(), clip.id, &format!("live_parent_id = '{}'", still.id)).await;
    assert!(!w.can_view_id(clip.id).await);
    w.db.close().await;
}

#[tokio::test]
async fn a_clip_whose_still_is_gone_is_not_visible() {
    let Some(w) = World::create().await else { return };
    let mine = w.asset_in(w.root(Some(w.user.id), false, None).await).await;
    let clip = PhotoAsset { live_parent_id: Some(Uuid::new_v4()), ..mine };
    assert!(!w.can_view(&clip).await);
    w.db.close().await;
}

// --- seeing the video of a photo library ---

#[tokio::test]
async fn a_media_file_that_is_no_photo_video_is_left_to_the_library_check() {
    let Some(w) = World::create().await else { return };
    let library = common::library(w.pool(), "MOVIE", "Movies").await;
    let movie = common::movie(w.pool(), library, "Film", 2000).await;
    let file = common::media_file(w.pool(), w.directory, "film.mkv", "movie_entity_id", movie, 1000).await;
    assert_eq!(w.can_view_media_file(file).await, None);
    assert_eq!(w.can_view_media_file(Uuid::new_v4()).await, None);
    w.db.close().await;
}

#[tokio::test]
async fn the_photo_video_of_the_owner_may_be_seen() {
    let Some(w) = World::create().await else { return };
    let asset = w.asset_in(w.root(Some(w.user.id), false, None).await).await;
    assert_eq!(w.can_view_media_file(w.video_of(&asset).await).await, Some(true));
    w.db.close().await;
}

#[tokio::test]
async fn a_photo_video_of_someone_else_is_denied_rather_than_left_to_the_library_check() {
    let Some(w) = World::create().await else { return };
    let asset = w.asset_in(w.root(Some(w.other), false, None).await).await;
    assert_eq!(w.can_view_media_file(w.video_of(&asset).await).await, Some(false));
    w.db.close().await;
}

// --- deleting ---

#[tokio::test]
async fn nobody_deletes_a_photo_without_a_root() {
    let Some(mut w) = World::create().await else { return };
    w.admin();
    assert!(!w.can_delete(&w.loose_asset().await).await);
    w.db.close().await;
}

#[tokio::test]
async fn the_owner_of_the_root_may_delete() {
    let Some(w) = World::create().await else { return };
    let asset = w.asset_in(w.root(Some(w.user.id), false, None).await).await;
    assert!(w.can_delete(&asset).await);
    w.db.close().await;
}

#[tokio::test]
async fn an_admin_may_not_delete_from_someone_elses_private_root() {
    let Some(mut w) = World::create().await else { return };
    w.admin();
    let asset = w.asset_in(w.root(Some(w.other), false, None).await).await;
    // The admin role only counts in a root shared with everybody.
    assert!(!w.can_delete(&asset).await);
    w.db.close().await;
}

#[tokio::test]
async fn in_a_root_shared_with_all_only_an_admin_may_delete() {
    let Some(mut w) = World::create().await else { return };
    let asset = w.asset_in(w.root(None, true, None).await).await;
    assert!(!w.can_delete(&asset).await);
    w.admin();
    assert!(w.can_delete(&asset).await);
    w.db.close().await;
}

#[tokio::test]
async fn in_an_album_folder_the_uploader_may_delete_their_own_photo() {
    let Some(w) = World::create().await else { return };
    let album = w.album(w.other).await;
    let stored = w.asset_in(w.root(None, false, Some(album.id)).await).await;
    let asset = PhotoAsset { uploaded_by_user_entity_id: Some(w.user.id), ..stored };
    assert!(w.can_delete(&asset).await);
    w.db.close().await;
}

#[tokio::test]
async fn in_an_album_folder_the_album_owner_may_delete_anybodys_photo() {
    let Some(w) = World::create().await else { return };
    let album = w.album(w.user.id).await;
    let stored = w.asset_in(w.root(None, false, Some(album.id)).await).await;
    let asset = PhotoAsset { uploaded_by_user_entity_id: Some(w.other), ..stored };
    assert!(w.can_delete(&asset).await);
    w.db.close().await;
}

#[tokio::test]
async fn in_an_album_folder_a_manager_may_delete_but_a_contributor_may_not() {
    let Some(w) = World::create().await else { return };
    let album = w.album(w.other).await;
    let stored = w.asset_in(w.root(None, false, Some(album.id)).await).await;
    let asset = PhotoAsset { uploaded_by_user_entity_id: Some(w.other), ..stored };

    common::album_member(w.pool(), album.id, w.user.id, "MANAGER").await;
    assert!(w.can_delete(&asset).await);
    common::album_member(w.pool(), album.id, w.user.id, "CONTRIBUTOR").await;
    assert!(!w.can_delete(&asset).await);
    w.db.close().await;
}

#[tokio::test]
async fn in_an_album_folder_a_non_member_may_not_delete_even_as_admin_of_a_shared_root() {
    let Some(mut w) = World::create().await else { return };
    w.admin();
    let album = w.album(w.other).await;
    let asset = w.asset_in(w.root(None, true, Some(album.id)).await).await;
    assert!(!w.can_delete(&asset).await);
    w.db.close().await;
}

#[tokio::test]
async fn a_folder_whose_album_is_gone_is_a_folder_like_any_other() {
    let Some(mut w) = World::create().await else { return };
    let album = w.album(w.user.id).await;
    let root = w.root(None, false, Some(album.id)).await;
    let asset = w.asset_in(root).await;
    assert!(w.can_delete(&asset).await);
    // Deleting the album takes the link off its folder: nobody owns it any more.
    sqlx::query("delete from photo_album_entity where id = $1").bind(album.id).execute(w.pool()).await.unwrap();
    assert!(!w.can_delete(&asset).await);
    w.admin();
    assert!(!w.can_delete(&asset).await);
    w.db.close().await;
}

// --- albums ---

#[tokio::test]
async fn the_album_owner_may_do_everything_without_being_a_member() {
    let Some(w) = World::create().await else { return };
    let album = w.album(w.user.id).await;
    let access = w.album_access(&album).await.unwrap();
    assert!(access.owner);
    assert!(access.can_contribute());
    assert!(access.can_manage());
    w.db.close().await;
}

#[tokio::test]
async fn a_viewer_may_neither_contribute_nor_manage() {
    let Some(w) = World::create().await else { return };
    let album = w.album(w.other).await;
    common::album_member(w.pool(), album.id, w.user.id, "VIEWER").await;
    let access = w.album_access(&album).await.unwrap();
    assert!(!access.owner);
    assert_eq!(access.role, PhotoAlbumRole::Viewer);
    assert!(!access.can_contribute());
    assert!(!access.can_manage());
    w.db.close().await;
}

#[tokio::test]
async fn a_contributor_may_contribute_but_not_manage() {
    let Some(w) = World::create().await else { return };
    let album = w.album(w.other).await;
    common::album_member(w.pool(), album.id, w.user.id, "CONTRIBUTOR").await;
    let access = w.album_access(&album).await.unwrap();
    assert!(!access.owner);
    assert!(access.can_contribute());
    assert!(!access.can_manage());
    w.db.close().await;
}

#[tokio::test]
async fn a_manager_member_may_manage_without_being_the_owner() {
    let Some(w) = World::create().await else { return };
    let album = w.album(w.other).await;
    common::album_member(w.pool(), album.id, w.user.id, "MANAGER").await;
    let access = w.album_access(&album).await.unwrap();
    assert!(!access.owner);
    assert!(access.can_contribute());
    assert!(access.can_manage());
    w.db.close().await;
}

#[tokio::test]
async fn someone_who_is_no_member_has_no_album_access() {
    let Some(w) = World::create().await else { return };
    let album = w.album(w.other).await;
    assert_eq!(w.album_access(&album).await, None);
    w.db.close().await;
}

#[tokio::test]
async fn album_access_by_id_resolves_the_album_first() {
    let Some(w) = World::create().await else { return };
    let album = w.album(w.other).await;
    common::album_member(w.pool(), album.id, w.user.id, "CONTRIBUTOR").await;
    let mut conn = w.pool().acquire().await.unwrap();
    assert_eq!(
        access::album_access(&mut conn, album.id, w.user.id).await.unwrap(),
        Some(AlbumAccess { owner: false, role: PhotoAlbumRole::Contributor })
    );
    drop(conn);
    w.db.close().await;
}

#[tokio::test]
async fn album_access_by_id_is_empty_for_an_unknown_album() {
    let Some(w) = World::create().await else { return };
    let mut conn = w.pool().acquire().await.unwrap();
    assert_eq!(access::album_access(&mut conn, Uuid::new_v4(), w.user.id).await.unwrap(), None);
    drop(conn);
    w.db.close().await;
}
