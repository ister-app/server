//! The extraction of one stream from the message to the row: on the node that has the file,
//! and on a node that helps another one.

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use common::world::{World, ffmpeg_dir, has_ffmpeg};
use ister_core::messaging::Handler;
use ister_db::rows::{MediaFile, MediaFileStream};
use ister_disk::store::{self, DirectoryContext, NewMediaFile};
use ister_disk::subtitle_extract::{SubtitleExtractRequestedHandler, SubtitleExtractionProcessor, SubtitleExtractor};
use ister_wire::EventType;
use ister_wire::messages::SubtitleExtractRequestedData;
use sqlx::PgPool;
use uuid::Uuid;

struct Fixture {
    world: World,
    media_file: MediaFile,
    /// The second subtitle stream of the file: index 2, rank 1, Dutch, ASS.
    stream_id: Uuid,
}

/// `a.mkv` with streams 0 = sound, 1 = SubRip "Hello" (eng), 2 = ASS "Hallo" (dut).
fn write_mkv(mkv: &Path) {
    let dir = mkv.parent().unwrap();
    std::fs::create_dir_all(dir).unwrap();
    let (english, dutch) = (dir.join("en.srt"), dir.join("nl.srt"));
    std::fs::write(&english, "1\n00:00:00,100 --> 00:00:00,900\nHello\n\n").unwrap();
    std::fs::write(&dutch, "1\n00:00:00,200 --> 00:00:00,800\nHallo\n\n").unwrap();
    let status = std::process::Command::new(ffmpeg_dir().join("ffmpeg"))
        .args(["-loglevel", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=1", "-i"])
        .arg(&english)
        .arg("-i")
        .arg(&dutch)
        .args(["-map", "0:a", "-map", "1:s", "-map", "2:s", "-c:a", "libopus", "-c:s:0", "subrip", "-c:s:1", "ass"])
        .args(["-metadata:s:s:0", "language=eng", "-metadata:s:s:1", "language=dut", "-y"])
        .arg(mkv)
        .status()
        .unwrap();
    assert!(status.success());
}

async fn insert_stream(
    pool: &PgPool,
    media_file_id: Uuid,
    index: i32,
    codec_type: &str,
    codec_name: &str,
    language: Option<&str>,
    path: &str,
) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into media_file_stream_entity
           (id, date_created, date_updated, media_file_entity_id, stream_index, codec_name, codec_type, width, height,
            path, language, title)
         values ($1, now(), now(), $2, $3, $4, $5, 0, 0, $6, $7, $8)",
    )
    .bind(id)
    .bind(media_file_id)
    .bind(index)
    .bind(codec_name)
    .bind(codec_type)
    .bind(path)
    .bind(language)
    .bind((codec_type == "SUBTITLE").then(|| format!("Track {index}")))
    .execute(pool)
    .await
    .unwrap();
    id
}

impl Fixture {
    /// The file in `ctx`, with its stream rows; on disk when the directory is this node's.
    async fn in_directory(world: World, ctx: &DirectoryContext, on_disk: bool) -> Self {
        let path = format!("{}/tv/a.mkv", ctx.directory.path);
        if on_disk {
            write_mkv(Path::new(&path));
        }
        let mut conn = world.pool().acquire().await.unwrap();
        let new = NewMediaFile { directory_id: ctx.directory.id, path: &path, size: 1, ..Default::default() };
        let media_file = store::insert_media_file(&mut conn, &new).await.unwrap();
        drop(conn);
        // Not in the order of their index, as rows come.
        let stream_id = insert_stream(world.pool(), media_file.id, 2, "SUBTITLE", "ass", Some("dut"), &path).await;
        insert_stream(world.pool(), media_file.id, 0, "AUDIO", "opus", None, &path).await;
        insert_stream(world.pool(), media_file.id, 1, "SUBTITLE", "subrip", Some("eng"), &path).await;
        Self { world, media_file, stream_id }
    }

    async fn local() -> Option<Self> {
        if !has_ffmpeg() {
            return None;
        }
        let world = World::create().await?;
        let ctx = world.library_directory("SHOW", "disk1").await;
        Some(Self::in_directory(world, &ctx, true).await)
    }

    fn processor(&self) -> SubtitleExtractionProcessor {
        SubtitleExtractionProcessor::new(self.world.deps.clone())
    }

    fn broken_processor(&self) -> SubtitleExtractionProcessor {
        let extractor = SubtitleExtractor::new(Path::new("/nonexistent/ffmpeg/dir"));
        SubtitleExtractionProcessor::with_extractor(self.world.deps.clone(), extractor)
    }

    fn srt_name(&self) -> String {
        format!("{}_2_nld.srt", self.media_file.id)
    }

