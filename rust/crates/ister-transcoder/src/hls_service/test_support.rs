//! What the tests of the HLS service start from: a node over a database of its own, with a
//! recorded queue, a broker that answers what it is told, and a peer node that records uploads.

// Which of these a build uses depends on the tests that exist.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use async_trait::async_trait;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use ister_core::ffmpeg::Ffmpeg;
use ister_db::testing::TestDb;
use ister_node::{MediaFileInputResolver, NodeTokenManager, RemoteNodeClient};
use ister_storage::tmp::TmpStoreProvider;
use ister_storage::{ObjectStoreRegistry, S3Properties};
use tempfile::TempDir;
use tokio::sync::Semaphore;
use ister_wire::messages::{TranscodePassRequestedData, TranscodeRequestedData};
use uuid::Uuid;

use super::{HlsService, MediaFileLookup, MediaFileView, PgMediaFiles, QueueInspector, TranscodeEvents};
use crate::bitmap_subtitle_service::HlsBitmapSubtitleService;
use crate::ffprobe::{FfprobeError, SourceTiming, VideoTiming};
use crate::transcode_service::Probes;
use crate::transcode_service::test_support::{FakeFfmpeg, FakeProbes, await_until, real_settings, service_with, stop_copy_passes};
use crate::{MasterRequest, test_media};
use ister_wire::enums::SubtitleFormat;
use crate::playback_subtitles::{BurnInSupport, PlaybackSubtitles};
use crate::segment_upload::SegmentUploadCoordinator;
use crate::settings::TranscoderSettings;
use crate::shared_tmp::SharedTmpReadThrough;
use crate::subtitle_service::HlsSubtitleService;
use crate::transcode_service::HlsTranscodeService;

pub(super) const LOCAL_NODE_NAME: &str = "test-node";

/// The media files of the database, counting how often they were asked for.
pub(super) struct CountingLookup {
    inner: PgMediaFiles,
    pub(super) finds: AtomicUsize,
}

#[async_trait]
impl MediaFileLookup for CountingLookup {
    async fn find(&self, media_file_id: Uuid) -> Result<Option<MediaFileView>, sqlx::Error> {
        self.finds.fetch_add(1, Ordering::SeqCst);
        self.inner.find(media_file_id).await
    }
}

/// A queue that remembers what was put on it. Once it is told whose queue it is, a pass request
/// is handed straight to that service, as the consumer of the event does.
#[derive(Default)]
pub(super) struct RecordedEvents {
    pub(super) transcode_requested: Mutex<Vec<(TranscodeRequestedData, String)>>,
    pub(super) pass_requested: Mutex<Vec<(TranscodePassRequestedData, String)>>,
    consumer: OnceLock<Weak<HlsService>>,
}

impl RecordedEvents {
    pub(super) fn hand_passes_to(&self, service: &Arc<HlsService>) {
        self.consumer.set(Arc::downgrade(service)).expect("one consumer per queue");
    }

    pub(super) fn playlists_asked(&self) -> Vec<TranscodeRequestedData> {
        self.transcode_requested.lock().unwrap().iter().map(|(data, _)| data.clone()).collect()
    }

    pub(super) fn passes_asked(&self) -> Vec<TranscodePassRequestedData> {
        self.pass_requested.lock().unwrap().iter().map(|(data, _)| data.clone()).collect()
    }
}

#[async_trait]
impl TranscodeEvents for RecordedEvents {
    async fn send_transcode_requested(&self, data: TranscodeRequestedData, directory_name: &str) -> anyhow::Result<()> {
        self.transcode_requested.lock().unwrap().push((data, directory_name.to_string()));
        Ok(())
    }

    async fn send_transcode_pass_requested(
        &self,
        data: TranscodePassRequestedData,
        directory_name: &str,
    ) -> anyhow::Result<()> {
        self.pass_requested.lock().unwrap().push((data.clone(), directory_name.to_string()));
        if let Some(consumer) = self.consumer.get().and_then(Weak::upgrade) {
            consumer.start_pass(&data).await?;
        }
        Ok(())
    }
}

/// A broker on which every queue exists, until it is told otherwise.
pub(super) struct FakeQueues {
    pub(super) exist: AtomicBool,
    pub(super) asked: Mutex<Vec<String>>,
}

#[async_trait]
impl QueueInspector for FakeQueues {
    async fn queue_exists(&self, queue: &str) -> anyhow::Result<bool> {
        self.asked.lock().unwrap().push(queue.to_string());
        Ok(self.exist.load(Ordering::SeqCst))
    }
}

