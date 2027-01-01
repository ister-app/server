//! Syncs one podcast from its RSS feed: channel details, new episodes, and a download request
//! for the newest ones.
//!
//! Every node runs the refresh scheduler, so two nodes can get a request for the same podcast
//! at the same moment. A PostgreSQL advisory lock per podcast lets one of them do the work; the
//! other drops its message, because the result would be the same.
//!
//! The lock is a session lock on a connection of its own, not a transaction lock: the feed is
//! fetched while it is held, and no transaction stays open across a request to another
//! server. Both kinds of advisory lock share one key space, so a node that takes the lock for
//! the length of a transaction (`pg_try_advisory_xact_lock` with the same two keys) and this
//! one still exclude each other. The connection that held the lock is closed rather than
//! returned to the pool, so the lock cannot outlive this run, whatever way it ends.
//!
//! A feed that cannot be fetched or read never fails the event: the podcast keeps its
//! `last_refreshed_at`, and the next sweep tries again.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ister_core::HandlerError;
use ister_core::activity;
use ister_core::messaging::Handler;
use ister_db::rows::Podcast;
use ister_wire::EventType;
use ister_wire::enums::{ImageType, SearchEntityType};
use ister_wire::messages::{PodcastEpisodeDownloadRequestedData, PodcastRefreshRequestedData};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::deps::WorkerDeps;
use crate::events::ImageOwner;
use crate::images::NewImage;
use crate::outbox::Events;
use crate::podcast::rss::{self, Feed, Fetched};
use crate::store::{self, NewMetadata};

/// First key of the advisory lock, "PDCR"; the second is the hash of the podcast's id.
const LOCK_NAMESPACE: i32 = 0x5044_4352;

/// How many of the newest episodes are looked at for where this podcast's audio already is.
const EPISODES_LOOKED_AT_FOR_A_HOME: i64 = 50;

pub struct PodcastRefreshHandler {
    deps: Arc<WorkerDeps>,
}

impl PodcastRefreshHandler {
    pub fn new(deps: Arc<WorkerDeps>) -> Self {
        Self { deps }
    }

    /// Does the work up to and including its commit; what it returns is published afterwards.
    pub async fn run(&self, message: &PodcastRefreshRequestedData) -> Result<Events, HandlerError> {
        let podcast_id =
            message.podcast_id.ok_or_else(|| HandlerError::permanent("podcast refresh without a podcast id"))?;
        let mut lock = self.deps.pool.acquire().await?;
        // Closing the connection ends its session, and with it the lock.
        lock.close_on_drop();
        let locked: bool = sqlx::query_scalar("select pg_try_advisory_lock($1, hashtext($2::uuid::text))")
            .bind(LOCK_NAMESPACE)
            .bind(podcast_id)
            .fetch_one(&mut *lock)
            .await?;
        if !locked {
            tracing::debug!("Podcast {podcast_id} is already being refreshed, skipping this message");
            return Ok(Events::new());
        }
        let result = self.refresh(podcast_id).await;
        // Released now rather than when the closed connection is noticed by the database.
        if let Err(error) = sqlx::query("select pg_advisory_unlock($1, hashtext($2::uuid::text))")
            .bind(LOCK_NAMESPACE)
            .bind(podcast_id)
            .execute(&mut *lock)
            .await
        {
            tracing::debug!("Podcast {podcast_id}: the lock goes with its connection: {error}");
        }
        result
    }

