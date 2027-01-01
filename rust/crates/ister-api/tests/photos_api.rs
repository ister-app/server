//! The photo queries, mutations and fields against the real schema: who sees which photo, and
//! what the albums, the trash and the favourites do.

mod common;

use chrono::{NaiveDateTime, Utc};
use common::{Api, admin, api, api_with, principal, user};
use ister_web::{Principal, Role};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const NONE: Vec<Uuid> = Vec::new();

/// Anna, Bob and an admin, a photo library on this node, and:
///
/// | photo | root | taken |
/// |---|---|---|
/// | `may_a` (HEIC), `may_b`, `april` | anna's own | May 2, May 1, April 30 2024 |
/// | `video` | anna's own, with a media file | March 3 2024 |
/// | `party` | `family`, shared with everybody, at a place | June 2023 |
/// | `secret` | bob's own | January 2024 |
/// | `loose` | a root nobody was given | 2020 |
struct World {
    api: Api,
    anna: Principal,
    bob: Principal,
    boss: Principal,
    anna_id: Uuid,
    bob_id: Uuid,
    library: Uuid,
    directory: Uuid,
    roots: Roots,
    may_a: Uuid,
    may_b: Uuid,
    april: Uuid,
    video: Uuid,
    media_file: Uuid,
    party: Uuid,
    secret: Uuid,
    loose: Uuid,
    place: Uuid,
}

struct Roots {
    anna: Uuid,
    bob: Uuid,
    family: Uuid,
    loose: Uuid,
}

