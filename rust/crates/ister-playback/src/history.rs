//! A user's playback history of one item: its watch-status rows, newest first, and the changes
//! made by hand, recording a play as of now and removing an entry. Movies, episodes, tracks
//! and podcast episodes have a row per play; books and chapters keep one row, so their history
//! is one entry at most.

use std::collections::HashSet;

use ister_db::rows::{Library, WatchStatus};
use ister_wire::enums::MediaType;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::enums::TrackHistoryScope;
use crate::seams::{Seams, WatchTarget};
use crate::{Caller, Error, Result, invalid, media, now, prefixed};

const DEFAULT_HISTORY_LIMIT: i32 = 100;
const MAX_HISTORY_LIMIT: i32 = 500;

fn not_found(kind: &str, id: Uuid) -> Error {
    Error::NotFound(format!("{kind} not found: {id}"))
}

/// The table an item is in, with the name it goes by in "not found".
fn table_of(media_type: MediaType) -> (&'static str, &'static str) {
    match media_type {
        MediaType::Movie => ("movie_entity", "Movie"),
        MediaType::Episode => ("episode_entity", "Episode"),
        MediaType::Track => ("track_entity", "Track"),
        MediaType::PodcastEpisode => ("podcast_episode_entity", "PodcastEpisode"),
        MediaType::Chapter => ("chapter_entity", "Chapter"),
        MediaType::Book | MediaType::Comic => ("book_entity", "Book"),
        MediaType::Game => ("game_entity", "Game"),
    }
}

async fn require(conn: &mut PgConnection, media_type: MediaType, id: Uuid) -> Result<()> {
    let (table, kind) = table_of(media_type);
    if media::exists(conn, table, id).await? { Ok(()) } else { Err(not_found(kind, id)) }
}

/// The user's rows for whatever `column` points at, newest first.
async fn rows_by(conn: &mut PgConnection, external_id: &str, column: &'static str, id: Uuid) -> Result<Vec<WatchStatus>> {
    Ok(sqlx::query_as(ister_db::sql(format!(
        "select {} from watch_status_entity ws
         join user_entity u on u.id = ws.user_entity_id
         where u.external_id = $1 and ws.{column} = $2
         order by ws.date_updated desc",
        prefixed(WatchStatus::COLUMNS, "ws")
    )))
    .bind(external_id)
    .bind(id)
    .fetch_all(conn)
    .await?)
}

/// The caller's history of one item, newest first. For a book (or a comic) the listens of its
/// chapters are part of it. [`Error::NotFound`] when the item does not exist.
pub async fn history(pool: &PgPool, caller: &Caller, media_type: MediaType, media_id: Uuid) -> Result<Vec<WatchStatus>> {
    let mut conn = pool.acquire().await?;
    require(&mut conn, media_type, media_id).await?;
    let external_id = caller.external_id.as_str();
    match media_type {
        MediaType::Movie => rows_by(&mut conn, external_id, "movie_entity_id", media_id).await,
        MediaType::Episode => rows_by(&mut conn, external_id, "episode_entity_id", media_id).await,
        MediaType::Track => rows_by(&mut conn, external_id, "track_entity_id", media_id).await,
        MediaType::PodcastEpisode => rows_by(&mut conn, external_id, "podcast_episode_entity_id", media_id).await,
        MediaType::Chapter => rows_by(&mut conn, external_id, "chapter_entity_id", media_id).await,
        MediaType::Book | MediaType::Comic => book_history(&mut conn, external_id, media_id).await,
        // One row per user per game: its date_updated is the last session, play_time_ms the total.
        MediaType::Game => Ok(sqlx::query_as(ister_db::sql(format!(
            "select {} from watch_status_entity ws
             join user_entity u on u.id = ws.user_entity_id
             where u.external_id = $1 and ws.game_entity_id = $2",
            prefixed(WatchStatus::COLUMNS, "ws")
        )))
        .bind(external_id)
        .bind(media_id)
        .fetch_all(&mut *conn)
        .await?),
    }
}

/// The book's reading row and the listens of its chapters, together, newest first.
async fn book_history(conn: &mut PgConnection, external_id: &str, book_id: Uuid) -> Result<Vec<WatchStatus>> {
    let mut merged = rows_by(conn, external_id, "book_entity_id", book_id).await?;
    let chapters: Vec<WatchStatus> = sqlx::query_as(ister_db::sql(format!(
        "select {} from watch_status_entity ws
         join user_entity u on u.id = ws.user_entity_id
         join chapter_entity c on c.id = ws.chapter_entity_id
         where u.external_id = $1 and c.book_entity_id = $2
         order by ws.date_updated desc",
        prefixed(WatchStatus::COLUMNS, "ws")
    )))
    .bind(external_id)
    .bind(book_id)
    .fetch_all(conn)
    .await?;
    merged.extend(chapters);
    merged.sort_by(|a, b| b.date_updated.cmp(&a.date_updated));
    Ok(merged)
}

