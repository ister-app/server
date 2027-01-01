//! What the tests of this crate share: a database with rows to play, and stand-ins for the
//! parts of the server this crate asks things of.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ister_db::rows::{PlayQueue, PlayQueueItem, SavedView, WatchStatus};
use ister_db::testing::TestDb;
use ister_playback::enums::{self, FilterKind, PlayQueueSourceType, SortingEnum, SortingOrder};
use ister_playback::filter::MediaFilter;
use ister_playback::seams::{
    ChunkPage, ContinueWatching, FilterQueries, FilterScope, LibraryAccess, MediaLibraries, PodcastPreferences,
    SavedViews, Seams, WatchStatuses, WatchTarget,
};
use ister_playback::sharing::PlaybackSharing;
use ister_playback::{Caller, Error, Result};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// Library access as the server decides it: everything for an admin, otherwise the libraries
/// that are visible to all and the ones the user was granted.
pub struct DbAccess;

#[async_trait]
impl LibraryAccess for DbAccess {
    async fn can_access(&self, conn: &mut PgConnection, caller: &Caller, library_id: Uuid) -> Result<bool> {
        if caller.admin {
            return Ok(true);
        }
        Ok(sqlx::query_scalar(
            "select exists(select 1 from library_entity l where l.id = $1 and (l.visible_to_all
               or exists(select 1 from user_library_access a where a.library_entity_id = l.id and a.user_entity_id = $2)))",
        )
        .bind(library_id)
        .bind(caller.user_id)
        .fetch_one(conn)
        .await?)
    }

    async fn allowed_library_ids_for_user(
        &self,
        conn: &mut PgConnection,
        user_id: Uuid,
    ) -> Result<Option<HashSet<Uuid>>> {
        let admin: bool = sqlx::query_scalar("select admin from user_entity where id = $1")
            .bind(user_id)
            .fetch_one(&mut *conn)
            .await?;
        if admin {
            return Ok(None);
        }
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "select l.id from library_entity l where l.visible_to_all
               or exists(select 1 from user_library_access a where a.library_entity_id = l.id and a.user_entity_id = $1)",
        )
        .bind(user_id)
        .fetch_all(conn)
        .await?;
        Ok(Some(ids.into_iter().collect()))
    }
}

/// The library of a play-queue source, read from the tables.
pub struct DbLibraries;

#[async_trait]
impl MediaLibraries for DbLibraries {
    async fn library_of_source(
        &self,
        conn: &mut PgConnection,
        source_type: PlayQueueSourceType,
        source_id: Uuid,
    ) -> Result<Option<Uuid>> {
        let query = match source_type {
            PlayQueueSourceType::Movie => "select library_entity_id from movie_entity where id = $1",
            PlayQueueSourceType::Show => "select library_entity_id from show_entity where id = $1",
            PlayQueueSourceType::Album => "select library_entity_id from album_entity where id = $1",
            PlayQueueSourceType::Book => "select library_entity_id from book_entity where id = $1",
            PlayQueueSourceType::Podcast => "select library_entity_id from podcast_entity where id = $1",
            PlayQueueSourceType::Library => "select id from library_entity where id = $1",
            PlayQueueSourceType::Playlist => "select library_entity_id from playlist_entity where id = $1",
            PlayQueueSourceType::Artist | PlayQueueSourceType::Filter => return Ok(None),
        };
        Ok(sqlx::query_scalar(query).bind(source_id).fetch_optional(conn).await?)
    }
}

/// One call of [`FilterQueries::chunk_ids`].
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkCall {
    pub kind: FilterKind,
    pub filter: MediaFilter,
    pub sorting: SortingEnum,
    pub sorting_order: SortingOrder,
    pub scope: FilterScope,
    pub page: ChunkPage,
}

/// One call of [`FilterQueries::index_of`].
#[derive(Debug, Clone, PartialEq)]
pub struct IndexCall {
    pub kind: FilterKind,
    pub filter: MediaFilter,
    pub sorting: SortingEnum,
    pub sorting_order: SortingOrder,
    pub scope: FilterScope,
    pub as_of: DateTime<Utc>,
    pub item_id: Uuid,
}

