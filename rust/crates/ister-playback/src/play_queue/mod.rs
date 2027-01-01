//! Play queues. A queue is made from a source (a show, an album, a filter, …) and only a window
//! of it exists as rows: more items are appended while the user plays through it.

pub(crate) mod source;

use std::collections::{HashMap, HashSet};

use bigdecimal::BigDecimal;
use ister_db::rows::{PlayQueue, PlayQueueItem};
use ister_wire::enums::{MediaType, RemoteControlScope, SubtitleFormat};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::enums::{
    self, FilterKind, FollowResult, LibraryType, PlayQueueSourceType, PlaylistType, RankKind, SortingEnum,
    SortingOrder,
};
use crate::filter::{self, MediaFilter, PinnedFilter};
use crate::seams::{ChunkPage, FilterScope, Seams};
use crate::{Caller, Error, Result, gap, invalid, media, now, playlist, sharing, watch_status};

/// How many items of the source one append adds.
pub const CHUNK_SIZE: i32 = 50;
/// A chunk is appended when fewer than this many items are left after the current one. Sized
/// so that a player's "up next" list (some 20 to 25 rows on a tall window) stays full.
pub const EXTEND_THRESHOLD: usize = 25;
/// How many items before the start item a queue that starts halfway its source keeps, for the
/// player's "previous" list.
pub const BACK_WINDOW: i32 = 30;
/// What "everything" is asked with where a page size is expected.
const ALL: i64 = i32::MAX as i64;

/// A play queue with its items, in play order.
#[derive(Debug, Clone, PartialEq)]
pub struct QueueWithItems {
    pub queue: PlayQueue,
    pub items: Vec<PlayQueueItem>,
}

/// What a client says it plays with, reported with its progress; the next item is prepared in
/// the same format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StreamSettings {
    pub direct: Option<bool>,
    pub transcode: Option<bool>,
    pub subtitle_format: Option<SubtitleFormat>,
    /// The file of the reported item the client opened; `None` when it does not say.
    pub media_file_id: Option<Uuid>,
}

/// Everything that defines a new play queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateRequest {
    pub source_type: PlayQueueSourceType,
    /// For a filter queue: the saved view, instead of `filter`.
    pub source_id: Option<Uuid>,
    /// The item to start at (not for a movie; for a filter only without shuffle).
    pub start_id: Option<Uuid>,
    /// A stable random order; the only way to play a library.
    pub shuffle: bool,
    /// Which ranked list an artist queue plays: needed without shuffle, refused with it (the
    /// shuffle plays the whole catalogue) and for every other source.
    pub rank_kind: Option<RankKind>,
    /// An ad-hoc filter, with its kind.
    pub filter: Option<MediaFilter>,
    pub filter_kind: Option<FilterKind>,
    /// The library an ad-hoc filter is narrowed to.
    pub library_id: Option<Uuid>,
    pub sorting: Option<SortingEnum>,
    pub sorting_order: Option<SortingOrder>,
}

impl CreateRequest {
    /// A queue of anything but a filter.
    pub fn of(
        source_type: PlayQueueSourceType,
        source_id: Uuid,
        start_id: Option<Uuid>,
        shuffle: bool,
        rank_kind: Option<RankKind>,
    ) -> Self {
        Self {
            source_type,
            source_id: Some(source_id),
            start_id,
            shuffle,
            rank_kind,
            filter: None,
            filter_kind: None,
            library_id: None,
            sorting: None,
            sorting_order: None,
        }
    }
}

/// A queue as it is worked on, with what the database holds of it: at the end only what
/// differs is written, and a row that did not change keeps its `date_updated`.
struct Working {
    queue: PlayQueue,
    items: Vec<PlayQueueItem>,
    stored: Option<PlayQueue>,
    stored_positions: HashMap<Uuid, BigDecimal>,
}

impl Working {
    fn new(queue: PlayQueue) -> Self {
        Self { queue, items: Vec::new(), stored: None, stored_positions: HashMap::new() }
    }

    fn into_public(self) -> QueueWithItems {
        QueueWithItems { queue: self.queue, items: self.items }
    }

    fn source_type(&self) -> Result<Option<PlayQueueSourceType>> {
        enums::parse_opt(self.queue.source_type.as_deref())
    }

    fn pinned(&self) -> Result<Option<PinnedFilter>> {
        self.queue.source_filter.as_deref().map(filter::read_pinned).transpose()
    }

    /// The id of the source, for the sources that are one thing.
    fn source_id(&self) -> Result<Uuid> {
        self.queue.source_id.ok_or_else(|| invalid("Play queue without a source id"))
    }
}

async fn load(conn: &mut PgConnection, id: Uuid) -> Result<Option<Working>> {
    let queue: Option<PlayQueue> =
        sqlx::query_as(ister_db::sql(format!("select {} from play_queue_entity where id = $1", PlayQueue::COLUMNS)))
            .bind(id)
            .fetch_optional(&mut *conn)
            .await?;
    let Some(queue) = queue else { return Ok(None) };
    let items: Vec<PlayQueueItem> = sqlx::query_as(ister_db::sql(format!(
        "select {} from play_queue_item_entity where play_queue_entity_id = $1 order by position, id",
        PlayQueueItem::COLUMNS
    )))
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;
    let stored_positions = items.iter().map(|item| (item.id, item.position.clone())).collect();
    Ok(Some(Working { stored: Some(queue.clone()), queue, items, stored_positions }))
}

