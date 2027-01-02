//! `/photo-upload/**` against the real schema and a real library directory: one file per upload,
//! verified against its hash before it is a photo.

mod photos_support;

use axum::http::{Method, StatusCode};
use chrono::{Datelike, Local};
use ister_web::Role;
use photos_support::{Answer, CHUNK, Fixture, Person, principal, sha256};
use serde_json::{Value, json};
use uuid::Uuid;

const CONTENT: &[u8] = b"the bytes of a photo";
/// 2024-05-15 12:00 UTC: May in every time zone.
const MAY_2024: i64 = 1_715_774_400_000;

fn wish(file_name: &str, content: &[u8]) -> Value {
    json!({
        "fileName": file_name,
        "size": content.len(),
        "sha256": sha256(content),
        "deviceId": "phone-1",
        "deviceAssetId": "asset-1",
        "takenAtEpochMs": MAY_2024,
    })
}

fn id_of(answer: &Answer) -> String {
    assert_eq!(answer.status, StatusCode::OK, "{}", String::from_utf8_lossy(&answer.body));
    answer.json()["id"].as_str().expect("an upload id").to_string()
}

impl Fixture {
    async fn create(&self, who: &Person, wish: Value) -> Answer {
        self.post_json(who, "/photo-upload/files", wish).await
    }

    /// Sends the whole content in chunks and returns the answer to the last one.
    async fn send(&self, who: &Person, upload: &str, content: &[u8]) -> Answer {
        let mut last = None;
        for (index, piece) in content.chunks(CHUNK).enumerate() {
            let uri = format!("/photo-upload/files/{upload}/chunk?offset={}", index * CHUNK);
            let answer = self.post_bytes(who, &uri, piece).await;
            assert_eq!(answer.status, StatusCode::OK, "{}", String::from_utf8_lossy(&answer.body));
            last = Some(answer);
        }
        last.expect("content")
    }

    async fn target_of(&self, upload: &str) -> String {
        self.upload_text(upload, "target_path").await.expect("a target")
    }

    fn library_path(&self, relative: &str) -> String {
        self.root().join(relative).to_str().unwrap().to_string()
    }
}

