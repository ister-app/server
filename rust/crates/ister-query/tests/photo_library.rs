//! Albums, members, favourites, the trash and the assignment of roots.

mod common;

use ister_db::rows::{PhotoAsset, User};
use ister_db::testing::TestDb;
use ister_domain::library_access::LibraryAccess;
use ister_domain::users::{Caller, JwtClaims};
use ister_query::Error;
use ister_query::photos::access::Viewer;
use ister_query::photos::query::{self, Audience};
use ister_query::photos::{PhotoAlbumRole, PhotoFilter, library, store};
use sqlx::{Connection, PgPool};
use uuid::Uuid;

/// Anna and bob each have a root with photos; there is a root shared with everybody and an
/// unassigned one.
struct World {
    db: TestDb,
    access: LibraryAccess,
    anna: User,
    bob: User,
    directory: Uuid,
    annas_root: Uuid,
    annas: Vec<Uuid>,
    bobs: Vec<Uuid>,
    shared: Uuid,
}

impl World {
    async fn create() -> Option<Self> {
        let db = TestDb::create().await?;
        let pool = &db.pool;
        let anna = common::user_row(pool, common::user(pool, "anna").await).await;
        let bob = common::user_row(pool, common::user(pool, "bob").await).await;
        let library = common::library(pool, "PHOTO", "Photos").await;
        let directory = common::directory(pool, "photos", Some(library)).await;
        let annas_root = common::photo_root(pool, directory, "anna", Some(anna.id), false, None).await;
        let bobs_root = common::photo_root(pool, directory, "bob", Some(bob.id), false, None).await;
        let family = common::photo_root(pool, directory, "family", None, true, None).await;
        let mut annas = Vec::new();
        let mut bobs = Vec::new();
        for day in 1..=3 {
            let taken = format!("2024-05-0{day}T10:00:00");
            annas.push(common::photo(pool, directory, annas_root, "anna", &format!("a{day}.jpg"), &taken).await);
            bobs.push(common::photo(pool, directory, bobs_root, "bob", &format!("b{day}.jpg"), &taken).await);
        }
        let shared = common::photo(pool, directory, family, "family", "party.jpg", "2023-06-10T18:00:00").await;
        Some(Self { db, access: LibraryAccess::new(), anna, bob, directory, annas_root, annas, bobs, shared })
    }

    fn pool(&self) -> &PgPool {
        &self.db.pool
    }

    async fn photo(&self, id: Uuid) -> PhotoAsset {
        common::photo_row(self.pool(), id).await
    }

    async fn album_photo_ids(&self, album: Uuid) -> Vec<Uuid> {
        let mut conn = self.pool().acquire().await.unwrap();
        let nobody = Audience { user_id: None, allowed_library_ids: None };
        query::all(&mut conn, &PhotoFilter::album(album), nobody).await.unwrap().iter().map(|photo| photo.id).collect()
    }
}

fn caller(user: &User, admin: bool) -> Caller {
    Caller::jwt(user.external_id.clone(), JwtClaims::default(), admin)
}

