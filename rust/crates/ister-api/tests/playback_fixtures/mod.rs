#![allow(dead_code)]

//! Rows for the tests of play queues, sessions, playlists and accounts, and a listener for
//! what those resolvers tell the cluster.

use std::sync::Arc;
use std::time::Duration;

use ister_core::status::ClusterStatus;
use sqlx::PgPool;
use uuid::Uuid;

use crate::common::Api;

pub struct Seed<'a> {
    pub pool: &'a PgPool,
}

impl<'a> Seed<'a> {
    pub fn of(api: &'a Api) -> Self {
        Self { pool: &api.db.pool }
    }

    async fn insert(&self, sql: String, ids: &[Uuid]) {
        let mut query = sqlx::query(ister_db::sql(sql));
        for id in ids {
            query = query.bind(*id);
        }
        query.execute(self.pool).await.unwrap();
    }

    /// A library every user may see (`visible`) or only admins and whoever it is granted to.
    pub async fn library(&self, library_type: &str, visible: bool) -> Uuid {
        let id = Uuid::new_v4();
        self.insert(
            format!(
                "insert into library_entity (id, date_created, date_updated, library_type, name, visible_to_all)
                 values ($1, now(), now(), '{library_type}', 'library-{id}', {visible})"
            ),
            &[id],
        )
        .await;
        id
    }

    pub async fn grant_library(&self, user: Uuid, library: Uuid) {
        self.insert(
            "insert into user_library_access (id, date_created, date_updated, user_entity_id, library_entity_id)
             values ($1, now(), now(), $2, $3)"
                .into(),
            &[Uuid::new_v4(), user, library],
        )
        .await;
    }

    pub async fn directory(&self) -> Uuid {
        let (node, id) = (Uuid::new_v4(), Uuid::new_v4());
        self.insert(
            format!(
                "insert into node_entity (id, date_created, date_updated, name, url)
                 values ($1, now(), now(), 'node-{node}', 'http://node')"
            ),
            &[node],
        )
        .await;
        self.insert(
            format!(
                "insert into directory_entity
                   (id, date_created, date_updated, node_entity_id, name, path, directory_type, storage_kind)
                 values ($1, now(), now(), $2, 'directory-{id}', '/media', 'LIBRARY', 'LOCAL')"
            ),
            &[id, node],
        )
        .await;
        id
    }