#[tokio::test]
async fn a_phone_backs_a_photo_up_in_chunks() {
    let Some(f) = Fixture::new().await else { return };
    let digest = sha256(CONTENT);
    let device = json!({ "deviceId": "phone-1", "items": [{ "deviceAssetId": "asset-1", "sha256": digest }] });

    let config = f.get(&f.anna, "/photo-upload/config").await.json();
    assert_eq!(
        config,
        json!({ "available": true, "nodeUrl": "http://test-node", "chunkSize": CHUNK, "maxBytes": 21_474_836_480u64 })
    );
    assert_eq!(f.post_json(&f.anna, "/photo-upload/check", device.clone()).await.json(), json!({ "done": [] }));

    let created = f.create(&f.anna, wish("IMG_1.jpg", CONTENT)).await;
    let upload = id_of(&created);
    assert_eq!(
        created.json(),
        json!({
            "id": upload, "status": "ACTIVE", "receivedBytes": 0, "size": CONTENT.len(), "chunkSize": CHUNK,
            "assetId": null, "duplicate": false,
        })
    );
    let target = f.library_path("Anna/2024/05/IMG_1.jpg");
    assert_eq!(f.target_of(&upload).await, target);
    assert_eq!(f.upload_text(&upload, "device_id").await.as_deref(), Some("phone-1"));
    assert_eq!(f.upload_text(&upload, "s3_upload_id").await, None);
    assert!(f.staging_of(&upload).is_dir());
    assert!(!std::path::Path::new(&target).exists());
    // The uploader's folder is theirs.
    let owner: Option<Uuid> =
        f.world.value("select owner_user_entity_id from photo_root_entity where name = 'Anna'").await;
    assert_eq!(owner, Some(f.anna.id));

    let chunk_uri = format!("/photo-upload/files/{upload}/chunk");
    let first = f.post_bytes(&f.anna, &format!("{chunk_uri}?offset=0"), &CONTENT[..CHUNK]).await;
    assert_eq!((first.status, first.json()["receivedBytes"].as_i64()), (StatusCode::OK, Some(CHUNK as i64)));

    // A chunk that does not continue the upload says where to continue.
    for offset in [0, 9] {
        let wrong = f.post_bytes(&f.anna, &format!("{chunk_uri}?offset={offset}"), b"x").await;
        assert_eq!(wrong.status, StatusCode::CONFLICT);
        let state = wrong.json();
        assert_eq!((state["receivedBytes"].as_i64(), state["id"].as_str()), (Some(8), Some(upload.as_str())));
    }
    // Nobody else knows of it.
    let state_uri = format!("/photo-upload/files/{upload}");
    assert_eq!(f.get(&f.bob, &state_uri).await.status, StatusCode::NOT_FOUND);
    assert_eq!(f.post_bytes(&f.bob, &format!("{chunk_uri}?offset=8"), b"x").await.status, StatusCode::NOT_FOUND);
    assert_eq!(f.post(&f.bob, &format!("{state_uri}/complete")).await.status, StatusCode::NOT_FOUND);
    assert_eq!(f.post(&f.bob, &format!("{state_uri}/abort")).await.status, StatusCode::NOT_FOUND);
    assert_eq!(f.get(&f.anna, &format!("/photo-upload/files/{}", Uuid::new_v4())).await.status, StatusCode::NOT_FOUND);
    assert_eq!(f.get(&f.anna, &state_uri).await.json()["receivedBytes"], 8);

    // Not there whole: nothing to complete, nothing safe.
    let early = f.post(&f.anna, &format!("{state_uri}/complete")).await;
    assert_eq!((early.status, early.json()["receivedBytes"].as_i64()), (StatusCode::CONFLICT, Some(8)));
    let verify = json!({ "deviceId": "phone-1", "deviceAssetIds": ["asset-1"] });
    assert_eq!(f.post_json(&f.anna, "/photo-upload/verify", verify.clone()).await.json(), json!({ "safe": [] }));

    for offset in (CHUNK..CONTENT.len()).step_by(CHUNK) {
        let piece = &CONTENT[offset..CONTENT.len().min(offset + CHUNK)];
        assert_eq!(f.post_bytes(&f.anna, &format!("{chunk_uri}?offset={offset}"), piece).await.status, StatusCode::OK);
    }
    let part = f.staging_of(&upload).join(format!("{upload}.part"));
    assert_eq!(std::fs::read(part).unwrap(), CONTENT);
    f.world.sent();

    let done = f.post(&f.anna, &format!("{state_uri}/complete")).await;
    assert_eq!(done.status, StatusCode::OK, "{}", String::from_utf8_lossy(&done.body));
    let state = done.json();
    assert_eq!((state["status"].as_str(), state["duplicate"].as_bool()), (Some("COMPLETED"), Some(false)));
    let asset_id = Uuid::parse_str(state["assetId"].as_str().unwrap()).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), CONTENT);
    assert!(!f.staging_of(&upload).exists());
    let asset = f.asset(asset_id).await;
    assert_eq!(asset.path, target);
    assert_eq!(asset.sha256.as_deref(), Some(digest.as_str()));
    assert_eq!(asset.uploaded_by_user_entity_id, Some(f.anna.id));
    assert_eq!(asset.size, CONTENT.len() as i64);
    // The photo is read like one the scan found.
    assert!(f.world.sent_queues().iter().any(|queue| queue.contains("PhotoFileFound")));

    // Completing again answers the same without doing the work again.
    assert_eq!(f.post(&f.anna, &format!("{state_uri}/complete")).await.json(), state);
    // A finished upload takes no more chunks, and aborting it leaves the photo.
    let late = f.post_bytes(&f.anna, &format!("{chunk_uri}?offset=0"), CONTENT).await;
    assert_eq!(late.status, StatusCode::CONFLICT);
    assert_eq!(late.json()["detail"], "This upload is COMPLETED");
    assert_eq!(f.post(&f.anna, &format!("{state_uri}/abort")).await.status, StatusCode::NO_CONTENT);
    assert_eq!(f.upload_text(&upload, "status").await.as_deref(), Some("COMPLETED"));
    assert_eq!(std::fs::read(&target).unwrap(), CONTENT);

    // The phone may free the space, and need not send it again — also under another name.
    let safe = f.post_json(&f.anna, "/photo-upload/verify", verify.clone()).await.json();
    assert_eq!(safe, json!({ "safe": ["asset-1"] }));
    assert_eq!(f.post_json(&f.anna, "/photo-upload/check", device).await.json(), json!({ "done": ["asset-1"] }));
    let mut other_item = wish("IMG_1 copy.jpg", CONTENT);
    other_item["deviceAssetId"] = json!("asset-2");
    let duplicate = f.create(&f.anna, other_item).await.json();
    assert_eq!(
        duplicate,
        json!({
            "id": null, "status": "COMPLETED", "receivedBytes": CONTENT.len(), "size": CONTENT.len(),
            "chunkSize": CHUNK, "assetId": asset_id, "duplicate": true,
        })
    );
    let both = json!({ "deviceId": "phone-1", "deviceAssetIds": ["asset-1", "asset-2", "asset-3"] });
    let answer = f.post_json(&f.anna, "/photo-upload/verify", both.clone()).await.json();
    let mut safe: Vec<String> = serde_json::from_value(answer["safe"].clone()).unwrap();
    safe.sort();
    assert_eq!(safe, ["asset-1", "asset-2"]);
    // Bob has the same ids on his phone, and nothing of this.
    assert_eq!(f.post_json(&f.bob, "/photo-upload/verify", both.clone()).await.json(), json!({ "safe": [] }));

    // In the trash it is no longer safe, but the phone does not send it again.
    f.world.execute(&format!("update photo_asset_entity set trashed_at = now() where id = '{asset_id}'")).await;
    assert_eq!(f.post_json(&f.anna, "/photo-upload/verify", both).await.json(), json!({ "safe": [] }));
    let again = json!({ "deviceId": "phone-1", "items": [{ "deviceAssetId": "asset-1", "sha256": digest }] });
    assert_eq!(f.post_json(&f.anna, "/photo-upload/check", again).await.json(), json!({ "done": ["asset-1"] }));
    f.close().await;
}