#[tokio::test]
async fn an_album_is_made_renamed_given_a_cover_and_deleted_by_those_who_may() {
    let Some(w) = World::create().await else { return };
    let mut conn = w.pool().acquire().await.unwrap();

    let album = library::create_album(&mut conn, &w.anna, Some("  Summer 2024 ")).await.unwrap();
    assert_eq!((album.name.as_str(), album.owner_user_entity_id, album.cover_asset_id), ("Summer 2024", w.anna.id, None));
    assert_eq!(store::album(&mut conn, album.id).await.unwrap(), Some(album.clone()));
    let nameless = library::create_album(&mut conn, &w.anna, Some(" ")).await;
    assert!(matches!(nameless, Err(Error::InvalidArgument(message)) if message == "An album needs a name"));

    // Renaming: the owner and managers, nobody else, and not to nothing.
    assert_eq!(library::rename_album(&mut conn, &w.bob, album.id, Some("Bob's")).await.unwrap(), None);
    assert_eq!(library::rename_album(&mut conn, &w.anna, Uuid::new_v4(), Some("x")).await.unwrap(), None);
    assert!(matches!(library::rename_album(&mut conn, &w.anna, album.id, None).await, Err(Error::InvalidArgument(_))));
    let renamed = library::rename_album(&mut conn, &w.anna, album.id, Some("Autumn")).await.unwrap().unwrap();
    assert_eq!(renamed.name, "Autumn");
    assert!(renamed.date_updated > album.date_updated);
    let same = library::rename_album(&mut conn, &w.anna, album.id, Some(" Autumn ")).await.unwrap().unwrap();
    assert_eq!(same, renamed, "the same name changes nothing");
    common::album_member(w.pool(), album.id, w.bob.id, "CONTRIBUTOR").await;
    assert_eq!(library::rename_album(&mut conn, &w.bob, album.id, Some("Bob's")).await.unwrap(), None);
    common::album_member(w.pool(), album.id, w.bob.id, "MANAGER").await;
    let by_manager = library::rename_album(&mut conn, &w.bob, album.id, Some("Bob's")).await.unwrap().unwrap();
    assert_eq!(by_manager.name, "Bob's");

    // The cover is a photo of the album, or none.
    common::album_photo(w.pool(), album.id, w.annas[0], Some(w.anna.id)).await;
    let covered = library::set_album_cover(&mut conn, &w.anna, album.id, Some(w.annas[0])).await.unwrap().unwrap();
    assert_eq!(covered.cover_asset_id, Some(w.annas[0]));
    let foreign = library::set_album_cover(&mut conn, &w.anna, album.id, Some(w.annas[1])).await.unwrap().unwrap();
    assert_eq!(foreign.cover_asset_id, None, "a photo that is not in the album clears the cover");
    library::set_album_cover(&mut conn, &w.anna, album.id, Some(w.annas[0])).await.unwrap();
    let cleared = library::set_album_cover(&mut conn, &w.anna, album.id, None).await.unwrap().unwrap();
    assert_eq!(cleared.cover_asset_id, None);
    common::album_member(w.pool(), album.id, w.bob.id, "VIEWER").await;
    assert_eq!(library::set_album_cover(&mut conn, &w.bob, album.id, Some(w.annas[0])).await.unwrap(), None);

    // Deleting: only the owner. Photos that live in the album's own folder go to the trash,
    // referenced ones stay where they are.
    let folder = common::photo_root(w.pool(), w.directory, "albums/Autumn", None, false, Some(album.id)).await;
    let homeless = common::photo(w.pool(), w.directory, folder, "albums/Autumn", "h.jpg", "2024-06-01T10:00:00").await;
    common::album_photo(w.pool(), album.id, homeless, Some(w.bob.id)).await;
    common::album_member(w.pool(), album.id, w.bob.id, "MANAGER").await;
    assert!(!library::delete_album(&mut conn, &w.bob, album.id).await.unwrap());
    assert!(!library::delete_album(&mut conn, &w.anna, Uuid::new_v4()).await.unwrap());
    assert!(library::delete_album(&mut conn, &w.anna, album.id).await.unwrap());
    assert_eq!(store::album(&mut conn, album.id).await.unwrap(), None);
    let trashed = w.photo(homeless).await;
    assert!(trashed.trashed_at.is_some());
    assert_eq!(trashed.trashed_by_user_entity_id, Some(w.anna.id));
    assert!(w.photo(w.annas[0]).await.trashed_at.is_none());
    assert!(store::members(&mut conn, album.id).await.unwrap().is_empty());
    drop(conn);
    w.db.close().await;
}

