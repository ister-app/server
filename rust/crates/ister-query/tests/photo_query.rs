//! The photo lists against the real schema: what each scope lets a user see, and how the
//! other fields of a filter narrow it.

mod common;

use std::collections::HashSet;

use ister_db::rows::PhotoAsset;
use ister_db::testing::TestDb;
use ister_query::Error;
use ister_query::photos::query::{self, Audience, Bucket};
use ister_query::photos::{PhotoFilter, PhotoKind, PhotoScope, store};
use sqlx::PgPool;
use uuid::Uuid;

/// Two users and their photos:
///
/// | photo | root | taken |
/// |---|---|---|
/// | `may_a`, `may_b`, `april` | anna's own | May 2, May 1, April 30 2024 |
/// | `trashed` | anna's own, in the trash (by anna) | March 2024 |
/// | `clip` | anna's own, the clip of the live photo `may_a` | May 2024 |
/// | `shared` | shared with everybody | June 2023 |
/// | `shared_elsewhere` | shared with everybody, in another library | July 2023 |
/// | `bob_private` | bob's own | January 2024 |
/// | `bob_in_album` | bob's own, in bob's album that anna is a viewer of | February 2024 |
/// | `bob_trashed_by_anna` | bob's album folder, trashed by anna | December 2023 |
struct World {
    db: TestDb,
    anna: Uuid,
    bob: Uuid,
    library: Uuid,
    other_library: Uuid,
    directory: Uuid,
    album: Uuid,
    may_a: Uuid,
    may_b: Uuid,
    april: Uuid,
    trashed: Uuid,
    clip: Uuid,
    shared: Uuid,
    shared_elsewhere: Uuid,
    bob_private: Uuid,
    bob_in_album: Uuid,
    bob_trashed_by_anna: Uuid,
}

impl World {
    async fn create() -> Option<Self> {
        let db = TestDb::create().await?;
        let pool = &db.pool;
        let anna = common::user(pool, "anna").await;
        let bob = common::user(pool, "bob").await;
        let library = common::library(pool, "PHOTO", "Photos").await;
        let other_library = common::library(pool, "PHOTO", "More photos").await;
        let directory = common::directory(pool, "photos", Some(library)).await;
        let other_directory = common::directory(pool, "more-photos", Some(other_library)).await;
        let album = common::photo_album(pool, bob, "Trip").await;
        common::album_member(pool, album, anna, "VIEWER").await;

        let own = common::photo_root(pool, directory, "anna", Some(anna), false, None).await;
        let everybody = common::photo_root(pool, directory, "family", None, true, None).await;
        let elsewhere = common::photo_root(pool, other_directory, "family", None, true, None).await;
        let bobs = common::photo_root(pool, directory, "bob", Some(bob), false, None).await;
        let album_folder = common::photo_root(pool, directory, "albums/Trip", None, false, Some(album)).await;

        let may_a = common::photo(pool, directory, own, "anna/2024", "IMG_0002.HEIC", "2024-05-02T09:00:00").await;
        let may_b = common::photo(pool, directory, own, "anna/2024", "IMG_0001.jpg", "2024-05-01T00:00:00").await;
        let april = common::photo(pool, directory, own, "anna", "100%_done.jpg", "2024-04-30T23:59:59").await;
        let trashed = common::photo(pool, directory, own, "anna", "old.jpg", "2024-03-01T12:00:00").await;
        common::set_photo(pool, trashed, &format!("trashed_at = now(), trashed_by_user_entity_id = '{anna}'")).await;
        let clip = common::photo(pool, directory, own, "anna/2024", "IMG_0002.MOV", "2024-05-02T09:00:00").await;
        common::set_photo(pool, clip, &format!("live_parent_id = '{may_a}', kind = 'VIDEO'")).await;
        common::set_photo(pool, may_a, "kind = 'LIVE'").await;
        let shared = common::photo(pool, directory, everybody, "family", "party.jpg", "2023-06-10T18:00:00").await;
        let shared_elsewhere =
            common::photo(pool, other_directory, elsewhere, "family", "beach.jpg", "2023-07-10T18:00:00").await;
        let bob_private = common::photo(pool, directory, bobs, "bob", "secret.jpg", "2024-01-05T10:00:00").await;
        let bob_in_album = common::photo(pool, directory, bobs, "bob", "trip.jpg", "2024-02-05T10:00:00").await;
        common::album_photo(pool, album, bob_in_album, Some(bob)).await;
        let bob_trashed_by_anna =
            common::photo(pool, directory, album_folder, "albums/Trip", "blurry.jpg", "2023-12-24T10:00:00").await;
        common::album_photo(pool, album, bob_trashed_by_anna, Some(bob)).await;
        common::set_photo(pool, bob_trashed_by_anna, &format!("trashed_at = now(), trashed_by_user_entity_id = '{anna}'"))
            .await;
        Some(Self {
            db,
            anna,
            bob,
            library,
            other_library,
            directory,
            album,
            may_a,
            may_b,
            april,
            trashed,
            clip,
            shared,
            shared_elsewhere,
            bob_private,
            bob_in_album,
            bob_trashed_by_anna,
        })
    }