#[tokio::test]
async fn check_remembers_for_this_device_what_the_user_already_has() {
    let Some(f) = Fixture::new().await else { return };
    let photo = f.photo("anna/IMG_1.jpg", CONTENT).await;
    f.own("anna", &f.anna).await;
    let digest = sha256(CONTENT);
    f.world.execute(&format!("update photo_asset_entity set sha256 = '{digest}' where id = '{}'", photo.id)).await;
    let items = json!({ "deviceId": " phone-2 ", "items": [
        { "deviceAssetId": "d-present", "sha256": digest },
        { "deviceAssetId": "d-new", "sha256": "1".repeat(64) },
        { "deviceAssetId": "d-no-hash" },
    ] });

    assert_eq!(f.post_json(&f.bob, "/photo-upload/check", items.clone()).await.json(), json!({ "done": [] }));
    assert_eq!(f.post_json(&f.anna, "/photo-upload/check", items).await.json(), json!({ "done": ["d-present"] }));
    let remembered: String = f
        .world
        .value(
            "select sha256 from photo_device_asset_entity
             where device_id = 'phone-2' and device_asset_id = 'd-present'",
        )
        .await;
    assert_eq!(remembered, digest);
    assert_eq!(f.world.count("photo_device_asset_entity").await, 1);

    let no_items = f.post_json(&f.anna, "/photo-upload/check", json!({ "deviceId": "phone-2" })).await;
    assert_eq!(no_items.json(), json!({ "done": [] }));
    for wrong in [json!({}), json!({ "deviceId": " " }), json!({ "deviceId": "x".repeat(65) })] {
        let answer = f.post_json(&f.anna, "/photo-upload/check", wrong).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST);
        assert_eq!(answer.json()["detail"], "deviceId is required");
        assert_eq!(answer.header("content-type"), Some("application/problem+json"));
    }
    let no_json = f.post_bytes(&f.anna, "/photo-upload/verify", b"not json").await;
    assert_eq!(no_json.status, StatusCode::BAD_REQUEST);
    f.close().await;
}

#[tokio::test]
async fn an_upload_is_refused_for_what_it_is_before_anything_is_stored() {
    let Some(f) = Fixture::with(&[("app.ister.photos.upload-max-bytes", "100")]).await else { return };
    let sha = sha256(CONTENT);
    let no_photo = StatusCode::UNSUPPORTED_MEDIA_TYPE;
    let no_photo_words = "Not a photo or video file: notes.txt";
    let bad = StatusCode::BAD_REQUEST;
    let no_hash = "sha256 must be 64 hex characters";
    let size = "A photo upload must be between 1 byte and 100B";
    let refused = [
        (json!({ "size": 10, "sha256": sha }), StatusCode::BAD_REQUEST, "A file name is required"),
        (json!({ "fileName": "notes.txt", "size": 10, "sha256": sha }), no_photo, no_photo_words),
        (json!({ "fileName": "...", "size": 10, "sha256": sha }), no_photo, "Not a photo or video file: ..."),
        (json!({ "fileName": "a.jpg", "size": 10 }), StatusCode::BAD_REQUEST, no_hash),
        (json!({ "fileName": "a.jpg", "size": 10, "sha256": "abc123" }), StatusCode::BAD_REQUEST, no_hash),
        (json!({ "fileName": "a.jpg", "size": 10, "sha256": "g".repeat(64) }), bad, no_hash),
        (json!({ "fileName": "a.jpg", "sha256": sha }), StatusCode::PAYLOAD_TOO_LARGE, size),
        (json!({ "fileName": "a.jpg", "size": 0, "sha256": sha }), StatusCode::PAYLOAD_TOO_LARGE, size),
        (json!({ "fileName": "a.jpg", "size": 101, "sha256": sha }), StatusCode::PAYLOAD_TOO_LARGE, size),
    ];
    for (wish, status, detail) in refused {
        let answer = f.create(&f.anna, wish.clone()).await;
        assert_eq!((answer.status, answer.json()["detail"].as_str()), (status, Some(detail)), "{wish}");
        assert_eq!(answer.json()["status"], status.as_u16());
    }
    let too_large = f.create(&f.anna, json!({ "fileName": "a.jpg", "size": 101, "sha256": sha })).await.json();
    assert_eq!(too_large["title"], "Content Too Large");
    assert_eq!(f.world.count("photo_upload_entity").await, 0);
    assert_eq!(f.world.count("photo_root_entity").await, 0);

    let fits = f.create(&f.anna, json!({ "fileName": "a.jpg", "size": 100, "sha256": sha })).await;
    assert_eq!(fits.json()["status"], "ACTIVE");
    f.close().await;
}