/// Writes what changed: the queue row, new items, moved items, and removes the rows of items
/// that left the queue.
async fn save(conn: &mut PgConnection, working: &mut Working) -> Result<()> {
    let queue = &mut working.queue;
    match &working.stored {
        None => {
            sqlx::query(
                "insert into play_queue_entity
                   (id, date_created, date_updated, user_entity_id, current_item, progress_in_milliseconds,
                    source_type, source_id, shuffle, shuffle_seed, source_offset, source_exhausted, source_start_id,
                    stream_direct, stream_transcode, stream_subtitle_format, source_ascending,
                    control_scope_override, rank_kind, source_filter, current_media_file_id)
                 values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21)",
            )
            .bind(queue.id)
            .bind(queue.date_created)
            .bind(queue.date_updated)
            .bind(queue.user_entity_id)
            .bind(queue.current_item)
            .bind(queue.progress_in_milliseconds)
            .bind(&queue.source_type)
            .bind(queue.source_id)
            .bind(queue.shuffle)
            .bind(&queue.shuffle_seed)
            .bind(queue.source_offset)
            .bind(queue.source_exhausted)
            .bind(queue.source_start_id)
            .bind(queue.stream_direct)
            .bind(queue.stream_transcode)
            .bind(&queue.stream_subtitle_format)
            .bind(queue.source_ascending)
            .bind(&queue.control_scope_override)
            .bind(&queue.rank_kind)
            .bind(&queue.source_filter)
            .bind(queue.current_media_file_id)
            .execute(&mut *conn)
            .await?;
        }
        Some(stored) if stored != queue => {
            queue.date_updated = now();
            sqlx::query(
                "update play_queue_entity set
                   date_updated = $2, current_item = $3, progress_in_milliseconds = $4, source_type = $5,
                   source_id = $6, shuffle = $7, shuffle_seed = $8, source_offset = $9, source_exhausted = $10,
                   source_start_id = $11, stream_direct = $12, stream_transcode = $13,
                   stream_subtitle_format = $14, source_ascending = $15, control_scope_override = $16,
                   rank_kind = $17, source_filter = $18, current_media_file_id = $19
                 where id = $1",
            )
            .bind(queue.id)
            .bind(queue.date_updated)
            .bind(queue.current_item)
            .bind(queue.progress_in_milliseconds)
            .bind(&queue.source_type)
            .bind(queue.source_id)
            .bind(queue.shuffle)
            .bind(&queue.shuffle_seed)
            .bind(queue.source_offset)
            .bind(queue.source_exhausted)
            .bind(queue.source_start_id)
            .bind(queue.stream_direct)
            .bind(queue.stream_transcode)
            .bind(&queue.stream_subtitle_format)
            .bind(queue.source_ascending)
            .bind(&queue.control_scope_override)
            .bind(&queue.rank_kind)
            .bind(&queue.source_filter)
            .bind(queue.current_media_file_id)
            .execute(&mut *conn)
            .await?;
        }
        Some(_) => {}
    }
    working.stored = Some(queue.clone());

    for item in &mut working.items {
        match working.stored_positions.get(&item.id) {
            None => {
                sqlx::query(
                    "insert into play_queue_item_entity
                       (id, date_created, date_updated, play_queue_entity_id, position, type, movie_entity_id,
                        episode_entity_id, track_entity_id, chapter_entity_id, podcast_episode_entity_id)
                     values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
                )
                .bind(item.id)
                .bind(item.date_created)
                .bind(item.date_updated)
                .bind(item.play_queue_entity_id)
                .bind(&item.position)
                .bind(&item.r#type)
                .bind(item.movie_entity_id)
                .bind(item.episode_entity_id)
                .bind(item.track_entity_id)
                .bind(item.chapter_entity_id)
                .bind(item.podcast_episode_entity_id)
                .execute(&mut *conn)
                .await?;
            }
            Some(stored) if stored != &item.position => {
                item.date_updated = now();
                sqlx::query("update play_queue_item_entity set position = $2, date_updated = $3 where id = $1")
                    .bind(item.id)
                    .bind(&item.position)
                    .bind(item.date_updated)
                    .execute(&mut *conn)
                    .await?;
            }
            Some(_) => {}
        }
    }
    let kept: HashSet<Uuid> = working.items.iter().map(|item| item.id).collect();
    let removed: Vec<Uuid> = working.stored_positions.keys().filter(|id| !kept.contains(id)).copied().collect();
    if !removed.is_empty() {
        sqlx::query("delete from play_queue_item_entity where id = any($1)")
            .bind(&removed)
            .execute(&mut *conn)
            .await?;
    }
    working.stored_positions = working.items.iter().map(|item| (item.id, item.position.clone())).collect();
    Ok(())
}

/// The queue, for its owner and for whoever may remote-control the session (so that a
/// permitted controller can show someone else's queue). Anyone else gets `None`, as for a
/// queue that does not exist.
pub async fn get(pool: &PgPool, seams: &Seams<'_>, caller: &Caller, id: Uuid) -> Result<Option<QueueWithItems>> {
    let mut tx = pool.begin().await?;
    let Some(mut working) = load(&mut tx, id).await? else { return Ok(None) };
    if !can_access_source(&mut tx, seams, caller, working.source_type()?, working.queue.source_id).await?
        || !can_control(&mut tx, seams, caller, &working.queue).await?
    {
        return Ok(None);
    }
    maybe_extend(&mut tx, seams, &mut working).await?;
    save(&mut tx, &mut working).await?;
    tx.commit().await?;
    Ok(Some(working.into_public()))
}

/// Whether the caller may listen along with this queue's session. Control rights are checked
/// before library access: that the caller lacks access to the library may only be told to one
/// who can see the session anyway.
pub async fn check_follow_access(pool: &PgPool, seams: &Seams<'_>, caller: &Caller, id: Uuid) -> Result<FollowResult> {
    let mut conn = pool.acquire().await?;
    let Some(working) = load(&mut conn, id).await? else { return Ok(FollowResult::NotFound) };
    if !can_control(&mut conn, seams, caller, &working.queue).await? {
        return Ok(FollowResult::NotFound);
    }
    if !can_access_source(&mut conn, seams, caller, working.source_type()?, working.queue.source_id).await? {
        return Ok(FollowResult::NoLibraryAccess);
    }
    Ok(FollowResult::Ok)
}

/// A queue whose source is in a library the caller may not see behaves like a missing one. A
/// queue whose source is gone since stays readable: what is left of it still plays.
async fn can_access_source(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    caller: &Caller,
    source_type: Option<PlayQueueSourceType>,
    source_id: Option<Uuid>,
) -> Result<bool> {
    let (Some(source_type), Some(source_id)) = (source_type, source_id) else { return Ok(true) };
    match seams.libraries.library_of_source(conn, source_type, source_id).await? {
        Some(library_id) => seams.access.can_access(conn, caller, library_id).await,
        None => Ok(true),
    }
}