    async fn streams(&self) -> Vec<MediaFileStream> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select {} from media_file_stream_entity where media_file_entity_id = $1 order by stream_index, codec_type",
            MediaFileStream::COLUMNS
        )))
        .bind(self.media_file.id)
        .fetch_all(self.world.pool())
        .await
        .unwrap()
    }

    async fn external(&self) -> Vec<MediaFileStream> {
        self.streams().await.into_iter().filter(|stream| stream.codec_type == "EXTERNAL_SUBTITLE").collect()
    }

    async fn source(&self) -> MediaFileStream {
        self.streams().await.into_iter().find(|stream| stream.id == self.stream_id).unwrap()
    }

    fn tmp(&self) -> PathBuf {
        self.world.tmp.path().join("tmp")
    }

    fn stream_tmp(&self) -> PathBuf {
        self.tmp().join("subtitles").join(self.media_file.id.to_string()).join(self.stream_id.to_string())
    }
}

#[tokio::test]
async fn local_extraction_writes_into_the_cache_and_stores_the_row() {
    let Some(fixture) = Fixture::local().await else { return };

    fixture.processor().process(fixture.media_file.id, fixture.stream_id).await.unwrap();

    let rows = fixture.external().await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    let in_cache = Path::new(&fixture.world.cache.path).join(fixture.srt_name());
    assert_eq!(row.path, in_cache.to_str().unwrap());
    assert_eq!(row.stream_index, Some(2));
    assert_eq!(row.codec_name, "subtitle srt");
    assert_eq!(row.language.as_deref(), Some("nld"));
    assert_eq!(row.title.as_deref(), Some("Track 2"));
    assert_eq!((row.width, row.height, row.extraction_failed), (0, 0, None));
    // The rank among the subtitle streams counts subtitle streams only: the sound at index 0
    // does not count, so the second subtitle is the Dutch one.
    let text = std::fs::read_to_string(&in_cache).unwrap();
    assert!(text.contains("Hallo") && !text.contains("Hello"), "{text}");
    assert_eq!(fixture.source().await.extraction_failed, None);
    assert!(!fixture.stream_tmp().exists(), "tmp cleaned up");

    // The message once more: the row is there, nothing is done.
    fixture.broken_processor().process(fixture.media_file.id, fixture.stream_id).await.unwrap();
    assert_eq!(fixture.external().await.len(), 1);
    assert_eq!(fixture.source().await.extraction_failed, None);
    fixture.world.close().await;
}

#[tokio::test]
async fn the_handler_hands_the_message_to_the_processor() {
    let Some(fixture) = Fixture::local().await else { return };
    let handler = SubtitleExtractRequestedHandler::new(fixture.world.deps.clone());
    assert_eq!(handler.handles(), EventType::SubtitleExtractRequested);
    let message = SubtitleExtractRequestedData {
        event_type: Some(EventType::SubtitleExtractRequested),
        media_file_entity_uuid: Some(fixture.media_file.id),
        subtitle_stream_entity_uuid: Some(fixture.stream_id),
        ..Default::default()
    };
    let no_stream = SubtitleExtractRequestedData { subtitle_stream_entity_uuid: None, ..message.clone() };
    assert!(!handler.handle(no_stream).await.unwrap_err().is_retryable());
    let no_file = SubtitleExtractRequestedData { media_file_entity_uuid: None, ..message.clone() };
    assert!(!handler.handle(no_file).await.unwrap_err().is_retryable());

    handler.handle(message.clone()).await.unwrap();
    assert_eq!(fixture.external().await.len(), 1);
    // Nothing follows an extraction.
    assert!(fixture.world.sent().is_empty());

    // A stream that is gone, one that is no subtitle, and a file that is gone: nothing to do.
    let gone = SubtitleExtractRequestedData { subtitle_stream_entity_uuid: Some(Uuid::new_v4()), ..message.clone() };
    handler.handle(gone).await.unwrap();
    let audio = fixture.streams().await.into_iter().find(|stream| stream.codec_type == "AUDIO").unwrap();
    handler.handle(SubtitleExtractRequestedData { subtitle_stream_entity_uuid: Some(audio.id), ..message.clone() }).await.unwrap();
    let first = fixture.streams().await.into_iter().find(|stream| stream.codec_name == "subrip").unwrap();
    let no_such_file = SubtitleExtractRequestedData {
        media_file_entity_uuid: Some(Uuid::new_v4()),
        subtitle_stream_entity_uuid: Some(first.id),
        ..message
    };
    handler.handle(no_such_file).await.unwrap();
    assert_eq!(fixture.external().await.len(), 1);

    let listeners = ister_disk::subtitle_extract::listeners(&fixture.world.deps);
    assert_eq!(listeners.len(), 1);
    assert_eq!(listeners[0].event(), EventType::SubtitleExtractRequested);
    let expected = fixture
        .world
        .deps
        .queue_names
        .queues_for("app.ister.server.SubtitleExtractRequested", ister_core::queues::HelperJob::Subtitles);
    assert_eq!(listeners[0].queues(), expected);
    fixture.world.close().await;
}

