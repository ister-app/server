use super::*;
use crate::object_store::{ObjectStat, body_from_bytes};
use crate::testing::{ScriptedStore, local_directory, object, registry_of, s3_directory};
use ister_db::testing::TestDb;
use tempfile::TempDir;

struct Local {
    tmp: TempDir,
    store: LocalLibraryWriteStore,
    session_id: Uuid,
    file_id: Uuid,
}

fn local() -> Local {
    let tmp = tempfile::tempdir().unwrap();
    let store = LocalLibraryWriteStore::new(local_directory("shows", tmp.path().to_str().unwrap()));
    Local { tmp, store, session_id: Uuid::new_v4(), file_id: Uuid::new_v4() }
}

impl Local {
    fn root(&self) -> &Path {
        self.tmp.path()
    }

    fn target(&self, relative: &str) -> String {
        self.root().join(relative).to_str().unwrap().to_string()
    }

    fn part_file(&self) -> PathBuf {
        self.root().join(STAGING_DIR).join(self.session_id.to_string()).join(format!("{}.part", self.file_id))
    }

    async fn begin(&self, relative: &str, size: u64) -> Staged {
        self.store.begin(self.session_id, self.file_id, &self.target(relative), size).await.unwrap()
    }
}

fn failed(result: Result<impl std::fmt::Debug>) -> String {
    match result {
        Err(StorageError::Failed(message)) => message,
        other => panic!("not a failure of the bytes: {other:?}"),
    }
}

#[tokio::test]
async fn assembles_chunks_and_moves_into_place() {
    let t = local();
    let target = t.target("Show (2019)/Season 01/Show - s01e01.mkv");
    let staged = t.begin("Show (2019)/Season 01/Show - s01e01.mkv", 10).await;
    assert_eq!(staged, Staged { session_id: t.session_id, file_id: t.file_id, target_path: target.clone(), upload_id: None });

    assert_eq!(t.store.write_chunk(&staged, 0, 1, body_from_bytes("hello"), 5).await.unwrap(), None);
    assert!(!t.store.exists(&target).await.unwrap(), "nothing appears at the target before complete");
    t.store.write_chunk(&staged, 5, 2, body_from_bytes("world"), 5).await.unwrap();
    t.store.complete(&staged, &[], 10, false).await.unwrap();

    assert_eq!(std::fs::read(&target).unwrap(), b"helloworld");
    assert!(!t.part_file().exists());
}

#[tokio::test]
async fn discards_the_tail_of_a_broken_chunk_on_retry() {
    let t = local();
    let staged = t.begin("a.mkv", 10).await;
    t.store.write_chunk(&staged, 0, 1, body_from_bytes("hello"), 5).await.unwrap();

    // the connection drops after 2 of the 5 announced bytes
    let message = failed(t.store.write_chunk(&staged, 5, 2, body_from_bytes("wo"), 5).await);
    assert_eq!(message, format!("Chunk of {} broke off after 2 of 5 bytes", t.target("a.mkv")));
    assert_eq!(std::fs::metadata(t.part_file()).unwrap().len(), 5);

    t.store.write_chunk(&staged, 5, 2, body_from_bytes("world"), 5).await.unwrap();
    t.store.complete(&staged, &[], 10, false).await.unwrap();
    assert_eq!(std::fs::read(t.root().join("a.mkv")).unwrap(), b"helloworld");
}

#[tokio::test]
async fn a_chunk_sent_again_replaces_what_the_first_attempt_left() {
    let t = local();
    let staged = t.begin("a.mkv", 10).await;
    t.store.write_chunk(&staged, 0, 1, body_from_bytes("hello"), 5).await.unwrap();
    t.store.write_chunk(&staged, 5, 2, body_from_bytes("WORLD"), 5).await.unwrap();
    // the answer to the second chunk got lost; the client sends it once more
    t.store.write_chunk(&staged, 5, 2, body_from_bytes("world"), 5).await.unwrap();
    t.store.complete(&staged, &[], 10, false).await.unwrap();
    assert_eq!(std::fs::read(t.root().join("a.mkv")).unwrap(), b"helloworld");
}