#[tokio::test]
async fn an_upload_needs_a_photo_library_this_node_can_write_with_room_to_spare() {
    let Some(f) = Fixture::with(&[("app.ister.upload.min-free-space", "1000000TB")]).await else { return };
    let no_room = f.create(&f.anna, wish("a.jpg", CONTENT)).await;
    assert_eq!(no_room.status, StatusCode::INSUFFICIENT_STORAGE);
    assert_eq!(no_room.json()["detail"], "Not enough free space on the photo library");
    assert_eq!(f.world.count("photo_upload_entity").await, 0);

    // The library is another node's: the request came to the wrong place.
    f.world
        .execute(
            "insert into node_entity (id, date_created, date_updated, name, url)
             values ('00000000-0000-0000-0000-00000000000b', now(), now(), 'node-b', 'http://node-b')",
        )
        .await;
    f.world
        .execute(
            "update directory_entity set node_entity_id = '00000000-0000-0000-0000-00000000000b'
             where name = 'photos'",
        )
        .await;
    let elsewhere = f.create(&f.anna, wish("a.jpg", CONTENT)).await;
    assert_eq!(elsewhere.status, StatusCode::MISDIRECTED_REQUEST);
    assert_eq!(elsewhere.json()["detail"], "Photo uploads go to the node that serves photos");
    let config = f.get(&f.anna, "/photo-upload/config").await.json();
    assert_eq!((config["available"].as_bool(), config["nodeUrl"].as_str()), (Some(true), Some("http://node-b")));

    f.world.execute("delete from directory_entity where name = 'photos'").await;
    let nowhere = f.create(&f.anna, wish("a.jpg", CONTENT)).await;
    assert_eq!(nowhere.status, StatusCode::NOT_FOUND);
    assert_eq!(nowhere.json()["detail"], "This server has no photo library to upload to");
    let config = f.get(&f.anna, "/photo-upload/config").await.json();
    assert_eq!((config["available"].as_bool(), config["nodeUrl"].is_null()), (Some(false), true));
    f.close().await;
}

#[tokio::test]
async fn the_folder_of_an_upload_is_the_uploaders_own() {
    let Some(f) = Fixture::new().await else { return };
    // Bob already owns a folder an admin gave him: his uploads go there.
    f.photo("family-archive/old.jpg", b"old").await;
    f.own("family-archive", &f.bob).await;
    let bobs = id_of(&f.create(&f.bob, wish("a.jpg", CONTENT)).await);
    assert_eq!(f.target_of(&bobs).await, f.library_path("family-archive/2024/05/a.jpg"));

    // Anna's name is taken twice by folders that are not hers.
    f.photo("Anna/x.jpg", b"x").await;
    f.photo("Anna 2/x.jpg", b"x").await;
    let annas = id_of(&f.create(&f.anna, wish("a.jpg", CONTENT)).await);
    assert_eq!(f.target_of(&annas).await, f.library_path("Anna 3/2024/05/a.jpg"));

    // Somebody called like the folder of the albums stays out of it.
    let albums = f.person("Albums").await;
    let theirs = id_of(&f.create(&albums, wish("a.jpg", CONTENT)).await);
    assert_eq!(f.target_of(&theirs).await, f.library_path("Albums (user)/2024/05/a.jpg"));

    // Somebody without a name gets a folder by their id.
    let nameless = f.person("Nameless").await;
    f.world.execute(&format!("update user_entity set name = null where id = '{}'", nameless.id)).await;
    let theirs = id_of(&f.create(&nameless, wish("a.jpg", CONTENT)).await);
    let folder = format!("user-{}/2024/05/a.jpg", &nameless.id.to_string()[..8]);
    assert_eq!(f.target_of(&theirs).await, f.library_path(&folder));

    // Without a date the photo goes into the month of today.
    let mut undated = wish("b.jpg", b"another photo");
    undated["takenAtEpochMs"] = Value::Null;
    let today = id_of(&f.create(&f.anna, undated).await);
    let now = Local::now();
    let folder = format!("Anna 3/{:04}/{:02}/b.jpg", now.year(), now.month());
    assert_eq!(f.target_of(&today).await, f.library_path(&folder));
    f.close().await;
}

#[tokio::test]
async fn the_name_of_an_upload_is_the_last_segment_and_is_numbered_when_taken() {
    let Some(f) = Fixture::new().await else { return };
    let mut odd = wish("C:\\Users\\anna\\Pictures/../IMG 1.JPG", CONTENT);
    odd["sha256"] = json!(format!("  {}  ", sha256(CONTENT).to_uppercase()));
    odd["deviceId"] = json!("  ");
    odd["deviceAssetId"] = Value::Null;
    let upload = id_of(&f.create(&f.anna, odd).await);
    assert_eq!(f.upload_text(&upload, "file_name").await.as_deref(), Some("IMG 1.JPG"));
    assert_eq!(f.target_of(&upload).await, f.library_path("Anna/2024/05/IMG 1.JPG"));
    assert_eq!(f.upload_text(&upload, "sha256").await, Some(sha256(CONTENT)));
    assert_eq!(f.upload_text(&upload, "device_id").await, None);
    assert_eq!(f.upload_text(&upload, "device_asset_id").await, None);

    // `a.jpg` is on disk, `a (2).jpg` is a photo of the library whose file is gone, and the
    // next two are taken by the uploads themselves.
    std::fs::create_dir_all(f.root().join("Anna/2024/05")).unwrap();
    std::fs::write(f.root().join("Anna/2024/05/a.jpg"), "on disk").unwrap();
    let row = f.photo("Anna/2024/05/a (2).jpg", b"in the library").await;
    std::fs::remove_file(&row.path).unwrap();
    let first = id_of(&f.create(&f.anna, wish("a.jpg", b"first")).await);
    let second = id_of(&f.create(&f.anna, wish("a.jpg", b"second")).await);
    assert_eq!(f.target_of(&first).await, f.library_path("Anna/2024/05/a (3).jpg"));
    assert_eq!(f.target_of(&second).await, f.library_path("Anna/2024/05/a (4).jpg"));
    f.close().await;
}

