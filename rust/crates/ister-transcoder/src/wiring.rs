//! The transcoder of a node as one whole: its services built from the configuration, the
//! queues its handlers consume, and the jobs that run on a clock.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ister_config::Config;
use ister_core::ffmpeg::{BackgroundFfmpeg, Ffmpeg};
use ister_core::messaging::{Broker, Listener, MessageSender};
use ister_core::queues::DirectoryQueueNames;
use ister_core::schedule::Scheduler;
use ister_core::status::ClusterStatus;
use ister_node::{MediaFileInputResolver, NodeTokenManager, RemoteNodeClient};
use ister_storage::config::{S3Properties, SharedStorageProperties};
use ister_storage::registry::ObjectStoreRegistry;
use ister_storage::tmp::TmpStoreProvider;
use sqlx::PgPool;
use uuid::Uuid;

use crate::activity_publisher::{self, TranscodeActivityPublisher};
use crate::bitmap_subtitle_service::HlsBitmapSubtitleService;
use crate::burn_in_support::FfmpegBurnInSupport;
use crate::cleanup_scheduler::TmpTranscodeCleanupScheduler;
use crate::ffprobe::FfprobeService;
use crate::handlers::{TranscodePassRequestedHandler, TranscodeRequestedHandler};
use crate::hls_service::{HlsService, PgMediaFiles};
use crate::keyframe_grid_store::KeyframeGridStore;
use crate::media_file_subjects::MediaFileSubjects;
use crate::playback_subtitles::PlaybackSubtitles;
use crate::queue_inspector::BrokerQueues;
use crate::queue_names::TranscoderQueueNames;
use crate::segment_upload::SegmentUploadCoordinator;
use crate::settings::TranscoderSettings;
use crate::shared_tmp::SharedTmpReadThrough;
use crate::subtitle_service::HlsSubtitleService;
use crate::transcode_service::{self, FfmpegRunner, HlsTranscodeService, ProcessFfmpeg};
use crate::transcode_state::{FileState, TranscodeStateService};
use crate::viewer_demand::{PlaybackSessions, Viewer, ViewerDemand};

/// The name of the job that publishes this node's transcode activity.
pub const ACTIVITY_JOB: &str = "transcode-activity";
/// The name of the job that removes cache directories nobody used for the retention time.
pub const RETENTION_JOB: &str = "transcode-cache-retention";
/// The name of the job that removes the tmp directories of media files that are gone.
pub const TMP_CLEANUP_JOB: &str = "tmp-transcode-cleanup";

/// How long the passes that are running get to end when the node stops, before they are
/// interrupted.
pub const SHUT_DOWN_WAIT: Duration = Duration::from_secs(5);

/// Makes of the FFmpeg of this node the one its passes are run with.
pub type RunnerWrap = dyn Fn(Arc<dyn FfmpegRunner>) -> Arc<dyn FfmpegRunner>;

/// Everything the transcoder of a node consists of. Used behind an [`Arc`]; every part is shared.
pub struct TranscoderDeps {
    pub settings: TranscoderSettings,
    pub pool: PgPool,
    pub hls: Arc<HlsService>,
    pub transcode: Arc<HlsTranscodeService>,
    pub viewer_demand: Arc<ViewerDemand>,
    pub state: Arc<TranscodeStateService>,
    pub activity: Arc<TranscodeActivityPublisher>,
    pub cleanup: Arc<TmpTranscodeCleanupScheduler>,
    pub queue_names: TranscoderQueueNames,
    pub subjects: MediaFileSubjects,
    /// `spring.rabbitmq.listener.simple.concurrency`: consumers per listener.
    pub concurrency: usize,
}

/// The playback sessions of the cluster, as the status fan-out brings them to this node.
struct ClusterSessions(Arc<ClusterStatus>);

impl PlaybackSessions for ClusterSessions {
    fn viewers_of(&self, media_file_id: Uuid) -> Vec<Viewer> {
        self.0
            .sessions
            .viewers_of(media_file_id, Utc::now())
            .into_iter()
            .map(|viewer| Viewer {
                position_in_milliseconds: viewer.position_in_milliseconds,
                // A pause that began in the future (two clocks apart) has lasted no time yet.
                paused_for: viewer.paused_for.to_std().unwrap_or_default(),
            })
            .collect()
    }
}

