
mod common;
mod upkeep_support;

use std::path::PathBuf;

use axum::Router;
use axum::extract::Path as UrlPath;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use common::world::{NODE, World};
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_disk::upkeep::PodcastEpisodeDownloadRequestedHandler;
use ister_wire::EventType;
use ister_wire::messages::{AudioFileFoundData, PodcastEpisodeDownloadRequestedData};
use upkeep_support as support;
use uuid::Uuid;

const AUDIO: &[u8] = b"ID3 not really audio, but bytes enough to compare";

fn redirect(to: String) -> axum::response::Response {
    (StatusCode::FOUND, [(header::LOCATION, to)]).into_response()
}

/// A publisher: a direct hit, tracking-style redirects, an error page and a file that is gone.
/// Returns its base address.
async fn publisher() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (to_episode, to_loop, chain_base) = (format!("{base}/episode.mp3"), format!("{base}/loop"), base.clone());
    let app = Router::new()
        .route("/episode.mp3", get(|| async { ([(header::CONTENT_TYPE, "audio/mpeg")], AUDIO) }))
        .route("/episode", get(|| async { ([(header::CONTENT_TYPE, "audio/x-m4a")], AUDIO) }))
        .route("/redirect", get(move || async move { redirect(to_episode) }))
        // Relative, as some trackers answer.
        .route("/relative", get(|| async { redirect("episode.mp3".to_string()) }))
        .route(
            "/gone.mp3",
            get(|| async { (StatusCode::NOT_FOUND, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], "Not Found") }),
        )
        .route("/removed.mp3", get(|| async { (StatusCode::GONE, "Gone") }))
        .route(
            "/unavailable.mp3",
            get(|| async { (StatusCode::SERVICE_UNAVAILABLE, [(header::CONTENT_TYPE, "text/plain")], "busy") }),
        )
        .route("/error.mp3", get(|| async { ([(header::CONTENT_TYPE, "Text/HTML")], "<html>blocked</html>") }))
        // Seven hops: more than many a client follows by itself.
        .route(
            "/chain/{hop}",
            get(move |UrlPath(hop): UrlPath<u32>| async move {
                redirect(if hop >= 7 { format!("{chain_base}/episode.mp3") } else { format!("{chain_base}/chain/{}", hop + 1) })
            }),
        )
        .route("/loop", get(move || async move { redirect(to_loop) }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

struct Fixture {
    world: World,
    handler: PodcastEpisodeDownloadRequestedHandler,
    episode: Uuid,
}

impl Fixture {
    /// An episode whose enclosure is at `path` of the publisher.
    async fn create(path: &str) -> Option<Self> {
        let world = World::create().await?;
        let base = publisher().await;
        let library = world.library("PODCAST").await;
        let episode = support::podcast_episode(world.pool(), library.id, &format!("{base}{path}")).await;
        let handler = PodcastEpisodeDownloadRequestedHandler::new(world.deps.clone()).unwrap();
        Some(Self { world, handler, episode })
    }

    async fn handle(&self) -> Result<(), HandlerError> {
        self.handler
            .handle(PodcastEpisodeDownloadRequestedData {
                event_type: Some(EventType::PodcastEpisodeDownloadRequested),
                podcast_episode_id: Some(self.episode),
                ..Default::default()
            })
            .await
    }

    fn downloaded(&self, extension: &str) -> PathBuf {
        PathBuf::from(&self.world.cache.path).join("podcasts").join(format!("{}.{extension}", self.episode))
    }

    /// Nothing registered, nothing sent, nothing left in the cache or the tmp dir.
    async fn assert_nothing_happened(&self) {
        assert_eq!(self.world.count("media_file_entity").await, 0);
        assert!(self.world.sent().is_empty());
        assert!(!PathBuf::from(&self.world.cache.path).join("podcasts").exists());
        let scratch = std::fs::read_dir(self.world.tmp.path().join("tmp")).unwrap().count();
        assert_eq!(scratch, 0, "a download that failed leaves no scratch file");
    }
}

#[tokio::test]
async fn downloads_enclosure_and_registers_media_file() {
    let Some(f) = Fixture::create("/episode.mp3").await else { return };

    f.handle().await.unwrap();

    let expected = f.downloaded("mp3");
    assert_eq!(std::fs::read(&expected).unwrap(), AUDIO);
    let stored_path = expected.to_str().unwrap();
    let (directory, path, size, episode): (Uuid, String, i64, Option<Uuid>) = sqlx::query_as(
        "select directory_entity_id, path, size, podcast_episode_entity_id from media_file_entity",
    )
    .fetch_one(f.world.pool())
    .await
    .unwrap();
    assert_eq!((directory, path.as_str(), size, episode), (f.world.cache.id, stored_path, AUDIO.len() as i64, Some(f.episode)));

    // AUDIO_FILE_FOUND goes out after the commit, on the queue of the cache directory.
    let sent = f.world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, format!("app.ister.server.AudioFileFound.{NODE}-cache-directory"));
    let found = sent[0].as_message::<AudioFileFoundData>().unwrap();
    assert_eq!(found.event_type, Some(EventType::AudioFileFound));
    assert_eq!(found.path.as_deref(), Some(stored_path));
    assert_eq!(found.directory_entity_uuid, Some(f.world.cache.id));
    assert_eq!(std::fs::read_dir(f.world.tmp.path().join("tmp")).unwrap().count(), 0);
    f.world.close().await;
}

#[tokio::test]
async fn follows_redirects() {
    let Some(f) = Fixture::create("/redirect").await else { return };

    f.handle().await.unwrap();

    assert_eq!(std::fs::read(f.downloaded("mp3")).unwrap(), AUDIO);
    f.world.close().await;
}

#[tokio::test]
async fn follows_a_redirect_to_a_relative_address() {
    let Some(f) = Fixture::create("/relative").await else { return };

    f.handle().await.unwrap();

    assert_eq!(std::fs::read(f.downloaded("mp3")).unwrap(), AUDIO);
    f.world.close().await;
}

#[tokio::test]
async fn follows_redirect_chains_longer_than_a_client_does_by_itself() {
    let Some(f) = Fixture::create("/chain/1").await else { return };

    f.handle().await.unwrap();

    assert_eq!(std::fs::read(f.downloaded("mp3")).unwrap(), AUDIO);
    f.world.close().await;
}

#[tokio::test]
async fn endless_redirect_loop_is_rejected() {
    let Some(f) = Fixture::create("/loop").await else { return };

    let error = f.handle().await.unwrap_err();

    assert!(error.is_retryable());
    assert!(error.to_string().contains("status=302"), "{error}");
    f.assert_nothing_happened().await;
    f.world.close().await;
}

#[tokio::test]
async fn html_response_is_rejected() {
    let Some(f) = Fixture::create("/error.mp3").await else { return };

    let error = f.handle().await.unwrap_err();

    assert!(error.to_string().contains("status=200 contentType=Text/HTML"), "{error}");
    f.assert_nothing_happened().await;
    f.world.close().await;
}

/// No retry or replay brings a removed file back: such an event must not be dead-lettered.
#[tokio::test]
async fn an_enclosure_that_is_gone_ends_the_event_without_a_failure() {
    for path in ["/gone.mp3", "/removed.mp3"] {
        let Some(f) = Fixture::create(path).await else { return };

        f.handle().await.unwrap();

        f.assert_nothing_happened().await;
        f.world.close().await;
    }
}

#[tokio::test]
async fn a_server_that_is_busy_still_fails_the_event_so_it_is_retried() {
    let Some(f) = Fixture::create("/unavailable.mp3").await else { return };

    let error = f.handle().await.unwrap_err();

    assert!(error.is_retryable());
    assert!(error.to_string().contains("status=503"), "{error}");
    f.assert_nothing_happened().await;
    f.world.close().await;
}

#[tokio::test]
async fn already_downloaded_episode_is_skipped() {
    let Some(f) = Fixture::create("/episode.mp3").await else { return };
    support::media_file(f.world.pool(), f.world.cache.id, "/elsewhere/episode.mp3", Some(f.episode)).await;

    f.handle().await.unwrap();

    assert_eq!(f.world.count("media_file_entity").await, 1);
    assert!(f.world.sent().is_empty());
    assert!(!f.downloaded("mp3").exists());
    f.world.close().await;
}

#[tokio::test]
async fn an_episode_that_is_not_there_is_skipped() {
    let Some(mut f) = Fixture::create("/episode.mp3").await else { return };
    f.episode = Uuid::new_v4();

    f.handle().await.unwrap();

    f.assert_nothing_happened().await;
    f.world.close().await;
}

#[tokio::test]
async fn the_extension_falls_back_to_the_type_of_the_enclosure() {
    let Some(f) = Fixture::create("/episode").await else { return };
    sqlx::query("update podcast_episode_entity set enclosure_type = 'audio/x-m4a' where id = $1")
        .bind(f.episode)
        .execute(f.world.pool())
        .await
        .unwrap();

    f.handle().await.unwrap();

    assert_eq!(std::fs::read(f.downloaded("m4a")).unwrap(), AUDIO);
    f.world.close().await;
}

#[tokio::test]
async fn a_file_the_cache_already_has_a_row_for_is_given_to_the_episode() {
    let Some(f) = Fixture::create("/episode.mp3").await else { return };
    // The row of an earlier download whose episode was made anew by a feed refresh.
    let stored_path = f.downloaded("mp3").to_str().unwrap().to_string();
    let existing = support::media_file(f.world.pool(), f.world.cache.id, &stored_path, None).await;

    f.handle().await.unwrap();

    let rows: Vec<(Uuid, Option<Uuid>)> =
        sqlx::query_as("select id, podcast_episode_entity_id from media_file_entity").fetch_all(f.world.pool()).await.unwrap();
    assert_eq!(rows, [(existing, Some(f.episode))]);
    assert_eq!(f.world.sent().len(), 1);
    f.world.close().await;
}

#[tokio::test]
async fn the_listener_is_on_the_queue_of_the_cache_directory() {
    let Some(world) = World::create().await else { return };

    let listeners = ister_disk::upkeep::listeners(&world.deps);

    assert_eq!(listeners.len(), 1);
    assert_eq!(listeners[0].queues(), [format!("app.ister.server.PodcastEpisodeDownloadRequested.{NODE}-cache-directory")]);
    world.close().await;
}