#[tokio::test]
async fn photos_go_into_an_album_when_the_contributor_can_see_them_and_out_again() {
    let Some(w) = World::create().await else { return };
    let mut conn = w.pool().acquire().await.unwrap();
    let anna = caller(&w.anna, false);
    let bob = caller(&w.bob, true);
    let as_anna = Viewer { access: &w.access, caller: &anna };
    let as_bob = Viewer { access: &w.access, caller: &bob };
    let album = library::create_album(&mut conn, &w.anna, Some("Trip")).await.unwrap().id;

    // Adding needs contributor rights.
    assert_eq!(library::add_to_album(&mut conn, as_bob, &w.bob, album, &w.bobs).await.unwrap(), 0);
    common::album_member(w.pool(), album, w.bob.id, "VIEWER").await;
    assert_eq!(library::add_to_album(&mut conn, as_bob, &w.bob, album, &w.bobs).await.unwrap(), 0);
    assert_eq!(library::add_to_album(&mut conn, as_anna, &w.anna, Uuid::new_v4(), &w.annas).await.unwrap(), 0);

    // Own photos and the shared one go in; bob's private ones, a trashed photo, the clip of a
    // live photo, an unknown id and a second mention do not.
    common::set_photo(w.pool(), w.annas[2], "trashed_at = now()").await;
    let clip = common::photo(w.pool(), w.directory, w.annas_root, "anna", "a1.mov", "2024-05-01T10:00:00").await;
    common::set_photo(w.pool(), clip, &format!("live_parent_id = '{}'", w.annas[0])).await;
    let asked = [w.annas[0], w.annas[0], w.annas[1], w.annas[2], clip, w.shared, w.bobs[0], Uuid::new_v4()];
    assert_eq!(library::add_to_album(&mut conn, as_anna, &w.anna, album, &asked).await.unwrap(), 3);
    assert_eq!(w.album_photo_ids(album).await, vec![w.annas[1], w.annas[0], w.shared]);
    assert_eq!(library::add_to_album(&mut conn, as_anna, &w.anna, album, &asked).await.unwrap(), 0, "already there");
    let link = store::album_link(&mut conn, album, w.annas[0]).await.unwrap().unwrap();
    assert_eq!(link.added_by_user_entity_id, Some(w.anna.id));

    // A contributor adds what they can see, admin or not: here their own photos, and through
    // the album anna's.
    common::album_member(w.pool(), album, w.bob.id, "CONTRIBUTOR").await;
    let asked = [w.bobs[0], w.annas[0]];
    assert_eq!(library::add_to_album(&mut conn, as_bob, &w.bob, album, &asked).await.unwrap(), 1);

    // A contributor takes out what they added, a manager anything.
    let asked = [w.bobs[0], w.annas[0], w.annas[1]];
    assert_eq!(library::remove_from_album(&mut conn, &w.bob, album, &asked).await.unwrap(), 1);
    assert_eq!(w.album_photo_ids(album).await, vec![w.annas[1], w.annas[0], w.shared]);
    common::album_member(w.pool(), album, w.bob.id, "VIEWER").await;
    assert_eq!(library::remove_from_album(&mut conn, &w.bob, album, &asked).await.unwrap(), 0);
    assert_eq!(library::remove_from_album(&mut conn, &w.bob, Uuid::new_v4(), &asked).await.unwrap(), 0);
    common::album_member(w.pool(), album, w.bob.id, "MANAGER").await;
    assert_eq!(library::remove_from_album(&mut conn, &w.bob, album, &[w.annas[1]]).await.unwrap(), 1);
    assert_eq!(w.album_photo_ids(album).await, vec![w.annas[0], w.shared]);
    assert!(w.photo(w.annas[1]).await.trashed_at.is_none(), "a referenced photo only leaves the album");

    // A photo that lives in the album's own folder has nowhere else to be: it is trashed and
    // stays linked.
    let folder = common::photo_root(w.pool(), w.directory, "albums/Trip", None, false, Some(album)).await;
    let homeless = common::photo(w.pool(), w.directory, folder, "albums/Trip", "h.jpg", "2024-06-01T10:00:00").await;
    common::album_photo(w.pool(), album, homeless, Some(w.bob.id)).await;
    assert_eq!(library::remove_from_album(&mut conn, &w.anna, album, &[homeless, w.shared]).await.unwrap(), 2);
    let trashed = w.photo(homeless).await;
    assert_eq!((trashed.trashed_at.is_some(), trashed.trashed_by_user_entity_id), (true, Some(w.anna.id)));
    assert!(store::album_link(&mut conn, album, homeless).await.unwrap().is_some());
    assert!(store::album_link(&mut conn, album, w.shared).await.unwrap().is_none());
    assert_eq!(w.album_photo_ids(album).await, vec![w.annas[0]]);
    drop(conn);
    w.db.close().await;
}