impl TranscoderDeps {
    /// The transcoder of this node.
    ///
    /// - `config`: the configuration of the node; every key the transcoder reads
    /// - `pool`: the database
    /// - `broker`: the RabbitMQ connection, asked whether a transcode queue exists
    /// - `sender`: where the transcode events and the activity of this node are published
    /// - `status`: the state of the cluster; its playback sessions decide which passes have a viewer
    /// - `stores`: the S3 connections of the node (the shared tmp store, subtitles in a bucket)
    /// - `tokens`: the tokens nodes authenticate to each other with
    /// - `ffmpeg`: the FFmpeg installation, whose version the caller has checked
    ///   ([`Ffmpeg::check_version`])
    /// - `elsewhere`: puts something in front of the FFmpeg of this node, such as the computers
    ///   that joined the cluster to run FFmpeg for it
    ///
    /// Creates the nice wrappers of background passes below the tmp dir and removes the work
    /// directories passes of an earlier run left there.
    #[allow(clippy::too_many_arguments)] // wiring, one shared part of the node per argument
    pub fn from_config(
        config: &Config,
        pool: PgPool,
        broker: Broker,
        sender: MessageSender,
        status: Arc<ClusterStatus>,
        stores: Arc<ObjectStoreRegistry>,
        tokens: Arc<NodeTokenManager>,
        ffmpeg: Arc<Ffmpeg>,
        elsewhere: Option<&RunnerWrap>,
    ) -> anyhow::Result<Arc<Self>> {
        let settings = TranscoderSettings::from_config(config)?;
        let queue_names = TranscoderQueueNames::new(DirectoryQueueNames::from_config(config)?);
        let concurrency = config.parse_or("spring.rabbitmq.listener.simple.concurrency", "number", 1)?;
        let tmp_stores = Arc::new(TmpStoreProvider::new(&SharedStorageProperties::from_config(config)?, &stores)?);
        let inputs = Arc::new(MediaFileInputResolver::from_config(
            config,
            pool.clone(),
            tokens.clone(),
            stores.clone(),
            S3Properties::from_config(config)?,
        )?);
        let remote = RemoteNodeClient::new(tokens);

        let probes = FfprobeService::new(&ffmpeg, &settings);
        let runner = ProcessFfmpeg::new(ffmpeg.clone(), BackgroundFfmpeg::from_config(config)?);
        let runner: Arc<dyn FfmpegRunner> = Arc::new(runner);
        let runner = match elsewhere {
            Some(wrap) => wrap(runner),
            None => runner,
        };
        let transcode = HlsTranscodeService::new(runner, Arc::new(probes), settings.clone());
        transcode.set_keyframe_grid_store(Arc::new(KeyframeGridStore::new(pool.clone())));
        let viewer_demand = Arc::new(ViewerDemand::new(Arc::new(ClusterSessions(status.clone())), settings.demand));
        transcode.set_viewer_demand(viewer_demand.clone());

        let shared_tmp = Arc::new(SharedTmpReadThrough::new(tmp_stores.clone(), &settings));
        let uploads =
            Arc::new(SegmentUploadCoordinator::new(remote.clone(), inputs.clone(), tmp_stores.clone(), &settings));
        let subtitles = PlaybackSubtitles::new(
            HlsSubtitleService::new(ffmpeg.clone()),
            HlsBitmapSubtitleService::from_settings(ffmpeg.clone(), &settings),
            transcode.clone(),
            pool.clone(),
            remote,
            inputs.clone(),
            stores,
            tmp_stores.clone(),
            shared_tmp.clone(),
            &settings,
        )
        .with_burn_in_support(Arc::new(FfmpegBurnInSupport::new(ffmpeg)));
        let hls = HlsService::new(
            Arc::new(subtitles),
            transcode.clone(),
            Arc::new(PgMediaFiles::new(pool.clone())),
            Arc::new(sender.clone()),
            inputs,
            Arc::new(BrokerQueues::new(broker)),
            uploads,
            shared_tmp,
            &settings,
        );
        hls.set_viewer_demand(viewer_demand.clone());
        hls.register_background_pass_resume();

        let subjects = MediaFileSubjects::new(pool.clone());
        Ok(Arc::new(Self {
            state: Arc::new(TranscodeStateService::new(transcode.clone(), tmp_stores.clone(), status, &settings)),
            activity: Arc::new(TranscodeActivityPublisher::new(transcode.clone(), sender, subjects.clone(), &settings)),
            cleanup: Arc::new(TmpTranscodeCleanupScheduler::new(pool.clone(), transcode.clone(), tmp_stores, &settings)),
            settings,
            pool,
            hls,
            transcode,
            viewer_demand,
            queue_names,
            subjects,
            concurrency,
        }))
    }
}