/// What another node received on `/transcode/upload`.
#[derive(Default)]
pub(super) struct Peer {
    /// Media file id and file name of every upload that was taken, in order.
    pub(super) uploads: Mutex<Vec<(String, String)>>,
    pub(super) attempts: AtomicUsize,
    /// Whether every upload is answered with an error.
    pub(super) refuses: AtomicBool,
}

impl Peer {
    pub(super) fn names(&self) -> Vec<String> {
        self.uploads.lock().unwrap().iter().map(|(_, name)| name.clone()).collect()
    }
}

/// Another node, as far as uploads to it go; its URL and what it received.
pub(super) async fn peer() -> (String, Arc<Peer>) {
    async fn upload(State(peer): State<Arc<Peer>>, UrlPath((id, name)): UrlPath<(String, String)>, _body: axum::body::Bytes) -> StatusCode {
        peer.attempts.fetch_add(1, Ordering::SeqCst);
        if peer.refuses.load(Ordering::SeqCst) {
            return StatusCode::INTERNAL_SERVER_ERROR;
        }
        peer.uploads.lock().unwrap().push((id, name));
        StatusCode::OK
    }
    let peer = Arc::new(Peer::default());
    let app = axum::Router::new()
        .route("/transcode/upload/{id}/{name}", axum::routing::post(upload))
        .with_state(peer.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, peer)
}

/// One stream row to be.
pub(super) struct StreamRow {
    pub(super) index: i32,
    pub(super) codec_type: &'static str,
    pub(super) codec_name: &'static str,
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) language: Option<&'static str>,
    pub(super) title: Option<&'static str>,
}

pub(super) fn video_stream(index: i32, width: i32, height: i32) -> StreamRow {
    StreamRow { index, codec_type: "VIDEO", codec_name: "h264", width, height, language: None, title: None }
}

pub(super) fn audio_stream(index: i32, language: &'static str, title: &'static str) -> StreamRow {
    sound(index, "aac", language, title)
}

pub(super) fn sound(index: i32, codec_name: &'static str, language: &'static str, title: &'static str) -> StreamRow {
    StreamRow { index, codec_type: "AUDIO", codec_name, width: 0, height: 0, language: Some(language), title: Some(title) }
}

/// An external SRT subtitle.
pub(super) fn subtitle_stream(index: i32, language: &'static str, title: &'static str) -> StreamRow {
    StreamRow {
        index,
        codec_type: "EXTERNAL_SUBTITLE",
        codec_name: "srt",
        width: 0,
        height: 0,
        language: Some(language),
        title: Some(title),
    }
}

/// A node named [`LOCAL_NODE_NAME`] with a LOCAL directory `test-dir` of its own.
pub(super) struct Node {
    pub(super) db: TestDb,
    pub(super) transcode: Arc<HlsTranscodeService>,
    pub(super) lookups: Arc<CountingLookup>,
    pub(super) events: Arc<RecordedEvents>,
    pub(super) queues: Arc<FakeQueues>,
    pub(super) hls: Arc<HlsService>,
    /// The directory of this node.
    pub(super) directory: Uuid,
}

impl Node {
    /// The node over a transcode service; `None` without a test database.
    pub(super) async fn assemble(
        transcode: Arc<HlsTranscodeService>,
        settings: &TranscoderSettings,
        burn_in_support: Option<Arc<dyn BurnInSupport + Send + Sync>>,
    ) -> Option<Self> {
        let db = TestDb::create().await?;
        let tokens = Arc::new(NodeTokenManager::fixed(db.pool.clone(), "node-token-123", "up"));
        let stores = Arc::new(ObjectStoreRegistry::of([]).unwrap());
        let resolver = Arc::new(MediaFileInputResolver::new(
            db.pool.clone(),
            tokens.clone(),
            stores.clone(),
            S3Properties::default(),
            LOCAL_NODE_NAME,
            "http://127.0.0.1:8080",
        ));
        let provider = Arc::new(TmpStoreProvider::of(None));
        let shared_tmp = Arc::new(SharedTmpReadThrough::new(provider.clone(), settings));
        let client = RemoteNodeClient::new(tokens);
        let uploads = Arc::new(SegmentUploadCoordinator::new(client.clone(), resolver.clone(), provider.clone(), settings));
        let ffmpeg = Arc::new(Ffmpeg::new("/nonexistent/ffmpeg-dir"));
        let mut subtitles = PlaybackSubtitles::new(
            HlsSubtitleService::new(ffmpeg.clone()),
            HlsBitmapSubtitleService::new(ffmpeg, "/usr/bin/mkvextract"),
            transcode.clone(),
            db.pool.clone(),
            client,
            resolver.clone(),
            stores,
            provider,
            shared_tmp.clone(),
            settings,
        );
        if let Some(support) = burn_in_support {
            subtitles = subtitles.with_burn_in_support(support);
        }
        let lookups = Arc::new(CountingLookup { inner: PgMediaFiles::new(db.pool.clone()), finds: AtomicUsize::new(0) });
        let events = Arc::new(RecordedEvents::default());
        let queues = Arc::new(FakeQueues { exist: AtomicBool::new(true), asked: Mutex::default() });
        let hls = HlsService::new(
            Arc::new(subtitles),
            transcode.clone(),
            lookups.clone(),
            events.clone(),
            resolver,
            queues.clone(),
            uploads,
            shared_tmp,
            settings,
        );
        let mut node = Self { db, transcode, lookups, events, queues, hls, directory: Uuid::nil() };
        node.directory = node.local_directory(LOCAL_NODE_NAME, "http://localhost:8080", "test-dir", "/test").await;
        Some(node)
    }