    async fn refresh(&self, podcast_id: Uuid) -> Result<Events, HandlerError> {
        let mut events = Events::new();
        let podcast = {
            let mut conn = self.deps.pool.acquire().await?;
            store::find::<Podcast>(&mut conn, Podcast::TABLE, Podcast::COLUMNS, podcast_id).await?
        };
        let Some(mut podcast) = podcast else {
            return Ok(events);
        };
        activity::subject(podcast.title.clone());
        if !podcast.active {
            return Ok(events);
        }
        let fetched = self
            .deps
            .rss
            .fetch(&podcast.feed_url, podcast.feed_etag.as_deref(), podcast.feed_last_modified.as_deref())
            .await;
        let Some(fetched) = fetched else {
            return Ok(events);
        };
        let feed = match fetched {
            Fetched::NotModified => {
                sqlx::query("update podcast_entity set last_refreshed_at = $2, date_updated = $2 where id = $1")
                    .bind(podcast_id)
                    .bind(Utc::now())
                    .execute(&self.deps.pool)
                    .await?;
                // A download that was missed earlier would otherwise never be asked for again
                // as long as the feed stays what it is.
                self.request_auto_downloads(&mut events, podcast_id).await?;
                return Ok(events);
            }
            Fetched::Feed(feed) => feed,
        };

        let channel_language = rss::iso3_language(feed.channel.language.as_deref());
        if let Some(title) = &feed.channel.title {
            podcast.title = title.clone();
        }
        if let Some(author) = &feed.channel.author {
            podcast.author = Some(author.clone());
        }
        if let Some(language) = &channel_language {
            podcast.language = Some(language.clone());
        }
        podcast.feed_etag = feed.etag.clone();
        podcast.feed_last_modified = feed.last_modified.clone();

        // The cover is fetched before the transaction opens; its row comes to be when the
        // image event is handled, after the commit.
        let mut cover = Events::new();
        if let Some(image_url) = &feed.channel.image_url
            && !self.has_images(podcast_id).await?
        {
            let image = NewImage {
                url: image_url,
                image_type: ImageType::Cover,
                language: podcast.language.as_deref(),
                source_uri: Some(image_url),
                owner: ImageOwner::Podcast(podcast_id),
                timeout: None,
            };
            let what = format!("podcast cover for {}", podcast.title);
            self.deps.images.download_if_possible(&mut cover, &image, &what).await.map_err(anyhow::Error::from)?;
        }

        let mut tx = self.deps.pool.begin().await?;
        save(&mut tx, &podcast, &feed, channel_language).await?;
        tx.commit().await?;

        events.search_index(SearchEntityType::Podcast, podcast_id);
        events.append(cover);
        self.request_auto_downloads(&mut events, podcast_id).await?;
        Ok(events)
    }

    async fn has_images(&self, podcast_id: Uuid) -> sqlx::Result<bool> {
        sqlx::query_scalar("select exists (select 1 from image_entity where podcast_entity_id = $1)")
            .bind(podcast_id)
            .fetch_one(&self.deps.pool)
            .await
    }

    /// The newest episodes of the feed are downloaded up front; older ones on demand. The
    /// consumer looks an episode up by its id and skips one it does not find, so these are
    /// only published once the episode rows are committed.
    async fn request_auto_downloads(&self, events: &mut Events, podcast_id: Uuid) -> Result<(), HandlerError> {
        let mut conn = self.deps.pool.acquire().await?;
        let limit = i64::try_from(self.deps.config.podcast.auto_download_count).unwrap_or(i64::MAX);
        let episode_ids: Vec<Uuid> = sqlx::query_scalar(
            "select e.id from podcast_episode_entity e
             where e.podcast_entity_id = $1
               and not exists (select 1 from media_file_entity m where m.podcast_episode_entity_id = e.id)
               and e.id in (select n.id from podcast_episode_entity n
                            where n.podcast_entity_id = $1
                            order by n.published_at desc nulls last, n.id
                            limit $2 offset 0)
             order by e.published_at desc nulls last, e.id",
        )
        .bind(podcast_id)
        .bind(limit)
        .fetch_all(&mut *conn)
        .await?;
        if episode_ids.is_empty() {
            return Ok(());
        }
        let directory = self.download_cache_directory_name(&mut conn, podcast_id).await?;
        for episode_id in episode_ids {
            let data = PodcastEpisodeDownloadRequestedData {
                event_type: Some(EventType::PodcastEpisodeDownloadRequested),
                podcast_episode_id: Some(episode_id),
                ..Default::default()
            };
            events.outbox.push_scoped(EventType::PodcastEpisodeDownloadRequested, &directory, &data);
        }
        Ok(())
    }