#[tokio::test]
async fn members_are_added_changed_and_removed_by_those_who_manage_the_album() {
    let Some(w) = World::create().await else { return };
    let mut conn = w.pool().acquire().await.unwrap();
    let carol = common::user_row(w.pool(), common::user(w.pool(), "carol").await).await;
    let album = library::create_album(&mut conn, &w.anna, Some("Trip")).await.unwrap().id;
    let viewer = Some(PhotoAlbumRole::Viewer);

    assert!(!library::set_member(&mut conn, &w.bob, album, carol.id, viewer).await.unwrap(), "bob manages nothing");
    assert!(!library::set_member(&mut conn, &w.anna, Uuid::new_v4(), carol.id, viewer).await.unwrap());
    assert!(!library::set_member(&mut conn, &w.anna, album, w.anna.id, viewer).await.unwrap(), "the owner is no member");
    assert!(!library::set_member(&mut conn, &w.anna, album, Uuid::new_v4(), viewer).await.unwrap(), "no such user");
    assert!(!library::set_member(&mut conn, &w.anna, album, carol.id, None).await.unwrap(), "nobody to remove");

    assert!(library::set_member(&mut conn, &w.anna, album, w.bob.id, Some(PhotoAlbumRole::Manager)).await.unwrap());
    assert!(library::set_member(&mut conn, &w.bob, album, carol.id, viewer).await.unwrap(), "a manager may");
    assert_eq!(store::member(&mut conn, album, carol.id).await.unwrap().unwrap().role, "VIEWER");
    assert!(library::set_member(&mut conn, &w.bob, album, carol.id, Some(PhotoAlbumRole::Contributor)).await.unwrap());
    assert!(library::set_member(&mut conn, &w.bob, album, carol.id, Some(PhotoAlbumRole::Contributor)).await.unwrap());
    let members = store::members(&mut conn, album).await.unwrap();
    assert_eq!(
        members.iter().map(|member| (member.user_entity_id, member.role.as_str())).collect::<Vec<_>>(),
        vec![(w.bob.id, "MANAGER"), (carol.id, "CONTRIBUTOR")]
    );
    assert!(!library::set_member(&mut conn, &carol, album, w.bob.id, None).await.unwrap(), "a contributor may not");
    assert!(library::set_member(&mut conn, &w.anna, album, carol.id, None).await.unwrap());
    assert!(store::member(&mut conn, album, carol.id).await.unwrap().is_none());

    // Leaving is one's own doing.
    assert!(!library::leave_album(&mut conn, &carol, album).await.unwrap());
    assert!(!library::leave_album(&mut conn, &w.anna, album).await.unwrap());
    assert!(library::leave_album(&mut conn, &w.bob, album).await.unwrap());
    assert!(store::members(&mut conn, album).await.unwrap().is_empty());
    drop(conn);
    w.db.close().await;
}

#[tokio::test]
async fn favourites_are_marked_on_what_the_caller_can_see() {
    let Some(w) = World::create().await else { return };
    let mut conn = w.pool().acquire().await.unwrap();
    let anna = caller(&w.anna, true);
    let as_anna = Viewer { access: &w.access, caller: &anna };

    let asked = [w.annas[0], w.annas[0], w.shared, w.bobs[0], Uuid::new_v4()];
    assert_eq!(library::set_favorite(&mut conn, as_anna, &w.anna, &asked, true).await.unwrap(), 2);
    assert_eq!(library::set_favorite(&mut conn, as_anna, &w.anna, &asked, true).await.unwrap(), 2, "marking twice is fine");
    let mut marked = store::favorite_ids(&mut conn, w.anna.id, &asked).await.unwrap();
    marked.sort();
    let mut expected = vec![w.annas[0], w.shared];
    expected.sort();
    assert_eq!(marked, expected);

    // Unmarking answers with the number of ids it was given.
    assert_eq!(library::set_favorite(&mut conn, as_anna, &w.anna, &[w.annas[0], w.bobs[0]], false).await.unwrap(), 2);
    assert_eq!(store::favorite_ids(&mut conn, w.anna.id, &asked).await.unwrap(), vec![w.shared]);
    drop(conn);
    w.db.close().await;
}

#[tokio::test]
async fn the_trash_takes_what_the_caller_may_delete_and_gives_it_back() {
    let Some(w) = World::create().await else { return };
    let mut conn = w.pool().acquire().await.unwrap();
    let anna = caller(&w.anna, false);
    let bob = caller(&w.bob, false);
    let admin = caller(&w.bob, true);
    let as_anna = Viewer { access: &w.access, caller: &anna };
    let as_bob = Viewer { access: &w.access, caller: &bob };
    let as_admin = Viewer { access: &w.access, caller: &admin };

    // Own photos; not bob's, not the shared one (that takes an admin), not twice.
    let asked = [w.annas[1], w.annas[0], w.bobs[0], w.shared, Uuid::new_v4(), w.annas[1]];
    assert_eq!(library::trash(&mut conn, as_anna, &w.anna, &asked).await.unwrap(), vec![w.annas[1], w.annas[0]]);
    assert!(library::trash(&mut conn, as_anna, &w.anna, &asked).await.unwrap().is_empty());
    let trashed = w.photo(w.annas[0]).await;
    assert_eq!((trashed.trashed_at.is_some(), trashed.trashed_by_user_entity_id), (true, Some(w.anna.id)));
    assert!(w.photo(w.bobs[0]).await.trashed_at.is_none());
    assert_eq!(library::trash(&mut conn, as_admin, &w.bob, &[w.shared, w.annas[2]]).await.unwrap(), vec![w.shared]);

    // Restoring: whoever trashed it or may delete it.
    assert!(library::restore(&mut conn, as_bob, &w.bob, &[w.annas[0]]).await.unwrap().is_empty());
    assert!(library::restore(&mut conn, as_anna, &w.anna, &[w.shared, w.annas[2]]).await.unwrap().is_empty());
    assert_eq!(library::restore(&mut conn, as_bob, &w.bob, &[w.shared]).await.unwrap(), vec![w.shared], "bob trashed it");
    assert_eq!(library::restore(&mut conn, as_anna, &w.anna, &[w.annas[0]]).await.unwrap(), vec![w.annas[0]]);
    let restored = w.photo(w.annas[0]).await;
    assert_eq!((restored.trashed_at, restored.trashed_by_user_entity_id), (None, None));

    // Emptying: the given photos, or the caller's whole trash. What is marked stays marked
    // and cannot be restored.
    library::trash(&mut conn, as_anna, &w.anna, &[w.annas[0], w.annas[2]]).await.unwrap();
    assert_eq!(library::purge(&mut conn, as_bob, &w.bob, Some(&[w.annas[0], w.bobs[0]])).await.unwrap(), 0);
    assert_eq!(library::purge(&mut conn, as_anna, &w.anna, Some(&[w.annas[0], w.bobs[0]])).await.unwrap(), 1);
    assert!(w.photo(w.annas[0]).await.purge_requested);
    assert!(library::restore(&mut conn, as_anna, &w.anna, &[w.annas[0]]).await.unwrap().is_empty());
    assert_eq!(library::purge(&mut conn, as_bob, &w.bob, None).await.unwrap(), 0, "bob's trash is empty");
    assert_eq!(library::purge(&mut conn, as_anna, &w.anna, None).await.unwrap(), 2);
    assert!(w.photo(w.annas[1]).await.purge_requested && w.photo(w.annas[2]).await.purge_requested);
    assert_eq!(library::purge(&mut conn, as_anna, &w.anna, None).await.unwrap(), 0);
    drop(conn);
    w.db.close().await;
}