#[tokio::test]
async fn a_running_upload_of_the_same_content_is_continued() {
    let Some(f) = Fixture::new().await else { return };
    let first = id_of(&f.create(&f.anna, wish("a.jpg", CONTENT)).await);
    f.post_bytes(&f.anna, &format!("/photo-upload/files/{first}/chunk?offset=0"), &CONTENT[..CHUNK]).await;

    let again = f.create(&f.anna, wish("other-name.jpg", CONTENT)).await.json();
    assert_eq!((again["id"].as_str(), again["receivedBytes"].as_i64()), (Some(first.as_str()), Some(CHUNK as i64)));
    assert_eq!(f.world.count("photo_upload_entity").await, 1);

    // Another size is another upload, next to the first.
    let mut other_size = wish("a.jpg", CONTENT);
    other_size["size"] = json!(CONTENT.len() + 1);
    let other = id_of(&f.create(&f.anna, other_size).await);
    assert_ne!(other, first);
    assert_eq!(f.target_of(&other).await, f.library_path("Anna/2024/05/a (2).jpg"));
    // And so is the same content of somebody else.
    let bobs = id_of(&f.create(&f.bob, wish("a.jpg", CONTENT)).await);
    assert_eq!(f.target_of(&bobs).await, f.library_path("Bob/2024/05/a.jpg"));
    f.close().await;
}

#[tokio::test]
async fn a_chunk_must_fit_the_file_and_arrive_whole() {
    let Some(f) = Fixture::new().await else { return };
    let upload = id_of(&f.create(&f.anna, wish("a.jpg", CONTENT)).await);
    let uri = format!("/photo-upload/files/{upload}/chunk?offset=0");

    let mut too_long = CONTENT.to_vec();
    too_long.push(b'!');
    let answer = f.post_bytes(&f.anna, &uri, &too_long).await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert_eq!(answer.json()["detail"], "Chunk of 21 bytes at 0 does not fit a file of 20");
    assert_eq!(f.post_bytes(&f.anna, &uri, b"").await.status, StatusCode::BAD_REQUEST);
    let who = Some(&f.anna.principal);
    let no_length = f.request(who, Method::POST, &uri, &[], Vec::new()).await;
    assert_eq!(no_length.status, StatusCode::LENGTH_REQUIRED);
    let no_offset = f.post_bytes(&f.anna, &format!("/photo-upload/files/{upload}/chunk"), CONTENT).await;
    assert_eq!(no_offset.status, StatusCode::BAD_REQUEST);

    // Fewer bytes than announced: nothing of the chunk counts, and the client starts it again.
    let broken = f.request(who, Method::POST, &uri, &[("content-length", "10")], b"the".to_vec()).await;
    assert_eq!(broken.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(broken.json()["detail"].as_str().unwrap().starts_with("Chunk broke off: "));
    assert_eq!(f.get(&f.anna, &format!("/photo-upload/files/{upload}")).await.json()["receivedBytes"], 0);
    let whole = f.post_bytes(&f.anna, &uri, CONTENT).await;
    assert_eq!(whole.json()["receivedBytes"], CONTENT.len());
    f.close().await;
}

#[tokio::test]
async fn a_photo_that_arrives_damaged_is_not_kept() {
    let Some(f) = Fixture::new().await else { return };
    let mut wrong = wish("a.jpg", CONTENT);
    wrong["sha256"] = json!("0".repeat(64));
    let upload = id_of(&f.create(&f.anna, wrong).await);
    let uri = format!("/photo-upload/files/{upload}");

    let answer = f.post_bytes(&f.anna, &format!("{uri}/content"), CONTENT).await;
    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(answer.json()["detail"], "The uploaded bytes do not match the announced SHA-256; the file was not kept");
    assert_eq!(answer.json()["title"], "Unprocessable Content");
    assert!(!f.root().join("Anna/2024/05/a.jpg").exists());
    assert_eq!(f.upload_text(&upload, "status").await.as_deref(), Some("ABORTED"));
    assert_eq!(f.world.count("photo_asset_entity").await, 0);
    assert_eq!(f.world.count("photo_device_asset_entity").await, 0);
    let verify = json!({ "deviceId": "phone-1", "deviceAssetIds": ["asset-1"] });
    assert_eq!(f.post_json(&f.anna, "/photo-upload/verify", verify).await.json(), json!({ "safe": [] }));

    // It is over: the client starts a new one.
    let again = f.post(&f.anna, &format!("{uri}/complete")).await;
    assert_eq!((again.status, again.json()["detail"].as_str()), (StatusCode::CONFLICT, Some("This upload is ABORTED")));
    f.close().await;
}

#[tokio::test]
async fn the_whole_file_in_one_request_is_stored_and_completed() {
    let Some(f) = Fixture::new().await else { return };
    let upload = id_of(&f.create(&f.anna, wish("a.jpg", CONTENT)).await);
    let uri = format!("/photo-upload/files/{upload}/content");

    let done = f.post_bytes(&f.anna, &uri, CONTENT).await;
    assert_eq!((done.status, done.json()["status"].as_str()), (StatusCode::OK, Some("COMPLETED")));
    assert_eq!(std::fs::read(f.root().join("Anna/2024/05/a.jpg")).unwrap(), CONTENT);
    // A transfer the phone repeats finds the work done.
    assert_eq!(f.post_bytes(&f.anna, &uri, CONTENT).await.json(), done.json());

    // A partly staged upload cannot take a transfer that starts over.
    let partial = id_of(&f.create(&f.anna, wish("b.jpg", b"another photo, longer")).await);
    f.post_bytes(&f.anna, &format!("/photo-upload/files/{partial}/chunk?offset=0"), b"another ").await;
    let whole_uri = format!("/photo-upload/files/{partial}/content");
    let refused = f.post_bytes(&f.anna, &whole_uri, b"another photo, longer").await;
    assert_eq!((refused.status, refused.json()["receivedBytes"].as_i64()), (StatusCode::CONFLICT, Some(8)));

    // Too short a body leaves the upload incomplete.
    let short = id_of(&f.create(&f.anna, wish("c.jpg", b"a third photo")).await);
    let answer = f.post_bytes(&f.anna, &format!("/photo-upload/files/{short}/content"), b"a third").await;
    assert_eq!((answer.status, answer.json()["receivedBytes"].as_i64()), (StatusCode::CONFLICT, Some(7)));
    f.close().await;
}

#[tokio::test]
async fn a_file_that_appeared_at_the_target_meanwhile_is_not_overwritten() {
    let Some(f) = Fixture::new().await else { return };
    let upload = id_of(&f.create(&f.anna, wish("a.jpg", CONTENT)).await);
    f.send(&f.anna, &upload, CONTENT).await;
    let target = f.root().join("Anna/2024/05/a.jpg");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, "somebody else's photo").unwrap();

    let answer = f.post(&f.anna, &format!("/photo-upload/files/{upload}/complete")).await;
    assert_eq!(answer.status, StatusCode::CONFLICT);
    let detail = format!("A file appeared at {} while the upload ran; start it again", target.display());
    assert_eq!(answer.json()["detail"], detail.as_str());
    assert_eq!(std::fs::read(&target).unwrap(), b"somebody else's photo");
    assert_eq!(f.upload_text(&upload, "status").await.as_deref(), Some("ACTIVE"));
    f.close().await;
}