/// A filter engine that answers what a test told it to and remembers what it was asked.
#[derive(Default)]
pub struct FakeFilters {
    /// The ids a chunk at an offset yields; an offset nobody set yields nothing.
    pub chunks: Mutex<HashMap<i32, Vec<Uuid>>>,
    pub index: Mutex<Option<i32>>,
    /// What `validate` refuses a filter with.
    pub invalid: Mutex<Option<String>>,
    pub validated: Mutex<Vec<(FilterKind, MediaFilter)>>,
    pub chunk_calls: Mutex<Vec<ChunkCall>>,
    pub index_calls: Mutex<Vec<IndexCall>>,
}

impl FakeFilters {
    pub fn chunk_at(&self, offset: i32, ids: Vec<Uuid>) {
        self.chunks.lock().unwrap().insert(offset, ids);
    }
    pub fn index_is(&self, index: Option<i32>) {
        *self.index.lock().unwrap() = index;
    }
    pub fn refuse(&self, message: &str) {
        *self.invalid.lock().unwrap() = Some(message.to_string());
    }
    pub fn chunk_calls(&self) -> Vec<ChunkCall> {
        self.chunk_calls.lock().unwrap().clone()
    }
    pub fn index_calls(&self) -> Vec<IndexCall> {
        self.index_calls.lock().unwrap().clone()
    }
    pub fn validated(&self) -> Vec<(FilterKind, MediaFilter)> {
        self.validated.lock().unwrap().clone()
    }
}

#[async_trait]
impl FilterQueries for FakeFilters {
    fn validate(&self, kind: FilterKind, filter: &MediaFilter) -> Result<()> {
        self.validated.lock().unwrap().push((kind, filter.clone()));
        match self.invalid.lock().unwrap().clone() {
            Some(message) => Err(Error::InvalidArgument(message)),
            None => Ok(()),
        }
    }

    async fn chunk_ids(
        &self,
        _conn: &mut PgConnection,
        kind: FilterKind,
        filter: &MediaFilter,
        sorting: SortingEnum,
        sorting_order: SortingOrder,
        scope: &FilterScope,
        page: &ChunkPage,
    ) -> Result<Vec<Uuid>> {
        self.chunk_calls.lock().unwrap().push(ChunkCall {
            kind,
            filter: filter.clone(),
            sorting,
            sorting_order,
            scope: scope.clone(),
            page: page.clone(),
        });
        Ok(self.chunks.lock().unwrap().get(&page.offset).cloned().unwrap_or_default())
    }

    async fn index_of(
        &self,
        _conn: &mut PgConnection,
        kind: FilterKind,
        filter: &MediaFilter,
        sorting: SortingEnum,
        sorting_order: SortingOrder,
        scope: &FilterScope,
        as_of: DateTime<Utc>,
        item_id: Uuid,
    ) -> Result<Option<i32>> {
        self.index_calls.lock().unwrap().push(IndexCall {
            kind,
            filter: filter.clone(),
            sorting,
            sorting_order,
            scope: scope.clone(),
            as_of,
            item_id,
        });
        Ok(*self.index.lock().unwrap())
    }
}

pub struct DbSavedViews;

#[async_trait]
impl SavedViews for DbSavedViews {
    async fn owned_view(&self, conn: &mut PgConnection, caller: &Caller, id: Uuid) -> Result<Option<SavedView>> {
        Ok(sqlx::query_as(ister_db::sql(format!(
            "select {} from saved_view_entity where id = $1 and user_entity_id = $2",
            SavedView::COLUMNS
        )))
        .bind(id)
        .bind(caller.user_id)
        .fetch_optional(conn)
        .await?)
    }
}

pub struct DbPodcastPreferences;