    /// Where the audio should land. A node that serves libraries keeps it in its own cache
    /// directory. A helper node has no directories and no URL that clients use, so it hands
    /// the download to the node that holds this podcast's episodes already, else to any node
    /// with a library directory.
    async fn download_cache_directory_name(&self, conn: &mut PgConnection, podcast_id: Uuid) -> sqlx::Result<String> {
        if !self.deps.own_directories().is_empty() {
            return Ok(self.deps.queue_names.cache_dir_name());
        }
        let home: Option<String> = sqlx::query_scalar(
            "select d.name from podcast_episode_entity e
             join media_file_entity m on m.podcast_episode_entity_id = e.id
             join directory_entity d on d.id = m.directory_entity_id
             where d.directory_type = 'CACHE'
               and e.id in (select n.id from podcast_episode_entity n
                            where n.podcast_entity_id = $1
                            order by n.published_at desc nulls last, n.id
                            limit $2 offset 0)
             order by e.published_at desc nulls last, e.id
             limit 1",
        )
        .bind(podcast_id)
        .bind(EPISODES_LOOKED_AT_FOR_A_HOME)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(home) = home {
            return Ok(home);
        }
        // The node of a library directory: the one it is on, or one that attached to it.
        let serving: Option<String> = sqlx::query_scalar(
            "select c.name from directory_entity l
             join directory_entity c on c.directory_type = 'CACHE'
              and (c.node_entity_id = l.node_entity_id
                   or c.node_entity_id in (select a.node_entity_id from directory_node a
                                           where a.directory_entity_id = l.id))
             where l.directory_type = 'LIBRARY'
             order by l.name, c.name
             limit 1",
        )
        .fetch_optional(&mut *conn)
        .await?;
        Ok(serving.unwrap_or_else(|| {
            let node = &self.deps.node_name;
            tracing::warn!("No node with library directories found; podcast downloads land on helper node {node}");
            format!("{node}-cache-directory")
        }))
    }
}