#[tokio::test]
async fn a_tool_failure_flags_the_source_row() {
    let Some(fixture) = Fixture::local().await else { return };

    fixture.broken_processor().process(fixture.media_file.id, fixture.stream_id).await.unwrap();

    assert_eq!(fixture.source().await.extraction_failed, Some(true));
    assert!(fixture.external().await.is_empty());
    assert!(!fixture.stream_tmp().exists());

    // A flagged stream is not tried again, also not by an ffmpeg that works.
    fixture.processor().process(fixture.media_file.id, fixture.stream_id).await.unwrap();
    assert!(fixture.external().await.is_empty());
    fixture.world.close().await;
}

#[tokio::test]
async fn a_picture_subtitle_is_neither_extracted_nor_flagged() {
    let Some(fixture) = Fixture::local().await else { return };
    let path = &fixture.media_file.path;
    let pgs = insert_stream(fixture.world.pool(), fixture.media_file.id, 3, "SUBTITLE", "hdmv_pgs_subtitle", None, path).await;

    fixture.processor().process(fixture.media_file.id, pgs).await.unwrap();

    assert!(fixture.external().await.is_empty());
    assert!(fixture.streams().await.iter().all(|stream| stream.extraction_failed.is_none()));
    fixture.world.close().await;
}

#[tokio::test]
async fn skips_when_an_extracted_row_already_exists() {
    let Some(fixture) = Fixture::local().await else { return };
    insert_stream(fixture.world.pool(), fixture.media_file.id, 2, "EXTERNAL_SUBTITLE", "subtitle srt", None, "/x.srt").await;

    // An extractor that would fail, and flag the stream, if it were asked.
    fixture.broken_processor().process(fixture.media_file.id, fixture.stream_id).await.unwrap();

    assert_eq!(fixture.source().await.extraction_failed, None);
    assert_eq!(fixture.external().await.len(), 1);
    assert!(!fixture.tmp().join("subtitles").exists());
    fixture.world.close().await;
}

/// The node that has the file, as a helper sees it: it serves the file and takes the SRT.
#[derive(Clone)]
struct Owner {
    mkv: Arc<Vec<u8>>,
    uploads: Arc<Mutex<Vec<(String, String, Vec<u8>)>>>,
    refuse: bool,
    /// Deletes the stream rows of this file when the SRT arrives, as a re-analysis would.
    rewrite: Option<(PgPool, Uuid)>,
    /// What was in the helper's tmp directory for this file while the upload arrived.
    tmp: PathBuf,
    seen_in_tmp: Arc<Mutex<Vec<PathBuf>>>,
}

async fn download(State(owner): State<Owner>, Query(query): Query<HashMap<String, String>>) -> (StatusCode, Vec<u8>) {
    if query.get("token").map(String::as_str) != Some("download-token") {
        return (StatusCode::FORBIDDEN, Vec::new());
    }
    (StatusCode::OK, owner.mkv.to_vec())
}

