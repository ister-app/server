//! Rows for the tests, written the way the server leaves them.

#![allow(dead_code)]

use chrono::{DateTime, Utc};
use ister_db::rows::{Book, ContinueWatching, Library, MediaFile, WatchStatus};
use ister_db::testing::TestDb;
use ister_domain::users::{Caller, JwtClaims};
use sqlx::PgPool;
use uuid::Uuid;

pub struct World {
    pub db: TestDb,
}

impl World {
    pub async fn create() -> Option<Self> {
        Some(Self { db: TestDb::create().await? })
    }

    pub fn pool(&self) -> &PgPool {
        &self.db.pool
    }

    pub async fn conn(&self) -> sqlx::pool::PoolConnection<sqlx::Postgres> {
        self.db.pool.acquire().await.unwrap()
    }

    pub async fn close(self) {
        self.db.close().await;
    }

    async fn exec(&self, sql: &str, ids: &[Option<Uuid>], texts: &[Option<&str>], numbers: &[i64]) -> Uuid {
        let id = Uuid::new_v4();
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_string())).bind(id);
        for value in ids {
            query = query.bind(*value);
        }
        for value in texts {
            query = query.bind(*value);
        }
        for value in numbers {
            query = query.bind(*value);
        }
        query.execute(self.pool()).await.unwrap_or_else(|error| panic!("{sql}: {error}"));
        id
    }

    pub async fn user(&self, external_id: &str) -> Uuid {
        self.exec(
            "insert into user_entity (id, date_created, date_updated, external_id, name, email, admin)
             values ($1, now(), now(), $2, 'User', 'user@example.org', false)",
            &[],
            &[Some(external_id)],
            &[],
        )
        .await
    }

    pub async fn admin(&self, external_id: &str) -> Uuid {
        self.exec(
            "insert into user_entity (id, date_created, date_updated, external_id, name, email, admin)
             values ($1, now(), now(), $2, 'Admin', 'admin@example.org', true)",
            &[],
            &[Some(external_id)],
            &[],
        )
        .await
    }

    pub async fn library(&self, library_type: &str) -> Uuid {
        self.library_visible(library_type, true).await
    }

    pub async fn library_visible(&self, library_type: &str, visible_to_all: bool) -> Uuid {
        let name = format!("{library_type}-{}", Uuid::new_v4());
        let id = self
            .exec(
                "insert into library_entity (id, date_created, date_updated, library_type, name)
                 values ($1, now(), now(), $2, $3)",
                &[],
                &[Some(library_type), Some(&name)],
                &[],
            )
            .await;
        sqlx::query("update library_entity set visible_to_all = $2 where id = $1")
            .bind(id)
            .bind(visible_to_all)
            .execute(self.pool())
            .await
            .unwrap();
        id
    }

    pub async fn library_row(&self, id: Uuid) -> Library {
        sqlx::query_as(sqlx::AssertSqlSafe(format!("select {} from library_entity where id = $1", Library::COLUMNS)))
            .bind(id)
            .fetch_one(self.pool())
            .await
            .unwrap()
    }

    pub async fn grant(&self, user: Uuid, library: Uuid) -> Uuid {
        self.exec(
            "insert into user_library_access (id, date_created, date_updated, user_entity_id, library_entity_id)
             values ($1, now(), now(), $2, $3)",
            &[Some(user), Some(library)],
            &[],
            &[],
        )
        .await
    }

    pub async fn node(&self) -> Uuid {
        let name = format!("node-{}", Uuid::new_v4());
        self.exec(
            "insert into node_entity (id, date_created, date_updated, name, url)
             values ($1, now(), now(), $2, 'http://node')",
            &[],
            &[Some(&name)],
            &[],
        )
        .await
    }

    /// A local directory of a library, on a node of its own.
    pub async fn directory(&self, name: &str, library: Option<Uuid>) -> Uuid {
        let node = self.node().await;
        self.exec(
            "insert into directory_entity
               (id, date_created, date_updated, node_entity_id, library_entity_id, name, path, directory_type)
             values ($1, now(), now(), $2, $3, $4, '/media/' || $4, 'LIBRARY')",
            &[Some(node), library],
            &[Some(name)],
            &[],
        )
        .await
    }

    pub async fn directory_row(&self, id: Uuid) -> ister_db::rows::Directory {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select {} from directory_entity where id = $1",
            ister_db::rows::Directory::COLUMNS
        )))
        .bind(id)
        .fetch_one(self.pool())
        .await
        .unwrap()
    }

    pub async fn movie(&self, library: Uuid, name: &str, year: i32) -> Uuid {
        self.exec(
            "insert into movie_entity (id, date_created, date_updated, library_entity_id, name, release_year)
             values ($1, now(), now(), $2, $3, $4)",
            &[Some(library)],
            &[Some(name)],
            &[year.into()],
        )
        .await
    }

    pub async fn movie_row(&self, id: Uuid) -> ister_db::rows::Movie {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select {} from movie_entity where id = $1",
            ister_db::rows::Movie::COLUMNS
        )))
        .bind(id)
        .fetch_one(self.pool())
        .await
        .unwrap()
    }

    pub async fn show(&self, library: Uuid, name: &str, year: i32) -> Uuid {
        self.exec(
            "insert into show_entity (id, date_created, date_updated, library_entity_id, name, release_year)
             values ($1, now(), now(), $2, $3, $4)",
            &[Some(library)],
            &[Some(name)],
            &[year.into()],
        )
        .await
    }

    pub async fn season(&self, show: Uuid, number: i32) -> Uuid {
        self.exec(
            "insert into season_entity (id, date_created, date_updated, show_entity_id, number)
             values ($1, now(), now(), $2, $3)",
            &[Some(show)],
            &[],
            &[number.into()],
        )
        .await
    }

    pub async fn episode(&self, show: Uuid, season: Uuid, number: i32) -> Uuid {
        self.exec(
            "insert into episode_entity (id, date_created, date_updated, show_entity_id, season_entity_id, number)
             values ($1, now(), now(), $2, $3, $4)",
            &[Some(show), Some(season)],
            &[],
            &[number.into()],
        )
        .await
    }

    pub async fn person(&self, library: Option<Uuid>, name: &str) -> Uuid {
        self.exec(
            "insert into person_entity (id, date_created, date_updated, library_entity_id, name)
             values ($1, clock_timestamp(), clock_timestamp(), $2, $3)",
            &[library],
            &[Some(name)],
            &[],
        )
        .await
    }

    pub async fn album(&self, library: Uuid, person: Uuid, name: &str, year: i32) -> Uuid {
        self.exec(
            "insert into album_entity
               (id, date_created, date_updated, library_entity_id, person_entity_id, name, release_year)
             values ($1, clock_timestamp(), clock_timestamp(), $2, $3, $4, $5)",
            &[Some(library), Some(person)],
            &[Some(name)],
            &[year.into()],
        )
        .await
    }

    pub async fn album_row(&self, id: Uuid) -> ister_db::rows::Album {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select {} from album_entity where id = $1",
            ister_db::rows::Album::COLUMNS
        )))
        .bind(id)
        .fetch_one(self.pool())
        .await
        .unwrap()
    }

    pub async fn track(&self, person: Uuid, album: Uuid, number: i32, disc: i32) -> Uuid {
        self.exec(
            "insert into track_entity
               (id, date_created, date_updated, person_entity_id, album_entity_id, number, disc_number)
             values ($1, clock_timestamp(), clock_timestamp(), $2, $3, $4, $5)",
            &[Some(person), Some(album)],
            &[],
            &[number.into(), disc.into()],
        )
        .await
    }

    /// A book of an author; `path_year` is also its release year.
    pub async fn book(&self, library: Uuid, person: Option<Uuid>, name: &str, path_year: i32) -> Uuid {
        self.exec(
            "insert into book_entity
               (id, date_created, date_updated, library_entity_id, person_entity_id, name, release_year, path_year)
             values ($1, clock_timestamp(), clock_timestamp(), $2, $3, $4, $5, $5)",
            &[Some(library), person],
            &[Some(name)],
            &[path_year.into()],
        )
        .await
    }

    pub async fn comic_volume(&self, library: Uuid, series: Uuid, name: &str, index: Option<f64>) -> Uuid {
        let id = self.book(library, None, name, 0).await;
        sqlx::query("update book_entity set series_entity_id = $2, series_index = $3 where id = $1")
            .bind(id)
            .bind(series)
            .bind(index)
            .execute(self.pool())
            .await
            .unwrap();
        id
    }

    pub async fn book_row(&self, id: Uuid) -> Book {
        sqlx::query_as(sqlx::AssertSqlSafe(format!("select {} from book_entity where id = $1", Book::COLUMNS)))
            .bind(id)
            .fetch_one(self.pool())
            .await
            .unwrap()
    }

    pub async fn chapter(&self, person: Uuid, book: Uuid, number: i32) -> Uuid {
        self.exec(
            "insert into chapter_entity (id, date_created, date_updated, person_entity_id, book_entity_id, number)
             values ($1, now(), now(), $2, $3, $4)",
            &[Some(person), Some(book)],
            &[],
            &[number.into()],
        )
        .await
    }

    pub async fn series(&self, library: Uuid, person: Option<Uuid>, name: &str) -> Uuid {
        self.exec(
            "insert into series_entity (id, date_created, date_updated, library_entity_id, person_entity_id, name)
             values ($1, now(), now(), $2, $3, $4)",
            &[Some(library), person],
            &[Some(name)],
            &[],
        )
        .await
    }

    pub async fn podcast(&self, library: Uuid) -> Uuid {
        let feed = format!("feed-{}", Uuid::new_v4());
        self.exec(
            "insert into podcast_entity (id, date_created, date_updated, library_entity_id, feed_url, title, active)
             values ($1, now(), now(), $2, $3, 'Pod', true)",
            &[Some(library)],
            &[Some(&feed)],
            &[],
        )
        .await
    }

    pub async fn podcast_episode(&self, podcast: Uuid, guid: &str, published_at: Option<&str>) -> Uuid {
        self.exec(
            "insert into podcast_episode_entity
               (id, date_created, date_updated, podcast_entity_id, guid, enclosure_url, published_at)
             values ($1, now(), now(), $2, $3, 'http://x/' || $3 || '.mp3', $4::timestamptz)",
            &[Some(podcast)],
            &[Some(guid), published_at],
            &[],
        )
        .await
    }

    pub async fn game(&self, library: Uuid, name: &str) -> Uuid {
        self.exec(
            "insert into game_entity (id, date_created, date_updated, library_entity_id, platform, form, name)
             values ($1, now(), now(), $2, 'SNES', 'ROM', $3)",
            &[Some(library)],
            &[Some(name)],
            &[],
        )
        .await
    }

    /// A media file of whatever `owner_column` names.
    pub async fn media_file(&self, directory: Uuid, path: &str, owner_column: &str, owner: Uuid) -> Uuid {
        self.exec(
            &format!(
                "insert into media_file_entity (id, date_created, date_updated, directory_entity_id, path, size, {owner_column})
                 values ($1, now(), now(), $2, $4, 1, $3)"
            ),
            &[Some(directory), Some(owner)],
            &[Some(path)],
            &[],
        )
        .await
    }

    pub async fn set_duration(&self, media_file: Uuid, milliseconds: i64) {
        sqlx::query("update media_file_entity set duration_in_milliseconds = $2 where id = $1")
            .bind(media_file)
            .bind(milliseconds)
            .execute(self.pool())
            .await
            .unwrap();
    }

    pub async fn media_file_row(&self, id: Uuid) -> MediaFile {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select {} from media_file_entity where id = $1",
            MediaFile::COLUMNS
        )))
        .bind(id)
        .fetch_one(self.pool())
        .await
        .unwrap()
    }

    pub async fn stream(&self, media_file: Uuid) -> Uuid {
        self.exec(
            "insert into media_file_stream_entity
               (id, date_created, date_updated, media_file_entity_id, stream_index, codec_name, codec_type, width, height, path)
             values ($1, now(), now(), $2, 0, 'h264', 'video', 1920, 1080, '')",
            &[Some(media_file)],
            &[],
            &[],
        )
        .await
    }

    pub async fn metadata(&self, owner_column: &str, owner: Uuid, title: Option<&str>, source_uri: Option<&str>) -> Uuid {
        self.exec(
            &format!(
                "insert into metadata_entity (id, date_created, date_updated, {owner_column}, title, source_uri)
                 values ($1, clock_timestamp(), clock_timestamp(), $2, $3, $4)"
            ),
            &[Some(owner)],
            &[title, source_uri],
            &[],
        )
        .await
    }

    pub async fn image(&self, directory: Uuid, owner_column: &str, owner: Uuid) -> Uuid {
        let path = format!("/cache/{}.jpg", Uuid::new_v4());
        self.exec(
            &format!(
                "insert into image_entity (id, date_created, date_updated, directory_entity_id, path, type, {owner_column})
                 values ($1, now(), now(), $2, $4, 'COVER', $3)"
            ),
            &[Some(directory), Some(owner)],
            &[Some(&path)],
            &[],
        )
        .await
    }

    pub async fn rating(&self, user: Uuid, owner_column: &str, owner: Uuid, value: i32) -> Uuid {
        self.exec(
            &format!(
                "insert into rating_entity (id, date_created, date_updated, user_entity_id, {owner_column}, value)
                 values ($1, now(), now(), $2, $3, $4)"
            ),
            &[Some(user), Some(owner)],
            &[],
            &[value.into()],
        )
        .await
    }

    /// A watch status as a heartbeat leaves it.
    pub async fn watch_status(&self, user: Uuid, owner_column: &str, owner: Uuid, watched: bool) -> WatchStatus {
        self.watch_status_at(user, owner_column, owner, watched, 0, None).await
    }

    pub async fn watch_status_at(
        &self,
        user: Uuid,
        owner_column: &str,
        owner: Uuid,
        watched: bool,
        progress: i64,
        reading_progress: Option<f64>,
    ) -> WatchStatus {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "insert into watch_status_entity
               (id, date_created, date_updated, play_queue_item_id, user_entity_id, {owner_column}, watched,
                progress_in_milliseconds, reading_progress)
             values ($1, clock_timestamp(), clock_timestamp(), $2, $3, $4, $5, $6, $7) returning {}",
            WatchStatus::COLUMNS
        )))
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .bind(user)
        .bind(owner)
        .bind(watched)
        .bind(progress)
        .bind(reading_progress)
        .fetch_one(self.pool())
        .await
        .unwrap()
    }

    /// Changes a watch status the way the next heartbeat does, and returns the row.
    pub async fn heartbeat(&self, id: Uuid, watched: bool, progress: i64) -> WatchStatus {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "update watch_status_entity set watched = $2, progress_in_milliseconds = $3, date_updated = clock_timestamp()
             where id = $1 returning {}",
            WatchStatus::COLUMNS
        )))
        .bind(id)
        .bind(watched)
        .bind(progress)
        .fetch_one(self.pool())
        .await
        .unwrap()
    }

    pub async fn set_updated(&self, table: &str, id: Uuid, at: DateTime<Utc>) {
        sqlx::query(sqlx::AssertSqlSafe(format!("update {table} set date_updated = $2 where id = $1")))
            .bind(id)
            .bind(at)
            .execute(self.pool())
            .await
            .unwrap();
    }

    pub async fn continue_watching(&self, user: Uuid) -> Vec<ContinueWatching> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select {} from continue_watching where user_entity_id = $1 order by last_watched desc",
            ContinueWatching::COLUMNS
        )))
        .bind(user)
        .fetch_all(self.pool())
        .await
        .unwrap()
    }

    pub async fn count(&self, table: &str, condition: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("select count(*) from {table} where {condition}")))
            .fetch_one(self.pool())
            .await
            .unwrap()
    }

    pub async fn exists(&self, table: &str, id: Uuid) -> bool {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("select exists (select 1 from {table} where id = $1)")))
            .bind(id)
            .fetch_one(self.pool())
            .await
            .unwrap()
    }
}