/// Makes a play queue from a source. Only a first window of items is made; the rest follows
/// while the queue is played.
pub async fn create(pool: &PgPool, seams: &Seams<'_>, caller: &Caller, request: CreateRequest) -> Result<QueueWithItems> {
    let mut request = request;
    tracing::debug!(
        "Creating play queue for user: {}, source type: {}, source: {:?}, shuffle: {}, rank kind: {:?}",
        caller.external_id,
        request.source_type,
        request.source_id,
        request.shuffle,
        request.rank_kind
    );
    let mut tx = pool.begin().await?;
    if !can_access_source(&mut tx, seams, caller, Some(request.source_type), request.source_id).await? {
        return Err(invalid("Source not found"));
    }
    validate_create_request(&request)?;
    let mut pinned = None;
    if request.source_type == PlayQueueSourceType::Filter {
        pinned = Some(resolve_pinned_filter(&mut tx, seams, caller, &request).await?);
    } else if request.source_type == PlayQueueSourceType::Playlist {
        // Being the owner comes on top of library access: someone else's playlist does not exist.
        let source_id = request.source_id.ok_or_else(|| invalid("Playlist not found"))?;
        let found = playlist::find_owned(&mut tx, caller, source_id).await?.ok_or_else(|| invalid("Playlist not found"))?;
        let library_type = playlist::library_type_of(&mut tx, &found).await?;
        if enums::parse::<PlaylistType>(&found.r#type)? == PlaylistType::Smart {
            if request.start_id.is_some() && request.shuffle {
                return Err(invalid("A shuffled smart playlist cannot start at a specific item"));
            }
            let kind: FilterKind = enums::parse_opt(found.filter_kind.as_deref())?
                .ok_or_else(|| invalid("A smart playlist needs a filter with filterKind"))?;
            let playlist_filter = filter::read_filter(
                found.filter.as_deref().ok_or_else(|| invalid("Stored filter cannot be parsed"))?,
            )?;
            seams.filters.validate(kind, &playlist_filter)?;
            pinned = Some(PinnedFilter {
                kind,
                filter: playlist_filter,
                library_id: Some(found.library_entity_id),
                sorting: enums::parse_opt(found.sorting.as_deref())?,
                sorting_order: enums::parse_opt(found.sorting_order.as_deref())?,
            });
        } else if library_type == LibraryType::Book
            && let Some(start_id) = request.start_id
        {
            // A book playlist holds books while the queue plays chapters: to start at a book
            // is to start at its first chapter.
            request.start_id = Some(resolve_book_start(&mut tx, start_id).await?);
        }
    }

    let stamp = now();
    let mut working = Working::new(PlayQueue {
        id: Uuid::new_v4(),
        date_created: stamp,
        date_updated: stamp,
        user_entity_id: caller.user_id,
        current_item: None,
        progress_in_milliseconds: Some(0),
        source_type: Some(enums::name(&request.source_type)),
        source_id: request.source_id,
        shuffle: false,
        shuffle_seed: None,
        source_offset: 0,
        source_exhausted: false,
        source_start_id: None,
        stream_direct: None,
        stream_transcode: None,
        stream_subtitle_format: None,
        source_ascending: false,
        control_scope_override: None,
        rank_kind: request.rank_kind.as_ref().map(enums::name),
        source_filter: pinned.as_ref().map(filter::write_pinned).transpose()?,
        current_media_file_id: None,
    });

    if request.source_type == PlayQueueSourceType::Movie {
        let movie = working.source_id()?;
        let item = build_item(working.queue.id, MediaType::Movie, movie, gap::gap())?;
        working.items.push(item);
        working.queue.source_exhausted = true;
    } else {
        materialize_initial_window(&mut tx, seams, caller, &mut working, &request, pinned.as_ref()).await?;
    }

    working.queue.current_item = Some(find_start_item(&working, request.start_id)?.id);
    save(&mut tx, &mut working).await?;
    tx.commit().await?;
    Ok(working.into_public())
}

fn validate_create_request(request: &CreateRequest) -> Result<()> {
    let artist = request.source_type == PlayQueueSourceType::Artist;
    let filter = request.source_type == PlayQueueSourceType::Filter;
    if artist && request.rank_kind.is_none() && !request.shuffle {
        return Err(invalid("Artist play queues require a rankKind"));
    }
    // A shuffled artist queue plays the whole catalogue in a seeded random order: a ranking
    // would only pick an order that is then thrown away.
    if artist && request.rank_kind.is_some() && request.shuffle {
        return Err(invalid("Shuffled artist play queues take no rankKind; the shuffle is the order"));
    }
    if !artist && request.rank_kind.is_some() {
        return Err(invalid("rankKind only applies to artist play queues"));
    }
    if !filter
        && (request.filter.is_some()
            || request.filter_kind.is_some()
            || request.library_id.is_some()
            || request.sorting.is_some()
            || request.sorting_order.is_some())
    {
        return Err(invalid("filter, filterKind, libraryId and sorting only apply to FILTER play queues"));
    }
    if !filter && request.source_id.is_none() {
        return Err(invalid(format!("sourceId is required for {} play queues", request.source_type)));
    }
    if filter && request.start_id.is_some() && request.shuffle {
        // An ordered filter finds its start item with one ranking query. A shuffled one cannot:
        // what is in it is "the first N of the seeded order", which the sorting says nothing about.
        return Err(invalid("A shuffled filter play queue cannot start at a specific item"));
    }
    Ok(())
}

/// Makes the first window of anything but a movie queue and sets where the source is read on.
async fn materialize_initial_window(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    caller: &Caller,
    working: &mut Working,
    request: &CreateRequest,
    pinned: Option<&PinnedFilter>,
) -> Result<()> {
    let media_type =
        media_type_for_source(conn, request.source_type, request.source_id, request.shuffle, pinned).await?;
    working.queue.shuffle = request.shuffle;
    if request.source_type == PlayQueueSourceType::Podcast {
        // The user's order is frozen onto the queue. Its items are made in chunks while it
        // plays, and reading the setting per chunk would turn a running queue around the
        // moment the user changes it.
        let order = seams.podcast_preferences.episode_order(conn, caller, working.source_id()?).await?;
        working.queue.source_ascending = order == SortingOrder::Ascending;
    }
    if request.shuffle {
        working.queue.shuffle_seed = Some(Uuid::new_v4().to_string());
        if let Some(start_id) = request.start_id {
            // The start item is made up front; the chunks leave it out, so that the seeded
            // order never yields it again.
            working.queue.source_start_id = Some(start_id);
            let media_type = media_type.ok_or_else(|| invalid("Playlist not found"))?;
            let item = build_item(working.queue.id, media_type, start_id, gap::gap())?;
            working.items.push(item);
        }
    } else if let Some(start_id) = request.start_id {
        // The window starts a bit before the start item, so that the client has something to
        // scroll back to. What comes before that is never made.
        working.queue.source_offset = 0.max(ordered_index_of(conn, seams, working, start_id).await? - BACK_WINDOW);
    }
    append_chunk(conn, seams, working).await
}