    /// A node with a LOCAL directory of its own.
    pub(super) async fn local_directory(&self, node_name: &str, node_url: &str, name: &str, path: &str) -> Uuid {
        let (node, directory) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("insert into node_entity (id, date_created, date_updated, name, url) values ($1, now(), now(), $2, $3)")
            .bind(node)
            .bind(node_name)
            .bind(node_url)
            .execute(&self.db.pool)
            .await
            .unwrap();
        sqlx::query(
            "insert into directory_entity (id, date_created, date_updated, node_entity_id, name, path, directory_type)
             values ($1, now(), now(), $2, $3, $4, 'LIBRARY')",
        )
        .bind(directory)
        .bind(node)
        .bind(name)
        .bind(path)
        .execute(&self.db.pool)
        .await
        .unwrap();
        directory
    }

    /// A media file of this node with these streams.
    pub(super) async fn media_file(&self, path: &str, streams: &[StreamRow]) -> Uuid {
        self.media_file_in(self.directory, path, streams).await
    }

    pub(super) async fn media_file_in(&self, directory: Uuid, path: &str, streams: &[StreamRow]) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into media_file_entity (id, date_created, date_updated, directory_entity_id, path, size)
             values ($1, now(), now(), $2, $3, 0)",
        )
        .bind(id)
        .bind(directory)
        .bind(path)
        .execute(&self.db.pool)
        .await
        .unwrap();
        for stream in streams {
            self.stream(id, stream).await;
        }
        id
    }

    /// Adds a stream to a media file; its id.
    pub(super) async fn stream(&self, media_file: Uuid, stream: &StreamRow) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into media_file_stream_entity
                (id, date_created, date_updated, media_file_entity_id, stream_index, codec_name, codec_type, width, height,
                 path, language, title)
             values ($1, now(), now(), $2, $3, $4, $5, $6, $7, '', $8, $9)",
        )
        .bind(id)
        .bind(media_file)
        .bind(stream.index)
        .bind(stream.codec_name)
        .bind(stream.codec_type)
        .bind(stream.width)
        .bind(stream.height)
        .bind(stream.language)
        .bind(stream.title)
        .execute(&self.db.pool)
        .await
        .unwrap();
        id
    }

    pub(super) async fn set_duration(&self, media_file: Uuid, milliseconds: i64) {
        sqlx::query("update media_file_entity set duration_in_milliseconds = $2 where id = $1")
            .bind(media_file)
            .bind(milliseconds)
            .execute(&self.db.pool)
            .await
            .unwrap();
    }

    pub(super) fn finds(&self) -> usize {
        self.lookups.finds.load(Ordering::SeqCst)
    }

    pub(super) fn cache_dir(&self, tmp_dir: &Path, media_file: Uuid) -> PathBuf {
        tmp_dir.join(media_file.to_string())
    }
}

/// An ffprobe that answers what a test told it ([`FakeProbes`]), and that a test can hold up or
/// listen in on.
#[derive(Default)]
pub(super) struct HookedProbes {
    pub(super) told: FakeProbes,
    /// The scan of a video announces itself on the first and waits for the second.
    pub(super) video_timing_gate: Mutex<Option<(Arc<Semaphore>, Arc<Semaphore>)>>,
    /// Called with the file whose stream ends are asked for.
    pub(super) on_stream_ends: Mutex<Option<Box<dyn Fn(&str) + Send + Sync>>>,
}

impl HookedProbes {
    /// How often the timing of any video was asked for.
    pub(super) fn video_timings_asked(&self) -> usize {
        self.told.asked.lock().unwrap().iter().filter(|asked| asked.starts_with("get_video_timing ")).count()
    }