async fn upload(
    State(owner): State<Owner>,
    UrlPath(name): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> StatusCode {
    if owner.refuse {
        return StatusCode::FORBIDDEN;
    }
    if let Ok(entries) = std::fs::read_dir(&owner.tmp) {
        owner.seen_in_tmp.lock().unwrap().extend(entries.flatten().map(|entry| entry.path()));
    }
    if let Some((pool, media_file_id)) = &owner.rewrite {
        sqlx::query("delete from media_file_stream_entity where media_file_entity_id = $1")
            .bind(media_file_id)
            .execute(pool)
            .await
            .unwrap();
    }
    owner.uploads.lock().unwrap().push((name, query["token"].clone(), body.to_vec()));
    StatusCode::OK
}

struct Remote {
    fixture: Fixture,
    owner: Owner,
}

/// The file is in a directory of another node, which this node helps.
async fn remote(refuse: bool, rewrite: bool) -> Option<Remote> {
    if !has_ffmpeg() {
        return None;
    }
    let world = World::create().await?;
    let scratch = world.tmp.path().join("owner");
    write_mkv(&scratch.join("a.mkv"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());

    let owner_id = Uuid::new_v4();
    sqlx::query("insert into node_entity (id, date_created, date_updated, name, url, version) values ($1, now(), now(), 'owner', $2, '1')")
        .bind(owner_id)
        .bind(&url)
        .execute(world.pool())
        .await
        .unwrap();
    let ctx = world.library_directory("SHOW", "owner-disk1").await;
    sqlx::query("update directory_entity set node_entity_id = $2, path = '/owner/disk1' where id = $1")
        .bind(ctx.directory.id)
        .bind(owner_id)
        .execute(world.pool())
        .await
        .unwrap();
    sqlx::query(
        "insert into directory_entity (id, date_created, date_updated, node_entity_id, name, path, directory_type, storage_kind)
         values ($1, now(), now(), $2, 'owner-cache-directory', '/owner/cache', 'CACHE', 'LOCAL')",
    )
    .bind(Uuid::new_v4())
    .bind(owner_id)
    .execute(world.pool())
    .await
    .unwrap();
    let directory = store::find_directory(world.pool(), ctx.directory.id).await.unwrap().unwrap();
    let ctx = store::context_of(world.pool(), directory).await.unwrap();
    let fixture = Fixture::in_directory(world, &ctx, false).await;

    let owner = Owner {
        mkv: Arc::new(std::fs::read(scratch.join("a.mkv")).unwrap()),
        uploads: Arc::default(),
        refuse,
        rewrite: rewrite.then(|| (fixture.world.pool().clone(), fixture.media_file.id)),
        tmp: fixture.stream_tmp(),
        seen_in_tmp: Arc::default(),
    };
    let app = axum::Router::new()
        .route("/mediaFile/{id}/download", get(download))
        .route("/cache/upload/{name}", post(upload))
        .with_state(owner.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Some(Remote { fixture, owner })
}

#[tokio::test]
async fn remote_extraction_uploads_to_the_owner_and_records_the_owner_path() {
    let Some(Remote { fixture, owner }) = remote(false, false).await else { return };
    // The streams of one file are done side by side: finishing one must leave the work
    // directory of another alone.
    let sibling = fixture.stream_tmp().parent().unwrap().join("other-stream");
    std::fs::create_dir_all(&sibling).unwrap();
    std::fs::write(sibling.join("x.srt"), "in progress").unwrap();

    fixture.processor().process(fixture.media_file.id, fixture.stream_id).await.unwrap();

    let uploads = owner.uploads.lock().unwrap().clone();
    assert_eq!(uploads.len(), 1);
    assert_eq!((uploads[0].0.as_str(), uploads[0].1.as_str()), (fixture.srt_name().as_str(), "upload-token"));
    let text = String::from_utf8(uploads[0].2.clone()).unwrap();
    assert!(text.contains("Hallo") && !text.contains("Hello"), "{text}");
    // Extracted in the helper's tmp directory, in the directory of this stream.
    assert_eq!(*owner.seen_in_tmp.lock().unwrap(), [fixture.stream_tmp().join(fixture.srt_name())]);

    let rows = fixture.external().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].path, format!("/owner/cache/{}", fixture.srt_name()));
    assert_eq!(rows[0].language.as_deref(), Some("nld"));
    assert!(!fixture.stream_tmp().exists(), "tmp cleaned up");
    assert!(sibling.join("x.srt").exists(), "the work directory of a sibling stream is untouched");
    // Nothing landed in the cache of the helper.
    assert_eq!(std::fs::read_dir(&fixture.world.cache.path).unwrap().count(), 0);
    fixture.world.close().await;
}

#[tokio::test]
async fn an_upload_failure_is_retried_not_flagged() {
    let Some(Remote { fixture, .. }) = remote(true, false).await else { return };

    let error = fixture.processor().process(fixture.media_file.id, fixture.stream_id).await.unwrap_err();

    assert!(error.is_retryable(), "{error}");
    assert!(error.to_string().contains("Subtitle extraction of"), "{error}");
    assert!(fixture.external().await.is_empty());
    assert_eq!(fixture.source().await.extraction_failed, None);
    assert!(!fixture.stream_tmp().exists());
    fixture.world.close().await;
}

/// A re-analysis wrote the stream rows anew while the extraction ran: the result belongs to
/// nothing any more.
#[tokio::test]
async fn drops_the_result_when_the_source_row_is_gone() {
    let Some(Remote { fixture, owner }) = remote(false, true).await else { return };

    fixture.processor().process(fixture.media_file.id, fixture.stream_id).await.unwrap();

    assert_eq!(owner.uploads.lock().unwrap().len(), 1);
    assert_eq!(fixture.world.count("media_file_stream_entity").await, 0);
    fixture.world.close().await;
}

#[tokio::test]
async fn an_owner_without_a_cache_directory_is_a_failure_of_the_message() {
    let Some(Remote { fixture, owner }) = remote(false, false).await else { return };
    sqlx::query("delete from directory_entity where name = 'owner-cache-directory'")
        .execute(fixture.world.pool())
        .await
        .unwrap();

    let error = fixture.processor().process(fixture.media_file.id, fixture.stream_id).await.unwrap_err();

    assert!(error.to_string().contains("Node owner has no cache directory"), "{error}");
    assert!(owner.uploads.lock().unwrap().is_empty());
    assert_eq!(fixture.source().await.extraction_failed, None);
    fixture.world.close().await;
}