/// The consumers of the transcode events, on the queues of the directories this node
/// transcodes for.
pub fn listeners(deps: &TranscoderDeps) -> Vec<Listener> {
    vec![
        Listener::new(
            TranscodeRequestedHandler::new(deps),
            deps.queue_names.transcode_requested_queues(),
            deps.concurrency,
        ),
        Listener::new(
            TranscodePassRequestedHandler::new(deps),
            deps.queue_names.transcode_pass_requested_queues(),
            deps.concurrency,
        ),
    ]
}

/// The transcode queues that must exist because this node publishes to them, whether or not it
/// consumes them itself: an owner that offloads transcoding still declares the queues of its
/// directories.
pub fn declared_queues(deps: &TranscoderDeps) -> Vec<String> {
    deps.queue_names.declared_queues()
}

/// The jobs of the transcoder that run on a clock. An invalid cron expression is the error.
pub fn schedule(deps: &Arc<TranscoderDeps>, scheduler: &mut Scheduler) -> Result<(), String> {
    let activity = deps.activity.clone();
    scheduler.fixed_delay(ACTIVITY_JOB, Duration::ZERO, activity_publisher::POLL_INTERVAL, move || {
        let activity = activity.clone();
        async move { activity.publish().await }
    });
    let transcode = deps.transcode.clone();
    scheduler.cron(RETENTION_JOB, transcode_service::CLEANUP_CRON, move || {
        let transcode = transcode.clone();
        async move {
            transcode.cleanup_old_files().await;
            Ok(())
        }
    })?;
    let cleanup = deps.cleanup.clone();
    scheduler.cron(TMP_CLEANUP_JOB, deps.cleanup.cron(), move || {
        let cleanup = cleanup.clone();
        async move { cleanup.run().await }
    })?;
    Ok(())
}

/// Ends the transcoder when the node stops: no new passes, and the FFmpeg processes that are
/// still running after [`SHUT_DOWN_WAIT`] are interrupted rather than left behind.
pub async fn shut_down(deps: &TranscoderDeps) {
    deps.transcode.shut_down(SHUT_DOWN_WAIT).await;
}