/// The queue with the client's progress in it, and the watch statuses that follow from it.
///
/// `followers` are the users listening along with this session: their watch status is written
/// next to the owner's, because they never report progress themselves. `None` for a queue that
/// does not exist.
#[allow(clippy::too_many_arguments)]
pub async fn update(
    pool: &PgPool,
    seams: &Seams<'_>,
    caller: &Caller,
    id: Uuid,
    progress_in_milliseconds: i64,
    play_queue_item_id: Uuid,
    stream_settings: Option<&StreamSettings>,
    followers: &[Uuid],
) -> Result<Option<QueueWithItems>> {
    tracing::debug!("Updating play queue for user: {}", caller.external_id);
    let mut tx = pool.begin().await?;
    let Some(mut working) = load(&mut tx, id).await? else { return Ok(None) };
    if working.queue.user_entity_id != caller.user_id {
        return Err(Error::AccessDenied("Play queue does not belong to the authenticated user".into()));
    }
    apply_stream_settings(&mut working.queue, stream_settings);
    apply_current_media_file(
        &mut tx,
        &mut working,
        play_queue_item_id,
        stream_settings.and_then(|settings| settings.media_file_id),
    )
    .await?;
    let listeners = listeners(&mut tx, caller, followers).await?;
    if working.items.iter().any(|item| item.id == play_queue_item_id) {
        working.queue.current_item = Some(play_queue_item_id);
        working.queue.progress_in_milliseconds = Some(progress_in_milliseconds);
        save(&mut tx, &mut working).await?;
        maybe_extend(&mut tx, seams, &mut working).await?;
        if let Some(item) = working.items.iter().find(|item| item.id == play_queue_item_id) {
            watch_status::record(&mut tx, seams, progress_in_milliseconds, &listeners, item, &working.queue).await?;
        }
    }
    save(&mut tx, &mut working).await?;
    tx.commit().await?;
    Ok(Some(working.into_public()))
}

/// The reporting owner and everyone listening along, each once: a user listening on two
/// devices gets one watch-status write per heartbeat.
async fn listeners(conn: &mut PgConnection, caller: &Caller, followers: &[Uuid]) -> Result<Vec<Uuid>> {
    let mut listeners = vec![caller.user_id];
    for &follower in followers {
        if !listeners.contains(&follower) && media::exists(conn, "user_entity", follower).await? {
            listeners.push(follower);
        }
    }
    Ok(listeners)
}

fn apply_stream_settings(queue: &mut PlayQueue, stream_settings: Option<&StreamSettings>) {
    let Some(settings) = stream_settings else { return };
    if settings.direct.is_some() {
        queue.stream_direct = settings.direct;
    }
    if settings.transcode.is_some() {
        queue.stream_transcode = settings.transcode;
    }
    if let Some(format) = settings.subtitle_format {
        queue.stream_subtitle_format = Some(enums::name(&format));
    }
}

/// Records which file of the reported item the client opened. Only a file that really belongs
/// to that item is taken: the id then decides where "watched" begins, how long the session is
/// and what is prepared next, and a stale one must not. A heartbeat that names no file keeps
/// the choice while the item stays the same and drops it when the item changes, so that an
/// older client never inherits the file of another item.
async fn apply_current_media_file(
    conn: &mut PgConnection,
    working: &mut Working,
    play_queue_item_id: Uuid,
    media_file_id: Option<Uuid>,
) -> Result<()> {
    let Some(media_file_id) = media_file_id else {
        if working.queue.current_item != Some(play_queue_item_id) {
            working.queue.current_media_file_id = None;
        }
        return Ok(());
    };
    let belongs = match working.items.iter().find(|item| item.id == play_queue_item_id) {
        Some(item) => files_of(conn, item).await?.iter().any(|file| file.id == media_file_id),
        None => false,
    };
    working.queue.current_media_file_id = belongs.then_some(media_file_id);
    Ok(())
}

