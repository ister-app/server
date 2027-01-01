//! What this crate asks of other parts of the server. Every call that touches the database
//! gets the connection of the transaction the work runs in, so that what it reads and writes
//! is part of that transaction.

use std::collections::HashSet;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ister_db::rows::{SavedView, WatchStatus};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::enums::{FilterKind, PlayQueueSourceType, SortingEnum, SortingOrder};
use crate::filter::MediaFilter;
use crate::sharing::PlaybackSharing;
use crate::{Caller, Result};

/// Which libraries a user may see.
#[async_trait]
pub trait LibraryAccess: Send + Sync {
    /// Whether the caller may see this library.
    async fn can_access(&self, conn: &mut PgConnection, caller: &Caller, library_id: Uuid) -> Result<bool>;

    /// The libraries a user may see, for work that only has the user at hand (a queue that
    /// extends itself); `None` is all of them.
    async fn allowed_library_ids_for_user(
        &self,
        conn: &mut PgConnection,
        user_id: Uuid,
    ) -> Result<Option<HashSet<Uuid>>>;
}

/// The library a thing belongs to.
#[async_trait]
pub trait MediaLibraries: Send + Sync {
    /// The library of what a play queue is made from; `None` when there is no single one (an
    /// artist, a filter) or the source is gone.
    async fn library_of_source(
        &self,
        conn: &mut PgConnection,
        source_type: PlayQueueSourceType,
        source_id: Uuid,
    ) -> Result<Option<Uuid>>;
}

/// Whose data and which libraries a filter runs over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterScope {
    /// The libraries the user may see; `None` is all of them.
    pub allowed_library_ids: Option<HashSet<Uuid>>,
    /// The one library the filter is narrowed to.
    pub library_id: Option<Uuid>,
    /// Whose plays and ratings the filter's fields are about.
    pub external_id: String,
}

/// Which part of a filter's result is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkPage {
    /// A seeded random order instead of the sorting.
    pub shuffle_seed: Option<String>,
    pub exclude_id: Option<Uuid>,
    /// The moment the play-derived fields are evaluated at; `None` is now.
    pub as_of: Option<DateTime<Utc>>,
    pub limit: i32,
    pub offset: i32,
}

/// The filter engine.
#[async_trait]
pub trait FilterQueries: Send + Sync {
    /// Refuses a filter the engine cannot run for this kind, with [`crate::Error::InvalidArgument`].
    fn validate(&self, kind: FilterKind, filter: &MediaFilter) -> Result<()>;

    /// A page of the ids the filter yields.
    async fn chunk_ids(
        &self,
        conn: &mut PgConnection,
        kind: FilterKind,
        filter: &MediaFilter,
        sorting: SortingEnum,
        sorting_order: SortingOrder,
        scope: &FilterScope,
        page: &ChunkPage,
    ) -> Result<Vec<Uuid>>;

    /// The place of one item in the filter's sorted result, `None` when it is not in it.
    async fn index_of(
        &self,
        conn: &mut PgConnection,
        kind: FilterKind,
        filter: &MediaFilter,
        sorting: SortingEnum,
        sorting_order: SortingOrder,
        scope: &FilterScope,
        as_of: DateTime<Utc>,
        item_id: Uuid,
    ) -> Result<Option<i32>>;
}

/// A user's saved views.
#[async_trait]
pub trait SavedViews: Send + Sync {
    /// The caller's own view; `None` for an unknown id and for someone else's.
    async fn owned_view(&self, conn: &mut PgConnection, caller: &Caller, id: Uuid) -> Result<Option<SavedView>>;
}

/// A user's settings per podcast.
#[async_trait]
pub trait PodcastPreferences: Send + Sync {
    /// The order the caller plays this podcast in; [`crate::Error::NotFound`] without the podcast.
    async fn episode_order(&self, conn: &mut PgConnection, caller: &Caller, podcast_id: Uuid) -> Result<SortingOrder>;
}

/// What a watch status is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatchTarget {
    Episode(Uuid),
    Movie(Uuid),
    Track(Uuid),
    PodcastEpisode(Uuid),
    /// One row per user per chapter, whatever queue it was played from.
    Chapter(Uuid),
    /// One row per user per book.
    Book(Uuid),
}

/// The watch-status rows.
#[async_trait]
pub trait WatchStatuses: Send + Sync {
    /// The user's row for this target and play-queue item, made (unwatched) when there is none.
    /// For a chapter and a book the row is the user's only one for it, and `play_queue_item_id`
    /// is the id of the chapter or book itself.
    async fn get_or_create(
        &self,
        conn: &mut PgConnection,
        user_id: Uuid,
        play_queue_item_id: Uuid,
        target: WatchTarget,
    ) -> Result<WatchStatus>;
}

/// The precomputed continue-watching list.
#[async_trait]
pub trait ContinueWatching: Send + Sync {
    /// Called for every watch status that was written, in the transaction that wrote it.
    async fn on_watch_status_changed(&self, conn: &mut PgConnection, watch_status: &WatchStatus) -> Result<()>;

    /// Recomputes a user's whole list from their watch statuses.
    async fn rebuild_for_user(&self, conn: &mut PgConnection, user_id: Uuid) -> Result<()>;
}

/// Everything the functions of this crate may need from elsewhere.
#[derive(Clone, Copy)]
pub struct Seams<'a> {
    pub access: &'a dyn LibraryAccess,
    pub libraries: &'a dyn MediaLibraries,
    pub filters: &'a dyn FilterQueries,
    pub saved_views: &'a dyn SavedViews,
    pub podcast_preferences: &'a dyn PodcastPreferences,
    pub watch_statuses: &'a dyn WatchStatuses,
    pub continue_watching: &'a dyn ContinueWatching,
    pub sharing: &'a PlaybackSharing,
}
