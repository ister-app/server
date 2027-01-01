//! [`S3ObjectStore`] against a real S3-compatible server: the path (endpoint override,
//! path-style, checksums only when required) that AWS-only code tends to get wrong.
//!
//! Skipped unless `ISTER_TEST_S3_ENDPOINT`, `ISTER_TEST_S3_ACCESS_KEY` and
//! `ISTER_TEST_S3_SECRET_KEY` are set; `dev/garage.sh` starts a Garage and prints them. A run
//! without them is not a run of these tests.

use std::time::Duration;

use futures_util::TryStreamExt;
use ister_storage::{
    Body, ObjectStat, ObjectStore, S3Connection, S3ObjectStore, StorageError, UploadedPart, body_from_bytes,
};
use tokio::io::AsyncReadExt;
use uuid::Uuid;

struct Garage {
    store: S3ObjectStore,
    /// Every run works under a prefix of its own, so a server that is kept running stays usable.
    prefix: String,
}

impl Garage {
    fn key(&self, key: &str) -> String {
        format!("{}/{key}", self.prefix)
    }
}

async fn garage() -> Option<Garage> {
    let endpoint = std::env::var("ISTER_TEST_S3_ENDPOINT").ok()?;
    let access_key = std::env::var("ISTER_TEST_S3_ACCESS_KEY").ok()?;
    let secret_key = std::env::var("ISTER_TEST_S3_SECRET_KEY").ok()?;
    let bucket = std::env::var("ISTER_TEST_S3_BUCKET").unwrap_or_else(|_| "ister".to_string());

    let credentials = aws_sdk_s3::config::Credentials::new(&access_key, &secret_key, None, None, "test");
    let admin = aws_sdk_s3::Client::from_conf(
        aws_sdk_s3::Config::builder()
            .behavior_version(aws_sdk_s3::config::BehaviorVersion::latest())
            .region(aws_sdk_s3::config::Region::new("us-east-1"))
            .endpoint_url(&endpoint)
            .credentials_provider(credentials)
            .force_path_style(true)
            .build(),
    );
    if let Err(error) = admin.create_bucket().bucket(&bucket).send().await {
        let exists = error.as_service_error().is_some_and(|e| e.is_bucket_already_owned_by_you() || e.is_bucket_already_exists());
        assert!(exists, "creating the test bucket: {error:?}");
    }

    let connection = S3Connection {
        name: Some("garage".to_string()),
        endpoint: Some(endpoint),
        bucket: Some(bucket),
        access_key: Some(access_key),
        secret_key: Some(secret_key),
        ..S3Connection::default()
    };
    Some(Garage { store: S3ObjectStore::new(&connection).unwrap(), prefix: format!("run-{}", Uuid::new_v4().simple()) })
}

async fn read(mut body: Body) -> Vec<u8> {
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes).await.unwrap();
    bytes
}

#[tokio::test]
async fn put_stat_open_range_and_delete() {
    let Some(g) = garage().await else { return };
    let store = &g.store;
    let key = g.key("media/Show (2024)/Season 01/s01e01.mkv");
    store.put(&key, body_from_bytes("0123456789"), 10, Some("video/x-matroska")).await.unwrap();

    let stat = store.stat(&key).await.unwrap().expect("the object that was just put");
    assert_eq!(stat.key, key);
    assert_eq!(stat.size, 10);
    assert!(stat.etag.as_deref().is_some_and(|etag| !etag.trim().is_empty()));
    assert!(stat.last_modified.is_some());
    assert_eq!(stat.content_type.as_deref(), Some("video/x-matroska"));
    assert_eq!(store.stat(&g.key("media/missing.mkv")).await.unwrap(), None);

    assert_eq!(read(store.open(&key).await.unwrap()).await, b"0123456789");

    let range = store.open_range(&key, 2, Some(5)).await.unwrap();
    assert_eq!((range.start, range.end, range.total_size), (2, 5, 10));
    assert_eq!(range.length(), 4);
    assert_eq!(read(range.body).await, b"2345");

    let tail = store.open_range(&key, 7, None).await.unwrap();
    assert!(tail.partial());
    assert_eq!(read(tail.body).await, b"789");

    assert!(matches!(store.open_range(&key, 20, Some(30)).await, Err(StorageError::RangeNotSatisfiable { .. })));
    match store.open(&g.key("media/missing.mkv")).await {
        Err(StorageError::NotFound(uri)) => assert_eq!(uri, store.uri(&g.key("media/missing.mkv"))),
        Err(other) => panic!("a missing object is not this: {other:?}"),
        Ok(_) => panic!("a missing object was opened"),
    }
    assert!(store.open_range(&g.key("media/missing.mkv"), 0, None).await.err().unwrap().is_not_found());

    assert!(store.delete(&key).await.unwrap());
    assert!(!store.delete(&key).await.unwrap());
}