/// The media files of a queue item, in their stable order.
async fn files_of(conn: &mut PgConnection, item: &PlayQueueItem) -> Result<Vec<media::FileRef>> {
    let media_type: MediaType = enums::parse(&item.r#type)?;
    match media_id(item) {
        Some(id) => media::files_of(conn, media_type, id).await,
        None => Ok(Vec::new()),
    }
}

/// The id of whatever the item plays.
pub fn media_id(item: &PlayQueueItem) -> Option<Uuid> {
    item.movie_entity_id
        .or(item.episode_entity_id)
        .or(item.track_entity_id)
        .or(item.chapter_entity_id)
        .or(item.podcast_episode_entity_id)
}

/// Moves an item to directly after another one, or to the front without one. The new position
/// is the midpoint between its neighbours; when there is no room left between them the whole
/// queue is renumbered first.
pub async fn move_item(
    pool: &PgPool,
    seams: &Seams<'_>,
    caller: &Caller,
    play_queue_id: Uuid,
    play_queue_item_id: Uuid,
    after_item_id: Option<Uuid>,
) -> Result<QueueWithItems> {
    tracing::debug!("Moving play queue item {play_queue_item_id} in queue {play_queue_id}");
    let mut tx = pool.begin().await?;
    let mut working = editable_queue(&mut tx, seams, caller, play_queue_id).await?;
    if Some(play_queue_item_id) == after_item_id {
        return Err(invalid("Cannot move an item after itself"));
    }
    let index = working
        .items
        .iter()
        .position(|item| item.id == play_queue_item_id)
        .ok_or_else(|| invalid("Item not in queue"))?;
    let position = position_after(&mut working, after_item_id, Some(play_queue_item_id))?;
    working.items[index].position = position;
    gap::sort(&mut working.items);
    save(&mut tx, &mut working).await?;
    tx.commit().await?;
    Ok(working.into_public())
}

/// The position directly after `after_item_id`, renumbering the queue when there is no room.
fn position_after(working: &mut Working, after_item_id: Option<Uuid>, moving: Option<Uuid>) -> Result<BigDecimal> {
    if let Some(position) = gap::target_position(&working.items, after_item_id, moving)? {
        return Ok(position);
    }
    tracing::debug!("Rebalancing positions of play queue {}", working.queue.id);
    gap::rebalance(&mut working.items);
    gap::target_position(&working.items, after_item_id, moving)?
        .ok_or_else(|| invalid("No room between the neighbouring items"))
}

/// Takes an item out of the queue. When it is the current one, the next item (the previous one
/// at the end of the queue) becomes current and progress starts over.
pub async fn remove_item(
    pool: &PgPool,
    seams: &Seams<'_>,
    caller: &Caller,
    play_queue_id: Uuid,
    play_queue_item_id: Uuid,
) -> Result<QueueWithItems> {
    tracing::debug!("Removing play queue item {play_queue_item_id} from queue {play_queue_id}");
    let mut tx = pool.begin().await?;
    let mut working = editable_queue(&mut tx, seams, caller, play_queue_id).await?;
    let index = working
        .items
        .iter()
        .position(|item| item.id == play_queue_item_id)
        .ok_or_else(|| invalid("Item not in queue"))?;
    if working.queue.current_item == Some(play_queue_item_id) {
        let new_current = working.items.get(index + 1).or_else(|| index.checked_sub(1).map(|i| &working.items[i]));
        working.queue.current_item = new_current.map(|item| item.id);
        working.queue.current_media_file_id = None;
        working.queue.progress_in_milliseconds = Some(0);
    }
    working.items.remove(index);
    save(&mut tx, &mut working).await?;
    maybe_extend(&mut tx, seams, &mut working).await?;
    save(&mut tx, &mut working).await?;
    tx.commit().await?;
    Ok(working.into_public())
}

/// Adds one media item to the queue, at the end or directly after another item. An item added
/// by hand has nothing to do with where the source is read on, so it can show up a second
/// time when the source gets to the same media.
pub async fn add_item(
    pool: &PgPool,
    seams: &Seams<'_>,
    caller: &Caller,
    play_queue_id: Uuid,
    media_type: MediaType,
    media_id: Uuid,
    after_item_id: Option<Uuid>,
) -> Result<QueueWithItems> {
    tracing::debug!("Adding {media_type:?} {media_id} to queue {play_queue_id}");
    let mut tx = pool.begin().await?;
    let mut working = editable_queue(&mut tx, seams, caller, play_queue_id).await?;
    validate_media_exists(&mut tx, media_type, media_id).await?;
    let position = match after_item_id {
        None => gap::next_position(gap::max_position(&working.items).as_ref()),
        Some(_) => position_after(&mut working, after_item_id, None)?,
    };
    let item = build_item(working.queue.id, media_type, media_id, position)?;
    working.items.push(item);
    gap::sort(&mut working.items);
    save(&mut tx, &mut working).await?;
    tx.commit().await?;
    Ok(working.into_public())
}

/// Appends all tracks of an album to the end of the queue, in play order (disc, track).
pub async fn add_album(
    pool: &PgPool,
    seams: &Seams<'_>,
    caller: &Caller,
    play_queue_id: Uuid,
    album_id: Uuid,
) -> Result<QueueWithItems> {
    tracing::debug!("Adding album {album_id} to queue {play_queue_id}");
    let mut tx = pool.begin().await?;
    let mut working = editable_queue(&mut tx, seams, caller, play_queue_id).await?;
    if !can_access_source(&mut tx, seams, caller, Some(PlayQueueSourceType::Album), Some(album_id)).await? {
        return Err(invalid("Album not found"));
    }
    let track_ids = source::album_ordered(&mut tx, album_id, ALL, 0).await?;
    if track_ids.is_empty() {
        // An unknown album looks the same as one without tracks.
        return Err(invalid("Album not found"));
    }
    let mut position = gap::max_position(&working.items);
    for track_id in track_ids {
        let next = gap::next_position(position.as_ref());
        working.items.push(build_item(working.queue.id, MediaType::Track, track_id, next.clone())?);
        position = Some(next);
    }
    gap::sort(&mut working.items);
    save(&mut tx, &mut working).await?;
    tx.commit().await?;
    Ok(working.into_public())
}

/// One fetched chunk of the source: the ids to append, how many items of the source they stand
/// for, and whether the source is done. The two counts differ for a playlist of books, where
/// one book appends many chapters.
struct SourceChunk {
    media_ids: Vec<Uuid>,
    source_items_consumed: i32,
    last_chunk: bool,
}

impl SourceChunk {
    fn of(media_ids: Vec<Uuid>) -> Self {
        let count = media_ids.len() as i32;
        Self { media_ids, source_items_consumed: count, last_chunk: count < CHUNK_SIZE }
    }
}

/// Appends the next chunk of the source and moves on where it is read from.
async fn append_chunk(conn: &mut PgConnection, seams: &Seams<'_>, working: &mut Working) -> Result<()> {
    let Some(source_type) = working.source_type()? else { return Ok(()) };
    let pinned = working.pinned()?;
    let Some(media_type) =
        media_type_for_source(conn, source_type, working.queue.source_id, working.queue.shuffle, pinned.as_ref()).await?
    else {
        // The queue's playlist was deleted while it played: what is in the queue keeps
        // playing, but there is nothing left to take more from.
        working.queue.source_exhausted = true;
        return Ok(());
    };
    let chunk = fetch_next_chunk(conn, seams, working, source_type, media_type, pinned.as_ref()).await?;
    let mut position = gap::max_position(&working.items);
    for media_id in chunk.media_ids {
        let next = gap::next_position(position.as_ref());
        working.items.push(build_item(working.queue.id, media_type, media_id, next.clone())?);
        position = Some(next);
    }
    working.queue.source_offset += chunk.source_items_consumed;
    if chunk.last_chunk {
        working.queue.source_exhausted = true;
    }
    Ok(())
}

/// Appends a chunk when the source has more and fewer than [`EXTEND_THRESHOLD`] items are left
/// after the current one.
async fn maybe_extend(conn: &mut PgConnection, seams: &Seams<'_>, working: &mut Working) -> Result<()> {
    if working.queue.source_type.is_none() || working.queue.source_exhausted {
        return Ok(());
    }
    let items_after_current = match working.items.iter().position(|item| Some(item.id) == working.queue.current_item) {
        Some(index) => working.items.len() - 1 - index,
        None => 0,
    };
    if items_after_current < EXTEND_THRESHOLD {
        append_chunk(conn, seams, working).await?;
        save(conn, working).await?;
    }
    Ok(())
}

async fn fetch_next_chunk(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    working: &Working,
    source_type: PlayQueueSourceType,
    media_type: MediaType,
    pinned: Option<&PinnedFilter>,
) -> Result<SourceChunk> {
    let queue = &working.queue;
    let limit = i64::from(CHUNK_SIZE);
    let offset = i64::from(queue.source_offset);
    if queue.shuffle {
        let seed = queue.shuffle_seed.as_deref().unwrap_or_default();
        // The nil id matches no row.
        let exclude = queue.source_start_id.unwrap_or(Uuid::nil());
        let ids = match source_type {
            PlayQueueSourceType::Show => {
                source::show_shuffled(conn, working.source_id()?, seed, exclude, limit, offset).await?
            }
            PlayQueueSourceType::Album => {
                source::album_shuffled(conn, working.source_id()?, seed, exclude, limit, offset).await?
            }
            PlayQueueSourceType::Library => match media_type {
                MediaType::Movie => {
                    source::library_movies_shuffled(conn, working.source_id()?, seed, exclude, limit, offset).await?
                }
                MediaType::Episode => {
                    source::library_episodes_shuffled(conn, working.source_id()?, seed, exclude, limit, offset).await?
                }
                _ => source::library_tracks_shuffled(conn, working.source_id()?, seed, exclude, limit, offset).await?,
            },
            PlayQueueSourceType::Filter => filter_chunk_ids(conn, seams, queue, pinned).await?,
            PlayQueueSourceType::Playlist => match pinned {
                Some(_) => filter_chunk_ids(conn, seams, queue, pinned).await?,
                None => source::playlist_shuffled(conn, working.source_id()?, seed, exclude, limit, offset).await?,
            },
            PlayQueueSourceType::Artist => shuffled_track_ids_for_artist(conn, seams, working, seed, exclude).await?,
            PlayQueueSourceType::Movie | PlayQueueSourceType::Book | PlayQueueSourceType::Podcast => Vec::new(),
        };
        return Ok(SourceChunk::of(ids));
    }
    let ids = match source_type {
        PlayQueueSourceType::Show => source::show_ordered(conn, working.source_id()?, limit, offset).await?,
        PlayQueueSourceType::Album => source::album_ordered(conn, working.source_id()?, limit, offset).await?,
        PlayQueueSourceType::Book => source::book_ordered(conn, working.source_id()?, limit, offset).await?,
        PlayQueueSourceType::Podcast => {
            source::podcast_ordered(conn, working.source_id()?, queue.source_ascending, limit, offset).await?
        }
        PlayQueueSourceType::Artist => ranked_track_ids_for_artist(conn, seams, working, limit, offset).await?,
        PlayQueueSourceType::Filter => filter_chunk_ids(conn, seams, queue, pinned).await?,
        PlayQueueSourceType::Playlist => {
            return ordered_playlist_chunk(conn, seams, working, media_type, pinned).await;
        }
        PlayQueueSourceType::Movie | PlayQueueSourceType::Library => Vec::new(),
    };
    Ok(SourceChunk::of(ids))
}

/// The next ordered chunk of a playlist queue. A smart playlist goes through its pinned
/// filter; the playlist of a book library takes a chunk of books and appends every chapter of
/// each, so it moves on by books, not by what it appended.
async fn ordered_playlist_chunk(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    working: &Working,
    media_type: MediaType,
    pinned: Option<&PinnedFilter>,
) -> Result<SourceChunk> {
    if pinned.is_some() {
        return Ok(SourceChunk::of(filter_chunk_ids(conn, seams, &working.queue, pinned).await?));
    }
    let limit = i64::from(CHUNK_SIZE);
    let offset = i64::from(working.queue.source_offset);
    let media_ids = source::playlist_ordered(conn, working.source_id()?, limit, offset).await?;
    if media_type != MediaType::Chapter {
        return Ok(SourceChunk::of(media_ids));
    }
    let mut chapter_ids = Vec::new();
    for book_id in &media_ids {
        chapter_ids.extend(source::book_ordered(conn, *book_id, ALL, 0).await?);
    }
    let books = media_ids.len() as i32;
    Ok(SourceChunk { media_ids: chapter_ids, source_items_consumed: books, last_chunk: books < CHUNK_SIZE })
}

/// Whose data and which libraries the queue's filter runs over. Library access is applied per
/// chunk: a filter can span libraries, so there is no single library to check when the queue
/// is made.
async fn filter_scope(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    queue: &PlayQueue,
    pinned: &PinnedFilter,
) -> Result<FilterScope> {
    Ok(FilterScope {
        allowed_library_ids: seams.access.allowed_library_ids_for_user(conn, queue.user_entity_id).await?,
        library_id: pinned.library_id,
        external_id: external_id_of(conn, queue.user_entity_id).await?,
    })
}

/// A page of the ids a filter-backed queue plays, in the pinned sorting or the seeded random
/// order. The filter is evaluated as of the moment the queue was made, where the data allows.
async fn filter_chunk_ids(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    queue: &PlayQueue,
    pinned: Option<&PinnedFilter>,
) -> Result<Vec<Uuid>> {
    let Some(pinned) = pinned else { return Ok(Vec::new()) };
    let scope = filter_scope(conn, seams, queue, pinned).await?;
    let page = ChunkPage {
        shuffle_seed: if queue.shuffle { queue.shuffle_seed.clone() } else { None },
        exclude_id: None,
        as_of: Some(queue.date_created),
        limit: CHUNK_SIZE,
        offset: queue.source_offset,
    };
    seams
        .filters
        .chunk_ids(
            conn,
            pinned.kind,
            &pinned.filter,
            pinned.sorting.unwrap_or(SortingEnum::Name),
            pinned.sorting_order.unwrap_or(SortingOrder::Ascending),
            &scope,
            &page,
        )
        .await
}

/// What a new filter queue pins: the caller's own saved view, or an ad-hoc filter. A copy is
/// kept on the queue, so that later changes to the view leave running queues alone.
async fn resolve_pinned_filter(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    caller: &Caller,
    request: &CreateRequest,
) -> Result<PinnedFilter> {
    if let Some(saved_view_id) = request.source_id {
        if request.filter.is_some() || request.filter_kind.is_some() {
            return Err(invalid("Give either a saved view id or an inline filter, not both"));
        }
        let view = seams
            .saved_views
            .owned_view(conn, caller, saved_view_id)
            .await?
            .ok_or_else(|| invalid("Saved view not found"))?;
        let kind: FilterKind = enums::parse(&view.kind)?;
        let view_filter = filter::read_filter(&view.filter)?;
        seams.filters.validate(kind, &view_filter)?;
        return Ok(PinnedFilter {
            kind,
            filter: view_filter,
            library_id: view.library_entity_id.or(request.library_id),
            sorting: enums::parse_opt(view.sorting.as_deref())?,
            sorting_order: enums::parse_opt(view.sorting_order.as_deref())?,
        });
    }
    let (Some(filter), Some(kind)) = (&request.filter, request.filter_kind) else {
        return Err(invalid("A FILTER play queue needs a saved view id, or a filter with filterKind"));
    };
    if let Some(library_id) = request.library_id
        && !seams.access.can_access(conn, caller, library_id).await?
    {
        return Err(invalid("Library not found"));
    }
    seams.filters.validate(kind, filter)?;
    Ok(PinnedFilter {
        kind,
        filter: filter.clone(),
        library_id: request.library_id,
        sorting: request.sorting,
        sorting_order: request.sorting_order,
    })
}

/// The libraries the queue's owner may see as the queries take them: `Ok(None)` when there is
/// not one, and nothing is to be asked at all.
async fn allowed_libraries(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    queue: &PlayQueue,
) -> Result<Option<Option<Vec<Uuid>>>> {
    Ok(match seams.access.allowed_library_ids_for_user(conn, queue.user_entity_id).await? {
        None => Some(None),
        Some(ids) if ids.is_empty() => None,
        Some(ids) => Some(Some(ids.into_iter().collect())),
    })
}

/// A page of the owner's ranked track list of an artist. The ranking is frozen at the moment
/// the queue was made (later plays do not count), so that the pages stay the same while
/// playing the queue changes the live ranking. Library access is applied per page: an artist
/// spans libraries.
async fn ranked_track_ids_for_artist(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    working: &Working,
    limit: i64,
    offset: i64,
) -> Result<Vec<Uuid>> {
    let queue = &working.queue;
    let rank_kind: RankKind = enums::parse_opt(queue.rank_kind.as_deref())?
        .ok_or_else(|| invalid("Artist play queues require a rankKind"))?;
    let external_id = external_id_of(conn, queue.user_entity_id).await?;
    let Some(libraries) = allowed_libraries(conn, seams, queue).await? else { return Ok(Vec::new()) };
    let ranked = source::Ranked {
        person: working.source_id()?,
        external_id: &external_id,
        libraries: libraries.as_deref(),
        as_of: queue.date_created,
        limit,
        offset,
    };
    match rank_kind {
        RankKind::MostPlayed => source::artist_most_played(conn, &ranked).await,
        RankKind::RecentlyPlayed => source::artist_recently_played(conn, &ranked).await,
        RankKind::HighestRated => source::artist_highest_rated(conn, &ranked).await,
        RankKind::RecentlyAdded => source::artist_recently_added(conn, &ranked).await,
    }
}

/// A page of an artist queue's shuffled catalogue: every track the artist is on, their own
/// albums and the ones they only guest on, in the seeded order the queue was made with.
async fn shuffled_track_ids_for_artist(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    working: &Working,
    seed: &str,
    exclude: Uuid,
) -> Result<Vec<Uuid>> {
    let queue = &working.queue;
    let Some(libraries) = allowed_libraries(conn, seams, queue).await? else { return Ok(Vec::new()) };
    let ranked = source::Ranked {
        person: working.source_id()?,
        external_id: "",
        libraries: libraries.as_deref(),
        as_of: queue.date_created,
        limit: i64::from(CHUNK_SIZE),
        offset: i64::from(queue.source_offset),
    };
    source::artist_shuffled(conn, &ranked, seed, exclude).await
}

/// What kind of item a source yields; `None` for a playlist that is gone.
async fn media_type_for_source(
    conn: &mut PgConnection,
    source_type: PlayQueueSourceType,
    source_id: Option<Uuid>,
    shuffle: bool,
    pinned: Option<&PinnedFilter>,
) -> Result<Option<MediaType>> {
    Ok(Some(match source_type {
        PlayQueueSourceType::Movie => MediaType::Movie,
        PlayQueueSourceType::Filter => {
            let pinned = pinned.ok_or_else(|| invalid("Filter play queue without a pinned filter"))?;
            media_type_for_filter_kind(pinned.kind)?
        }
        PlayQueueSourceType::Playlist => {
            if let Some(pinned) = pinned {
                // A smart playlist: the pinned copy outlives changes to and the end of the playlist.
                return Ok(Some(media_type_for_filter_kind(pinned.kind)?));
            }
            let Some(source_id) = source_id else { return Ok(None) };
            let Some(library_type) = playlist::library_type_of_playlist(conn, source_id).await? else {
                return Ok(None);
            };
            match playlist::item_type_for(library_type)? {
                MediaType::Book => {
                    if shuffle {
                        return Err(invalid("Book playlists cannot be shuffled; chapters only make sense in order"));
                    }
                    // The playlist holds books; the queue plays their chapters.
                    MediaType::Chapter
                }
                other => other,
            }
        }
        PlayQueueSourceType::Show => MediaType::Episode,
        PlayQueueSourceType::Album | PlayQueueSourceType::Artist => MediaType::Track,
        PlayQueueSourceType::Book => {
            if shuffle {
                return Err(invalid("Book play queues cannot be shuffled; chapters only make sense in order"));
            }
            MediaType::Chapter
        }
        PlayQueueSourceType::Podcast => {
            if shuffle {
                return Err(invalid(
                    "Podcast play queues cannot be shuffled; episodes play in the user's chosen order",
                ));
            }
            MediaType::PodcastEpisode
        }
        PlayQueueSourceType::Library => {
            if !shuffle {
                return Err(invalid("Library play queues require shuffle"));
            }
            let library = match source_id {
                Some(id) => media::library(conn, id).await?,
                None => None,
            }
            .ok_or_else(|| invalid("Library not found"))?;
            match enums::parse::<LibraryType>(&library.library_type)? {
                LibraryType::Movie => MediaType::Movie,
                LibraryType::Music => MediaType::Track,
                LibraryType::Show => MediaType::Episode,
                LibraryType::Book => {
                    return Err(invalid("Book libraries cannot be shuffled; play a single book instead"));
                }
                LibraryType::Podcast => {
                    return Err(invalid("Podcast libraries cannot be shuffled; play a single podcast instead"));
                }
                LibraryType::Comic => {
                    return Err(invalid("Comic libraries cannot be played; comics are read, not streamed"));
                }
                LibraryType::Game => {
                    return Err(invalid("Game libraries cannot be played; games run on the client"));
                }
                LibraryType::Photo => {
                    return Err(invalid("Photo libraries cannot be played; photos are viewed, not queued"));
                }
            }
        }
    }))
}

/// What a filter kind plays; only the kinds that can be played pass.
fn media_type_for_filter_kind(kind: FilterKind) -> Result<MediaType> {
    match kind {
        FilterKind::Track => Ok(MediaType::Track),
        FilterKind::Movie => Ok(MediaType::Movie),
        FilterKind::Episode => Ok(MediaType::Episode),
        FilterKind::Album | FilterKind::Artist | FilterKind::Show => Err(invalid(format!(
            "A {kind} filter cannot be played directly; filter on tracks, movies or episodes instead"
        ))),
    }
}

/// The first chapter of a book, or the id as it is when it is not a book.
async fn resolve_book_start(conn: &mut PgConnection, start_id: Uuid) -> Result<Uuid> {
    Ok(source::book_ordered(conn, start_id, 1, 0).await?.first().copied().unwrap_or(start_id))
}

fn index_in(ids: &[Uuid], start_id: Uuid) -> Result<i32> {
    ids.iter()
        .position(|id| *id == start_id)
        .map(|index| index as i32)
        .ok_or_else(|| invalid("Start item not part of the source"))
}

/// Where the start item is in the whole of an ordered source.
async fn ordered_index_of(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    working: &Working,
    start_id: Uuid,
) -> Result<i32> {
    if let Some(pinned) = working.pinned()? {
        // A filter queue and a smart playlist alike: the pinned filter is the source.
        return filter_index_of(conn, seams, &working.queue, &pinned, start_id).await;
    }
    let ids = match working.source_type()? {
        Some(PlayQueueSourceType::Playlist) => return playlist_ordered_index_of(conn, working, start_id).await,
        Some(PlayQueueSourceType::Show) => source::show_all(conn, working.source_id()?).await?,
        Some(PlayQueueSourceType::Album) => source::album_all(conn, working.source_id()?).await?,
        Some(PlayQueueSourceType::Book) => source::book_all(conn, working.source_id()?).await?,
        Some(PlayQueueSourceType::Podcast) => {
            source::podcast_ordered(conn, working.source_id()?, working.queue.source_ascending, ALL, 0).await?
        }
        Some(PlayQueueSourceType::Artist) => ranked_track_ids_for_artist(conn, seams, working, ALL, 0).await?,
        _ => Vec::new(),
    };
    index_in(&ids, start_id)
}

/// Where the start item is among the entries of a manual playlist, which is what its queue
/// counts in. In a playlist of books the entries are books while the start item is a chapter,
/// so it is the place of the chapter's book.
async fn playlist_ordered_index_of(conn: &mut PgConnection, working: &Working, start_id: Uuid) -> Result<i32> {
    let playlist_id = working.source_id()?;
    let media_ids = source::playlist_ordered(conn, playlist_id, ALL, 0).await?;
    let book_playlist = playlist::library_type_of_playlist(conn, playlist_id).await? == Some(LibraryType::Book);
    let mut needle = start_id;
    if book_playlist {
        let book: Option<Uuid> = sqlx::query_scalar("select book_entity_id from chapter_entity where id = $1")
            .bind(start_id)
            .fetch_optional(&mut *conn)
            .await?;
        needle = book.unwrap_or(start_id);
    }
    index_in(&media_ids, needle)
}

/// Where the start item is in a filter-backed source. The engine ranks the rows and gives back
/// that one place, so a queue over a filter of ten thousand tracks still starts at the tapped
/// one without making what comes before it. The scope is the one the chunks use, so an item
/// the user may not see is not part of the source.
async fn filter_index_of(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    queue: &PlayQueue,
    pinned: &PinnedFilter,
    start_id: Uuid,
) -> Result<i32> {
    let scope = filter_scope(conn, seams, queue, pinned).await?;
    seams
        .filters
        .index_of(
            conn,
            pinned.kind,
            &pinned.filter,
            pinned.sorting.unwrap_or(SortingEnum::Name),
            pinned.sorting_order.unwrap_or(SortingOrder::Ascending),
            &scope,
            queue.date_created,
            start_id,
        )
        .await?
        .ok_or_else(|| invalid("Start item not part of the source"))
}

fn find_start_item(working: &Working, start_id: Option<Uuid>) -> Result<&PlayQueueItem> {
    let first = working.items.first().ok_or_else(|| invalid("Source contains no items"))?;
    let movie = working.source_type()? == Some(PlayQueueSourceType::Movie);
    match start_id {
        Some(start_id) if !movie => working
            .items
            .iter()
            .find(|item| media_id(item) == Some(start_id))
            .ok_or_else(|| invalid("Start item not in queue")),
        _ => Ok(first),
    }
}

fn build_item(queue_id: Uuid, media_type: MediaType, media_id: Uuid, position: BigDecimal) -> Result<PlayQueueItem> {
    let stamp = now();
    let mut item = PlayQueueItem {
        id: Uuid::new_v4(),
        date_created: stamp,
        date_updated: stamp,
        play_queue_entity_id: queue_id,
        position,
        r#type: enums::name(&media_type),
        movie_entity_id: None,
        episode_entity_id: None,
        track_entity_id: None,
        chapter_entity_id: None,
        podcast_episode_entity_id: None,
    };
    match media_type {
        MediaType::Movie => item.movie_entity_id = Some(media_id),
        MediaType::Episode => item.episode_entity_id = Some(media_id),
        MediaType::Track => item.track_entity_id = Some(media_id),
        MediaType::Chapter => item.chapter_entity_id = Some(media_id),
        MediaType::PodcastEpisode => item.podcast_episode_entity_id = Some(media_id),
        MediaType::Book => return Err(invalid("Books cannot be played; queue their chapters instead")),
        other => return Err(invalid(format!("Media type cannot be queued: {}", enums::name(&other)))),
    }
    Ok(item)
}

async fn validate_media_exists(conn: &mut PgConnection, media_type: MediaType, media_id: Uuid) -> Result<()> {
    let table = match media_type {
        MediaType::Movie => "movie_entity",
        MediaType::Episode => "episode_entity",
        MediaType::Track => "track_entity",
        MediaType::Chapter => "chapter_entity",
        MediaType::PodcastEpisode => "podcast_episode_entity",
        MediaType::Book => {
            return Err(invalid("Books cannot be added to a play queue; add their chapters instead"));
        }
        MediaType::Comic => {
            return Err(invalid("Comics cannot be added to a play queue; they are read, not streamed"));
        }
        MediaType::Game => {
            return Err(invalid("Games cannot be added to a play queue; they run on the client"));
        }
    };
    if media::exists(conn, table, media_id).await? { Ok(()) } else { Err(invalid("Media item not found")) }
}

/// The queue for someone who changes it: its owner, and whoever the owner (or the session's
/// own setting) lets remote-control the session. For anyone else the queue does not exist.
async fn editable_queue(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    caller: &Caller,
    play_queue_id: Uuid,
) -> Result<Working> {
    let working = load(conn, play_queue_id).await?.ok_or_else(|| invalid("Play queue not found"))?;
    if !can_control(conn, seams, caller, &working.queue).await? {
        return Err(invalid("Play queue not found"));
    }
    Ok(working)
}

/// Whether the caller may remote-control this session, with the session's own setting applied.
async fn can_control(conn: &mut PgConnection, seams: &Seams<'_>, caller: &Caller, queue: &PlayQueue) -> Result<bool> {
    let scope_override: Option<RemoteControlScope> = enums::parse_opt(queue.control_scope_override.as_deref())?;
    let session_allowed = if scope_override == Some(RemoteControlScope::Allowlist) {
        sharing::session_grantee_ids(conn, queue.id).await?
    } else {
        HashSet::new()
    };
    seams
        .sharing
        .can_control(conn, Some(caller.user_id), Some(queue.user_entity_id), scope_override, Some(&session_allowed))
        .await
}

async fn external_id_of(conn: &mut PgConnection, user_id: Uuid) -> Result<String> {
    Ok(sqlx::query_scalar("select external_id from user_entity where id = $1").bind(user_id).fetch_one(conn).await?)
}