    fn pool(&self) -> &PgPool {
        &self.db.pool
    }

    /// The ids a filter lists for a user who may see every library.
    async fn ids(&self, filter: &PhotoFilter, user: Uuid) -> Vec<Uuid> {
        self.ids_for(filter, Audience { user_id: Some(user), allowed_library_ids: None }).await
    }

    async fn ids_for(&self, filter: &PhotoFilter, audience: Audience<'_>) -> Vec<Uuid> {
        let mut conn = self.pool().acquire().await.unwrap();
        let photos = query::all(&mut conn, filter, audience).await.unwrap();
        let counted = query::count(&mut conn, filter, audience).await.unwrap();
        assert_eq!(counted, photos.len() as i64, "the count and the list agree");
        photos.iter().map(|photo| photo.id).collect()
    }
}

fn mine() -> PhotoFilter {
    PhotoFilter::of(PhotoScope::Mine)
}

#[tokio::test]
async fn each_scope_lists_what_the_user_may_see_newest_first() {
    let Some(w) = World::create().await else { return };

    // Own roots: no trash, no clip of a live photo.
    assert_eq!(w.ids(&mine(), w.anna).await, vec![w.may_a, w.may_b, w.april]);
    assert_eq!(w.ids(&mine(), w.bob).await, vec![w.bob_in_album, w.bob_private]);

    // Roots shared with everybody, in the libraries the user may see.
    let shared = PhotoFilter::of(PhotoScope::Shared);
    assert_eq!(w.ids(&shared, w.anna).await, vec![w.shared_elsewhere, w.shared]);
    let only_first: HashSet<Uuid> = [w.library].into();
    let narrowed = Audience { user_id: Some(w.anna), allowed_library_ids: Some(&only_first) };
    assert_eq!(w.ids_for(&shared, narrowed).await, vec![w.shared]);
    let only_second: HashSet<Uuid> = [w.other_library].into();
    let narrowed = Audience { user_id: Some(w.anna), allowed_library_ids: Some(&only_second) };
    assert_eq!(w.ids_for(&shared, narrowed).await, vec![w.shared_elsewhere]);
    let none = HashSet::new();
    let nothing = Audience { user_id: Some(w.anna), allowed_library_ids: Some(&none) };
    assert!(w.ids_for(&shared, nothing).await.is_empty());
    // The shared scope names no user.
    let anybody = Audience { user_id: None, allowed_library_ids: None };
    assert_eq!(w.ids_for(&shared, anybody).await.len(), 2);

    // One album: what is in it and not in the trash. It needs no user.
    let album = PhotoFilter::album(w.album);
    assert_eq!(w.ids_for(&album, anybody).await, vec![w.bob_in_album]);
    assert!(w.ids_for(&PhotoFilter::of(PhotoScope::Album), anybody).await.is_empty(), "no album, no photos");
    assert!(w.ids_for(&PhotoFilter::album(Uuid::new_v4()), anybody).await.is_empty());

    // Everything a user may see: own, shared with all, and through albums — never bob's
    // private photo, and without library access not the shared roots either.
    let all = PhotoFilter::of(PhotoScope::All);
    assert_eq!(
        w.ids(&all, w.anna).await,
        vec![w.may_a, w.may_b, w.april, w.bob_in_album, w.shared_elsewhere, w.shared]
    );
    assert_eq!(w.ids_for(&all, nothing).await, vec![w.may_a, w.may_b, w.april, w.bob_in_album]);
    let narrowed = Audience { user_id: Some(w.anna), allowed_library_ids: Some(&only_first) };
    assert_eq!(w.ids_for(&all, narrowed).await, vec![w.may_a, w.may_b, w.april, w.bob_in_album, w.shared]);
    assert_eq!(w.ids(&all, w.bob).await, vec![w.bob_in_album, w.bob_private, w.shared_elsewhere, w.shared]);
    // Somebody with no photos, no album and no library sees nothing at all.
    let carol = common::user(w.pool(), "carol").await;
    assert!(w.ids_for(&all, Audience { user_id: Some(carol), allowed_library_ids: Some(&none) }).await.is_empty());

    // The trash: what the user trashed, and what was trashed from their roots; nothing whose
    // purge was asked for.
    let trash = PhotoFilter::of(PhotoScope::Trash);
    assert_eq!(w.ids(&trash, w.anna).await, vec![w.trashed, w.bob_trashed_by_anna]);
    assert!(w.ids(&trash, w.bob).await.is_empty());
    common::set_photo(w.pool(), w.bob_private, &format!("trashed_at = now(), trashed_by_user_entity_id = '{}'", w.anna)).await;
    assert_eq!(w.ids(&trash, w.bob).await, vec![w.bob_private], "trashed from bob's root by somebody else");
    common::set_photo(w.pool(), w.trashed, "purge_requested = true").await;
    assert_eq!(w.ids(&trash, w.anna).await, vec![w.bob_private, w.bob_trashed_by_anna]);
    let _ = w.clip;
    w.db.close().await;
}