    /// How often the duration of any file was asked for.
    pub(super) fn durations_asked(&self) -> usize {
        self.told.asked.lock().unwrap().iter().filter(|asked| asked.starts_with("get_total_duration ")).count()
    }
}

#[async_trait]
impl Probes for HookedProbes {
    async fn get_video_timing(&self, file_path: &str) -> Result<VideoTiming, FfprobeError> {
        let gate = self.video_timing_gate.lock().unwrap().clone();
        if let Some((scanning, release)) = gate {
            scanning.add_permits(1);
            release.acquire().await.expect("an open gate").forget();
        }
        self.told.get_video_timing(file_path).await
    }

    async fn scan_video_timing(&self, file_path: &str) -> Result<VideoTiming, FfprobeError> {
        self.told.scan_video_timing(file_path).await
    }

    async fn get_source_timing(&self, file_path: &str) -> Result<SourceTiming, FfprobeError> {
        self.told.get_source_timing(file_path).await
    }

    async fn get_stream_ends(&self, file_path: &str, total_duration: f64) -> BTreeMap<i32, f64> {
        if let Some(listener) = self.on_stream_ends.lock().unwrap().as_ref() {
            listener(file_path);
        }
        self.told.get_stream_ends(file_path, total_duration).await
    }

    async fn first_packet_at_or_after(&self, file_path: &str, stream_index: i32, at_or_after: f64) -> Result<f64, FfprobeError> {
        self.told.first_packet_at_or_after(file_path, stream_index, at_or_after).await
    }

    async fn first_packet_of(&self, segment_file: &str) -> Result<f64, FfprobeError> {
        self.told.first_packet_of(segment_file).await
    }

    async fn get_color_transfer(&self, file_path: &str) -> Result<Option<String>, FfprobeError> {
        self.told.get_color_transfer(file_path).await
    }

    async fn get_total_duration(&self, file_path: &str) -> Result<f64, FfprobeError> {
        self.told.get_total_duration(file_path).await
    }
}

/// A node whose FFmpeg and ffprobe run nothing.
pub(super) struct Fixture {
    pub(super) tmp: TempDir,
    pub(super) ffmpeg: Arc<FakeFfmpeg>,
    pub(super) probes: Arc<HookedProbes>,
    pub(super) node: Node,
}

/// What a [`Fixture`] is made with, where it is not the usual.
#[derive(Default)]
pub(super) struct Setup {
    pub(super) burn_in_support: Option<Arc<dyn BurnInSupport + Send + Sync>>,
}

impl Fixture {
    pub(super) async fn create() -> Option<Self> {
        Self::create_with(|_| {}).await
    }

    /// As [`Fixture::create`], on settings the caller adjusted.
    pub(super) async fn create_with(adjust: impl FnOnce(&mut TranscoderSettings)) -> Option<Self> {
        Self::set_up(adjust, Setup::default()).await
    }

    pub(super) async fn set_up(adjust: impl FnOnce(&mut TranscoderSettings), setup: Setup) -> Option<Self> {
        let tmp = TempDir::new().unwrap();
        let mut settings = TranscoderSettings::with_tmp_dir(tmp.path());
        settings.segment_timeout = Duration::from_millis(5000);
        settings.max_concurrent_files = 10;
        settings.max_concurrent_passes = 4;
        settings.max_background_files = 10;
        settings.max_background_passes = 4;
        settings.pass_timeout_multiplier = 4.0;
        settings.pass_timeout_min = Duration::from_secs(1800);
        settings.cache_retention = Duration::from_secs(2 * 3600);
        adjust(&mut settings);
        let ffmpeg = Arc::new(FakeFfmpeg::new());
        let probes = Arc::new(HookedProbes::default());
        let transcode = HlsTranscodeService::new(ffmpeg.clone(), probes.clone(), settings.clone());
        let node = Node::assemble(transcode, &settings, setup.burn_in_support).await?;
        Some(Self { tmp, ffmpeg, probes, node })
    }

    pub(super) fn hls(&self) -> &Arc<HlsService> {
        &self.node.hls
    }

    /// The cache directory of a media file; it is not created.
    pub(super) fn cache_dir(&self, media_file: Uuid) -> PathBuf {
        self.node.cache_dir(self.tmp.path(), media_file)
    }

    /// The cache directory of a media file, created.
    pub(super) fn existing_cache_dir(&self, media_file: Uuid) -> PathBuf {
        let cache_dir = self.cache_dir(media_file);
        std::fs::create_dir_all(&cache_dir).unwrap();
        cache_dir
    }