/// The caller's play history of a whole container, every track on an album or every track an
/// artist is credited on, newest first, one row per play. `allowed_library_ids` are the
/// libraries the caller may see (`None`: all): an artist can span libraries, so that has to be
/// part of the query.
pub async fn track_history(
    pool: &PgPool,
    caller: &Caller,
    scope: TrackHistoryScope,
    id: Uuid,
    limit: Option<i32>,
    allowed_library_ids: Option<&HashSet<Uuid>>,
) -> Result<Vec<WatchStatus>> {
    let max = i64::from(limit.unwrap_or(DEFAULT_HISTORY_LIMIT).clamp(1, MAX_HISTORY_LIMIT));
    let columns = prefixed(WatchStatus::COLUMNS, "ws");
    match scope {
        TrackHistoryScope::Album => Ok(sqlx::query_as(ister_db::sql(format!(
            "select {columns} from watch_status_entity ws
             join user_entity u on u.id = ws.user_entity_id
             join track_entity t on t.id = ws.track_entity_id
             where u.external_id = $1 and t.album_entity_id = $2
             order by ws.date_updated desc
             limit $3"
        )))
        .bind(&caller.external_id)
        .bind(id)
        .bind(max)
        .fetch_all(pool)
        .await?),
        TrackHistoryScope::Artist => {
            if allowed_library_ids.is_some_and(HashSet::is_empty) {
                return Ok(Vec::new());
            }
            let libraries: Option<Vec<Uuid>> = allowed_library_ids.map(|ids| ids.iter().copied().collect());
            // "By this artist" as the ranked track lists of an artist have it, so that the
            // history and those lists agree.
            Ok(sqlx::query_as(ister_db::sql(format!(
                "SELECT {columns} FROM watch_status_entity ws
                 JOIN track_entity t ON t.id = ws.track_entity_id
                 JOIN album_entity a ON t.album_entity_id = a.id
                 JOIN user_entity u ON u.id = ws.user_entity_id AND u.external_id = $2
                 WHERE (t.person_entity_id = $1 OR a.person_entity_id = $1
                        OR EXISTS (SELECT 1 FROM track_credit_entity tc WHERE tc.track_entity_id = t.id AND tc.person_entity_id = $1))
                   AND ($3::uuid[] IS NULL OR a.library_entity_id = ANY($3))
                 ORDER BY ws.date_updated DESC, ws.id
                 LIMIT $4"
            )))
            .bind(id)
            .bind(&caller.external_id)
            .bind(libraries)
            .bind(max)
            .fetch_all(pool)
            .await?)
        }
    }
}

/// The library of an album, for the caller's access check; `None` when there is no such album.
pub async fn library_of_album(pool: &PgPool, album_id: Uuid) -> Result<Option<Library>> {
    Ok(sqlx::query_as(ister_db::sql(format!(
        "select {} from album_entity a join library_entity l on l.id = a.library_entity_id where a.id = $1",
        prefixed(Library::COLUMNS, "l")
    )))
    .bind(album_id)
    .fetch_optional(pool)
    .await?)
}

/// The library an item belongs to, for the caller's access check; `None` when it does not exist.
pub async fn library_of(pool: &PgPool, media_type: MediaType, media_id: Uuid) -> Result<Option<Library>> {
    let mut conn = pool.acquire().await?;
    media::library_of(&mut conn, media_type, media_id).await
}

/// Records a play of the item as of now. The kinds with a row per play get a new watched row
/// under a random play-queue-item id (there is no queue for a mark by hand). A book, a comic
/// and a chapter get their one row marked finished.
pub async fn mark_played(
    pool: &PgPool,
    seams: &Seams<'_>,
    caller: &Caller,
    media_type: MediaType,
    media_id: Uuid,
) -> Result<WatchStatus> {
    let mut tx = pool.begin().await?;
    if media_type != MediaType::Game {
        require(&mut tx, media_type, media_id).await?;
    }
    let (play_queue_item_id, target) = match media_type {
        MediaType::Movie => (Uuid::new_v4(), WatchTarget::Movie(media_id)),
        MediaType::Episode => (Uuid::new_v4(), WatchTarget::Episode(media_id)),
        MediaType::Track => (Uuid::new_v4(), WatchTarget::Track(media_id)),
        MediaType::PodcastEpisode => (Uuid::new_v4(), WatchTarget::PodcastEpisode(media_id)),
        MediaType::Chapter => (media_id, WatchTarget::Chapter(media_id)),
        MediaType::Book | MediaType::Comic => (media_id, WatchTarget::Book(media_id)),
        MediaType::Game => {
            return Err(invalid("Games are recorded through recordGamePlayed, not marked played"));
        }
    };
    let mut status = seams.watch_statuses.get_or_create(&mut tx, caller.user_id, play_queue_item_id, target).await?;
    let stored = status.clone();
    if matches!(media_type, MediaType::Book | MediaType::Comic) {
        status.reading_progress = Some(1.0);
    }
    status.watched = true;
    if status != stored {
        // The stamp is "now": exactly the moment of playing that is wanted.
        status.date_updated = now();
        sqlx::query(
            "update watch_status_entity set watched = $2, reading_progress = $3, date_updated = $4 where id = $1",
        )
        .bind(status.id)
        .bind(status.watched)
        .bind(status.reading_progress)
        .bind(status.date_updated)
        .execute(&mut *tx)
        .await?;
    }
    seams.continue_watching.on_watch_status_changed(&mut tx, &status).await?;
    tx.commit().await?;
    Ok(status)
}

/// Removes one of the caller's own watch-status rows; someone else's is refused (`false`). The
/// continue-watching entry that came from the row may be stale now, so the user's list is
/// rebuilt.
pub async fn delete_watch_status(pool: &PgPool, seams: &Seams<'_>, caller: &Caller, id: Uuid) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let owner: Option<(Uuid, String)> = sqlx::query_as(
        "select u.id, u.external_id from watch_status_entity ws join user_entity u on u.id = ws.user_entity_id
         where ws.id = $1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((owner_id, owner_external_id)) = owner else { return Ok(false) };
    if owner_external_id != caller.external_id {
        tracing::warn!("Refusing to delete watch status {id} owned by another user");
        return Ok(false);
    }
    sqlx::query("delete from watch_status_entity where id = $1").bind(id).execute(&mut *tx).await?;
    seams.continue_watching.rebuild_for_user(&mut tx, owner_id).await?;
    tx.commit().await?;
    Ok(true)
}