#[tokio::test]
async fn a_scope_that_is_about_a_user_needs_one() {
    let Some(w) = World::create().await else { return };
    let nobody = Audience { user_id: None, allowed_library_ids: None };
    let mut conn = w.pool().acquire().await.unwrap();
    for scope in [PhotoScope::Mine, PhotoScope::All, PhotoScope::Trash] {
        let refused = query::count(&mut conn, &PhotoFilter::of(scope), nobody).await;
        assert!(
            matches!(&refused, Err(Error::InvalidArgument(message)) if message == "this photo filter needs the user it is evaluated for"),
            "{scope:?}: {refused:?}"
        );
    }
    let mut favorites = PhotoFilter::album(w.album);
    favorites.favorite = Some(true);
    assert!(query::all(&mut conn, &favorites, nobody).await.is_err());
    favorites.favorite = Some(false);
    assert_eq!(query::all(&mut conn, &favorites, nobody).await.unwrap().len(), 1);
    drop(conn);
    w.db.close().await;
}

#[tokio::test]
async fn the_timeline_is_month_buckets_and_one_month_at_a_time() {
    let Some(w) = World::create().await else { return };
    let anna = Audience { user_id: Some(w.anna), allowed_library_ids: None };
    let mut conn = w.pool().acquire().await.unwrap();

    let buckets = query::buckets(&mut conn, &mine(), anna).await.unwrap();
    assert_eq!(
        buckets,
        vec![Bucket { month: "2024-05".into(), count: 2 }, Bucket { month: "2024-04".into(), count: 1 }]
    );
    let all = query::buckets(&mut conn, &PhotoFilter::of(PhotoScope::All), anna).await.unwrap();
    let months: Vec<(&str, i64)> = all.iter().map(|bucket| (bucket.month.as_str(), bucket.count)).collect();
    assert_eq!(months, vec![("2024-05", 2), ("2024-04", 1), ("2024-02", 1), ("2023-07", 1), ("2023-06", 1)]);

    // A month runs from its first midnight up to the next month's.
    let may: Vec<PhotoAsset> = query::month(&mut conn, &mine(), "2024-05", anna).await.unwrap();
    assert_eq!(may.iter().map(|photo| photo.id).collect::<Vec<_>>(), vec![w.may_a, w.may_b]);
    assert_eq!(may[1].file_name, "IMG_0001.jpg");
    assert_eq!(may[1].taken_at, common::local("2024-05-01T00:00:00"));
    let april = query::month(&mut conn, &mine(), "2024-04", anna).await.unwrap();
    assert_eq!(april.iter().map(|photo| photo.id).collect::<Vec<_>>(), vec![w.april]);
    assert!(query::month(&mut conn, &mine(), "2024-12", anna).await.unwrap().is_empty());
    let december = query::month(&mut conn, &PhotoFilter::of(PhotoScope::Trash), "2023-12", anna).await.unwrap();
    assert_eq!(december.iter().map(|photo| photo.id).collect::<Vec<_>>(), vec![w.bob_trashed_by_anna]);

    let refused = query::month(&mut conn, &mine(), "May 2024", anna).await;
    assert!(matches!(refused, Err(Error::InvalidArgument(message)) if message == "A month is written as 2024-05"));

    // The newest of a filter; at least one is asked for.
    let newest = query::newest(&mut conn, &mine(), 2, anna).await.unwrap();
    assert_eq!(newest.iter().map(|photo| photo.id).collect::<Vec<_>>(), vec![w.may_a, w.may_b]);
    assert_eq!(query::newest(&mut conn, &mine(), 0, anna).await.unwrap().len(), 1);
    assert_eq!(query::newest(&mut conn, &mine(), i32::MAX, anna).await.unwrap().len(), 3);
    drop(conn);
    w.db.close().await;
}