#[tokio::test]
async fn a_chunk_takes_no_more_than_its_announced_length() {
    let t = local();
    let staged = t.begin("a.mkv", 5).await;
    t.store.write_chunk(&staged, 0, 1, body_from_bytes("hello and more"), 5).await.unwrap();
    assert_eq!(std::fs::read(t.part_file()).unwrap(), b"hello");
}

#[tokio::test]
async fn refuses_a_chunk_beyond_what_is_staged() {
    let t = local();
    let staged = t.begin("a.mkv", 10).await;
    let message = failed(t.store.write_chunk(&staged, 5, 2, body_from_bytes("world"), 5).await);
    assert_eq!(message, format!("Staged bytes of {} are gone: have 0, chunk continues at 5", t.target("a.mkv")));
}

#[tokio::test]
async fn staged_bytes_reports_what_is_really_on_disk() {
    let t = local();
    let staged = t.begin("a.mkv", 10).await;
    assert_eq!(t.store.staged_bytes(&staged).await.unwrap(), Some(0));
    t.store.write_chunk(&staged, 0, 1, body_from_bytes("hello"), 5).await.unwrap();
    assert_eq!(t.store.staged_bytes(&staged).await.unwrap(), Some(5));
}

#[tokio::test]
async fn copies_a_chunk_larger_than_its_buffer() {
    let t = local();
    let big: Vec<u8> = (0..(1usize << 20) + 3).map(|i| i as u8).collect();
    let staged = t.begin("a.mkv", big.len() as u64).await;
    t.store.write_chunk(&staged, 0, 1, body_from_bytes(big.clone()), big.len() as u64).await.unwrap();
    t.store.complete(&staged, &[], big.len() as u64, false).await.unwrap();
    assert_eq!(std::fs::read(t.root().join("a.mkv")).unwrap(), big);
}

#[tokio::test]
async fn refuses_to_complete_with_the_wrong_size() {
    let t = local();
    let staged = t.begin("a.mkv", 10).await;
    t.store.write_chunk(&staged, 0, 1, body_from_bytes("hello"), 5).await.unwrap();
    let message = failed(t.store.complete(&staged, &[], 10, false).await);
    assert_eq!(message, format!("Staged 5 bytes for {}, expected 10", t.target("a.mkv")));
    assert!(!t.store.exists(&t.target("a.mkv")).await.unwrap());
}

#[tokio::test]
async fn keeps_an_existing_target_unless_overwrite_is_on() {
    let t = local();
    std::fs::write(t.root().join("a.mkv"), "old").unwrap();
    let staged = t.begin("a.mkv", 3).await;
    t.store.write_chunk(&staged, 0, 1, body_from_bytes("new"), 3).await.unwrap();

    match t.store.complete(&staged, &[], 3, false).await {
        Err(StorageError::AlreadyExists(path)) => assert_eq!(path, t.target("a.mkv")),
        other => panic!("the existing file was not protected: {other:?}"),
    }
    assert_eq!(std::fs::read_to_string(t.root().join("a.mkv")).unwrap(), "old");

    t.store.complete(&staged, &[], 3, true).await.unwrap();
    assert_eq!(std::fs::read_to_string(t.root().join("a.mkv")).unwrap(), "new");
}

#[tokio::test]
async fn completes_an_empty_file_without_any_chunk() {
    let t = local();
    let staged = t.begin("Artist/Album/empty.nfo", 0).await;
    t.store.complete(&staged, &[], 0, false).await.unwrap();
    assert_eq!(std::fs::metadata(t.root().join("Artist/Album/empty.nfo")).unwrap().len(), 0);
}