#[tokio::test]
async fn a_root_is_assigned_to_one_user_to_everybody_or_to_nobody() {
    let Some(w) = World::create().await else { return };
    let mut conn = w.pool().acquire().await.unwrap();
    let root = common::photo_root(w.pool(), w.directory, "new", None, false, None).await;

    let everybody = library::assign_root(&mut conn, root, None, true).await.unwrap();
    assert_eq!((everybody.owner_user_entity_id, everybody.visible_to_all), (None, true));
    // An owner wins over "everybody".
    let owned = library::assign_root(&mut conn, root, Some(w.bob.id), true).await.unwrap();
    assert_eq!((owned.owner_user_entity_id, owned.visible_to_all), (Some(w.bob.id), false));
    assert_eq!(store::root(&mut conn, root).await.unwrap(), Some(owned.clone()));
    assert_eq!(library::assign_root(&mut conn, root, Some(w.bob.id), false).await.unwrap(), owned);
    let nobody = library::assign_root(&mut conn, root, None, false).await.unwrap();
    assert_eq!((nobody.owner_user_entity_id, nobody.visible_to_all), (None, false));

    let unknown_root = library::assign_root(&mut conn, Uuid::new_v4(), None, true).await;
    assert!(matches!(unknown_root, Err(Error::NotFound(_))));
    let unknown_user = library::assign_root(&mut conn, root, Some(Uuid::new_v4()), false).await;
    assert!(matches!(unknown_user, Err(Error::NotFound(message)) if message == "No such user"));
    let album = common::photo_album(w.pool(), w.anna.id, "Trip").await;
    let folder = common::photo_root(w.pool(), w.directory, "albums/Trip", None, false, Some(album)).await;
    let refused = library::assign_root(&mut conn, folder, Some(w.bob.id), false).await;
    assert!(matches!(refused, Err(Error::InvalidArgument(message)) if message == "An album folder cannot be assigned"));
    drop(conn);
    w.db.close().await;
}

#[tokio::test]
async fn a_change_is_part_of_the_transaction_it_is_made_in() {
    let Some(w) = World::create().await else { return };
    let mut conn = w.pool().acquire().await.unwrap();
    let anna = caller(&w.anna, false);
    let as_anna = Viewer { access: &w.access, caller: &anna };

    let mut tx = conn.begin().await.unwrap();
    assert_eq!(library::trash(&mut tx, as_anna, &w.anna, &w.annas).await.unwrap().len(), 3);
    tx.rollback().await.unwrap();
    assert!(w.photo(w.annas[0]).await.trashed_at.is_none());

    let mut tx = conn.begin().await.unwrap();
    library::trash(&mut tx, as_anna, &w.anna, &w.annas).await.unwrap();
    tx.commit().await.unwrap();
    assert!(w.photo(w.annas[0]).await.trashed_at.is_some());
    drop(conn);
    w.db.close().await;
}