/// Writes what the feed says: the podcast's own columns, its description and the episodes
/// that are new.
async fn save(
    conn: &mut PgConnection,
    podcast: &Podcast,
    feed: &Feed,
    channel_language: Option<String>,
) -> sqlx::Result<()> {
    let now = Utc::now();
    sqlx::query(
        "update podcast_entity
         set title = $2, author = $3, language = $4, feed_etag = $5, feed_last_modified = $6,
             last_refreshed_at = $7, date_updated = $7
         where id = $1",
    )
    .bind(podcast.id)
    .bind(&podcast.title)
    .bind(&podcast.author)
    .bind(&podcast.language)
    .bind(&podcast.feed_etag)
    .bind(&podcast.feed_last_modified)
    .bind(now)
    .execute(&mut *conn)
    .await?;

    // Replaced on every refresh: feeds change their about-text.
    let source_uri = rss::feed_source_uri(&podcast.feed_url);
    store::delete_metadata_of(conn, "podcast_entity_id", podcast.id).await?;
    let description = NewMetadata {
        podcast_entity_id: Some(podcast.id),
        source_uri: Some(source_uri.clone()),
        language: channel_language,
        title: feed.channel.title.clone(),
        description: feed.channel.description.clone(),
        ..Default::default()
    };
    store::insert_metadata(conn, &description).await?;

    let known: Vec<String> = sqlx::query_scalar("select guid from podcast_episode_entity where podcast_entity_id = $1")
        .bind(podcast.id)
        .fetch_all(&mut *conn)
        .await?;
    let known: HashSet<String> = known.into_iter().collect();
    for item in rss::new_items(&feed.items, &known) {
        let episode_id = Uuid::new_v4();
        sqlx::query(
            "insert into podcast_episode_entity
               (id, date_created, date_updated, podcast_entity_id, guid, published_at, enclosure_url,
                enclosure_type, duration_hint_in_milliseconds, episode_number, season_number)
             values ($1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(episode_id)
        .bind(now)
        .bind(podcast.id)
        .bind(&item.guid)
        .bind(item.published_at)
        .bind(&item.enclosure_url)
        .bind(&item.enclosure_type)
        .bind(item.duration_in_milliseconds)
        .bind(item.episode_number)
        .bind(item.season_number)
        .execute(&mut *conn)
        .await?;
        let metadata = NewMetadata {
            podcast_episode_entity_id: Some(episode_id),
            source_uri: Some(source_uri.clone()),
            language: podcast.language.clone(),
            title: item.title.clone(),
            description: item.description.clone(),
            released: item.released(),
            ..Default::default()
        };
        store::insert_metadata(conn, &metadata).await?;
    }
    Ok(())
}

#[async_trait]
impl Handler for PodcastRefreshHandler {
    type Message = PodcastRefreshRequestedData;

    fn handles(&self) -> EventType {
        EventType::PodcastRefreshRequested
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let events = self.run(&message).await?;
        events.publish(&self.deps.sender).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{V, World};
    use chrono::{DateTime, NaiveDate, TimeZone};
    use ister_db::rows::{Metadata, PodcastEpisode};
    use ister_wire::messages::{ImageFoundData, SearchIndexRequestedData};
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const OWN_DIRECTORY: (&str, &str) = ("app.ister.disk.directories[0].name", "disk-1");

    const FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd">
  <channel>
    <title>Test Cast</title>
    <description>About</description>
    <language>nl</language>
    <itunes:author>Ister FM</itunes:author>
    <itunes:image href="COVER"/>
    <item>
      <guid>guid-1</guid>
      <title>One</title>
      <description>The first</description>
      <pubDate>Thu, 02 Jul 2026 10:00:00 GMT</pubDate>
      <enclosure url="https://cdn.example/1.mp3" type="audio/mpeg"/>
      <itunes:duration>60</itunes:duration>
      <itunes:episode>1</itunes:episode>
      <itunes:season>2</itunes:season>
    </item>
    <item>
      <guid>guid-2</guid>
      <title>Two</title>
      <pubDate>Fri, 03 Jul 2026 10:00:00 GMT</pubDate>
      <enclosure url="https://cdn.example/2.mp3" type="audio/mpeg"/>
    </item>
  </channel>
</rss>"#;

    struct Fixture {
        world: World,
        feeds: MockServer,
        library: Uuid,
    }

    impl Fixture {
        /// A node that serves a library directory.
        async fn create() -> Option<Self> {
            Self::with(&[OWN_DIRECTORY, ("app.ister.worker.podcast.auto-download-count", "2")]).await
        }

        async fn with(settings: &[(&str, &str)]) -> Option<Self> {
            let world = World::with(settings).await?;
            let library = world.library("PODCAST").await;
            Some(Self { world, feeds: MockServer::start().await, library })
        }

        fn feed_url(&self) -> String {
            format!("{}/feed.xml", self.feeds.uri())
        }

        fn feed(&self) -> String {
            FEED.replace("COVER", &format!("{}/cover.jpg", self.feeds.uri()))
        }

        async fn serves(&self, response: ResponseTemplate) {
            Mock::given(method("GET")).and(path("/feed.xml")).respond_with(response).mount(&self.feeds).await;
        }

        async fn podcast(&self, more: &[(&str, V)]) -> Uuid {
            let mut columns = vec![
                ("library_entity_id", V::from(self.library)),
                ("feed_url", V::from(self.feed_url())),
                ("title", V::from("Placeholder")),
            ];
            if !more.iter().any(|(column, _)| *column == "active") {
                columns.push(("active", V::from(true)));
            }
            columns.extend(more.iter().cloned());
            self.world.insert("podcast_entity", &columns).await
        }

        async fn episode(&self, podcast: Uuid, guid: &str, published_at: DateTime<Utc>) -> Uuid {
            self.world
                .insert(
                    "podcast_episode_entity",
                    &[
                        ("podcast_entity_id", V::from(podcast)),
                        ("guid", V::from(guid)),
                        ("published_at", V::from(published_at)),
                        ("enclosure_url", V::from(format!("https://cdn.example/{guid}.mp3"))),
                    ],
                )
                .await
        }

        async fn row(&self, podcast: Uuid) -> Podcast {
            self.world.row(Podcast::TABLE, Podcast::COLUMNS, podcast).await
        }

        async fn episodes(&self, podcast: Uuid) -> Vec<PodcastEpisode> {
            let sql = format!(
                "select {} from podcast_episode_entity where podcast_entity_id = $1 order by guid",
                PodcastEpisode::COLUMNS
            );
            self.world.rows(&sql, Some(podcast)).await
        }

        async fn metadata(&self, owner: &str, id: Uuid) -> Vec<Metadata> {
            store::metadata_of(&mut *self.world.conn().await, owner, id).await.unwrap()
        }

        async fn handle(&self, podcast: Uuid) -> Events {
            PodcastRefreshHandler::new(self.world.deps.clone()).run(&event(podcast)).await.unwrap()
        }

        async fn requests(&self) -> usize {
            self.feeds.received_requests().await.unwrap().len()
        }

        /// Whether a node that locks for the length of a transaction can have the podcast.
        async fn lock_is_free(&self, podcast: Uuid) -> bool {
            let mut tx = self.world.pool().begin().await.unwrap();
            sqlx::query_scalar("select pg_try_advisory_xact_lock($1, hashtext(cast($2 as text)))")
                .bind(LOCK_NAMESPACE)
                .bind(podcast.to_string())
                .fetch_one(&mut *tx)
                .await
                .unwrap()
        }
    }

    fn event(podcast: Uuid) -> PodcastRefreshRequestedData {
        PodcastRefreshRequestedData {
            event_type: Some(EventType::PodcastRefreshRequested),
            podcast_id: Some(podcast),
            ..Default::default()
        }
    }

    fn downloads(events: &Events) -> Vec<(String, Option<Uuid>)> {
        events
            .sent::<PodcastEpisodeDownloadRequestedData>()
            .into_iter()
            .map(|(queue, data)| {
                assert_eq!(data.event_type, Some(EventType::PodcastEpisodeDownloadRequested));
                (queue, data.podcast_episode_id)
            })
            .collect()
    }

    fn at(day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 7, day, 10, 0, 0).unwrap()
    }

    const DOWNLOAD_QUEUE: &str = "app.ister.server.PodcastEpisodeDownloadRequested";

    #[tokio::test]
    async fn handles_the_podcast_refresh() {
        let Some(world) = World::create().await else { return };
        let handler = PodcastRefreshHandler::new(world.deps.clone());
        assert_eq!(handler.handles(), EventType::PodcastRefreshRequested);
        assert!(matches!(handler.run(&PodcastRefreshRequestedData::default()).await, Err(HandlerError::Permanent(_))));
        assert!(handler.run(&event(Uuid::new_v4())).await.unwrap().is_empty(), "a podcast that is gone");
        world.close().await;
    }

    #[tokio::test]
    async fn skips_when_another_node_holds_the_podcast_lock() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture.serves(ResponseTemplate::new(200).set_body_string(fixture.feed())).await;
        let podcast = fixture.podcast(&[]).await;
        let before = fixture.row(podcast).await;
        // The other node, in the transaction its handler runs in.
        let mut other = fixture.world.pool().begin().await.unwrap();
        let taken: bool = sqlx::query_scalar("select pg_try_advisory_xact_lock($1, hashtext(cast($2 as text)))")
            .bind(LOCK_NAMESPACE)
            .bind(podcast.to_string())
            .fetch_one(&mut *other)
            .await
            .unwrap();
        assert!(taken);

        let events = fixture.handle(podcast).await;

        assert!(events.is_empty());
        assert_eq!(fixture.requests().await, 0);
        assert_eq!(fixture.row(podcast).await, before);
        other.rollback().await.unwrap();

        // And the other way round: while this handler has it, and no longer once it is done.
        assert!(!fixture.handle(podcast).await.is_empty());
        assert!(fixture.lock_is_free(podcast).await);
        fixture.world.close().await;
    }

    #[tokio::test]
    async fn the_lock_is_held_during_the_fetch_and_no_transaction_is() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture
            .serves(
                ResponseTemplate::new(200)
                    .set_body_string(fixture.feed())
                    .set_delay(std::time::Duration::from_millis(1500)),
            )
            .await;
        let podcast = fixture.podcast(&[]).await;
        let handler = PodcastRefreshHandler::new(fixture.world.deps.clone());
        let running = tokio::spawn(async move { handler.run(&event(podcast)).await });
        while fixture.requests().await == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        assert!(!fixture.lock_is_free(podcast).await);
        let in_transaction = fixture
            .world
            .count(
                "select count(*) from pg_stat_activity
                 where datname = current_database() and pid <> pg_backend_pid() and xact_start is not null",
                None,
            )
            .await;
        assert_eq!(in_transaction, 0);

        assert!(!running.await.unwrap().unwrap().is_empty());
        assert!(fixture.lock_is_free(podcast).await);
        fixture.world.close().await;
    }

    #[tokio::test]
    async fn helper_node_hands_auto_downloads_to_a_node_with_libraries() {
        // No directories of its own.
        let Some(fixture) = Fixture::with(&[]).await else { return };
        assert!(fixture.world.deps.own_directories().is_empty());
        fixture.serves(ResponseTemplate::new(304)).await;
        let podcast = fixture.podcast(&[]).await;
        let episode = fixture.episode(podcast, "g1", at(2)).await;

        // Nobody serves a library: the download stays here.
        let events = fixture.handle(podcast).await;
        assert_eq!(downloads(&events), [(format!("{DOWNLOAD_QUEUE}.node-a-cache-directory"), Some(episode))]);

        // A node that does.
        let prod = fixture.world.node("prod").await;
        let movies = fixture.world.library("MOVIE").await;
        fixture.world.directory_on("prod-disk", Some(movies), prod).await;
        fixture
            .world
            .insert(
                "directory_entity",
                &[
                    ("node_entity_id", V::from(prod)),
                    ("name", V::from("prod-cache-directory")),
                    ("path", V::from("/cache")),
                    ("directory_type", V::from("CACHE")),
                ],
            )
            .await;
        let events = fixture.handle(podcast).await;
        assert_eq!(downloads(&events), [(format!("{DOWNLOAD_QUEUE}.prod-cache-directory"), Some(episode))]);

        // A node that attached to a shared library directory counts as well.
        sqlx::query(
            "update directory_entity
             set node_entity_id = null, storage_kind = 'S3', s3_connection = 'main', s3_bucket = 'media'
             where name = 'prod-disk'",
        )
            .execute(fixture.world.pool())
            .await
            .unwrap();
        let events = fixture.handle(podcast).await;
        assert_eq!(downloads(&events), [(format!("{DOWNLOAD_QUEUE}.node-a-cache-directory"), Some(episode))]);
        sqlx::query(
            "insert into directory_node (directory_entity_id, node_entity_id)
             select id, $1 from directory_entity where name = 'prod-disk'",
        )
        .bind(prod)
        .execute(fixture.world.pool())
        .await
        .unwrap();
        let events = fixture.handle(podcast).await;
        assert_eq!(downloads(&events), [(format!("{DOWNLOAD_QUEUE}.prod-cache-directory"), Some(episode))]);

        // The node that holds this podcast's audio already comes first.
        let other = fixture.world.node("other").await;
        let other_cache = fixture
            .world
            .insert(
                "directory_entity",
                &[
                    ("node_entity_id", V::from(other)),
                    ("name", V::from("other-cache-directory")),
                    ("path", V::from("/other")),
                    ("directory_type", V::from("CACHE")),
                ],
            )
            .await;
        let older = fixture.episode(podcast, "g0", at(1)).await;
        fixture.world.media_file(other_cache, "/other/podcasts/g0.mp3", "podcast_episode_entity_id", older).await;
        let events = fixture.handle(podcast).await;
        assert_eq!(downloads(&events), [(format!("{DOWNLOAD_QUEUE}.other-cache-directory"), Some(episode))]);
        fixture.world.close().await;
    }

    #[tokio::test]
    async fn syncs_channel_and_new_episodes_and_queues_auto_downloads() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture
            .serves(ResponseTemplate::new(200).insert_header("ETag", "\"v1\"").set_body_string(fixture.feed()))
            .await;
        Mock::given(method("GET"))
            .and(path("/cover.jpg"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"jpg".to_vec()))
            .mount(&fixture.feeds)
            .await;
        let podcast = fixture.podcast(&[]).await;
        // What an earlier refresh left.
        let stale = NewMetadata { podcast_entity_id: Some(podcast), title: Some("Old".into()), ..Default::default() };
        store::insert_metadata(&mut *fixture.world.conn().await, &stale).await.unwrap();

        let events = fixture.handle(podcast).await;

        let saved = fixture.row(podcast).await;
        assert_eq!(saved.title, "Test Cast");
        assert_eq!(saved.author.as_deref(), Some("Ister FM"));
        assert_eq!(saved.language.as_deref(), Some("nld"));
        assert_eq!(saved.feed_etag.as_deref(), Some("\"v1\""));
        assert_eq!(saved.feed_last_modified, None);
        assert!(saved.last_refreshed_at.is_some());

        let source_uri = format!("feed://{}", fixture.feed_url());
        let about = fixture.metadata("podcast_entity_id", podcast).await;
        assert_eq!(about.len(), 1, "the description is replaced");
        assert_eq!(about[0].title.as_deref(), Some("Test Cast"));
        assert_eq!(about[0].description.as_deref(), Some("About"));
        assert_eq!(about[0].language.as_deref(), Some("nld"));
        assert_eq!(about[0].source_uri.as_deref(), Some(source_uri.as_str()));

        let episodes = fixture.episodes(podcast).await;
        assert_eq!(episodes.iter().map(|episode| episode.guid.as_str()).collect::<Vec<_>>(), ["guid-1", "guid-2"]);
        let one = &episodes[0];
        assert_eq!(one.published_at, Some(at(2)));
        assert_eq!(one.enclosure_url, "https://cdn.example/1.mp3");
        assert_eq!(one.enclosure_type.as_deref(), Some("audio/mpeg"));
        assert_eq!(one.duration_hint_in_milliseconds, 60_000);
        assert_eq!((one.episode_number, one.season_number), (Some(1), Some(2)));
        let of_one = fixture.metadata("podcast_episode_entity_id", one.id).await;
        assert_eq!(of_one.len(), 1);
        assert_eq!(of_one[0].title.as_deref(), Some("One"));
        assert_eq!(of_one[0].description.as_deref(), Some("The first"));
        assert_eq!(of_one[0].language.as_deref(), Some("nld"));
        assert_eq!(of_one[0].released, NaiveDate::from_ymd_opt(2026, 7, 2));
        assert_eq!(of_one[0].source_uri.as_deref(), Some(source_uri.as_str()));

        let indexed = events.sent::<SearchIndexRequestedData>();
        assert_eq!(indexed.len(), 1);
        assert_eq!(indexed[0].1.entity_type, Some(SearchEntityType::Podcast));
        assert_eq!(indexed[0].1.entity_id, Some(podcast));
        let covers = events.sent::<ImageFoundData>();
        assert_eq!(covers.len(), 1);
        assert_eq!(covers[0].1.image_type, Some(ImageType::Cover));
        assert_eq!(covers[0].1.language.as_deref(), Some("nld"));
        assert_eq!(covers[0].1.source_uri, Some(format!("{}/cover.jpg", fixture.feeds.uri())));
        assert_eq!(covers[0].1.podcast_entity_id, Some(podcast));
        // Newest first, on this node's cache directory.
        let queue = format!("{DOWNLOAD_QUEUE}.node-a-cache-directory");
        assert_eq!(downloads(&events), [(queue.clone(), Some(episodes[1].id)), (queue.clone(), Some(one.id))]);

        // The second time: the validator goes along, the cover is there, one episode has its audio.
        fixture.feeds.reset().await;
        Mock::given(method("GET"))
            .and(path("/feed.xml"))
            .and(header("If-None-Match", "\"v1\""))
            .respond_with(
                ResponseTemplate::new(200).insert_header("Last-Modified", "yesterday").set_body_string(fixture.feed()),
            )
            .mount(&fixture.feeds)
            .await;
        fixture.world.image("podcast_entity_id", podcast, "COVER", true).await;
        fixture
            .world
            .media_file(fixture.world.cache_directory.id, "/c/2.mp3", "podcast_episode_entity_id", episodes[1].id)
            .await;

        let events = fixture.handle(podcast).await;

        assert_eq!(fixture.requests().await, 1, "no cover is fetched again");
        assert!(events.sent::<ImageFoundData>().is_empty());
        assert_eq!(downloads(&events), [(queue, Some(one.id))], "only the episode that is not here yet");
        assert_eq!(fixture.episodes(podcast).await.len(), 2);
        assert_eq!(fixture.metadata("podcast_entity_id", podcast).await.len(), 1);
        assert_eq!(fixture.metadata("podcast_episode_entity_id", one.id).await.len(), 1);
        let saved = fixture.row(podcast).await;
        assert_eq!((saved.feed_etag, saved.feed_last_modified.as_deref()), (None, Some("yesterday")));
        fixture.world.close().await;
    }

    #[tokio::test]
    async fn existing_guids_are_not_duplicated_and_a_cover_that_fails_is_done_without() {
        let Some(fixture) = Fixture::create().await else { return };
        // The cover answers 404.
        fixture.serves(ResponseTemplate::new(200).set_body_string(fixture.feed())).await;
        let podcast = fixture.podcast(&[("language", V::from("eng")), ("author", V::from("Someone"))]).await;
        let known = fixture.episode(podcast, "guid-1", at(1)).await;
        let cache = fixture.world.cache_directory.id;
        fixture.world.media_file(cache, "/c/1.mp3", "podcast_episode_entity_id", known).await;

        let events = fixture.handle(podcast).await;

        let episodes = fixture.episodes(podcast).await;
        assert_eq!(episodes.len(), 2);
        assert_eq!(episodes[0].id, known);
        assert_eq!(episodes[0].published_at, Some(at(1)), "an episode that is known is left as it is");
        assert!(fixture.metadata("podcast_episode_entity_id", known).await.is_empty());
        assert!(events.sent::<ImageFoundData>().is_empty());
        assert_eq!(
            downloads(&events),
            [(format!("{DOWNLOAD_QUEUE}.node-a-cache-directory"), Some(episodes[1].id))]
        );
        fixture.world.close().await;
    }

    #[tokio::test]
    async fn a_channel_that_says_little_leaves_what_the_podcast_has() {
        let Some(fixture) = Fixture::create().await else { return };
        let feed = r#"<rss version="2.0"><channel><description>Only this</description></channel></rss>"#;
        fixture.serves(ResponseTemplate::new(200).set_body_string(feed)).await;
        let podcast = fixture.podcast(&[("language", V::from("eng")), ("author", V::from("Someone"))]).await;

        let events = fixture.handle(podcast).await;

        let saved = fixture.row(podcast).await;
        assert_eq!(saved.title, "Placeholder");
        assert_eq!(saved.author.as_deref(), Some("Someone"));
        assert_eq!(saved.language.as_deref(), Some("eng"));
        assert!(saved.last_refreshed_at.is_some());
        let about = fixture.metadata("podcast_entity_id", podcast).await;
        assert_eq!(about.len(), 1);
        assert_eq!((about[0].title.as_deref(), about[0].language.as_deref()), (None, None));
        assert_eq!(about[0].description.as_deref(), Some("Only this"));
        assert_eq!(events.messages().len(), 1, "the search index, no cover and no download");
        fixture.world.close().await;
    }

    #[tokio::test]
    async fn not_modified_only_bumps_last_refreshed_at() {
        let Some(fixture) = Fixture::create().await else { return };
        Mock::given(method("GET"))
            .and(path("/feed.xml"))
            .and(header("If-None-Match", "\"v1\""))
            .and(header("If-Modified-Since", "yesterday"))
            .respond_with(ResponseTemplate::new(304))
            .mount(&fixture.feeds)
            .await;
        let podcast = fixture
            .podcast(&[
                ("feed_etag", V::from("\"v1\"")),
                ("feed_last_modified", V::from("yesterday")),
            ])
            .await;
        let before = fixture.row(podcast).await;

        let events = fixture.handle(podcast).await;

        let after = fixture.row(podcast).await;
        assert!(after.last_refreshed_at.is_some());
        assert_eq!(
            Podcast { last_refreshed_at: None, date_updated: before.date_updated, ..after },
            before,
            "nothing else changed"
        );
        assert!(events.is_empty());
        assert!(fixture.metadata("podcast_entity_id", podcast).await.is_empty());
        assert!(fixture.episodes(podcast).await.is_empty());
        fixture.world.close().await;
    }

    #[tokio::test]
    async fn inactive_podcast_is_skipped() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture.serves(ResponseTemplate::new(200).set_body_string(fixture.feed())).await;
        let podcast = fixture.podcast(&[("active", V::from(false))]).await;
        let before = fixture.row(podcast).await;

        let events = fixture.handle(podcast).await;

        assert!(events.is_empty());
        assert_eq!(fixture.requests().await, 0);
        assert_eq!(fixture.row(podcast).await, before);
        fixture.world.close().await;
    }

    #[tokio::test]
    async fn fetch_failure_leaves_podcast_untouched() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture.serves(ResponseTemplate::new(500)).await;
        let podcast = fixture.podcast(&[]).await;
        let before = fixture.row(podcast).await;

        let events = fixture.handle(podcast).await;

        assert!(events.is_empty());
        assert_eq!(fixture.row(podcast).await, before);
        assert_eq!(before.last_refreshed_at, None);
        assert_eq!(fixture.requests().await, 1);
        assert!(fixture.lock_is_free(podcast).await);

        // A feed that is no feed is the same.
        fixture.feeds.reset().await;
        fixture.serves(ResponseTemplate::new(200).set_body_string("not a feed")).await;
        assert!(fixture.handle(podcast).await.is_empty());
        assert_eq!(fixture.row(podcast).await, before);
        fixture.world.close().await;
    }
}