#[tokio::test]
async fn a_retried_complete_finds_the_work_done() {
    let t = local();
    let staged = t.begin("a.mkv", 5).await;
    t.store.write_chunk(&staged, 0, 1, body_from_bytes("hello"), 5).await.unwrap();
    t.store.complete(&staged, &[], 5, false).await.unwrap();
    // the caller's commit failed after the move; it completes again
    t.store.complete(&staged, &[], 5, false).await.unwrap();
    assert_eq!(std::fs::read(t.root().join("a.mkv")).unwrap(), b"hello");
    // but a file of another size at the target is not this upload
    assert!(t.store.complete(&staged, &[], 6, false).await.err().unwrap().is_not_found());
}

#[cfg(unix)]
#[tokio::test]
async fn refuses_a_target_behind_a_symlink_leaving_the_directory() {
    let t = local();
    let elsewhere = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), t.root().join("Escape")).unwrap();
    let staged = t.begin("Escape/New Folder/a.mkv", 3).await;
    t.store.write_chunk(&staged, 0, 1, body_from_bytes("new"), 3).await.unwrap();

    let message = failed(t.store.complete(&staged, &[], 3, false).await);
    assert!(message.contains("resolves outside"), "{message}");
    assert!(!elsewhere.path().join("New Folder").exists(), "no folder is created on the far side of the link");
}

#[tokio::test]
async fn abort_removes_staged_bytes() {
    let t = local();
    let staged = t.begin("a.mkv", 10).await;
    t.store.write_chunk(&staged, 0, 1, body_from_bytes("hello"), 5).await.unwrap();
    assert!(t.part_file().exists());

    t.store.abort(&staged).await.unwrap();
    assert!(!t.part_file().exists());
    // nothing left to discard is not an error
    t.store.abort(&staged).await.unwrap();

    t.store.abort_session(t.session_id).await.unwrap();
    assert!(!t.part_file().parent().unwrap().exists());
    t.store.abort_session(t.session_id).await.unwrap();
}

#[tokio::test]
async fn abort_of_a_session_takes_every_file_it_staged() {
    let t = local();
    let staged = t.begin("a.mkv", 10).await;
    t.store.write_chunk(&staged, 0, 1, body_from_bytes("hello"), 5).await.unwrap();
    let other = t.store.begin(t.session_id, Uuid::new_v4(), &t.target("b.mkv"), 10).await.unwrap();
    t.store.write_chunk(&other, 0, 1, body_from_bytes("hello"), 5).await.unwrap();

    t.store.abort_session(t.session_id).await.unwrap();
    assert!(!t.part_file().parent().unwrap().exists());
    assert!(t.root().join(STAGING_DIR).exists());
}

#[tokio::test]
async fn reports_space_and_writability() {
    let t = local();
    assert!(t.store.usable_space().await.is_some());
    assert!(t.store.writable().await);
    assert_eq!(t.store.directory().name, "shows");

    let gone = LocalLibraryWriteStore::new(local_directory("gone", t.root().join("missing").to_str().unwrap()));
    assert!(!gone.writable().await);
    assert_eq!(gone.usable_space().await, None);
}

#[tokio::test]
async fn require_writable_accepts_folders_that_do_not_exist_yet() {
    let t = local();
    let targets = [t.target("New Show (2020)/Season 01/s01e01.mkv")];
    t.store.require_writable(&targets).await.unwrap();
}