#[tokio::test]
async fn shallow_listing_separates_objects_from_child_prefixes_and_recursive_listing_paginates() {
    let Some(g) = garage().await else { return };
    let store = &g.store;
    for i in 0..1005 {
        store.put(&g.key(&format!("many/file-{i:04}.txt")), body_from_bytes(vec![1u8]), 1, None).await.unwrap();
    }
    for key in ["tree/a.txt", "tree/sub/b.txt", "tree/sub/deeper/c.txt"] {
        store.put(&g.key(key), body_from_bytes(vec![1u8]), 1, None).await.unwrap();
    }

    let listing = store.list_shallow(&g.key("tree/")).await.unwrap();
    assert_eq!(listing.objects.iter().map(|o| o.key.clone()).collect::<Vec<_>>(), [g.key("tree/a.txt")]);
    assert_eq!(listing.child_prefixes, [g.key("tree/sub")]);
    assert_eq!(store.list_shallow(&g.key("tree/sub/")).await.unwrap().child_prefixes, [g.key("tree/sub/deeper")]);

    let all: Vec<ObjectStat> = store.list(&g.key("many/")).try_collect().await.unwrap();
    assert_eq!(all.len(), 1005);
    assert!(all.iter().all(|o| o.size == 1 && o.etag.is_some() && o.last_modified.is_some()));

    let top = store.list_shallow(&g.key("")).await.unwrap().child_prefixes;
    assert!(top.contains(&g.key("many")) && top.contains(&g.key("tree")));
    assert!(store.list_shallow("").await.unwrap().child_prefixes.contains(&g.prefix));
}

#[tokio::test]
async fn copy_to_local_and_presigned_url_deliver_the_object() {
    let Some(g) = garage().await else { return };
    let store = &g.store;
    let key = g.key("art/cover.jpg");
    store.put(&key, body_from_bytes("cover"), 5, Some("image/jpeg")).await.unwrap();

    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("nested").join("cover.jpg");
    store.copy_to_local(&key, &target).await.unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"cover");
    // nothing of the download stays next to it
    assert_eq!(std::fs::read_dir(target.parent().unwrap()).unwrap().count(), 1);

    let missing = tmp.path().join("nested").join("missing.jpg");
    assert!(matches!(store.copy_to_local(&g.key("art/missing.jpg"), &missing).await, Err(StorageError::NotFound(_))));
    assert_eq!(std::fs::read_dir(target.parent().unwrap()).unwrap().count(), 1);

    let url = store.presign_get(&key, Duration::from_secs(300)).await.unwrap();
    assert!(url.contains("X-Amz-Signature"), "{url}");
    // fetched without any credentials, the way ffmpeg would
    let fetched = tokio::process::Command::new("curl").args(["-sS", "--fail", &url]).output().await;
    if let Ok(fetched) = fetched {
        assert!(fetched.status.success(), "{}", String::from_utf8_lossy(&fetched.stderr));
        assert_eq!(fetched.stdout, b"cover");
    }

    let local = tmp.path().join("from-file.txt");
    std::fs::write(&local, "from-file\n").unwrap();
    let from_file = g.key("art/from-file.txt");
    store.put_file(&from_file, &local, Some("text/plain")).await.unwrap();
    let stat = store.stat(&from_file).await.unwrap().unwrap();
    assert_eq!((stat.size, stat.content_type.as_deref()), (10, Some("text/plain")));
    // the file that was put is still the caller's
    assert!(local.exists());
}