#[tokio::test]
async fn the_other_fields_of_a_filter_narrow_the_scope() {
    let Some(w) = World::create().await else { return };
    let pool = w.pool();
    let place = common::photo_place(pool, "Hilversum").await;
    common::set_photo(pool, w.may_b, &format!("photo_place_entity_id = '{place}'")).await;
    common::favorite(pool, w.anna, w.april).await;
    common::favorite(pool, w.bob, w.may_a).await;
    common::set_photo(pool, w.april, "kind = 'VIDEO'").await;

    let with = |change: fn(&mut PhotoFilter)| {
        let mut filter = mine();
        change(&mut filter);
        filter
    };
    assert_eq!(w.ids(&with(|f| f.folder = Some("anna/2024".into())), w.anna).await, vec![w.may_a, w.may_b]);
    assert_eq!(w.ids(&with(|f| f.folder = Some("anna".into())), w.anna).await, vec![w.april]);
    let mut filter = mine();
    filter.directory_id = Some(w.directory);
    assert_eq!(w.ids(&filter, w.anna).await.len(), 3);
    filter.directory_id = Some(Uuid::new_v4());
    assert!(w.ids(&filter, w.anna).await.is_empty());

    // Favourites are the asking user's own.
    assert_eq!(w.ids(&with(|f| f.favorite = Some(true)), w.anna).await, vec![w.april]);
    assert_eq!(w.ids(&with(|f| f.favorite = Some(false)), w.anna).await.len(), 3);

    assert_eq!(w.ids(&with(|f| f.kind = Some(PhotoKind::Video)), w.anna).await, vec![w.april]);
    assert_eq!(w.ids(&with(|f| f.kind = Some(PhotoKind::Live)), w.anna).await, vec![w.may_a]);
    assert_eq!(w.ids(&with(|f| f.kind = Some(PhotoKind::Image)), w.anna).await, vec![w.may_b]);

    let mut filter = mine();
    filter.place_id = Some(place);
    assert_eq!(w.ids(&filter, w.anna).await, vec![w.may_b]);

    // From is inclusive, to is not.
    let mut filter = mine();
    filter.from = Some(common::local("2024-05-01T00:00:00"));
    assert_eq!(w.ids(&filter, w.anna).await, vec![w.may_a, w.may_b]);
    filter.to = Some(common::local("2024-05-02T09:00:00"));
    assert_eq!(w.ids(&filter, w.anna).await, vec![w.may_b]);

    // A part of the file name, whatever its case; the wildcards of LIKE are text.
    assert_eq!(w.ids(&with(|f| f.file_name = Some("img_000".into())), w.anna).await, vec![w.may_a, w.may_b]);
    assert_eq!(w.ids(&with(|f| f.file_name = Some(".HEIC".into())), w.anna).await, vec![w.may_a]);
    assert_eq!(w.ids(&with(|f| f.file_name = Some("0%_D".into())), w.anna).await, vec![w.april]);
    assert!(w.ids(&with(|f| f.file_name = Some("I%G".into())), w.anna).await.is_empty());
    assert!(w.ids(&with(|f| f.file_name = Some("IMG_000_".into())), w.anna).await.is_empty());
    assert_eq!(w.ids(&with(|f| f.file_name = Some("  ".into())), w.anna).await.len(), 3, "a blank name is no filter");
    w.db.close().await;
}