#[cfg(unix)]
fn runs_as_root() -> bool {
    // root may write anything
    std::env::var("USER").is_ok_and(|user| user == "root")
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn require_writable_names_the_folder_the_server_may_not_write() {
    if runs_as_root() {
        return;
    }
    let t = local();
    let show = t.root().join("Show (2019)");
    std::fs::create_dir_all(&show).unwrap();
    set_mode(&show, 0o555);
    let result = t.store.require_writable(&[t.target("Show (2019)/Season 09/s09e01.mkv")]).await;
    set_mode(&show, 0o755);
    match result {
        Err(StorageError::AccessDenied { path, reason }) => {
            assert_eq!(path, show.to_str().unwrap());
            assert_eq!(reason, "not writable for the server");
        }
        other => panic!("the read-only folder was accepted: {other:?}"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn require_writable_checks_the_staging_folder() {
    if runs_as_root() {
        return;
    }
    let t = local();
    let staging = t.root().join(STAGING_DIR);
    std::fs::create_dir_all(&staging).unwrap();
    set_mode(&staging, 0o555);
    let result = t.store.require_writable(&[t.target("a.mkv")]).await;
    set_mode(&staging, 0o755);
    match result {
        Err(StorageError::AccessDenied { path, .. }) => assert_eq!(path, staging.to_str().unwrap()),
        other => panic!("the read-only staging folder was accepted: {other:?}"),
    }
}

// ---- S3 ----

const TARGET: &str = "s3://media/shows/Show (2019)/Season 01/s01e01.mkv";
const KEY: &str = "shows/Show (2019)/Season 01/s01e01.mkv";

struct S3 {
    objects: Arc<ScriptedStore>,
    store: S3LibraryWriteStore,
    session_id: Uuid,
    file_id: Uuid,
}

fn s3() -> S3 {
    let objects = ScriptedStore::new();
    let store = S3LibraryWriteStore::new(s3_directory("shows-s3", "s3://media/shows", "garage"), objects.clone());
    S3 { objects, store, session_id: Uuid::new_v4(), file_id: Uuid::new_v4() }
}

impl S3 {
    fn staged(&self, upload_id: Option<&str>) -> Staged {
        Staged {
            session_id: self.session_id,
            file_id: self.file_id,
            target_path: TARGET.to_string(),
            upload_id: upload_id.map(str::to_string),
        }
    }

    fn completes(&self) -> Vec<String> {
        self.objects.calls_of("complete_multipart_upload")
    }
}

fn parts() -> Vec<UploadedPart> {
    vec![UploadedPart::new(1, "etag-1"), UploadedPart::new(2, "etag-2")]
}

fn object_of(size: u64) -> Option<ObjectStat> {
    Some(object(KEY, size))
}

fn completed() -> Vec<String> {
    vec![format!("complete_multipart_upload {KEY} | upload-1 | 1=etag-1,2=etag-2")]
}

#[tokio::test]
async fn a_target_exists_when_its_key_does() {
    let t = s3();
    t.objects.stat_answers(KEY, [object_of(10), None]);
    assert!(t.store.exists(TARGET).await.unwrap());
    assert!(!t.store.exists(TARGET).await.unwrap());
    assert_eq!(t.store.directory().name, "shows-s3");
}

#[tokio::test]
async fn begin_starts_one_multipart_upload_for_the_file() {
    let t = s3();
    assert_eq!(t.store.begin(t.session_id, t.file_id, TARGET, 1_000).await.unwrap(), t.staged(Some("upload-1")));
    assert_eq!(t.objects.calls(), [format!("create_multipart_upload {KEY} | None")]);
}

#[tokio::test]
async fn an_empty_file_gets_no_multipart_upload() {
    let t = s3();
    // S3 refuses to complete an upload without parts
    assert_eq!(t.store.begin(t.session_id, t.file_id, TARGET, 0).await.unwrap(), t.staged(None));
    assert!(t.objects.calls().is_empty());
}

#[tokio::test]
async fn a_chunk_is_one_part_and_its_etag_is_handed_back() {
    let t = s3();
    // the offset plays no part: S3 knows parts by number
    let etag = t.store.write_chunk(&t.staged(Some("upload-1")), 16, 3, body_from_bytes(vec![0u8; 8]), 8).await.unwrap();
    assert_eq!(etag.as_deref(), Some("etag-3"));
    assert_eq!(t.objects.calls(), [format!("upload_part {KEY} | upload-1 | 3 | 8 bytes, announced 8")]);
}

#[tokio::test]
async fn a_chunk_for_a_file_without_multipart_upload_is_refused() {
    let t = s3();
    let message = failed(t.store.write_chunk(&t.staged(None), 0, 1, empty_body(), 1).await);
    assert!(message.contains(TARGET));
    assert!(t.objects.calls().is_empty());
}

#[tokio::test]
async fn complete_assembles_the_parts_and_checks_the_size() {
    let t = s3();
    t.objects.stat_answers(KEY, [None, object_of(1_000)]);

    t.store.complete(&t.staged(Some("upload-1")), &parts(), 1_000, false).await.unwrap();

    assert_eq!(t.completes(), completed());
    assert!(t.objects.calls_of("delete").is_empty());
}

#[tokio::test]
async fn complete_refuses_to_replace_an_existing_object_unless_asked_to() {
    let t = s3();
    t.objects.stat_answers(KEY, [object_of(555)]);

    match t.store.complete(&t.staged(Some("upload-1")), &parts(), 1_000, false).await {
        Err(StorageError::AlreadyExists(path)) => assert_eq!(path, TARGET),
        other => panic!("the existing object was not protected: {other:?}"),
    }
    assert!(t.completes().is_empty());
    assert!(t.objects.calls_of("delete").is_empty());
}

#[tokio::test]
async fn complete_with_overwrite_replaces_the_object() {
    let t = s3();
    t.objects.stat_answers(KEY, [object_of(1_000)]);

    t.store.complete(&t.staged(Some("upload-1")), &parts(), 1_000, true).await.unwrap();

    assert_eq!(t.completes(), completed());
}

#[tokio::test]
async fn complete_of_an_empty_file_puts_a_zero_byte_object() {
    let t = s3();
    t.objects.stat_answers(KEY, [None]);

    t.store.complete(&t.staged(None), &[], 0, false).await.unwrap();

    assert_eq!(t.objects.calls_of("put"), [format!("put {KEY} | 0 bytes, announced 0 | None")]);
    assert!(t.completes().is_empty());
}

#[tokio::test]
async fn an_object_of_the_wrong_size_is_removed_again() {
    let t = s3();
    t.objects.stat_answers(KEY, [None, object_of(900)]);

    let message = failed(t.store.complete(&t.staged(Some("upload-1")), &parts(), 1_000, false).await);

    assert_eq!(message, format!("Assembled 900 bytes for {TARGET}, expected 1000"));
    assert_eq!(t.objects.calls_of("delete"), [format!("delete {KEY}")]);
}

#[tokio::test]
async fn a_retried_complete_finds_the_work_done_in_the_bucket() {
    let t = s3();
    // The first attempt completed the upload, the caller's commit failed, the upload id is gone.
    t.objects.fail_complete("NoSuchUpload");
    t.objects.stat_answers(KEY, [object_of(1_000)]);

    t.store.complete(&t.staged(Some("upload-1")), &parts(), 1_000, true).await.unwrap();

    assert!(t.objects.calls_of("delete").is_empty());
}

#[tokio::test]
async fn a_failed_complete_that_left_no_object_fails() {
    let t = s3();
    t.objects.fail_complete("NoSuchUpload");
    t.objects.stat_answers(KEY, [None]);

    let message = failed(t.store.complete(&t.staged(Some("upload-1")), &parts(), 1_000, false).await);

    assert_eq!(message, "NoSuchUpload");
    assert!(t.objects.calls_of("delete").is_empty());
}

#[tokio::test]
async fn a_failed_complete_over_an_object_of_another_size_fails_and_keeps_that_object() {
    let t = s3();
    // overwrite: the old version is still there, and it is not ours to delete
    t.objects.fail_complete("EntityTooSmall");
    t.objects.stat_answers(KEY, [object_of(555)]);

    let message = failed(t.store.complete(&t.staged(Some("upload-1")), &parts(), 1_000, true).await);

    assert_eq!(message, "EntityTooSmall");
    assert!(t.objects.calls_of("delete").is_empty());
}

#[tokio::test]
async fn abort_discards_the_multipart_upload() {
    let t = s3();
    t.store.abort(&t.staged(Some("upload-1"))).await.unwrap();
    assert_eq!(t.objects.calls(), [format!("abort_multipart_upload {KEY} | upload-1")]);
}

#[tokio::test]
async fn abort_of_a_file_without_upload_and_of_a_session_touch_nothing() {
    let t = s3();
    t.store.abort(&t.staged(None)).await.unwrap();
    t.store.abort_session(t.session_id).await.unwrap();
    assert!(t.objects.calls().is_empty());
}

#[tokio::test]
async fn a_bucket_has_no_staging_to_measure_no_space_limit_and_counts_as_writable() {
    let t = s3();
    assert_eq!(t.store.staged_bytes(&t.staged(Some("upload-1"))).await.unwrap(), None);
    assert_eq!(t.store.usable_space().await, None);
    assert!(t.store.writable().await);
    // the default: nothing to check up front, so no folder can be "not writable"
    t.store.require_writable(&[TARGET.to_string()]).await.unwrap();
    assert!(t.objects.calls().is_empty());
}

#[tokio::test]
async fn a_whole_upload_lands_in_the_bucket_as_one_object() {
    let fake = Arc::new(crate::fake::FakeObjectStore::new("media"));
    let store = S3LibraryWriteStore::new(s3_directory("shows-s3", "s3://media/shows", "garage"), fake.clone());
    let (session, file) = (Uuid::new_v4(), Uuid::new_v4());

    let staged = store.begin(session, file, TARGET, 10).await.unwrap();
    let first = store.write_chunk(&staged, 0, 1, body_from_bytes("hello"), 5).await.unwrap().unwrap();
    let second = store.write_chunk(&staged, 5, 2, body_from_bytes("world"), 5).await.unwrap().unwrap();
    assert!(!store.exists(TARGET).await.unwrap());
    store.complete(&staged, &[UploadedPart::new(1, first), UploadedPart::new(2, second)], 10, false).await.unwrap();
    assert_eq!(fake.content(KEY).unwrap(), b"helloworld");

    let empty = store.begin(session, Uuid::new_v4(), "s3://media/shows/empty.nfo", 0).await.unwrap();
    store.complete(&empty, &[], 0, false).await.unwrap();
    assert_eq!(fake.content("shows/empty.nfo").unwrap(), b"");

    let abandoned = store.begin(session, Uuid::new_v4(), "s3://media/shows/abandoned.mkv", 10).await.unwrap();
    assert_eq!(fake.pending_uploads().len(), 1);
    store.abort(&abandoned).await.unwrap();
    assert!(fake.pending_uploads().is_empty());
}

// ---- the resolver ----

async fn insert_node(pool: &PgPool, name: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("insert into node_entity (id, date_created, date_updated, name, url) values ($1, now(), now(), $2, $3)")
        .bind(id)
        .bind(name)
        .bind(format!("http://{name}:8080"))
        .execute(pool)
        .await
        .unwrap();
    id
}

async fn insert_directory(pool: &PgPool, directory: &Directory) {
    sqlx::query(
        "insert into directory_entity (id, date_created, date_updated, node_entity_id, name, path, directory_type, \
         storage_kind, s3_connection, s3_bucket, s3_prefix) values ($1, now(), now(), $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(directory.id)
    .bind(directory.node_entity_id)
    .bind(&directory.name)
    .bind(&directory.path)
    .bind(&directory.directory_type)
    .bind(&directory.storage_kind)
    .bind(&directory.s3_connection)
    .bind(&directory.s3_bucket)
    .bind(&directory.s3_prefix)
    .execute(pool)
    .await
    .unwrap();
}

async fn attach(pool: &PgPool, directory: Uuid, node: Uuid) {
    sqlx::query("insert into directory_node (directory_entity_id, node_entity_id) values ($1, $2)")
        .bind(directory)
        .bind(node)
        .execute(pool)
        .await
        .unwrap();
}

fn resolver(db: &TestDb, registry: Arc<ObjectStoreRegistry>) -> LibraryWriteStoreResolver {
    LibraryWriteStoreResolver::new(db.pool.clone(), ThisNode::new("node-a", "http://node-a:8080", "1.0.0"), registry)
}

#[tokio::test]
async fn a_local_directory_is_served_and_written_by_its_owner_only() {
    let Some(db) = TestDb::create().await else { return };
    let subject = resolver(&db, Arc::new(ObjectStoreRegistry::default()));
    let this = insert_node(&db.pool, "node-a").await;
    let other = insert_node(&db.pool, "node-b").await;
    let tmp = tempfile::tempdir().unwrap();
    let mine = Directory { node_entity_id: Some(this), ..local_directory("disk1", tmp.path().to_str().unwrap()) };
    let theirs = Directory { node_entity_id: Some(other), ..local_directory("disk2", "/disk2") };
    insert_directory(&db.pool, &mine).await;
    insert_directory(&db.pool, &theirs).await;

    assert_eq!(subject.serving_node(&mine).await.unwrap().name, "node-a");
    assert_eq!(subject.serving_node(&theirs).await.unwrap().name, "node-b");
    assert!(subject.can_write(&mine).await.unwrap());
    assert!(!subject.can_write(&theirs).await.unwrap());

    let store = subject.store_for(&mine).await.unwrap();
    assert_eq!(store.directory().name, "disk1");
    assert!(store.writable().await);
    // staging is a folder on disk: this is the local store
    assert_eq!(store.staged_bytes(&Staged {
        session_id: Uuid::new_v4(),
        file_id: Uuid::new_v4(),
        target_path: format!("{}/a.mkv", mine.path),
        upload_id: None
    }).await.unwrap(), Some(0));

    match subject.store_for(&theirs).await {
        Err(StorageError::State(message)) => {
            assert_eq!(message, "Directory disk2 is not writable from this node; send the upload to its serving node");
        }
        _ => panic!("a store for the directory of another node"),
    }
    db.close().await;
}

#[tokio::test]
async fn only_a_library_directory_takes_uploads() {
    let Some(db) = TestDb::create().await else { return };
    let subject = resolver(&db, Arc::new(ObjectStoreRegistry::default()));
    let this = insert_node(&db.pool, "node-a").await;
    let cache = Directory {
        node_entity_id: Some(this),
        directory_type: "CACHE".to_string(),
        ..local_directory("node-a-cache-directory", "/cache")
    };
    match subject.store_for(&cache).await {
        Err(StorageError::InvalidArgument(message)) => {
            assert_eq!(message, "Directory node-a-cache-directory is not a library directory");
        }
        _ => panic!("a write store for a cache directory"),
    }
    db.close().await;
}

#[tokio::test]
async fn an_s3_directory_is_served_by_this_node_when_it_is_attached_and_else_by_one_that_is() {
    let Some(db) = TestDb::create().await else { return };
    let fake: Arc<dyn ObjectStore> = Arc::new(crate::fake::FakeObjectStore::new("media"));
    let subject = resolver(&db, registry_of("garage", fake));
    let directory = s3_directory("shows-s3", "s3://media/shows", "garage");
    insert_directory(&db.pool, &directory).await;

    // nobody attached yet: this node, which registers itself by being asked
    assert_eq!(directories::find_attached_nodes(&db.pool, directory.id).await.unwrap(), []);
    let this = subject.serving_node(&directory).await.unwrap();
    assert_eq!(this.name, "node-a");

    let other = insert_node(&db.pool, "node-b").await;
    attach(&db.pool, directory.id, other).await;
    assert_eq!(subject.serving_node(&directory).await.unwrap().name, "node-b");

    attach(&db.pool, directory.id, this.id).await;
    assert_eq!(subject.serving_node(&directory).await.unwrap().name, "node-a");
    let mut attached: Vec<String> =
        directories::find_attached_nodes(&db.pool, directory.id).await.unwrap().into_iter().map(|n| n.name).collect();
    attached.sort();
    assert_eq!(attached, ["node-a", "node-b"]);

    // the connection decides who can write, not the attachment
    assert!(subject.can_write(&directory).await.unwrap());
    let store = subject.store_for(&directory).await.unwrap();
    assert_eq!(store.usable_space().await, None);

    let offsite = s3_directory("offsite-s3", "s3://offsite/shows", "offsite");
    assert!(!subject.can_write(&offsite).await.unwrap());
    assert!(matches!(subject.store_for(&offsite).await, Err(StorageError::State(_))));
    db.close().await;
}