#[tokio::test]
async fn multipart_upload_assembles_parts_and_survives_a_replaced_part() {
    let Some(g) = garage().await else { return };
    let store = &g.store;
    let key = g.key("upload/Show (2024)/Season 01/s01e02.mkv");
    // the minimum size of every part but the last
    let first = vec![b'a'; 5 * 1024 * 1024];
    let last = b"tail".to_vec();

    let upload_id = store.create_multipart_upload(&key, Some("video/x-matroska")).await.unwrap();
    assert_eq!(store.stat(&key).await.unwrap(), None, "nothing is visible before completion");
    store.upload_part(&key, &upload_id, 1, body_from_bytes(vec![0u8; 5 * 1024 * 1024]), first.len() as u64).await.unwrap();
    // a client retrying a chunk sends the part number again: the later one wins
    let etag1 = store.upload_part(&key, &upload_id, 1, body_from_bytes(first.clone()), first.len() as u64).await.unwrap();
    let etag2 = store.upload_part(&key, &upload_id, 2, body_from_bytes(last.clone()), last.len() as u64).await.unwrap();
    assert!(!etag1.is_empty() && !etag2.is_empty());

    // handed over out of order on purpose
    let parts = [UploadedPart::new(2, etag2), UploadedPart::new(1, etag1)];
    store.complete_multipart_upload(&key, &upload_id, &parts).await.unwrap();

    let stat = store.stat(&key).await.unwrap().unwrap();
    assert_eq!(stat.size, (first.len() + last.len()) as u64);
    assert_eq!(stat.content_type.as_deref(), Some("video/x-matroska"));
    let range = store.open_range(&key, first.len() as u64 - 1, None).await.unwrap();
    assert_eq!(read(range.body).await, b"atail");

    // completing once more is what a retry after a lost answer does: the upload is gone
    assert!(store.complete_multipart_upload(&key, &upload_id, &parts).await.is_err());
}

#[tokio::test]
async fn aborted_multipart_upload_leaves_nothing_behind() {
    let Some(g) = garage().await else { return };
    let store = &g.store;
    let key = g.key("upload/aborted.mkv");
    let upload_id = store.create_multipart_upload(&key, None).await.unwrap();
    store.upload_part(&key, &upload_id, 1, body_from_bytes("x"), 1).await.unwrap();

    store.abort_multipart_upload(&key, &upload_id).await.unwrap();
    // a second abort is a no-op
    store.abort_multipart_upload(&key, &upload_id).await.unwrap();

    assert_eq!(store.stat(&key).await.unwrap(), None);
}

#[tokio::test]
async fn a_body_shorter_than_announced_is_an_error_and_stores_nothing() {
    let Some(g) = garage().await else { return };
    let key = g.key("broken/short.bin");
    assert!(g.store.put(&key, body_from_bytes("abc"), 10, None).await.is_err());
    assert_eq!(g.store.stat(&key).await.unwrap(), None);
}

#[tokio::test]
async fn an_empty_object_is_put_and_read_whole() {
    let Some(g) = garage().await else { return };
    let key = g.key("empty/file.nfo");
    g.store.put(&key, ister_storage::empty_body(), 0, None).await.unwrap();
    assert_eq!(g.store.stat(&key).await.unwrap().unwrap().size, 0);
    assert!(read(g.store.open(&key).await.unwrap()).await.is_empty());
}