pub fn jwt(external_id: &str) -> Caller {
    Caller::jwt(external_id, JwtClaims { name: Some("Jane".into()), email: Some("jane@example.org".into()) }, false)
}

pub fn admin_jwt(external_id: &str) -> Caller {
    Caller::jwt(external_id, JwtClaims::default(), true)
}

/// The events of an outbox as short lines: what was raised, for which row, on which queue.
pub fn raised(outbox: &ister_domain::events::Outbox) -> Vec<String> {
    use ister_domain::events::Message;
    use ister_wire::enums::SearchIndexAction;
    outbox
        .events()
        .iter()
        .map(|event| {
            let queue = event.queue.strip_prefix("app.ister.server.").expect("every queue has the server prefix");
            let about = match &event.message {
                Message::MovieFound(data) => id(data.movie_id),
                Message::ShowFound(data) => id(data.show_id),
                Message::EpisodeFound(data) => id(data.episode_id),
                Message::PersonFound(data) => id(data.person_id),
                Message::AlbumFound(data) => id(data.album_id),
                Message::BookFound(data) => id(data.book_id),
                Message::ComicSeriesFound(data) => id(data.series_id),
                Message::GameFound(data) => id(data.game_id),
                Message::SearchIndexRequested(data) => format!(
                    "{} {:?} {}",
                    match data.action {
                        Some(SearchIndexAction::Upsert) => "upsert",
                        Some(SearchIndexAction::Delete) => "delete",
                        None => "?",
                    },
                    data.entity_type.expect("an indexed entity has a type"),
                    id(data.entity_id)
                ),
                Message::SearchReindexRequested(_) => String::new(),
                Message::AudioFileFound(data) => data.path.clone().unwrap_or_default(),
                Message::EpubFileFound(data) => data.path.clone().unwrap_or_default(),
                Message::ComicFileFound(data) => data.path.clone().unwrap_or_default(),
                Message::MediaFileFound(data) => data.path.clone().unwrap_or_default(),
                Message::TranscodeRequested(data) => id(data.media_file_id),
            };
            format!("{queue} {about}").trim_end().to_string()
        })
        .collect()
}

fn id(value: Option<Uuid>) -> String {
    value.map(|value| value.to_string()).unwrap_or_else(|| "-".to_string())
}