#[tokio::test]
async fn aborting_removes_what_was_staged() {
    let Some(f) = Fixture::new().await else { return };
    let upload = id_of(&f.create(&f.anna, wish("a.jpg", CONTENT)).await);
    f.post_bytes(&f.anna, &format!("/photo-upload/files/{upload}/chunk?offset=0"), &CONTENT[..CHUNK]).await;
    assert!(f.staging_of(&upload).is_dir());

    let answer = f.post(&f.anna, &format!("/photo-upload/files/{upload}/abort")).await;
    assert_eq!((answer.status, answer.body.len()), (StatusCode::NO_CONTENT, 0));
    assert_eq!(f.upload_text(&upload, "status").await.as_deref(), Some("ABORTED"));
    assert!(!f.staging_of(&upload).exists());
    // Again changes nothing; the content can be sent anew.
    assert_eq!(f.post(&f.anna, &format!("/photo-upload/files/{upload}/abort")).await.status, StatusCode::NO_CONTENT);
    let fresh = id_of(&f.create(&f.anna, wish("a.jpg", CONTENT)).await);
    assert_ne!(fresh, upload);
    f.close().await;
}

#[tokio::test]
async fn an_upload_into_an_album_needs_the_right_to_contribute_and_lands_in_its_folder() {
    let Some(f) = Fixture::new().await else { return };
    let album = Uuid::new_v4();
    f.world
        .execute(&format!(
            "insert into photo_album_entity (id, date_created, date_updated, owner_user_entity_id, name)
             values ('{album}', now(), now(), '{}', 'Summer: 2024')",
            f.anna.id
        ))
        .await;
    let mut into_album = wish("a.jpg", CONTENT);
    into_album["albumId"] = json!(album);

    // Not a member, a viewer, an album that is none: it does not exist for them.
    let refused = f.create(&f.bob, into_album.clone()).await;
    assert_eq!((refused.status, refused.json()["detail"].as_str()), (StatusCode::NOT_FOUND, Some("No such album")));
    let member = |role: &str| {
        format!(
            "insert into photo_album_member_entity
               (id, date_created, date_updated, photo_album_entity_id, user_entity_id, role)
             values (gen_random_uuid(), now(), now(), '{album}', '{}', '{role}')
             on conflict (photo_album_entity_id, user_entity_id) do update set role = excluded.role",
            f.bob.id
        )
    };
    f.world.execute(&member("VIEWER")).await;
    assert_eq!(f.create(&f.bob, into_album.clone()).await.status, StatusCode::NOT_FOUND);
    let mut unknown = into_album.clone();
    unknown["albumId"] = json!(Uuid::new_v4());
    assert_eq!(f.create(&f.anna, unknown).await.status, StatusCode::NOT_FOUND);
    assert_eq!(f.world.count("photo_upload_entity").await, 0);

    f.world.execute(&member("CONTRIBUTOR")).await;
    let upload = id_of(&f.create(&f.bob, into_album.clone()).await);
    let target = f.library_path("albums/Summer 2024/a.jpg");
    assert_eq!(f.target_of(&upload).await, target);
    let (root_album, root_owner): (Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        "select photo_album_entity_id, owner_user_entity_id from photo_root_entity where name = 'albums/Summer 2024'",
    )
    .fetch_one(f.world.pool())
    .await
    .unwrap();
    assert_eq!((root_album, root_owner), (Some(album), None));

    f.send(&f.bob, &upload, CONTENT).await;
    let done = f.post(&f.bob, &format!("/photo-upload/files/{upload}/complete")).await.json();
    let asset_id = Uuid::parse_str(done["assetId"].as_str().unwrap()).unwrap();
    assert_eq!(f.asset(asset_id).await.path, target);
    // A file in an album's folder is in that album.
    let linked: i64 = f
        .world
        .value(&format!("select count(*) from photo_album_asset_entity where photo_album_entity_id = '{album}'"))
        .await;
    assert_eq!(linked, 1);

    // Anna sends the same content to the album: it is there already. To her own folder it is not.
    let duplicate = f.create(&f.anna, into_album).await.json();
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(duplicate["assetId"], done["assetId"]);
    let own = f.create(&f.anna, wish("a.jpg", CONTENT)).await.json();
    assert_eq!((own["duplicate"].as_bool(), own["status"].as_str()), (Some(false), Some("ACTIVE")));
    f.close().await;
}