    pub async fn movie(&self, library: Uuid, name: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into movie_entity (id, date_created, date_updated, library_entity_id, name, release_year)
             values ($1, now(), now(), $2, $3, 2000)",
        )
        .bind(id)
        .bind(library)
        .bind(name)
        .execute(self.pool)
        .await
        .unwrap();
        id
    }

    /// A show called `name` with one season (number 1) of `count` episodes, in play order.
    pub async fn show(&self, library: Uuid, name: &str, count: i32) -> (Uuid, Vec<Uuid>) {
        let (show, season) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            "insert into show_entity (id, date_created, date_updated, library_entity_id, name, release_year)
             values ($1, now(), now(), $2, $3, 2000)",
        )
        .bind(show)
        .bind(library)
        .bind(name)
        .execute(self.pool)
        .await
        .unwrap();
        self.insert(
            "insert into season_entity (id, date_created, date_updated, show_entity_id, number)
             values ($1, now(), now(), $2, 1)"
                .into(),
            &[season, show],
        )
        .await;
        let mut episodes = Vec::new();
        for number in 1..=count {
            let id = Uuid::new_v4();
            self.insert(
                format!(
                    "insert into episode_entity (id, date_created, date_updated, show_entity_id, season_entity_id, number)
                     values ($1, now(), now(), $2, $3, {number})"
                ),
                &[id, show, season],
            )
            .await;
            episodes.push(id);
        }
        (show, episodes)
    }

    pub async fn person(&self) -> Uuid {
        let id = Uuid::new_v4();
        self.insert(
            format!(
                "insert into person_entity (id, date_created, date_updated, name)
                 values ($1, now(), now(), 'person-{id}')"
            ),
            &[id],
        )
        .await;
        id
    }

    /// An album called `name` with `count` tracks on one disc, as (artist, album, tracks).
    pub async fn album(&self, library: Uuid, name: &str, count: i32) -> (Uuid, Uuid, Vec<Uuid>) {
        let person = self.person().await;
        let album = Uuid::new_v4();
        sqlx::query(
            "insert into album_entity
               (id, date_created, date_updated, library_entity_id, person_entity_id, name, release_year)
             values ($1, now(), now(), $2, $3, $4, 2000)",
        )
        .bind(album)
        .bind(library)
        .bind(person)
        .bind(name)
        .execute(self.pool)
        .await
        .unwrap();
        let mut tracks = Vec::new();
        for number in 1..=count {
            let id = Uuid::new_v4();
            self.insert(
                format!(
                    "insert into track_entity
                       (id, date_created, date_updated, person_entity_id, album_entity_id, number, disc_number)
                     values ($1, now(), now(), $2, $3, {number}, 1)"
                ),
                &[id, person, album],
            )
            .await;
            tracks.push(id);
        }
        (person, album, tracks)
    }

    /// A book called `name` with `count` chapters.
    pub async fn book(&self, library: Uuid, name: &str, title: Option<&str>, count: i32) -> (Uuid, Vec<Uuid>) {
        let person = self.person().await;
        let book = Uuid::new_v4();
        sqlx::query(
            "insert into book_entity
               (id, date_created, date_updated, library_entity_id, person_entity_id, name, title, release_year, path_year)
             values ($1, now(), now(), $2, $3, $4, $5, 2000, 2000)",
        )
        .bind(book)
        .bind(library)
        .bind(person)
        .bind(name)
        .bind(title)
        .execute(self.pool)
        .await
        .unwrap();
        let mut chapters = Vec::new();
        for number in 1..=count {
            let id = Uuid::new_v4();
            self.insert(
                format!(
                    "insert into chapter_entity (id, date_created, date_updated, person_entity_id, book_entity_id, number)
                     values ($1, now(), now(), $2, $3, {number})"
                ),
                &[id, person, book],
            )
            .await;
            chapters.push(id);
        }
        (book, chapters)
    }

    /// A podcast called `title` with one episode.
    pub async fn podcast(&self, library: Uuid, title: &str) -> (Uuid, Uuid) {
        let (podcast, episode) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            "insert into podcast_entity (id, date_created, date_updated, library_entity_id, feed_url, title, active)
             values ($1, now(), now(), $2, $3, $4, true)",
        )
        .bind(podcast)
        .bind(library)
        .bind(format!("https://feeds.example.org/{podcast}"))
        .bind(title)
        .execute(self.pool)
        .await
        .unwrap();
        self.insert(
            format!(
                "insert into podcast_episode_entity
                   (id, date_created, date_updated, podcast_entity_id, guid, published_at, enclosure_url)
                 values ($1, now(), now(), $2, '{episode}', now(), 'https://example.org/episode.mp3')"
            ),
            &[episode, podcast],
        )
        .await;
        (podcast, episode)
    }

    /// A media file of `owner` (through `column`) in `directory` that lasts `duration` ms.
    pub async fn media_file(&self, directory: Uuid, id: Uuid, column: &str, owner: Uuid, duration: i64) -> Uuid {
        self.insert(
            format!(
                "insert into media_file_entity
                   (id, date_created, date_updated, directory_entity_id, path, size, duration_in_milliseconds, {column})
                 values ($1, now(), now(), $2, '/media/{id}', 1, {duration}, $3)"
            ),
            &[id, directory, owner],
        )
        .await;
        id
    }

    pub async fn image(&self, directory: Uuid, column: &str, owner: Uuid, kind: &str, source: Option<&str>) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(ister_db::sql(format!(
            "insert into image_entity (id, date_created, date_updated, directory_entity_id, path, type, source, {column})
             values ($1, now(), now(), $2, $3, $4, $5, $6)"
        )))
        .bind(id)
        .bind(directory)
        .bind(format!("/media/{id}.jpg"))
        .bind(kind)
        .bind(source)
        .bind(owner)
        .execute(self.pool)
        .await
        .unwrap();
        id
    }

    pub async fn metadata_title(&self, column: &str, owner: Uuid, title: &str) {
        sqlx::query(ister_db::sql(format!(
            "insert into metadata_entity (id, date_created, date_updated, title, {column})
             values (gen_random_uuid(), now(), now(), $1, $2)"
        )))
        .bind(title)
        .bind(owner)
        .execute(self.pool)
        .await
        .unwrap();
    }

    pub async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(ister_db::sql(sql.to_string())).fetch_one(self.pool).await.unwrap()
    }
}

/// Feeds what is published on the status exchange into the status of the API under test, as
/// a node does. `None` without a broker.
pub async fn listening(api: &Api) -> Option<tokio::task::JoinHandle<()>> {
    std::env::var("ISTER_TEST_AMQP").ok()?;
    let status: Arc<ClusterStatus> = api.app.status.clone();
    let listener = tokio::spawn(ister_core::status::run_listener(api.broker.clone(), status));
    // Heard once this node's own sign of life comes back.
    let (owner, device) = (Uuid::new_v4(), Uuid::new_v4());
    for _ in 0..200 {
        let _ = api.app.publisher.device_presence(owner, device).await;
        if api.app.status.devices.is_online(owner, device) {
            return Some(listener);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the status listener never heard anything");
}

/// Waits until `found` yields something; what was published takes a moment to come back.
pub async fn eventually<T>(mut found: impl FnMut() -> Option<T>) -> T {
    for _ in 0..200 {
        if let Some(value) = found() {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("what was waited for never came");
}