#[tokio::test]
async fn folders_places_and_map_clusters_count_what_the_scope_shows() {
    let Some(w) = World::create().await else { return };
    let pool = w.pool();
    let anna = Audience { user_id: Some(w.anna), allowed_library_ids: None };
    let home = common::photo_place(pool, "Hilversum").await;
    let away = common::photo_place(pool, "Suva").await;
    common::set_photo(pool, w.may_a, &format!("photo_place_entity_id = '{home}', latitude = 52.22, longitude = 5.17")).await;
    common::set_photo(pool, w.may_b, &format!("photo_place_entity_id = '{home}', latitude = 52.23, longitude = 5.18")).await;
    common::set_photo(pool, w.april, &format!("photo_place_entity_id = '{away}', latitude = -18.14, longitude = 178.44"))
        .await;
    // Places and coordinates of photos the scope does not show do not count.
    common::set_photo(pool, w.trashed, &format!("photo_place_entity_id = '{away}', latitude = -18.1, longitude = 178.4"))
        .await;
    common::set_photo(pool, w.bob_private, &format!("photo_place_entity_id = '{home}', latitude = 52.2, longitude = 5.1"))
        .await;
    common::set_photo(pool, w.shared, "latitude = -16.5, longitude = -179.9").await;
    let mut conn = pool.acquire().await.unwrap();

    let folders = query::folders(&mut conn, &mine(), anna).await.unwrap();
    let listed: Vec<_> =
        folders.iter().map(|f| (f.directory_id, f.folder.as_str(), f.count, f.newest_asset_id)).collect();
    assert_eq!(
        listed,
        vec![(w.directory, "anna", 1, Some(w.april)), (w.directory, "anna/2024", 2, Some(w.may_a))]
    );
    let shared = query::folders(&mut conn, &PhotoFilter::of(PhotoScope::Shared), anna).await.unwrap();
    assert_eq!(shared.len(), 2, "the same folder name in two directories is two folders");
    assert!(shared.iter().all(|folder| folder.folder == "family" && folder.count == 1));

    let places = query::places(&mut conn, &mine(), anna).await.unwrap();
    let listed: Vec<_> = places.iter().map(|p| (p.place_id, p.count, p.newest_asset_id)).collect();
    assert_eq!(listed, vec![(home, 2, Some(w.may_a)), (away, 1, Some(w.april))]);

    // Zoomed out the two photos at home are one marker, zoomed in they are two.
    let world = query::clusters(&mut conn, &mine(), 2, anna).await.unwrap();
    assert_eq!(world.len(), 2);
    assert_eq!((world[0].count, world[0].sample_asset_id), (2, Some(w.may_a)));
    assert!((world[0].latitude - 52.225).abs() < 1e-9 && (world[0].longitude - 5.175).abs() < 1e-9);
    assert_eq!((world[1].count, world[1].sample_asset_id), (1, Some(w.april)));
    let street = query::clusters(&mut conn, &mine(), 22, anna).await.unwrap();
    assert_eq!(street.len(), 3);
    assert!(street.iter().all(|cluster| cluster.count == 1));
    assert_eq!(query::clusters(&mut conn, &mine(), 99, anna).await.unwrap().len(), 3);

    // A map view: south, west, north, east.
    let mut view = PhotoFilter::of(PhotoScope::All);
    (view.south, view.west, view.north, view.east) = (Some(50.0), Some(3.0), Some(54.0), Some(8.0));
    let europe = query::all(&mut conn, &view, anna).await.unwrap();
    assert_eq!(europe.iter().map(|photo| photo.id).collect::<Vec<_>>(), vec![w.may_a, w.may_b]);
    // A view across the antimeridian has its west side east of its east side.
    (view.south, view.west, view.north, view.east) = (Some(-20.0), Some(170.0), Some(-10.0), Some(-170.0));
    let fiji = query::all(&mut conn, &view, anna).await.unwrap();
    assert_eq!(fiji.iter().map(|photo| photo.id).collect::<Vec<_>>(), vec![w.april, w.shared]);
    assert_eq!(query::clusters(&mut conn, &view, 1, anna).await.unwrap().len(), 2);
    // Three sides are no view.
    view.east = None;
    assert_eq!(query::all(&mut conn, &view, anna).await.unwrap().len(), 6);
    drop(conn);
    w.db.close().await;
}