    /// A video whose keyframes are these and whose duration is this.
    pub(super) fn probed(&self, file_path: &str, keyframes: &[f64], duration: f64) {
        self.probes.told.video_timing(file_path, timing(keyframes));
        self.probes.told.duration(file_path, duration);
    }

    /// Passes must not outlive a test: a lingering one writes into the directory that is being
    /// deleted.
    pub(super) async fn close(self) {
        stop_copy_passes(&self.node.transcode).await;
        self.node.db.close().await;
    }
}

/// A video probe that pins nothing down: NaN ends mean "could not be measured", so the grid
/// falls back to the container duration and nothing is trimmed.
pub(super) fn timing(keyframes: &[f64]) -> VideoTiming {
    VideoTiming { cut_candidates: keyframes.to_vec(), last_keyframe: f64::NAN, last_packet_end: f64::NAN }
}

/// A node on the real FFmpeg with one film of its own, whose playlists are out (transcode only,
/// WebVTT). Only the broker is a stand-in: a pass request is handed straight to the service, as
/// the consumer of the event does.
pub(super) struct FilmFixture {
    pub(super) temp_dir: TempDir,
    pub(super) ffmpeg: Arc<Ffmpeg>,
    pub(super) node: Node,
    pub(super) id: Uuid,
    pub(super) source: PathBuf,
    pub(super) cache_dir: PathBuf,
}

impl FilmFixture {
    /// The fixture, or `None` (and a line saying why) when these tests cannot run here. The film
    /// is h264 640x360 with English sound; `b_frames` and `audio_codec` as
    /// [`test_media::source_with`] takes them. `prepare` sees the node before the playlists are
    /// generated.
    pub(super) async fn create(
        seconds: f64,
        audio_codec: &str,
        b_frames: i32,
        prepare: impl FnOnce(&Node),
    ) -> Option<Self> {
        if !test_media::ffmpeg_installed() {
            eprintln!("skipped: ffmpeg not installed");
            return None;
        }
        let ffmpeg = Arc::new(test_media::ffmpeg());
        if !test_media::supports_seek_passes(&ffmpeg) {
            eprintln!("skipped: passes that begin halfway need FFmpeg 9 or newer");
            return None;
        }
        let temp_dir = TempDir::new().unwrap();
        let tmp = temp_dir.path().join("tmp");
        std::fs::create_dir(&tmp).unwrap();
        let settings = real_settings(&tmp);
        let transcode = service_with(&ffmpeg, settings.clone());
        let Some(node) = Node::assemble(transcode, &settings, None).await else {
            eprintln!("skipped: no test database");
            return None;
        };
        let source = test_media::source_with(&ffmpeg, temp_dir.path(), seconds, seconds, "film.mkv", audio_codec, b_frames).await;
        sqlx::query("update directory_entity set path = $2 where id = $1")
            .bind(node.directory)
            .bind(temp_dir.path().to_string_lossy().into_owned())
            .execute(&node.db.pool)
            .await
            .unwrap();
        let mut sound = sound(1, "ac3", "eng", "English");
        sound.title = None;
        let id = node.media_file(&source.to_string_lossy(), &[video_stream(0, 640, 360), sound]).await;
        prepare(&node);
        node.hls.register_background_pass_resume();
        node.events.hand_passes_to(&node.hls);
        let wanted = MasterRequest::new(false, true, SubtitleFormat::Webvtt);
        assert!(node.hls.generate_all_playlists(id, &wanted, None).await.unwrap());
        let cache_dir = tmp.join(id.to_string());
        Some(Self { temp_dir, ffmpeg, node, id, source, cache_dir })
    }

    pub(super) fn hls(&self) -> &Arc<HlsService> {
        &self.node.hls
    }

    /// The pass requests that were sent, in order.
    pub(super) fn requested(&self) -> Vec<TranscodePassRequestedData> {
        self.node.events.passes_asked()
    }

    /// The size of a video segment of the 480p rendition, once it is there.
    pub(super) async fn video_size(&self, index: i32) -> u64 {
        let segment = self.hls().get_video_segment(self.id, &video(index)).await.unwrap();
        std::fs::metadata(segment).unwrap().len()
    }

    pub(super) async fn await_no_video_pass_running(&self, timeout: Duration) {
        let rendition = format!("{}_video_480p", self.id);
        await_until(timeout, "no pass of the 480p video is running", || self.node.transcode.active_starts(&rendition).is_empty())
            .await;
    }

    pub(super) async fn close(self) {
        stop_copy_passes(&self.node.transcode).await;
        self.node.db.close().await;
    }
}

/// The name of a segment of the 480p video.
pub(super) fn video(index: i32) -> String {
    format!("seg_video_480p_{index:05}.ts")
}