#[tokio::test]
async fn an_upload_into_a_bucket_remembers_its_parts() {
    let Some(f) = Fixture::new().await else { return };
    f.world.execute("delete from directory_entity where name = 'photos'").await;
    let library = f.world.library("PHOTO").await;
    let ctx = f.world.s3_directory("photos-s3", &library, "photos").await;

    let upload = id_of(&f.create(&f.anna, wish("a.jpg", CONTENT)).await);
    let target = format!("{}/Anna/2024/05/a.jpg", ctx.directory.path);
    assert_eq!(f.target_of(&upload).await, target);
    assert!(f.upload_text(&upload, "s3_upload_id").await.is_some());
    f.send(&f.anna, &upload, CONTENT).await;
    let parts = f.upload_text(&upload, "s3_parts").await.expect("parts");
    let numbers: Vec<&str> = parts.split(',').map(|part| part.split_once(':').unwrap().0).collect();
    assert_eq!(numbers, ["1", "2", "3"]);

    let done = f.post(&f.anna, &format!("/photo-upload/files/{upload}/complete")).await;
    assert_eq!((done.status, done.json()["status"].as_str()), (StatusCode::OK, Some("COMPLETED")));
    assert_eq!(f.world.s3.content("photos/Anna/2024/05/a.jpg").as_deref(), Some(CONTENT));
    assert!(f.world.s3.pending_uploads().is_empty());
    let asset = f.asset(Uuid::parse_str(done.json()["assetId"].as_str().unwrap()).unwrap()).await;
    assert_eq!((asset.path, asset.sha256), (target, Some(sha256(CONTENT))));

    // An aborted upload leaves no multipart upload behind.
    let other = id_of(&f.create(&f.anna, wish("b.jpg", b"another photo")).await);
    assert_eq!(f.world.s3.pending_uploads().len(), 1);
    assert_eq!(f.post(&f.anna, &format!("/photo-upload/files/{other}/abort")).await.status, StatusCode::NO_CONTENT);
    assert!(f.world.s3.pending_uploads().is_empty());
    f.close().await;
}