#[async_trait]
impl PodcastPreferences for DbPodcastPreferences {
    async fn episode_order(&self, conn: &mut PgConnection, caller: &Caller, podcast_id: Uuid) -> Result<SortingOrder> {
        let exists: bool = sqlx::query_scalar("select exists(select 1 from podcast_entity where id = $1)")
            .bind(podcast_id)
            .fetch_one(&mut *conn)
            .await?;
        if !exists {
            return Err(Error::NotFound(format!("Podcast not found: {podcast_id}")));
        }
        let order: Option<String> = sqlx::query_scalar(
            "select episode_order from user_podcast_preference where user_entity_id = $1 and podcast_entity_id = $2",
        )
        .bind(caller.user_id)
        .bind(podcast_id)
        .fetch_optional(conn)
        .await?;
        Ok(order.map(|order| enums::parse(&order)).transpose()?.unwrap_or(SortingOrder::Descending))
    }
}

/// Watch statuses found or made the way the server does: per play-queue item for movies,
/// episodes, tracks and podcast episodes, one per user for a chapter and for a book.
pub struct DbWatchStatuses;

#[async_trait]
impl WatchStatuses for DbWatchStatuses {
    async fn get_or_create(
        &self,
        conn: &mut PgConnection,
        user_id: Uuid,
        play_queue_item_id: Uuid,
        target: WatchTarget,
    ) -> Result<WatchStatus> {
        let (column, id, per_item) = match target {
            WatchTarget::Episode(id) => ("episode_entity_id", id, true),
            WatchTarget::Movie(id) => ("movie_entity_id", id, true),
            WatchTarget::Track(id) => ("track_entity_id", id, true),
            WatchTarget::PodcastEpisode(id) => ("podcast_episode_entity_id", id, true),
            WatchTarget::Chapter(id) => ("chapter_entity_id", id, false),
            WatchTarget::Book(id) => ("book_entity_id", id, false),
        };
        let play_queue_item_id = if per_item { play_queue_item_id } else { id };
        let found: Option<WatchStatus> = sqlx::query_as(ister_db::sql(format!(
            "select {} from watch_status_entity
             where user_entity_id = $1 and {column} = $2 and ($3::uuid is null or play_queue_item_id = $3)",
            WatchStatus::COLUMNS
        )))
        .bind(user_id)
        .bind(id)
        .bind(per_item.then_some(play_queue_item_id))
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(found) = found {
            return Ok(found);
        }
        Ok(sqlx::query_as(ister_db::sql(format!(
            "insert into watch_status_entity
               (id, date_created, date_updated, play_queue_item_id, user_entity_id, {column}, watched,
                progress_in_milliseconds, play_time_ms)
             values ($1, now(), now(), $2, $3, $4, false, 0, 0)
             returning {}",
            WatchStatus::COLUMNS
        )))
        .bind(Uuid::new_v4())
        .bind(play_queue_item_id)
        .bind(user_id)
        .bind(id)
        .fetch_one(conn)
        .await?)
    }
}

/// Remembers what the continue-watching list was told.
#[derive(Default)]
pub struct RecordingContinueWatching {
    pub changed: Mutex<Vec<WatchStatus>>,
    pub rebuilt: Mutex<Vec<Uuid>>,
}

impl RecordingContinueWatching {
    pub fn changed(&self) -> Vec<WatchStatus> {
        self.changed.lock().unwrap().clone()
    }
    pub fn rebuilt(&self) -> Vec<Uuid> {
        self.rebuilt.lock().unwrap().clone()
    }
}

#[async_trait]
impl ContinueWatching for RecordingContinueWatching {
    async fn on_watch_status_changed(&self, _conn: &mut PgConnection, watch_status: &WatchStatus) -> Result<()> {
        self.changed.lock().unwrap().push(watch_status.clone());
        Ok(())
    }

    async fn rebuild_for_user(&self, _conn: &mut PgConnection, user_id: Uuid) -> Result<()> {
        self.rebuilt.lock().unwrap().push(user_id);
        Ok(())
    }
}

/// A database and everything the functions under test are handed.
pub struct World {
    pub db: TestDb,
    pub sharing: PlaybackSharing,
    pub filters: FakeFilters,
    pub continue_watching: RecordingContinueWatching,
    directory: tokio::sync::OnceCell<Uuid>,
}