#[tokio::test]
async fn the_rows_around_a_photo_are_found_by_key() {
    let Some(w) = World::create().await else { return };
    let pool = w.pool();
    let mut conn = pool.acquire().await.unwrap();

    assert_eq!(store::asset(&mut conn, w.may_a).await.unwrap().unwrap().kind, "LIVE");
    assert!(store::asset(&mut conn, Uuid::new_v4()).await.unwrap().is_none());
    let some = store::assets(&mut conn, &[w.april, Uuid::new_v4(), w.may_a]).await.unwrap();
    assert_eq!(some.iter().map(|photo| photo.id).collect::<Vec<_>>(), vec![w.april, w.may_a]);
    assert!(store::assets(&mut conn, &[]).await.unwrap().is_empty());

    // The albums a user owns or is a member of, newest first.
    let annas = common::photo_album(pool, w.anna, "Anna's").await;
    let visible = store::albums_visible_to(&mut conn, w.anna).await.unwrap();
    assert_eq!(visible.iter().map(|album| album.id).collect::<Vec<_>>(), vec![annas, w.album]);
    let visible = store::albums_visible_to(&mut conn, w.bob).await.unwrap();
    assert_eq!(visible.iter().map(|album| album.name.as_str()).collect::<Vec<_>>(), vec!["Trip"]);
    assert_eq!(store::album(&mut conn, annas).await.unwrap().unwrap().owner_user_entity_id, w.anna);

    // Counts and covers leave out the trash and the clips of live photos.
    common::album_photo(pool, w.album, w.clip, None).await;
    common::album_photo(pool, w.album, w.may_b, Some(w.anna)).await;
    let counts = store::count_by_album(&mut conn, &[w.album, annas]).await.unwrap();
    assert_eq!(counts.get(&w.album), Some(&2));
    assert_eq!(counts.get(&annas), None);
    assert_eq!(store::newest_asset_id(&mut conn, w.album).await.unwrap(), Some(w.may_b));
    assert_eq!(store::newest_asset_id(&mut conn, annas).await.unwrap(), None);

    let carol = common::user(pool, "carol").await;
    common::album_member(pool, w.album, carol, "MANAGER").await;
    let members = store::members(&mut conn, w.album).await.unwrap();
    assert_eq!(members.iter().map(|member| member.user_entity_id).collect::<Vec<_>>(), vec![w.anna, carol]);
    assert_eq!(store::members_of_albums(&mut conn, &[w.album, annas]).await.unwrap().len(), 2);
    assert_eq!(store::member(&mut conn, w.album, carol).await.unwrap().unwrap().role, "MANAGER");
    assert!(store::member(&mut conn, annas, carol).await.unwrap().is_none());

    assert!(store::album_link(&mut conn, w.album, w.may_b).await.unwrap().is_some());
    assert!(store::album_link(&mut conn, annas, w.may_b).await.unwrap().is_none());
    assert_eq!(store::album_links(&mut conn, w.album, &[w.may_b, w.april, w.clip]).await.unwrap().len(), 2);
    let links = store::album_links_of_asset(&mut conn, w.may_b).await.unwrap();
    assert_eq!(links.iter().map(|link| link.photo_album_entity_id).collect::<Vec<_>>(), vec![w.album]);

    common::favorite(pool, w.anna, w.may_b).await;
    assert_eq!(store::favorite_ids(&mut conn, w.anna, &[w.may_a, w.may_b]).await.unwrap(), vec![w.may_b]);
    assert!(store::favorite_ids(&mut conn, w.bob, &[w.may_a, w.may_b]).await.unwrap().is_empty());

    let roots = store::roots_of_directory(&mut conn, w.directory).await.unwrap();
    assert_eq!(
        roots.iter().map(|root| root.name.as_str()).collect::<Vec<_>>(),
        vec!["albums/Trip", "anna", "bob", "family"]
    );
    assert_eq!(store::count_in_root(&mut conn, roots[1].id).await.unwrap(), 5, "trash and clips count along");
    assert_eq!(store::root(&mut conn, roots[0].id).await.unwrap().unwrap().photo_album_entity_id, Some(w.album));
    let album_folders = store::roots_of_album(&mut conn, w.album).await.unwrap();
    assert_eq!(album_folders.iter().map(|root| root.id).collect::<Vec<_>>(), vec![roots[0].id]);
    drop(conn);
    w.db.close().await;
}