#[tokio::test]
async fn uploading_is_for_users_with_their_login_or_the_backup_token_of_a_device() {
    let Some(f) = Fixture::new().await else { return };
    let nobody = f.request(None, Method::GET, "/photo-upload/config", &[], Vec::new()).await;
    assert_eq!(nobody.status, StatusCode::UNAUTHORIZED);
    // The admin role alone does not upload, and neither does another node.
    for role in [Role::Admin, Role::Node] {
        let who = principal(&f.anna.principal.subject, &[role], true);
        for (method, uri) in [(Method::GET, "/photo-upload/config"), (Method::POST, "/photo-upload/files")] {
            let answer = f.request(Some(&who), method, uri, &[], b"{}".to_vec()).await;
            assert_eq!(answer.status, StatusCode::FORBIDDEN, "{role:?} {uri}");
        }
    }

    let issued = f.post_json(&f.anna, "/photo-upload/token", json!({ "deviceId": " phone-1 " })).await;
    assert_eq!(issued.status, StatusCode::OK);
    let token = issued.json()["token"].as_str().unwrap().to_string();
    let (backup, device, user): (bool, Option<String>, Option<Uuid>) =
        sqlx::query_as("select backup, device_id, user_entity_id from stream_token_entity where token = $1")
            .bind(Uuid::parse_str(&token).unwrap())
            .fetch_one(f.world.pool())
            .await
            .unwrap();
    assert_eq!((backup, device.as_deref(), user), (true, Some("phone-1"), Some(f.anna.id)));
    let expires = chrono::DateTime::parse_from_rfc3339(issued.json()["expiresAt"].as_str().unwrap()).unwrap();
    let days = (expires.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_days();
    assert!((364..=365).contains(&days), "{days}");

    // A device has one token: asking again replaces it.
    let replaced = f.post_json(&f.anna, "/photo-upload/token", json!({ "deviceId": "phone-1" })).await.json();
    assert_ne!(replaced["token"].as_str(), Some(token.as_str()));
    assert_eq!(f.world.count("stream_token_entity").await, 1);
    let token = replaced["token"].as_str().unwrap().to_string();
    assert_eq!(f.post_json(&f.anna, "/photo-upload/token", json!({})).await.status, StatusCode::BAD_REQUEST);

    // Signed in with the token, the device uploads but cannot get itself another token.
    let by_token = Person { id: f.anna.id, principal: principal(&f.anna.principal.subject, &[Role::User], false) };
    let refused = f.post_json(&by_token, "/photo-upload/token", json!({ "deviceId": "phone-1" })).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.json()["detail"], "A backup token is issued to a signed-in user only");

    // A token in use lives on: one that is about to expire is pushed out again.
    f.world.execute("update stream_token_entity set expires_at = now() + interval '1 hour'").await;
    let create_uri = format!("/photo-upload/files?token={token}");
    let upload = id_of(&f.post_json(&by_token, &create_uri, wish("a.jpg", CONTENT)).await);
    let hours: f64 =
        f.world.value("select (extract(epoch from expires_at - now()) / 3600)::float8 from stream_token_entity").await;
    assert!(hours > 24.0 * 300.0, "{hours}");
    let done = f.post_bytes(&by_token, &format!("/photo-upload/files/{upload}/content?token={token}"), CONTENT).await;
    assert_eq!((done.status, done.json()["status"].as_str()), (StatusCode::OK, Some("COMPLETED")));

    // A token of somebody the server has never seen signs nobody in.
    let stranger = Person { id: Uuid::new_v4(), principal: principal("ext-stranger", &[Role::User], false) };
    let answer = f.post_json(&stranger, "/photo-upload/files", wish("a.jpg", CONTENT)).await;
    assert_eq!(answer.status, StatusCode::INTERNAL_SERVER_ERROR);
    f.close().await;
}

#[tokio::test]
async fn somebody_who_signs_in_for_the_first_time_gets_a_folder_by_their_name() {
    let Some(f) = Fixture::new().await else { return };
    let mut carol = principal("ext-carol", &[Role::User], true);
    carol.name = Some("Carol / Dean".to_string());
    let carol = Person { id: Uuid::nil(), principal: carol };
    let upload = id_of(&f.create(&carol, wish("a.jpg", CONTENT)).await);
    assert_eq!(f.target_of(&upload).await, f.library_path("Carol Dean/2024/05/a.jpg"));
    assert_eq!(f.world.value::<i64>("select count(*) from user_entity where external_id = 'ext-carol'").await, 1);
    f.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_library_or_folder_the_server_may_not_write_is_told_as_such() {
    use std::os::unix::fs::PermissionsExt;
    let Some(f) = Fixture::new().await else { return };
    let read_only = std::fs::Permissions::from_mode(0o555);
    let writable = std::fs::Permissions::from_mode(0o755);
    // The uploader's folder belongs to somebody the server is not.
    let folder = f.root().join("Anna");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::set_permissions(&folder, read_only.clone()).unwrap();
    if std::fs::write(folder.join("probe"), "").is_ok() {
        // Whoever runs this may write anywhere: nothing to see here.
        f.close().await;
        return;
    }
    let answer = f.create(&f.anna, wish("a.jpg", CONTENT)).await;
    assert_eq!(answer.status, StatusCode::CONFLICT);
    let detail = answer.json()["detail"].as_str().unwrap().to_string();
    let start = format!("The server has no permission to write {} (owned by ", folder.display());
    assert!(detail.starts_with(&start), "{detail}");
    assert!(detail.ends_with("). Fix the ownership or permissions of that folder on the server."), "{detail}");
    assert_eq!(f.world.count("photo_upload_entity").await, 0);
    std::fs::set_permissions(&folder, writable.clone()).unwrap();

    // The whole library is read-only.
    std::fs::set_permissions(f.root(), read_only).unwrap();
    let answer = f.create(&f.anna, wish("a.jpg", CONTENT)).await;
    assert_eq!(answer.status, StatusCode::CONFLICT);
    assert_eq!(answer.json()["detail"], "The server cannot write to photos");
    std::fs::set_permissions(f.root(), writable).unwrap();
    f.close().await;
}