impl World {
    /// `None` where no test database is configured: the test is skipped.
    pub async fn create() -> Option<Self> {
        let db = TestDb::create().await?;
        Some(Self {
            db,
            sharing: PlaybackSharing::new(),
            filters: FakeFilters::default(),
            continue_watching: RecordingContinueWatching::default(),
            directory: tokio::sync::OnceCell::new(),
        })
    }

    pub async fn close(self) {
        self.db.close().await;
    }

    pub fn pool(&self) -> &PgPool {
        &self.db.pool
    }

    pub fn seams(&self) -> Seams<'_> {
        Seams {
            access: &DbAccess,
            libraries: &DbLibraries,
            filters: &self.filters,
            saved_views: &DbSavedViews,
            podcast_preferences: &DbPodcastPreferences,
            watch_statuses: &DbWatchStatuses,
            continue_watching: &self.continue_watching,
            sharing: &self.sharing,
        }
    }

    async fn exec(&self, query: &'static str, ids: &[Uuid]) {
        let mut q = sqlx::query(query);
        for id in ids {
            q = q.bind(*id);
        }
        q.execute(self.pool()).await.unwrap();
    }

    // --- users -------------------------------------------------------------------------

    pub async fn user(&self) -> Caller {
        self.user_with(false).await
    }

    pub async fn admin(&self) -> Caller {
        self.user_with(true).await
    }

    async fn user_with(&self, admin: bool) -> Caller {
        let id = Uuid::new_v4();
        let external_id = format!("ext-{id}");
        sqlx::query(
            "insert into user_entity (id, date_created, date_updated, external_id, name, email, admin)
             values ($1, now(), now(), $2, 'User', 'user@example.org', $3)",
        )
        .bind(id)
        .bind(&external_id)
        .bind(admin)
        .execute(self.pool())
        .await
        .unwrap();
        Caller { user_id: id, external_id, admin }
    }

    /// The user's own settings for who may see and who may steer their sessions.
    pub async fn sharing_settings(&self, user: &Caller, now_playing_scope: &str, control_scope: &str) {
        sqlx::query(
            "insert into user_sharing_settings (id, date_created, date_updated, user_entity_id, now_playing_scope, control_scope)
             values ($1, now(), now(), $2, $3, $4)
             on conflict (user_entity_id) do update set now_playing_scope = excluded.now_playing_scope,
               control_scope = excluded.control_scope",
        )
        .bind(Uuid::new_v4())
        .bind(user.user_id)
        .bind(now_playing_scope)
        .bind(control_scope)
        .execute(self.pool())
        .await
        .unwrap();
        self.sharing.invalidate_cache();
    }

    /// Lets everyone remote-control this user's sessions.
    pub async fn everyone_may_control(&self, owner: &Caller) {
        self.sharing_settings(owner, "EVERYONE", "EVERYONE").await;
    }

    pub async fn sharing_grant(&self, owner: &Caller, grantee: &Caller, capability: &str) {
        sqlx::query(
            "insert into user_sharing_grant (id, date_created, date_updated, owner_entity_id, grantee_entity_id, capability)
             values ($1, now(), now(), $2, $3, $4)",
        )
        .bind(Uuid::new_v4())
        .bind(owner.user_id)
        .bind(grantee.user_id)
        .bind(capability)
        .execute(self.pool())
        .await
        .unwrap();
        self.sharing.invalidate_cache();
    }

    pub async fn session_grant(&self, play_queue_id: Uuid, grantee: &Caller) {
        self.exec(
            "insert into play_queue_control_grant (id, date_created, date_updated, play_queue_entity_id, grantee_entity_id)
             values ($1, now(), now(), $2, $3)",
            &[Uuid::new_v4(), play_queue_id, grantee.user_id],
        )
        .await;
    }

    // --- libraries ---------------------------------------------------------------------

    /// A library every user may see.
    pub async fn library(&self, library_type: &str) -> Uuid {
        self.library_with(library_type, true).await
    }

    /// A library only an admin and the users it is granted to may see.
    pub async fn private_library(&self, library_type: &str) -> Uuid {
        self.library_with(library_type, false).await
    }

    async fn library_with(&self, library_type: &str, visible_to_all: bool) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into library_entity (id, date_created, date_updated, library_type, name, visible_to_all)
             values ($1, now(), now(), $2, $3, $4)",
        )
        .bind(id)
        .bind(library_type)
        .bind(format!("library-{id}"))
        .bind(visible_to_all)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    pub async fn grant_library(&self, user: &Caller, library: Uuid) {
        self.exec(
            "insert into user_library_access (id, date_created, date_updated, user_entity_id, library_entity_id)
             values ($1, now(), now(), $2, $3)",
            &[Uuid::new_v4(), user.user_id, library],
        )
        .await;
    }

    /// The directory the files and images of the tests are in.
    pub async fn directory(&self) -> Uuid {
        *self
            .directory
            .get_or_init(|| async {
                let node = Uuid::new_v4();
                sqlx::query(
                    "insert into node_entity (id, date_created, date_updated, name, url)
                     values ($1, now(), now(), $2, 'http://node')",
                )
                .bind(node)
                .bind(format!("node-{node}"))
                .execute(self.pool())
                .await
                .unwrap();
                let id = Uuid::new_v4();
                sqlx::query(
                    "insert into directory_entity
                       (id, date_created, date_updated, node_entity_id, name, path, directory_type, storage_kind)
                     values ($1, now(), now(), $2, $3, '/media', 'LIBRARY', 'LOCAL')",
                )
                .bind(id)
                .bind(node)
                .bind(format!("directory-{id}"))
                .execute(self.pool())
                .await
                .unwrap();
                id
            })
            .await
    }

    // --- media -------------------------------------------------------------------------

    pub async fn movie(&self, library: Uuid) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into movie_entity (id, date_created, date_updated, library_entity_id, name, release_year)
             values ($1, now(), now(), $2, $3, 2000)",
        )
        .bind(id)
        .bind(library)
        .bind(format!("movie-{id}"))
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    pub async fn show(&self, library: Uuid) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into show_entity (id, date_created, date_updated, library_entity_id, name, release_year)
             values ($1, now(), now(), $2, $3, 2000)",
        )
        .bind(id)
        .bind(library)
        .bind(format!("show-{id}"))
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    pub async fn season(&self, show: Uuid, number: i32) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into season_entity (id, date_created, date_updated, show_entity_id, number)
             values ($1, now(), now(), $2, $3)",
        )
        .bind(id)
        .bind(show)
        .bind(number)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    pub async fn episode(&self, show: Uuid, season: Uuid, number: i32) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into episode_entity (id, date_created, date_updated, show_entity_id, season_entity_id, number)
             values ($1, now(), now(), $2, $3, $4)",
        )
        .bind(id)
        .bind(show)
        .bind(season)
        .bind(number)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    /// A show with one season of `count` episodes, in play order.
    pub async fn show_with_episodes(&self, library: Uuid, count: i32) -> (Uuid, Vec<Uuid>) {
        let show = self.show(library).await;
        let season = self.season(show, 1).await;
        let mut episodes = Vec::new();
        for number in 1..=count {
            episodes.push(self.episode(show, season, number).await);
        }
        (show, episodes)
    }

    pub async fn person(&self) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into person_entity (id, date_created, date_updated, name) values ($1, now(), now(), $2)",
        )
        .bind(id)
        .bind(format!("person-{id}"))
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    pub async fn album(&self, library: Uuid, person: Uuid) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into album_entity (id, date_created, date_updated, library_entity_id, person_entity_id, name, release_year)
             values ($1, now(), now(), $2, $3, $4, 2000)",
        )
        .bind(id)
        .bind(library)
        .bind(person)
        .bind(format!("album-{id}"))
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    pub async fn track(&self, album: Uuid, person: Uuid, disc_number: i32, number: i32) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into track_entity (id, date_created, date_updated, person_entity_id, album_entity_id, number, disc_number)
             values ($1, now(), now(), $2, $3, $4, $5)",
        )
        .bind(id)
        .bind(person)
        .bind(album)
        .bind(number)
        .bind(disc_number)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    /// An album of one artist with `count` tracks on one disc, in play order.
    pub async fn album_with_tracks(&self, library: Uuid, count: i32) -> (Uuid, Uuid, Vec<Uuid>) {
        let person = self.person().await;
        let album = self.album(library, person).await;
        let mut tracks = Vec::new();
        for number in 1..=count {
            tracks.push(self.track(album, person, 1, number).await);
        }
        (person, album, tracks)
    }

    pub async fn track_credit(&self, track: Uuid, person: Uuid) {
        self.exec(
            "insert into track_credit_entity (id, date_created, date_updated, track_entity_id, person_entity_id, credit_type, position)
             values ($1, now(), now(), $2, $3, 'FEATURED', 0)",
            &[Uuid::new_v4(), track, person],
        )
        .await;
    }

    pub async fn book(&self, library: Uuid) -> Uuid {
        let person = self.person().await;
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into book_entity (id, date_created, date_updated, library_entity_id, person_entity_id, name, release_year, path_year)
             values ($1, now(), now(), $2, $3, $4, 2000, 2000)",
        )
        .bind(id)
        .bind(library)
        .bind(person)
        .bind(format!("book-{id}"))
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    pub async fn chapter(&self, book: Uuid, number: i32) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into chapter_entity (id, date_created, date_updated, person_entity_id, book_entity_id, number)
             values ($1, now(), now(), (select person_entity_id from book_entity where id = $2), $2, $3)",
        )
        .bind(id)
        .bind(book)
        .bind(number)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    /// A book with `count` chapters, in order.
    pub async fn book_with_chapters(&self, library: Uuid, count: i32) -> (Uuid, Vec<Uuid>) {
        let book = self.book(library).await;
        let mut chapters = Vec::new();
        for number in 1..=count {
            chapters.push(self.chapter(book, number).await);
        }
        (book, chapters)
    }

    pub async fn podcast(&self, library: Uuid) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into podcast_entity (id, date_created, date_updated, library_entity_id, feed_url, title, active)
             values ($1, now(), now(), $2, $3, 'Podcast', true)",
        )
        .bind(id)
        .bind(library)
        .bind(format!("https://feeds.example.org/{id}"))
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    /// An episode published `days_ago` days before now.
    pub async fn podcast_episode(&self, podcast: Uuid, days_ago: i32) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into podcast_episode_entity
               (id, date_created, date_updated, podcast_entity_id, guid, published_at, enclosure_url)
             values ($1, now(), now(), $2, $3, now() - make_interval(days => $4), 'https://example.org/episode.mp3')",
        )
        .bind(id)
        .bind(podcast)
        .bind(id.to_string())
        .bind(days_ago)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    pub async fn podcast_order(&self, user: &Caller, podcast: Uuid, order: &str) {
        sqlx::query(
            "insert into user_podcast_preference (id, date_created, date_updated, user_entity_id, podcast_entity_id, episode_order)
             values ($1, now(), now(), $2, $3, $4)",
        )
        .bind(Uuid::new_v4())
        .bind(user.user_id)
        .bind(podcast)
        .bind(order)
        .execute(self.pool())
        .await
        .unwrap();
    }

    /// A media file of `owner` (through `column`, one of the `*_entity_id` columns) that lasts
    /// `duration` milliseconds.
    pub async fn media_file(&self, column: &str, owner: Uuid, duration: i64) -> Uuid {
        self.media_file_with_id(Uuid::new_v4(), column, owner, duration).await
    }

    /// As [`Self::media_file`], with a chosen id: "the first file" of an item is the one with
    /// the lowest id.
    pub async fn media_file_with_id(&self, id: Uuid, column: &str, owner: Uuid, duration: i64) -> Uuid {
        let directory = self.directory().await;
        sqlx::query(ister_db::sql(format!(
            "insert into media_file_entity
               (id, date_created, date_updated, directory_entity_id, path, size, duration_in_milliseconds, {column})
             values ($1, now(), now(), $2, $3, 1, $4, $5)"
        )))
        .bind(id)
        .bind(directory)
        .bind(format!("/media/{id}"))
        .bind(duration)
        .bind(owner)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    /// The part of a multi-episode file that is one episode.
    pub async fn media_file_episode(&self, media_file: Uuid, episode: Uuid, part: i32, start: i64, duration: i64) {
        sqlx::query(
            "insert into media_file_episode_entity
               (id, date_created, date_updated, media_file_entity_id, episode_entity_id, part_number,
                start_in_milliseconds, duration_in_milliseconds)
             values ($1, now(), now(), $2, $3, $4, $5, $6)",
        )
        .bind(Uuid::new_v4())
        .bind(media_file)
        .bind(episode)
        .bind(part)
        .bind(start)
        .bind(duration)
        .execute(self.pool())
        .await
        .unwrap();
    }

    /// An image of `owner` (through `column`) of a type (`COVER`, `BACKGROUND`, …).
    pub async fn image(&self, column: &str, owner: Uuid, image_type: &str) -> Uuid {
        self.image_with_id(Uuid::new_v4(), column, owner, image_type).await
    }

    pub async fn image_with_id(&self, id: Uuid, column: &str, owner: Uuid, image_type: &str) -> Uuid {
        let directory = self.directory().await;
        sqlx::query(ister_db::sql(format!(
            "insert into image_entity (id, date_created, date_updated, directory_entity_id, path, type, {column})
             values ($1, now(), now(), $2, $3, $4, $5)"
        )))
        .bind(id)
        .bind(directory)
        .bind(format!("/media/{id}.jpg"))
        .bind(image_type)
        .bind(owner)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    pub async fn rating(&self, user: &Caller, track: Uuid, value: i32) {
        sqlx::query(
            "insert into rating_entity (id, date_created, date_updated, user_entity_id, track_entity_id, value)
             values ($1, now(), now(), $2, $3, $4)",
        )
        .bind(Uuid::new_v4())
        .bind(user.user_id)
        .bind(track)
        .bind(value)
        .execute(self.pool())
        .await
        .unwrap();
    }

    /// A watch status of `owner_column` (one of the `*_entity_id` columns), made and last
    /// changed `seconds_ago` seconds before now.
    pub async fn watch_status(&self, user: &Caller, owner_column: &str, owner: Uuid, watched: bool, seconds_ago: i32) -> Uuid {
        let id = Uuid::new_v4();
        let per_user = matches!(owner_column, "chapter_entity_id" | "book_entity_id" | "game_entity_id");
        sqlx::query(ister_db::sql(format!(
            "insert into watch_status_entity
               (id, date_created, date_updated, play_queue_item_id, user_entity_id, {owner_column}, watched,
                progress_in_milliseconds, play_time_ms)
             values ($1, now() - make_interval(secs => $2), now() - make_interval(secs => $2), $3, $4, $5, $6, 0, 0)"
        )))
        .bind(id)
        .bind(f64::from(seconds_ago))
        .bind(if per_user { owner } else { Uuid::new_v4() })
        .bind(user.user_id)
        .bind(owner)
        .bind(watched)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    pub async fn watch_statuses(&self) -> Vec<WatchStatus> {
        sqlx::query_as(ister_db::sql(format!(
            "select {} from watch_status_entity order by date_created, id",
            WatchStatus::COLUMNS
        )))
        .fetch_all(self.pool())
        .await
        .unwrap()
    }

    pub async fn saved_view(&self, user: &Caller, library: Option<Uuid>, kind: &str, filter: &str, sorting: Option<&str>, sorting_order: Option<&str>) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into saved_view_entity
               (id, date_created, date_updated, user_entity_id, library_entity_id, name, kind, filter, sorting, sorting_order)
             values ($1, now(), now(), $2, $3, 'View', $4, $5, $6, $7)",
        )
        .bind(id)
        .bind(user.user_id)
        .bind(library)
        .bind(kind)
        .bind(filter)
        .bind(sorting)
        .bind(sorting_order)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    // --- play queues, as rows ----------------------------------------------------------

    /// A queue without a source whose source is used up, as one that was made in full: what the
    /// tests of moving, adding and removing start from.
    pub async fn queue(&self, owner: &Caller) -> Uuid {
        self.queue_with(owner, None, None, 0, true).await
    }

    /// A queue row as a test wants it; its items come from [`Self::queue_item`].
    pub async fn queue_with(&self, owner: &Caller, source_type: Option<&str>, source_id: Option<Uuid>, source_offset: i32, source_exhausted: bool) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into play_queue_entity
               (id, date_created, date_updated, user_entity_id, progress_in_milliseconds, source_type, source_id,
                shuffle, source_offset, source_exhausted, source_ascending)
             values ($1, now(), now(), $2, 0, $3, $4, false, $5, $6, false)",
        )
        .bind(id)
        .bind(owner.user_id)
        .bind(source_type)
        .bind(source_id)
        .bind(source_offset)
        .bind(source_exhausted)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    /// Sets columns of a queue row, e.g. `"current_item = $2"` with one id.
    pub async fn set_queue(&self, queue: Uuid, assignment: &str, value: Option<Uuid>) {
        sqlx::query(ister_db::sql(format!("update play_queue_entity set {assignment} where id = $1")))
            .bind(queue)
            .bind(value)
            .execute(self.pool())
            .await
            .unwrap();
    }

    /// Sets text columns of a queue row, e.g. `"control_scope_override = $2"`.
    pub async fn set_queue_text(&self, queue: Uuid, assignment: &str, value: Option<&str>) {
        sqlx::query(ister_db::sql(format!("update play_queue_entity set {assignment} where id = $1")))
            .bind(queue)
            .bind(value)
            .execute(self.pool())
            .await
            .unwrap();
    }

    /// An item of a queue at a position, playing `media` of a type (`MOVIE`, `EPISODE`, …).
    pub async fn queue_item(&self, queue: Uuid, media_type: &str, media: Uuid, position: &str) -> Uuid {
        let column = match media_type {
            "MOVIE" => "movie_entity_id",
            "EPISODE" => "episode_entity_id",
            "TRACK" => "track_entity_id",
            "CHAPTER" => "chapter_entity_id",
            "PODCAST_EPISODE" => "podcast_episode_entity_id",
            other => panic!("unsupported media type in test fixture: {other}"),
        };
        let id = Uuid::new_v4();
        sqlx::query(ister_db::sql(format!(
            "insert into play_queue_item_entity
               (id, date_created, date_updated, play_queue_entity_id, position, type, {column})
             values ($1, now(), now(), $2, $3::numeric, $4, $5)"
        )))
        .bind(id)
        .bind(queue)
        .bind(position)
        .bind(media_type)
        .bind(media)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    pub async fn stored_queue(&self, id: Uuid) -> Option<PlayQueue> {
        sqlx::query_as(ister_db::sql(format!("select {} from play_queue_entity where id = $1", PlayQueue::COLUMNS)))
            .bind(id)
            .fetch_optional(self.pool())
            .await
            .unwrap()
    }

    pub async fn stored_queue_items(&self, queue: Uuid) -> Vec<PlayQueueItem> {
        sqlx::query_as(ister_db::sql(format!(
            "select {} from play_queue_item_entity where play_queue_entity_id = $1 order by position, id",
            PlayQueueItem::COLUMNS
        )))
        .bind(queue)
        .fetch_all(self.pool())
        .await
        .unwrap()
    }
}

/// A decimal as the tests write positions.
pub fn decimal(text: &str) -> sqlx::types::BigDecimal {
    text.parse().unwrap()
}

/// The text of the error a call was refused with.
pub fn refused<T: std::fmt::Debug>(result: Result<T>) -> String {
    match result {
        Err(Error::InvalidArgument(message)) => message,
        other => panic!("expected the call to be refused, got {other:?}"),
    }
}