/// What this node has of a media file's HLS output, for an administrator.
pub async fn transcode_state(deps: &TranscoderDeps, media_file_id: Uuid) -> FileState {
    deps.state.state_of(media_file_id).await
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use ister_core::messaging::{Consumers, RetryPolicy};
    use ister_db::testing::TestDb;
    use ister_wire::EventType;
    use lapin::types::ShortString;
    use tempfile::TempDir;
    use tower::ServiceExt;

    use super::*;
    use crate::{routes, test_media};

    /// A broker nobody listens at: it is only connected to when something is sent or asked.
    const NO_BROKER: &str = "amqp://user:password@127.0.0.1:1/%2F";

    /// A node with one directory of its own, on a database of its own.
    struct World {
        db: TestDb,
        temp_dir: TempDir,
        node_name: String,
        directory_name: String,
        directory: Uuid,
        deps: Arc<TranscoderDeps>,
    }

    impl World {
        async fn create(broker: Broker) -> Option<Self> {
            let db = TestDb::create().await?;
            let temp_dir = TempDir::new().unwrap();
            let node_name = format!("node-{}", Uuid::new_v4().simple());
            let directory_name = format!("dir-{}", Uuid::new_v4().simple());
            let tmp = temp_dir.path().join("tmp");
            std::fs::create_dir(&tmp).unwrap();
            let mut config = Config::with_defaults([]).unwrap();
            config.set("app.ister.server.name", node_name.clone());
            config.set("app.ister.server.url", "http://127.0.0.1:8080");
            config.set("app.ister.server.tmp-dir", tmp.to_string_lossy().into_owned());
            config.set("app.ister.server.ffmpeg-dir", test_media::FFMPEG_DIR);
            config.set("app.ister.disk.directories[0].name", directory_name.clone());

            let (node, directory) = (Uuid::new_v4(), Uuid::new_v4());
            sqlx::query("insert into node_entity (id, date_created, date_updated, name, url) values ($1, now(), now(), $2, $3)")
                .bind(node)
                .bind(&node_name)
                .bind("http://127.0.0.1:8080")
                .execute(&db.pool)
                .await
                .unwrap();
            sqlx::query(
                "insert into directory_entity (id, date_created, date_updated, node_entity_id, name, path, directory_type)
                 values ($1, now(), now(), $2, $3, $4, 'LIBRARY')",
            )
            .bind(directory)
            .bind(node)
            .bind(&directory_name)
            .bind(temp_dir.path().to_string_lossy().into_owned())
            .execute(&db.pool)
            .await
            .unwrap();

            let deps = TranscoderDeps::from_config(
                &config,
                db.pool.clone(),
                broker.clone(),
                MessageSender::new(broker),
                Arc::new(ClusterStatus::default()),
                Arc::new(ObjectStoreRegistry::of([]).unwrap()),
                Arc::new(NodeTokenManager::fixed(db.pool.clone(), "down", "up")),
                Arc::new(test_media::ffmpeg()),
                None,
            )
            .unwrap();
            Some(Self { db, temp_dir, node_name, directory_name, directory, deps })
        }

        fn tmp_dir(&self) -> std::path::PathBuf {
            self.temp_dir.path().join("tmp")
        }

        /// A media file of this node with h264 640x360 video and AC-3 sound, as the database
        /// knows an analyzed file.
        async fn media_file(&self, path: &str) -> Uuid {
            let id = Uuid::new_v4();
            sqlx::query(
                "insert into media_file_entity (id, date_created, date_updated, directory_entity_id, path, size)
                 values ($1, now(), now(), $2, $3, 0)",
            )
            .bind(id)
            .bind(self.directory)
            .bind(path)
            .execute(&self.db.pool)
            .await
            .unwrap();
            for (index, codec_type, codec_name, width, height, language) in
                [(0, "VIDEO", "h264", 640, 360, None), (1, "AUDIO", "ac3", 0, 0, Some("eng"))]
            {
                sqlx::query(
                    "insert into media_file_stream_entity
                        (id, date_created, date_updated, media_file_entity_id, stream_index, codec_name, codec_type,
                         width, height, path, language)
                     values ($1, now(), now(), $2, $3, $4, $5, $6, $7, '', $8)",
                )
                .bind(Uuid::new_v4())
                .bind(id)
                .bind(index)
                .bind(codec_name)
                .bind(codec_type)
                .bind(width)
                .bind(height)
                .bind(language)
                .execute(&self.db.pool)
                .await
                .unwrap();
            }
            id
        }

        async fn get(&self, path_and_query: &str, range: Option<&str>) -> (StatusCode, Option<String>, Vec<u8>) {
            let mut request = Request::builder().uri(path_and_query);
            if let Some(range) = range {
                request = request.header("range", range);
            }
            let response = routes(self.deps.clone()).oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
            let status = response.status();
            let content_type =
                response.headers().get("content-type").map(|value| value.to_str().unwrap().to_string());
            (status, content_type, to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec())
        }

        async fn close(self) {
            shut_down(&self.deps).await;
            self.db.close().await;
        }
    }

    #[tokio::test]
    async fn the_handlers_listen_on_the_queues_of_this_node() {
        let Some(world) = World::create(Broker::from_uri(NO_BROKER)).await else { return };
        let (directory, cache) = (&world.directory_name, format!("{}-cache-directory", world.node_name));

        let listeners = listeners(&world.deps);

        assert_eq!(listeners.len(), 2);
        assert_eq!(listeners[0].event(), EventType::TranscodeRequested);
        assert_eq!(listeners[0].queues(), [
            format!("app.ister.server.TranscodeRequested.{directory}"),
            format!("app.ister.server.TranscodeRequested.{cache}"),
        ]);
        assert_eq!(listeners[1].event(), EventType::TranscodePassRequested);
        assert_eq!(listeners[1].queues(), [
            format!("app.ister.server.TranscodePassRequested.{directory}"),
            format!("app.ister.server.TranscodePassRequested.{cache}"),
        ]);
        // Three consumers per listener, as every listener that does not name its own number.
        assert_eq!(world.deps.concurrency, 3);
        assert_eq!(declared_queues(&world.deps), [
            format!("app.ister.server.TranscodeRequested.{directory}"),
            format!("app.ister.server.TranscodePassRequested.{directory}"),
            format!("app.ister.server.TranscodeRequested.{cache}"),
            format!("app.ister.server.TranscodePassRequested.{cache}"),
        ]);
        world.close().await;
    }

    #[tokio::test]
    async fn three_jobs_run_on_a_clock() {
        let Some(world) = World::create(Broker::from_uri(NO_BROKER)).await else { return };
        let mut scheduler = Scheduler::new();
        let ran = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = ran.clone();
        scheduler.observe(Arc::new(move |name, _result| {
            seen.lock().unwrap().push(name);
            Box::pin(async {})
        }));

        schedule(&world.deps, &mut scheduler).unwrap();

        assert_eq!(scheduler.len(), 3);
        assert_eq!(world.deps.cleanup.cron(), "0 30 4 * * *");
        // The activity is published at once, without a first pause; the other two wait for
        // their hour.
        let jobs = scheduler.start();
        for _ in 0..200 {
            if !ran.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        for job in jobs {
            job.abort();
        }
        assert_eq!(ran.lock().unwrap().first(), Some(&ACTIVITY_JOB));
        world.close().await;
    }

    #[tokio::test]
    async fn the_routes_answer_from_the_tmp_dir_of_this_node() {
        let Some(world) = World::create(Broker::from_uri(NO_BROKER)).await else { return };
        let id = world.media_file("/nowhere/film.mkv").await;
        let cache_dir = world.tmp_dir().join(id.to_string());
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(cache_dir.join("seg_video_720p_00000.ts"), "0123456789abcdef").unwrap();

        let (status, content_type, body) = world.get(&format!("/hls/{id}/seg_video_720p_00000.ts"), Some("bytes=6-")).await;
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(content_type.as_deref(), Some("video/MP2T"));
        assert_eq!(body, b"6789abcdef");

        // A media file nobody knows.
        let (status, content_type, body) = world.get(&format!("/hls/{}/master.m3u8", Uuid::new_v4()), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(content_type.as_deref(), Some("application/problem+json"));
        let problem: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(problem["detail"], "Not found");
        assert_eq!(problem["title"], "Not Found");

        // The broker cannot be asked whether anybody transcodes for the directory.
        let (status, _, _) = world.get(&format!("/hls/{id}/master.m3u8"), None).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);

        let state = transcode_state(&world.deps, id).await;
        assert_eq!(state.media_file_id, id.to_string());
        assert_eq!(state.node_name, world.node_name);
        assert!(state.local_files);
        assert!(!state.master_playlist);
        assert!(!transcode_state(&world.deps, Uuid::new_v4()).await.local_files);
        world.close().await;
    }

    /// The whole way round on a real broker: a player asks for the master playlist, the request
    /// goes out as `TRANSCODE_REQUESTED`, this node's own handler writes the playlists, and the
    /// first segment comes from a pass that `TRANSCODE_PASS_REQUESTED` started.
    #[tokio::test]
    async fn a_player_gets_its_playlists_and_a_segment_through_the_queues() {
        let Ok(uri) = std::env::var("ISTER_TEST_AMQP") else { return };
        if !test_media::ffmpeg_installed() {
            eprintln!("skipped: ffmpeg not installed");
            return;
        }
        let broker = Broker::from_uri(&uri);
        let Some(world) = World::create(broker.clone()).await else { return };
        let ffmpeg = test_media::ffmpeg();
        let source = test_media::source(&ffmpeg, world.temp_dir.path(), 6.0, 6.0, "film.mkv").await;
        let id = world.media_file(&source.to_string_lossy()).await;

        let sender = MessageSender::new(broker.clone());
        let retry = RetryPolicy { max_attempts: 1, ..RetryPolicy::default() };
        let mut consumers = Consumers::new(broker.clone(), sender, world.node_name.clone(), retry);
        for listener in listeners(&world.deps) {
            consumers.add(listener);
        }
        for queue in declared_queues(&world.deps) {
            consumers.declare(queue);
        }
        consumers.declare_all().await.unwrap();
        let consuming = tokio::spawn(consumers.run());

        let (status, content_type, body) = world.get(&format!("/hls/{id}/master.m3u8?direct=false&token=t0k"), None).await;
        let master = String::from_utf8(body).unwrap();
        assert_eq!(status, StatusCode::OK, "{master}");
        assert_eq!(content_type.as_deref(), Some("application/vnd.apple.mpegurl"));
        assert!(master.contains("#EXT-X-STREAM-INF"), "{master}");
        assert!(master.contains("stream_video_480p.m3u8?token=t0k"), "{master}");
        assert!(world.tmp_dir().join(id.to_string()).join("stream_video_480p.m3u8").exists());

        let (status, _, body) = world.get(&format!("/hls/{id}/stream_video_480p.m3u8"), None).await;
        let playlist = String::from_utf8(body).unwrap();
        assert_eq!(status, StatusCode::OK, "{playlist}");
        assert!(playlist.contains("seg_video_480p_00000.ts"), "{playlist}");

        let (status, content_type, segment) = world.get(&format!("/hls/{id}/seg_video_480p_00000.ts"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(content_type.as_deref(), Some("video/MP2T"));
        // An MPEG-TS packet begins with its sync byte.
        assert_eq!(segment.first(), Some(&0x47));
        assert!(transcode_state(&world.deps, id).await.master_playlist);

        consuming.abort();
        let channel = broker.channel().await.unwrap();
        for queue in declared_queues(&world.deps) {
            channel.queue_delete(ShortString::truncated(&queue), Default::default()).await.unwrap();
        }
        world.close().await;
    }
}