async fn insert_node(pool: &PgPool, name: &str, url: &str) -> Uuid {
    sqlx::query_scalar(
        "insert into node_entity (id, date_created, date_updated, name, url) values ($1, now(), now(), $2, $3)
         returning id",
    )
    .bind(Uuid::new_v4())
    .bind(name)
    .bind(url)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn insert_library(pool: &PgPool, library_type: &str, name: &str) -> Uuid {
    sqlx::query_scalar(
        "insert into library_entity (id, date_created, date_updated, library_type, name)
         values ($1, now(), now(), $2, $3) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(library_type)
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn insert_directory(pool: &PgPool, name: &str, node: Option<Uuid>, library: Uuid) -> Uuid {
    sqlx::query_scalar(
        "insert into directory_entity (id, date_created, date_updated, node_entity_id, name, path, directory_type,
                                       library_entity_id, storage_kind, s3_connection, s3_bucket)
         values ($1, now(), now(), $2, $3, $4, 'LIBRARY', $5, $6, $7, $7) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(node)
    .bind(name)
    .bind(if node.is_some() { format!("/data/{name}") } else { format!("s3://bucket/{name}") })
    .bind(library)
    .bind(if node.is_some() { "LOCAL" } else { "S3" })
    .bind(node.is_none().then_some("bucket"))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn insert_root(pool: &PgPool, directory: Uuid, name: &str, owner: Option<Uuid>, all: bool, album: Option<Uuid>) -> Uuid {
    sqlx::query_scalar(
        "insert into photo_root_entity (id, date_created, date_updated, directory_entity_id, name,
                                        owner_user_entity_id, visible_to_all, photo_album_entity_id)
         values ($1, now(), now(), $2, $3, $4, $5, $6) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(directory)
    .bind(name)
    .bind(owner)
    .bind(all)
    .bind(album)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn insert_photo(pool: &PgPool, directory: Uuid, root: Uuid, folder: &str, file_name: &str, taken_at: &str) -> Uuid {
    sqlx::query_scalar(
        "insert into photo_asset_entity (id, date_created, date_updated, directory_entity_id, path,
                                         photo_root_entity_id, folder, file_name, kind, taken_at, size)
         values ($1, now(), now(), $2, $3, $4, $5, $6, 'IMAGE', $7, 1000) returning id",
    )
    .bind(Uuid::new_v4())
    .bind(directory)
    .bind(format!("/data/photos/{folder}/{file_name}"))
    .bind(root)
    .bind(folder)
    .bind(file_name)
    .bind(NaiveDateTime::parse_from_str(taken_at, "%Y-%m-%dT%H:%M:%S%.f").unwrap())
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Sets columns of a photo to values given as SQL text.
async fn set_photo(pool: &PgPool, id: Uuid, assignment: &str) {
    sqlx::query(sqlx::AssertSqlSafe(format!("update photo_asset_entity set {assignment} where id = $1")))
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

impl World {
    async fn create() -> Option<Self> {
        Self::on(api().await?).await
    }

    async fn on(api: Api) -> Option<Self> {
        let pool = api.db.pool.clone();
        let (anna, bob, boss) = (user("anna"), user("bob"), admin("boss"));
        let (anna_id, bob_id) = (api.user_id(&anna).await, api.user_id(&bob).await);
        api.user_id(&boss).await;
        let node = insert_node(&pool, "test-node", "http://node.test").await;
        let library = insert_library(&pool, "PHOTO", "Photos").await;
        let directory = insert_directory(&pool, "photos", Some(node), library).await;
        let roots = Roots {
            anna: insert_root(&pool, directory, "anna", Some(anna_id), false, None).await,
            bob: insert_root(&pool, directory, "bob", Some(bob_id), false, None).await,
            family: insert_root(&pool, directory, "family", None, true, None).await,
            loose: insert_root(&pool, directory, "", None, false, None).await,
        };
        let may_a = insert_photo(&pool, directory, roots.anna, "anna/2024", "IMG_0002.HEIC", "2024-05-02T09:00:00").await;
        let may_b = insert_photo(&pool, directory, roots.anna, "anna/2024", "IMG_0001.jpg", "2024-05-01T00:00:00.25").await;
        let april = insert_photo(&pool, directory, roots.anna, "anna", "done.jpg", "2024-04-30T23:59:59").await;
        let video = insert_photo(&pool, directory, roots.anna, "anna", "VID_0003.mp4", "2024-03-03T12:00:00").await;
        set_photo(&pool, video, "kind = 'VIDEO', duration_ms = 1500, size = 5000000000").await;
        let media_file: Uuid = sqlx::query_scalar(
            "insert into media_file_entity (id, date_created, date_updated, directory_entity_id, path, size,
                                            duration_in_milliseconds, photo_asset_entity_id)
             values ($1, now(), now(), $2, '/data/photos/anna/VID_0003.mp4', 1, 1500, $3) returning id",
        )
        .bind(Uuid::new_v4())
        .bind(directory)
        .bind(video)
        .fetch_one(&pool)
        .await
        .unwrap();
        let place: Uuid = sqlx::query_scalar(
            "insert into photo_place_entity (id, date_created, date_updated, name, country, country_code, latitude,
                                             longitude)
             values ($1, now(), now(), 'Hilversum', 'Nederland', 'NL', 52.22, 5.17) returning id",
        )
        .bind(Uuid::new_v4())
        .fetch_one(&pool)
        .await
        .unwrap();
        let party = insert_photo(&pool, directory, roots.family, "family", "party.jpg", "2023-06-10T18:00:00").await;
        set_photo(&pool, party, &format!("photo_place_entity_id = '{place}', latitude = 52.2, longitude = 5.1")).await;
        set_photo(&pool, party, &format!("uploaded_by_user_entity_id = '{bob_id}', preview_path = '/cache/p.jpg'")).await;
        let secret = insert_photo(&pool, directory, roots.bob, "bob", "secret.jpg", "2024-01-05T10:00:00").await;
        let loose = insert_photo(&pool, directory, roots.loose, "", "loose.jpg", "2020-01-01T10:00:00").await;
        Some(Self {
            api,
            anna,
            bob,
            boss,
            anna_id,
            bob_id,
            library,
            directory,
            roots,
            may_a,
            may_b,
            april,
            video,
            media_file,
            party,
            secret,
            loose,
            place,
        })
    }

    fn pool(&self) -> &PgPool {
        &self.api.db.pool
    }

    async fn ask(&self, query: &str, who: &Principal) -> Value {
        self.api.data(query, Some(who)).await
    }

    /// The ids a list query gives, in its order.
    async fn ids(&self, query: &str, who: &Principal) -> Vec<Uuid> {
        let data = self.ask(query, who).await;
        let list = data.as_object().unwrap().values().next().unwrap().as_array().unwrap().clone();
        list.iter().map(|photo| photo["id"].as_str().unwrap().parse().unwrap()).collect()
    }

    async fn sees(&self, who: &Principal, photo: Uuid) -> bool {
        let one = !self.ask(&format!("{{ photo(id: \"{photo}\") {{ id }} }}"), who).await["photo"].is_null();
        let recent = self.ids("{ recentPhotos(filter: {scope: ALL}) { id } }", who).await.contains(&photo);
        let mut timeline = false;
        let buckets = self.ask("{ photoTimelineBuckets(filter: {scope: ALL}) { month count } }", who).await;
        for bucket in buckets["photoTimelineBuckets"].as_array().unwrap() {
            let month = bucket["month"].as_str().unwrap();
            let photos =
                self.ids(&format!("{{ photoTimeline(filter: {{scope: ALL}}, month: \"{month}\") {{ id }} }}"), who).await;
            assert_eq!(photos.len() as i64, bucket["count"].as_i64().unwrap(), "{month}");
            timeline |= photos.contains(&photo);
        }
        assert!(one == recent && recent == timeline, "every way to a photo agrees: {one} {recent} {timeline}");
        one
    }

    async fn create_album(&self, who: &Principal, name: &str) -> Uuid {
        let created = self.ask(&format!("mutation {{ createPhotoAlbum(name: \"{name}\") {{ id }} }}"), who).await;
        created["createPhotoAlbum"]["id"].as_str().unwrap().parse().unwrap()
    }

    async fn add(&self, who: &Principal, album: Uuid, photos: &[Uuid]) -> i64 {
        let ids = json!(photos);
        let added = self.ask(&format!("mutation {{ addPhotosToAlbum(albumId: \"{album}\", photoIds: {ids}) }}"), who).await;
        added["addPhotosToAlbum"].as_i64().unwrap()
    }

    async fn set_member(&self, who: &Principal, album: Uuid, member: Uuid, role: &str) -> bool {
        let query = format!("mutation {{ setPhotoAlbumMember(albumId: \"{album}\", userId: \"{member}\", role: {role}) }}");
        self.ask(&query, who).await["setPhotoAlbumMember"].as_bool().unwrap()
    }

    async fn close(self) {
        self.api.db.close().await;
    }
}

#[tokio::test]
async fn a_photo_is_seen_by_its_owner_and_by_everybody_when_its_root_is_shared_but_not_by_the_admin() {
    let Some(w) = World::create().await else { return };
    let annas = [w.may_a, w.may_b, w.april, w.video];
    for photo in annas {
        assert!(w.sees(&w.anna, photo).await);
        assert!(!w.sees(&w.bob, photo).await);
        assert!(!w.sees(&w.boss, photo).await, "the admin role opens no photo");
    }
    assert!(w.sees(&w.bob, w.secret).await);
    assert!(!w.sees(&w.anna, w.secret).await && !w.sees(&w.boss, w.secret).await);
    for who in [&w.anna, &w.bob, &w.boss] {
        assert!(w.sees(who, w.party).await, "shared with everybody");
        assert!(!w.sees(who, w.loose).await, "a root nobody was given");
    }
    assert!(w.ask(&format!("{{ photo(id: \"{}\") {{ id }} }}", Uuid::new_v4()), &w.anna).await["photo"].is_null());

    // What is shared with everybody is shared with everybody who may see the library.
    sqlx::query("update library_entity set visible_to_all = false where id = $1").bind(w.library).execute(w.pool()).await.unwrap();
    w.api.app.library_access.invalidate_cache();
    assert!(!w.sees(&w.bob, w.party).await);
    assert!(w.sees(&w.bob, w.secret).await, "their own stays theirs");

    // Nobody gets in without the role of a user.
    let one = format!("{{ photo(id: \"{}\") {{ id }} }}", w.party);
    assert_eq!(w.api.refusal(&one, None).await, "UNAUTHORIZED");
    assert_eq!(w.api.refusal(&one, Some(&principal("n", &[Role::Node]))).await, "FORBIDDEN");
    assert_eq!(w.api.refusal("{ photoRoots { id } }", Some(&w.anna)).await, "FORBIDDEN");
    assert_eq!(w.api.refusal("{ photoAlbums { id } }", Some(&principal("n", &[Role::Node]))).await, "FORBIDDEN");
    assert_eq!(w.api.refusal("mutation { trashPhotos(ids: []) }", None).await, "UNAUTHORIZED");
    w.close().await;
}

#[tokio::test]
async fn the_lists_tell_nothing_of_a_photo_somebody_may_not_see() {
    let Some(w) = World::create().await else { return };
    set_photo(w.pool(), w.may_a, &format!("photo_place_entity_id = '{}', latitude = 10, longitude = 10", w.place)).await;
    let said = w
        .ask(
            "{ shared: photoFolders(scope: SHARED) { path count cover { fileName } }
               mine: photoFolders { path count }
               photoTimelineBuckets(filter: {scope: ALL}) { month count }
               photoMapClusters(filter: {scope: ALL}, zoom: 3) { count sample { fileName } }
               photoPlaces(filter: {scope: ALL}) { count cover { fileName } }
               photoAlbums { name } }",
            &w.bob,
        )
        .await
        .to_string();
    assert!(!said.contains("anna") && !said.contains("2024-05") && !said.contains("IMG_"), "{said}");
    assert!(said.contains("party.jpg") && said.contains("\"bob\""), "{said}");

    // Nor can they change it: it looks like a photo that is not there.
    let one = w.may_a;
    assert_eq!(w.ask(&format!("mutation {{ trashPhotos(ids: [\"{one}\"]) }}"), &w.bob).await["trashPhotos"], json!([]));
    assert_eq!(w.ask(&format!("mutation {{ trashPhotos(ids: [\"{one}\"]) }}"), &w.boss).await["trashPhotos"], json!([]));
    let marked = w.ask(&format!("mutation {{ setPhotoFavorite(ids: [\"{one}\"], favorite: true) }}"), &w.bob).await;
    assert_eq!(marked["setPhotoFavorite"], 0);
    assert!(w.sees(&w.anna, one).await);
    w.close().await;
}

#[tokio::test]
async fn what_is_known_of_a_photo() {
    let Some(w) = World::create().await else { return };
    let fields = "id kind takenAt takenAtOffsetMinutes width height durationMs blurHash favorite fileName folder
                  sizeBytes mimeType latitude longitude place { id name state country countryCode latitude longitude }
                  nodeUrl mediaFileId hasPreview browserDecodable trashedAt canDelete uploadedBy { id name }
                  albums { id }";
    let photo = w.ask(&format!("{{ photo(id: \"{}\") {{ {fields} }} }}", w.party), &w.anna).await["photo"].clone();
    assert_eq!(
        photo,
        json!({
            "id": w.party.to_string(), "kind": "IMAGE", "takenAt": "2023-06-10T18:00:00", "takenAtOffsetMinutes": null,
            "width": null, "height": null, "durationMs": null, "blurHash": null, "favorite": false,
            "fileName": "party.jpg", "folder": "family", "sizeBytes": 1000.0, "mimeType": null,
            "latitude": 52.2, "longitude": 5.1,
            "place": {"id": w.place.to_string(), "name": "Hilversum", "state": null, "country": "Nederland",
                      "countryCode": "NL", "latitude": 52.22, "longitude": 5.17},
            "nodeUrl": "http://node.test", "mediaFileId": null, "hasPreview": true, "browserDecodable": true,
            "trashedAt": null, "canDelete": false,
            "uploadedBy": {"id": w.bob_id.to_string(), "name": "Name of bob"},
            "albums": [],
        })
    );

    // A page of photos: each field is asked once for all of them.
    let page = w.ask(&format!("{{ recentPhotos {{ {fields} }} }}"), &w.anna).await["recentPhotos"].clone();
    let by_name = |name: &str| page.as_array().unwrap().iter().find(|photo| photo["fileName"] == name).unwrap().clone();
    let video = by_name("VID_0003.mp4");
    assert_eq!(video["kind"], "VIDEO");
    assert_eq!(video["mediaFileId"], w.media_file.to_string());
    assert_eq!(video["durationMs"].to_string(), "1500.0");
    assert_eq!(video["sizeBytes"].to_string(), "5000000000.0");
    assert_eq!((&video["canDelete"], &video["hasPreview"], &video["uploadedBy"]), (&json!(true), &json!(false), &Value::Null));
    assert_eq!(video["nodeUrl"], "http://node.test");
    assert_eq!(by_name("IMG_0001.jpg")["takenAt"], "2024-05-01T00:00:00.25");
    assert_eq!(by_name("IMG_0002.HEIC")["browserDecodable"], false);
    assert_eq!(by_name("IMG_0002.HEIC")["mediaFileId"], Value::Null);
    assert_eq!(page.as_array().unwrap().len(), 4);

    // In a root that is shared with everybody only an admin takes a photo away.
    let party = format!("{{ photo(id: \"{}\") {{ canDelete }} }}", w.party);
    assert_eq!(w.ask(&party, &w.boss).await["photo"]["canDelete"], true);
    assert_eq!(w.ask(&party, &w.bob).await["photo"]["canDelete"], false);
    w.close().await;
}

#[tokio::test]
async fn a_filter_picks_the_pool_and_narrows_it() {
    let Some(w) = World::create().await else { return };
    let mine = vec![w.may_a, w.may_b, w.april, w.video];
    // No filter, and a filter without a scope, are the caller's own photos, newest first.
    assert_eq!(w.ids("{ recentPhotos { id } }", &w.anna).await, mine);
    assert_eq!(w.ids("{ recentPhotos(filter: {}) { id } }", &w.anna).await, mine);
    assert_eq!(w.ids("{ recentPhotos(filter: {scope: SHARED}) { id } }", &w.anna).await, vec![w.party]);
    assert_eq!(w.ids("{ recentPhotos(filter: {scope: ALL}) { id } }", &w.boss).await, vec![w.party]);
    assert_eq!(w.ids("{ recentPhotos(filter: {scope: TRASH}) { id } }", &w.anna).await, NONE);

    // The shelf: 30 unless asked, never fewer than one.
    assert_eq!(w.ids("{ recentPhotos(limit: 2) { id } }", &w.anna).await, mine[..2]);
    assert_eq!(w.ids("{ recentPhotos(limit: 0) { id } }", &w.anna).await, mine[..1]);
    assert_eq!(w.ids("{ recentPhotos(limit: 100000) { id } }", &w.anna).await, mine);

    // The timeline is months.
    let buckets = w.ask("{ photoTimelineBuckets { month count } }", &w.anna).await;
    assert_eq!(
        buckets["photoTimelineBuckets"],
        json!([{"month": "2024-05", "count": 2}, {"month": "2024-04", "count": 1}, {"month": "2024-03", "count": 1}])
    );
    assert_eq!(w.ids("{ photoTimeline(month: \"2024-05\") { id } }", &w.anna).await, mine[..2]);
    assert_eq!(w.ids("{ photoTimeline(month: \"2024-05\") { id } }", &w.bob).await, NONE);
    for month in ["May", "2024-13", ""] {
        let answer = w.api.run(&format!("{{ photoTimeline(month: \"{month}\") {{ id }} }}"), Some(&w.anna)).await;
        assert_eq!(answer["errors"][0]["message"], "A month is written as 2024-05");
        assert_eq!(answer["errors"][0]["extensions"]["classification"], "BAD_REQUEST");
    }

    // Every other field narrows.
    assert_eq!(w.ids("{ recentPhotos(filter: {fileName: \"img_\"}) { id } }", &w.anna).await, mine[..2]);
    assert_eq!(w.ids("{ recentPhotos(filter: {kind: VIDEO}) { id } }", &w.anna).await, vec![w.video]);
    assert_eq!(w.ids("{ recentPhotos(filter: {folder: \"anna\"}) { id } }", &w.anna).await, vec![w.april, w.video]);
    let between = "{ recentPhotos(filter: {from: \"2024-04-30T00:00\", to: \"2024-05-02T09:00:00\"}) { id } }";
    assert_eq!(w.ids(between, &w.anna).await, vec![w.may_b, w.april]);
    let directory = format!("{{ recentPhotos(filter: {{directoryId: \"{}\"}}) {{ id }} }}", w.directory);
    assert_eq!(w.ids(&directory, &w.anna).await, mine);
    let elsewhere = format!("{{ recentPhotos(filter: {{directoryId: \"{}\"}}) {{ id }} }}", Uuid::new_v4());
    assert_eq!(w.ids(&elsewhere, &w.anna).await, NONE);
    let place = format!("{{ recentPhotos(filter: {{scope: ALL, placeId: \"{}\"}}) {{ id }} }}", w.place);
    assert_eq!(w.ids(&place, &w.anna).await, vec![w.party]);
    let here = "{ recentPhotos(filter: {scope: ALL, south: 52, west: 5, north: 53, east: 6}) { id } }";
    assert_eq!(w.ids(here, &w.anna).await, vec![w.party]);
    let there = "{ recentPhotos(filter: {scope: ALL, south: 10, west: 5, north: 11, east: 6}) { id } }";
    assert_eq!(w.ids(there, &w.anna).await, NONE);
    let answer = w.api.run("{ recentPhotos(filter: {from: \"yesterday\"}) { id } }", Some(&w.anna)).await;
    assert_eq!(answer["errors"][0]["extensions"]["classification"], "BAD_REQUEST");
    w.close().await;
}

#[tokio::test]
async fn an_album_is_listed_for_its_owner_and_members_only() {
    let Some(w) = World::create().await else { return };
    let album = w.create_album(&w.anna, "  Trip ").await;
    assert_eq!(w.add(&w.anna, album, &[w.may_a, w.may_b, w.secret]).await, 2, "only what the caller can see");
    assert_eq!(w.add(&w.anna, album, &[w.may_a]).await, 0);

    let by_id = format!("{{ recentPhotos(filter: {{albumId: \"{album}\"}}) {{ id }} }}");
    let by_scope = format!("{{ recentPhotos(filter: {{scope: ALBUM, albumId: \"{album}\"}}) {{ id }} }}");
    assert_eq!(w.ids(&by_id, &w.anna).await, vec![w.may_a, w.may_b], "an album id alone selects the album");
    assert_eq!(w.ids(&by_scope, &w.anna).await, vec![w.may_a, w.may_b]);
    // Another scope does not look at the album id.
    let other = format!("{{ recentPhotos(filter: {{scope: SHARED, albumId: \"{album}\"}}) {{ id }} }}");
    assert_eq!(w.ids(&other, &w.anna).await, vec![w.party]);
    assert_eq!(w.ids("{ recentPhotos(filter: {scope: ALBUM}) { id } }", &w.anna).await, NONE);

    // Somebody who is not in the album gets nothing from any list, the admin included.
    for stranger in [&w.bob, &w.boss] {
        let filter = format!("filter: {{albumId: \"{album}\"}}");
        let lists = w
            .ask(
                &format!(
                    "{{ photoTimelineBuckets({filter}) {{ month }} photoTimeline({filter}, month: \"2024-05\") {{ id }}
                        recentPhotos({filter}) {{ id }} photoPlaces({filter}) {{ count }}
                        photoMapClusters({filter}, zoom: 2) {{ count }} photoAlbum(id: \"{album}\") {{ id }}
                        photoAlbums {{ id }} }}"
                ),
                stranger,
            )
            .await;
        for (name, value) in lists.as_object().unwrap() {
            assert!(value.is_null() || value == &json!([]), "{name}: {value}");
        }
        assert!(!w.sees(stranger, w.may_a).await);
        assert_eq!(w.add(stranger, album, &[w.party]).await, 0);
    }
    let unknown = format!("{{ photoAlbum(id: \"{}\") {{ id }} }}", Uuid::new_v4());
    assert!(w.ask(&unknown, &w.anna).await["photoAlbum"].is_null());

    // A member sees the album and, through it, its photos.
    assert!(w.set_member(&w.anna, album, w.bob_id, "VIEWER").await);
    assert!(!w.set_member(&w.anna, album, w.anna_id, "VIEWER").await, "the owner is no member");
    assert!(!w.set_member(&w.bob, album, w.bob_id, "MANAGER").await, "a viewer manages nothing");
    assert!(w.sees(&w.bob, w.may_a).await);
    assert!(!w.sees(&w.bob, w.april).await);
    assert!(!w.sees(&w.boss, w.may_a).await);
    assert_eq!(w.ids(&by_scope, &w.bob).await, vec![w.may_a, w.may_b]);
    let view = "id name owner { id name } isOwner role canContribute canManage photoCount cover { id }
                members { user { id name } role } createdAt";
    let theirs = w.ask(&format!("{{ photoAlbum(id: \"{album}\") {{ {view} }} }}"), &w.bob).await["photoAlbum"].clone();
    let created_at = theirs["createdAt"].as_str().unwrap().to_string();
    assert!(created_at.ends_with('Z') && created_at.parse::<chrono::DateTime<Utc>>().is_ok(), "{created_at}");
    let bob_json = json!({"id": w.bob_id.to_string(), "name": "Name of bob"});
    assert_eq!(
        theirs,
        json!({
            "id": album.to_string(), "name": "Trip",
            "owner": {"id": w.anna_id.to_string(), "name": "Name of anna"},
            "isOwner": false, "role": "VIEWER", "canContribute": false, "canManage": false, "photoCount": 2,
            "cover": {"id": w.may_a.to_string()},
            "members": [{"user": bob_json, "role": "VIEWER"}],
            "createdAt": created_at,
        })
    );
    let own = w.ask(&format!("{{ photoAlbums {{ {view} }} }}"), &w.anna).await["photoAlbums"].clone();
    assert_eq!(own.as_array().unwrap().len(), 1);
    assert_eq!(
        (&own[0]["isOwner"], &own[0]["role"], &own[0]["canContribute"], &own[0]["canManage"]),
        (&json!(true), &Value::Null, &json!(true), &json!(true))
    );
    assert_eq!(w.ask("{ photoAlbums { id } }", &w.bob).await["photoAlbums"], json!([{"id": album.to_string()}]));

    // A viewer adds nothing; a contributor adds, and takes back what they added.
    assert_eq!(w.add(&w.bob, album, &[w.secret]).await, 0);
    assert!(w.set_member(&w.anna, album, w.bob_id, "CONTRIBUTOR").await);
    assert_eq!(w.add(&w.bob, album, &[w.secret]).await, 1);
    assert!(w.sees(&w.anna, w.secret).await);
    let remove = |photo: Uuid| format!("mutation {{ removePhotosFromAlbum(albumId: \"{album}\", photoIds: [\"{photo}\"]) }}");
    assert_eq!(w.ask(&remove(w.may_b), &w.bob).await["removePhotosFromAlbum"], 0, "not theirs to take out");
    assert_eq!(w.ask(&remove(w.secret), &w.anna).await["removePhotosFromAlbum"], 1);
    assert!(!w.sees(&w.anna, w.secret).await);

    // The photo knows the caller's albums it is in, and only those.
    let albums_of = format!("{{ photo(id: \"{}\") {{ albums {{ id name role }} }} }}", w.may_a);
    let seen = json!([{"id": album.to_string(), "name": "Trip", "role": "CONTRIBUTOR"}]);
    assert_eq!(w.ask(&albums_of, &w.bob).await["photo"]["albums"], seen);
    let bobs_own = w.create_album(&w.bob, "Mine").await;
    assert_eq!(w.add(&w.bob, bobs_own, &[w.may_a, w.secret]).await, 2);
    let names = w.ask("{ recentPhotos { fileName albums { name } } }", &w.anna).await["recentPhotos"].clone();
    assert_eq!(names[0], json!({"fileName": "IMG_0002.HEIC", "albums": [{"name": "Trip"}]}));
    assert_eq!(names[2], json!({"fileName": "done.jpg", "albums": []}));
    let both = w.ask(&albums_of, &w.bob).await["photo"]["albums"].clone();
    assert_eq!(both.as_array().unwrap().iter().map(|album| &album["name"]).collect::<Vec<_>>(), ["Mine", "Trip"]);

    // The cover: the one picked, as long as it is in the album and not in the trash.
    let cover = |photo: String| format!("mutation {{ setPhotoAlbumCover(id: \"{album}\", photoId: {photo}) {{ cover {{ id }} }} }}");
    let picked = w.ask(&cover(format!("\"{}\"", w.may_b)), &w.anna).await;
    assert_eq!(picked["setPhotoAlbumCover"]["cover"]["id"], w.may_b.to_string());
    assert!(w.ask(&cover(format!("\"{}\"", w.may_a)), &w.bob).await["setPhotoAlbumCover"].is_null(), "no manager");
    set_photo(w.pool(), w.may_b, "trashed_at = now()").await;
    let trashed = w.ask(&format!("{{ photoAlbum(id: \"{album}\") {{ photoCount cover {{ id }} }} }}"), &w.anna).await;
    assert_eq!(trashed["photoAlbum"], json!({"photoCount": 1, "cover": null}));
    let back = w.ask(&cover("null".to_string()), &w.anna).await;
    assert_eq!(back["setPhotoAlbumCover"]["cover"]["id"], w.may_a.to_string(), "the newest that is left");

    // Renaming is for who manages; leaving for a member; deleting for the owner.
    let rename = format!("mutation {{ renamePhotoAlbum(id: \"{album}\", name: \"Journey\") {{ name }} }}");
    assert!(w.ask(&rename, &w.bob).await["renamePhotoAlbum"].is_null());
    assert_eq!(w.ask(&rename, &w.anna).await["renamePhotoAlbum"]["name"], "Journey");
    let blank = w.api.run("mutation { createPhotoAlbum(name: \"  \") { id } }", Some(&w.anna)).await;
    assert_eq!(blank["errors"][0]["message"], "An album needs a name");
    assert_eq!(blank["errors"][0]["extensions"]["classification"], "BAD_REQUEST");
    let leave = format!("mutation {{ leavePhotoAlbum(albumId: \"{album}\") }}");
    assert_eq!(w.ask(&leave, &w.bob).await["leavePhotoAlbum"], true);
    assert_eq!(w.ask(&leave, &w.bob).await["leavePhotoAlbum"], false);
    assert_eq!(w.ids(&by_scope, &w.bob).await, NONE);
    let delete = format!("mutation {{ deletePhotoAlbum(id: \"{album}\") }}");
    assert_eq!(w.ask(&delete, &w.bob).await["deletePhotoAlbum"], false);
    assert_eq!(w.ask(&delete, &w.boss).await["deletePhotoAlbum"], false);
    assert_eq!(w.ask(&delete, &w.anna).await["deletePhotoAlbum"], true);
    assert!(w.sees(&w.anna, w.may_a).await, "a photo that was only referenced stays");
    w.close().await;
}

#[tokio::test]
async fn members_are_listed_in_the_order_they_joined_and_a_manager_manages() {
    let Some(w) = World::create().await else { return };
    let carol = user("carol");
    let carol_id = w.api.user_id(&carol).await;
    let album = w.create_album(&w.anna, "Trip").await;
    assert!(w.set_member(&w.anna, album, carol_id, "MANAGER").await);
    assert!(w.set_member(&carol, album, w.bob_id, "CONTRIBUTOR").await);
    assert!(!w.set_member(&carol, album, Uuid::new_v4(), "VIEWER").await, "nobody to add");
    let fields = "role canContribute canManage photoCount cover { id } members { user { name } role }";
    let view = format!("{{ photoAlbum(id: \"{album}\") {{ {fields} }} }}");
    assert_eq!(
        w.ask(&view, &carol).await["photoAlbum"],
        json!({
            "role": "MANAGER", "canContribute": true, "canManage": true, "photoCount": 0, "cover": null,
            "members": [{"user": {"name": "Name of carol"}, "role": "MANAGER"},
                        {"user": {"name": "Name of bob"}, "role": "CONTRIBUTOR"}],
        })
    );
    // Without a role the member is taken out.
    let out = format!("mutation {{ setPhotoAlbumMember(albumId: \"{album}\", userId: \"{}\") }}", w.bob_id);
    assert_eq!(w.ask(&out, &carol).await["setPhotoAlbumMember"], true);
    assert_eq!(w.ask(&out, &carol).await["setPhotoAlbumMember"], false);
    assert!(w.ask(&format!("{{ photoAlbum(id: \"{album}\") {{ id }} }}"), &w.bob).await["photoAlbum"].is_null());
    w.close().await;
}

#[tokio::test]
async fn the_trash_and_the_favourites_are_marks() {
    let Some(w) = World::create().await else { return };
    let photo = w.may_b;
    let favorite = |on: bool| format!("mutation {{ setPhotoFavorite(ids: [\"{photo}\"], favorite: {on}) }}");
    assert_eq!(w.ask(&favorite(true), &w.anna).await["setPhotoFavorite"], 1);
    assert_eq!(w.ids("{ recentPhotos(filter: {favorite: true}) { id } }", &w.anna).await, vec![photo]);
    let marks = w.ask("{ photoTimeline(month: \"2024-05\") { favorite } }", &w.anna).await;
    assert_eq!(marks["photoTimeline"], json!([{"favorite": false}, {"favorite": true}]));
    assert_eq!(w.ask(&favorite(false), &w.anna).await["setPhotoFavorite"], 1);
    assert_eq!(w.ids("{ recentPhotos(filter: {favorite: true}) { id } }", &w.anna).await, NONE);
    // A favourite is the user's own: a photo everybody sees is marked for one of them.
    let shared = format!("mutation {{ setPhotoFavorite(ids: [\"{}\"], favorite: true) }}", w.party);
    assert_eq!(w.ask(&shared, &w.bob).await["setPhotoFavorite"], 1);
    let party = format!("{{ photo(id: \"{}\") {{ favorite }} }}", w.party);
    assert_eq!(w.ask(&party, &w.bob).await["photo"]["favorite"], true);
    assert_eq!(w.ask(&party, &w.anna).await["photo"]["favorite"], false);

    let trash = format!("mutation {{ trashPhotos(ids: [\"{photo}\", \"{}\", \"{}\"]) }}", w.secret, w.party);
    assert_eq!(w.ask(&trash, &w.anna).await["trashPhotos"], json!([photo.to_string()]), "only what is theirs to delete");
    assert!(!w.ids("{ recentPhotos { id } }", &w.anna).await.contains(&photo));
    assert_eq!(w.ids("{ recentPhotos(filter: {scope: TRASH}) { id } }", &w.anna).await, vec![photo]);
    let in_trash = w.ask("{ recentPhotos(filter: {scope: TRASH}) { trashedAt canDelete } }", &w.anna).await;
    let trashed_at = in_trash["recentPhotos"][0]["trashedAt"].as_str().unwrap();
    assert!(trashed_at.ends_with('Z') && trashed_at.parse::<chrono::DateTime<Utc>>().is_ok(), "{trashed_at}");
    assert_eq!(w.ids("{ recentPhotos(filter: {scope: TRASH}) { id } }", &w.bob).await, NONE);

    let restore = format!("mutation {{ restorePhotos(ids: [\"{photo}\"]) }}");
    assert_eq!(w.ask(&restore, &w.bob).await["restorePhotos"], json!([]));
    assert_eq!(w.ask(&restore, &w.boss).await["restorePhotos"], json!([]));
    assert_eq!(w.ask(&restore, &w.anna).await["restorePhotos"], json!([photo.to_string()]));
    assert!(w.ids("{ recentPhotos { id } }", &w.anna).await.contains(&photo));

    // Emptying the trash asks for the files to be removed; the rows and the files are still there.
    let both = format!("mutation {{ trashPhotos(ids: [\"{photo}\", \"{}\"]) }}", w.april);
    assert_eq!(w.ask(&both, &w.anna).await["trashPhotos"].as_array().unwrap().len(), 2);
    let purge_one = format!("mutation {{ purgePhotos(ids: [\"{photo}\"]) }}");
    assert_eq!(w.ask(&purge_one, &w.bob).await["purgePhotos"], 0);
    assert_eq!(w.ask(&purge_one, &w.anna).await["purgePhotos"], 1);
    assert_eq!(w.ask(&restore, &w.anna).await["restorePhotos"], json!([]), "what is to be purged stays in the trash");
    assert_eq!(w.ask("mutation { purgePhotos }", &w.anna).await["purgePhotos"], 1, "the rest of the caller's trash");
    assert_eq!(w.ids("{ recentPhotos(filter: {scope: TRASH}) { id } }", &w.anna).await, NONE);
    let left: Vec<(Uuid, bool, bool)> = sqlx::query_as(
        "select id, trashed_at is not null, purge_requested from photo_asset_entity where id = any($1) order by taken_at desc",
    )
    .bind(vec![photo, w.april])
    .fetch_all(w.pool())
    .await
    .unwrap();
    assert_eq!(left, vec![(photo, true, true), (w.april, true, true)]);
    w.close().await;
}

#[tokio::test]
async fn folders_places_and_the_map() {
    let Some(w) = World::create().await else { return };
    let folders = w.ask("{ photoFolders { directoryId path count cover { id } } }", &w.anna).await;
    let directory = w.directory.to_string();
    assert_eq!(
        folders["photoFolders"],
        json!([
            {"directoryId": directory, "path": "anna", "count": 2, "cover": {"id": w.april.to_string()}},
            {"directoryId": directory, "path": "anna/2024", "count": 2, "cover": {"id": w.may_a.to_string()}},
        ])
    );
    let shared = json!([{"path": "family", "count": 1}]);
    assert_eq!(w.ask("{ photoFolders(scope: SHARED) { path count } }", &w.boss).await["photoFolders"], shared);
    // Folders are the caller's own or the shared ones; any other scope is the caller's own.
    for scope in ["MINE", "ALL", "TRASH", "ALBUM"] {
        let own = w.ask(&format!("{{ photoFolders(scope: {scope}) {{ path }} }}"), &w.bob).await;
        assert_eq!(own["photoFolders"], json!([{"path": "bob"}]), "{scope}");
    }

    set_photo(w.pool(), w.may_a, &format!("photo_place_entity_id = '{}', latitude = 52.21, longitude = 5.11", w.place)).await;
    set_photo(w.pool(), w.april, "latitude = -33.9, longitude = 151.2").await;
    let places = "{ photoPlaces(filter: {scope: ALL}) { place { id name countryCode } count cover { id } } }";
    let hilversum = json!({"id": w.place.to_string(), "name": "Hilversum", "countryCode": "NL"});
    assert_eq!(
        w.ask(places, &w.anna).await["photoPlaces"],
        json!([{"place": hilversum, "count": 2, "cover": {"id": w.may_a.to_string()}}])
    );
    assert_eq!(
        w.ask(places, &w.bob).await["photoPlaces"],
        json!([{"place": hilversum, "count": 1, "cover": {"id": w.party.to_string()}}])
    );
    assert_eq!(w.ask("{ photoPlaces { count } }", &w.bob).await["photoPlaces"], json!([]));

    let clusters = "{ photoMapClusters(filter: {scope: ALL}, zoom: 3) { latitude longitude count sample { id } } }";
    let markers = w.ask(clusters, &w.anna).await["photoMapClusters"].clone();
    assert_eq!(markers.as_array().unwrap().len(), 2);
    assert_eq!((&markers[0]["count"], &markers[0]["sample"]["id"]), (&json!(2), &json!(w.may_a.to_string())));
    assert!((markers[0]["latitude"].as_f64().unwrap() - 52.205).abs() < 1e-9);
    assert_eq!(markers[1], json!({"latitude": -33.9, "longitude": 151.2, "count": 1, "sample": {"id": w.april.to_string()}}));
    let in_view = "{ photoMapClusters(filter: {scope: ALL, south: 50, west: 0, north: 60, east: 10}, zoom: 18) { count } }";
    assert_eq!(w.ask(in_view, &w.bob).await["photoMapClusters"], json!([{"count": 1}]));
    w.close().await;
}

#[tokio::test]
async fn the_admin_hands_out_the_roots_without_seeing_into_them() {
    let Some(w) = World::create().await else { return };
    let album = w.create_album(&w.bob, "Trip").await;
    let album_root = insert_root(w.pool(), w.directory, "albums/Trip", None, false, Some(album)).await;
    let fields = "id name directory { id name } owner { id name } visibleToAll albumName photoCount";
    let roots = w.ask(&format!("{{ photoRoots {{ {fields} }} }}"), &w.boss).await["photoRoots"].clone();
    let directory = json!({"id": w.directory.to_string(), "name": "photos"});
    let anna_json = json!({"id": w.anna_id.to_string(), "name": "Name of anna"});
    let bob_json = json!({"id": w.bob_id.to_string(), "name": "Name of bob"});
    let row = |id: Uuid, name: &str, owner: Value, all: bool, album: Value, count: i32| {
        json!({"id": id.to_string(), "name": name, "directory": directory, "owner": owner, "visibleToAll": all,
               "albumName": album, "photoCount": count})
    };
    assert_eq!(
        roots,
        json!([
            row(w.roots.loose, "", Value::Null, false, Value::Null, 1),
            row(album_root, "albums/Trip", Value::Null, false, json!("Trip"), 0),
            row(w.roots.anna, "anna", anna_json.clone(), false, Value::Null, 4),
            row(w.roots.bob, "bob", bob_json.clone(), false, Value::Null, 1),
            row(w.roots.family, "family", Value::Null, true, Value::Null, 1),
        ])
    );

    let assign = |root: Uuid, arguments: &str| format!("mutation {{ setPhotoRootOwner(rootId: \"{root}\"{arguments}) {{ {fields} }} }}");
    // Nothing more said: nobody's, and not shared.
    let cleared = w.ask(&assign(w.roots.family, ""), &w.boss).await["setPhotoRootOwner"].clone();
    assert_eq!(cleared, row(w.roots.family, "family", Value::Null, false, Value::Null, 1));
    assert!(!w.sees(&w.bob, w.party).await);
    let shared = w.ask(&assign(w.roots.family, ", visibleToAll: true"), &w.boss).await["setPhotoRootOwner"].clone();
    assert_eq!(shared["visibleToAll"], true);
    // An owner wins over "everybody".
    let given = format!(", userId: \"{}\", visibleToAll: true", w.bob_id);
    let owned = w.ask(&assign(w.roots.loose, &given), &w.boss).await["setPhotoRootOwner"].clone();
    assert_eq!(owned, row(w.roots.loose, "", bob_json, false, Value::Null, 1));
    assert!(w.sees(&w.bob, w.loose).await);
    assert!(!w.sees(&w.boss, w.loose).await && !w.sees(&w.anna, w.loose).await);

    let refused = w.api.run(&assign(album_root, ""), Some(&w.boss)).await;
    assert_eq!(refused["errors"][0]["message"], "An album folder cannot be assigned");
    assert_eq!(refused["errors"][0]["extensions"]["classification"], "BAD_REQUEST");
    let unknown_user = format!(", userId: \"{}\"", Uuid::new_v4());
    let missing = w.api.run(&assign(w.roots.anna, &unknown_user), Some(&w.boss)).await;
    assert_eq!(missing["errors"][0]["message"], "Not found");
    assert_eq!(w.api.refusal(&assign(Uuid::new_v4(), ""), Some(&w.boss)).await, "NOT_FOUND");
    assert_eq!(w.api.refusal(&assign(w.roots.anna, ""), Some(&w.anna)).await, "FORBIDDEN");
    assert!(w.sees(&w.anna, w.may_a).await, "what was refused changed nothing");
    w.close().await;
}

#[tokio::test]
async fn in_the_folder_of_an_album_the_uploader_and_whoever_manages_it_may_delete() {
    let Some(w) = World::create().await else { return };
    let album = w.create_album(&w.bob, "Trip").await;
    let folder = insert_root(w.pool(), w.directory, "albums/Trip", None, false, Some(album)).await;
    let annas = insert_photo(w.pool(), w.directory, folder, "albums/Trip", "a.jpg", "2025-02-02T10:00:00").await;
    let bobs = insert_photo(w.pool(), w.directory, folder, "albums/Trip", "b.jpg", "2025-02-01T10:00:00").await;
    set_photo(w.pool(), annas, &format!("uploaded_by_user_entity_id = '{}'", w.anna_id)).await;
    set_photo(w.pool(), bobs, &format!("uploaded_by_user_entity_id = '{}'", w.bob_id)).await;
    for photo in [annas, bobs] {
        sqlx::query(
            "insert into photo_album_asset_entity (id, date_created, date_updated, photo_album_entity_id,
                                                   photo_asset_entity_id)
             values (gen_random_uuid(), now(), now(), $1, $2)",
        )
        .bind(album)
        .bind(photo)
        .execute(w.pool())
        .await
        .unwrap();
    }
    assert!(w.set_member(&w.bob, album, w.anna_id, "CONTRIBUTOR").await);
    let page = format!("{{ recentPhotos(filter: {{albumId: \"{album}\"}}) {{ fileName canDelete }} }}");
    let answers = |data: Value| {
        let list = data["recentPhotos"].as_array().unwrap().clone();
        list.iter().map(|photo| photo["canDelete"].as_bool().unwrap()).collect::<Vec<_>>()
    };
    assert_eq!(answers(w.ask(&page, &w.anna).await), [true, false], "a contributor: only what they uploaded");
    assert_eq!(answers(w.ask(&page, &w.bob).await), [true, true], "the owner of the album");
    assert_eq!(w.ask(&page, &w.boss).await["recentPhotos"], json!([]));
    w.close().await;
}

#[tokio::test]
async fn without_a_photo_library_there_is_nothing_to_offer() {
    let Some(api) = api().await else { return };
    let config = "{ photoConfig { available uploadNodeUrl mapTileUrl mapAttribution placesEnabled trashRetentionDays } }";
    assert_eq!(
        api.data(config, Some(&user("anna"))).await["photoConfig"],
        json!({"available": false, "uploadNodeUrl": null, "mapTileUrl": null, "mapAttribution": null,
               "placesEnabled": false, "trashRetentionDays": 30})
    );
    assert_eq!(api.refusal(config, None).await, "UNAUTHORIZED");
    assert_eq!(api.data("{ photoRoots { id } }", Some(&admin("boss"))).await["photoRoots"], json!([]));
    assert_eq!(api.data("{ photoAlbums { id } }", Some(&user("anna"))).await["photoAlbums"], json!([]));
    api.db.close().await;
}

#[tokio::test]
async fn the_configuration_names_the_map_the_geocoder_and_where_uploads_go() {
    let Some(api) = api_with(|config| {
        config.set("app.ister.photos.map.tile-url", "https://tiles.example/{z}/{x}/{y}.png");
        config.set("app.ister.photos.map.attribution", "(c) Example");
        config.set("app.ister.photos.geocoder.url", "https://geo.example");
        config.set("app.ister.photos.trash-retention", "7d");
        config.set("app.ister.photos.upload-directory", " s3-photos ");
    })
    .await
    else {
        return;
    };
    let Some(w) = World::on(api).await else { return };
    let pool = w.pool().clone();
    let config = "{ photoConfig { available uploadNodeUrl mapTileUrl mapAttribution placesEnabled trashRetentionDays } }";
    let expected = |upload: Value| {
        json!({"available": true, "uploadNodeUrl": upload, "mapTileUrl": "https://tiles.example/{z}/{x}/{y}.png",
               "mapAttribution": "(c) Example", "placesEnabled": true, "trashRetentionDays": 7})
    };
    // The directory that was named does not exist: there is nowhere to upload to.
    assert_eq!(w.ask(config, &w.anna).await["photoConfig"], expected(Value::Null));

    // An S3 directory is served by the nodes attached to it: the first, unless this node is one.
    let s3 = insert_directory(&pool, "s3-photos", None, w.library).await;
    let attach = |node: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query("insert into directory_node (directory_entity_id, node_entity_id) values ($1, $2)")
                .bind(s3)
                .bind(node)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    // Nobody attached yet: this node.
    assert_eq!(w.ask(config, &w.anna).await["photoConfig"], expected(json!("http://node.test")));
    attach(insert_node(&pool, "zulu", "http://zulu.test").await).await;
    attach(insert_node(&pool, "alpha", "http://alpha.test").await).await;
    assert_eq!(w.ask(config, &w.anna).await["photoConfig"], expected(json!("http://alpha.test")));

    let root = insert_root(&pool, s3, "anna", Some(w.anna_id), false, None).await;
    let cloud = insert_photo(&pool, s3, root, "anna", "cloud.png", "2025-01-01T10:00:00").await;
    let urls = w.ask("{ recentPhotos { fileName nodeUrl } }", &w.anna).await["recentPhotos"].clone();
    assert_eq!(urls[0], json!({"fileName": "cloud.png", "nodeUrl": "http://alpha.test"}));
    assert_eq!(urls[1]["nodeUrl"], "http://node.test");
    let this_node: Uuid = sqlx::query_scalar("select id from node_entity where name = 'test-node'").fetch_one(&pool).await.unwrap();
    attach(this_node).await;
    let one = format!("{{ photo(id: \"{cloud}\") {{ nodeUrl }} }}");
    assert_eq!(w.ask(&one, &w.anna).await["photo"]["nodeUrl"], "http://node.test");
    assert_eq!(w.ask(config, &w.anna).await["photoConfig"], expected(json!("http://node.test")));
    w.close().await;
}
