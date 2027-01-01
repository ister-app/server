//! The precomputed continue-watching list (`continue_watching`).
//!
//! Every entry answers one question: given what the user last played in this show / movie /
//! book / podcast, what should they resume with? An unfinished item resumes itself; a finished
//! one hands over to the next episode or chapter. When there is no successor the entry keeps
//! its place in the history with no target, so a later scanned episode can put the show back.
//!
//! Two ways in: [`on_watch_status_changed`] updates one entry from a playback heartbeat (a
//! couple of indexed queries), and [`rebuild_for_user`] recomputes a user's whole list from the
//! watch history. The rebuild runs nightly, which bounds how long any drift can survive.
//!
//! Everything here writes several rows that belong together: call it on a transaction.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use ister_db::rows::{ContinueWatching, WatchStatus};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::enums::MediaType;

/// `app.ister.server.continue-watching.history-days`.
pub const DEFAULT_HISTORY_DAYS: i64 = 150;

/// Season and episode numbers start at 0 (specials), so this is "before the first episode".
const BEFORE_FIRST: i32 = -1;

fn cutoff(history_days: i64) -> DateTime<Utc> {
    Utc::now() - Duration::days(history_days)
}

/// The user's list, newest first. Entries with nothing left to resume are left out.
pub async fn entries_for(
    conn: &mut PgConnection,
    user_id: Uuid,
    history_days: i64,
) -> sqlx::Result<Vec<ContinueWatching>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from continue_watching
         where user_entity_id = $1 and last_watched >= $2
           and (episode_entity_id is not null or movie_entity_id is not null or chapter_entity_id is not null
                or book_entity_id is not null or podcast_episode_entity_id is not null or game_entity_id is not null)
         order by last_watched desc",
        ContinueWatching::COLUMNS
    )))
    .bind(user_id)
    .bind(cutoff(history_days))
    .fetch_all(conn)
    .await
}

/// Updates the one entry the given watch status belongs to. Called from the playback heartbeat,
/// inside its transaction: the list and the watch status it is derived from commit together.
/// Every code path that writes a watch status calls this, or the list is stale until the
/// nightly rebuild.
pub async fn on_watch_status_changed(conn: &mut PgConnection, status: &WatchStatus) -> sqlx::Result<()> {
    let user = status.user_entity_id;
    let now = Utc::now();
    if let Some(episode_id) = status.episode_entity_id {
        on_episode_changed(conn, status, episode_id, now).await
    } else if let Some(chapter_id) = status.chapter_entity_id {
        on_chapter_changed(conn, status, chapter_id, now).await
    } else if let Some(movie_id) = status.movie_entity_id {
        upsert(conn, user, MediaType::Movie, movie_id, Target::Movie((!status.watched).then_some(movie_id)), now).await
    } else if let Some(book_id) = status.book_entity_id {
        on_book_changed(conn, status, book_id, now).await
    } else if let Some(episode_id) = status.podcast_episode_entity_id {
        on_podcast_episode_changed(conn, status, episode_id, now).await
    } else if let Some(game_id) = status.game_entity_id {
        // A game is never "finished": every play session puts it (back) at the top.
        upsert_game(conn, user, game_id, now).await
    } else {
        Ok(())
    }
}

async fn on_episode_changed(
    conn: &mut PgConnection,
    status: &WatchStatus,
    episode_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let (show_id, season, number): (Uuid, i32, i32) = sqlx::query_as(
        "select e.show_entity_id, s.number, e.number from episode_entity e
         join season_entity s on s.id = e.season_entity_id where e.id = $1",
    )
    .bind(episode_id)
    .fetch_one(&mut *conn)
    .await?;
    let target = if status.watched {
        next_unwatched_episode(conn, show_id, status.user_entity_id, season, number).await?
    } else {
        Some(episode_id)
    };
    upsert(conn, status.user_entity_id, MediaType::Episode, show_id, Target::Episode(target), now).await
}

async fn on_chapter_changed(
    conn: &mut PgConnection,
    status: &WatchStatus,
    chapter_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let user = status.user_entity_id;
    let (book_id, number): (Uuid, i32) =
        sqlx::query_as("select book_entity_id, number from chapter_entity where id = $1")
            .bind(chapter_id)
            .fetch_one(&mut *conn)
            .await?;
    let target = if status.watched {
        next_unfinished_chapter(conn, book_id, user, number).await?
    } else {
        Some(chapter_id)
    };
    upsert_book_audio(conn, user, book_id, target, now).await?;
    if status.watched && target.is_none() {
        // The end of the audiobook: the book as a whole is finished, so an epub position left
        // from before must not keep it in the list. Reading or listening again after this
        // point re-adds the book through the normal heartbeat.
        upsert_book_epub(conn, user, book_id, None, now).await?;
    }
    Ok(())
}

async fn on_book_changed(
    conn: &mut PgConnection,
    status: &WatchStatus,
    book_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let user = status.user_entity_id;
    let (series_id, series_index, name, library_type): (Option<Uuid>, Option<f64>, String, String) = sqlx::query_as(
        "select b.series_entity_id, b.series_index, b.name, l.library_type from book_entity b
         join library_entity l on l.id = b.library_entity_id where b.id = $1",
    )
    .bind(book_id)
    .fetch_one(&mut *conn)
    .await?;
    let comic_series = series_id.filter(|_| library_type == "COMIC");
    let Some(series_id) = comic_series else {
        let target = started_reading(status).then_some(book_id);
        return upsert_book_epub(conn, user, book_id, target, now).await;
    };
    if status.watched {
        let target = next_unfinished_volume(conn, series_id, user, Some((series_index, name.as_str()))).await?;
        upsert(conn, user, MediaType::Comic, series_id, Target::Book(target), now).await?;
    } else if started_reading(status) {
        upsert(conn, user, MediaType::Comic, series_id, Target::Book(Some(book_id)), now).await?;
    }
    // Not started and not finished: any existing entry is left alone. The entry is keyed per
    // series, so an empty target would wipe out another volume in progress.
    Ok(())
}

async fn on_podcast_episode_changed(
    conn: &mut PgConnection,
    status: &WatchStatus,
    episode_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let user = status.user_entity_id;
    let podcast_id: Uuid = sqlx::query_scalar("select podcast_entity_id from podcast_episode_entity where id = $1")
        .bind(episode_id)
        .fetch_one(&mut *conn)
        .await?;
    if status.watched {
        let target = next_unfinished_podcast_episode(conn, podcast_id, user, episode_id).await?;
        upsert(conn, user, MediaType::PodcastEpisode, podcast_id, Target::PodcastEpisode(target), now).await?;
    } else if status.progress_in_milliseconds.unwrap_or(0) > 0 {
        upsert(conn, user, MediaType::PodcastEpisode, podcast_id, Target::PodcastEpisode(Some(episode_id)), now)
            .await?;
    }
    // Not started and not finished: nothing to resume yet, and the entry is keyed per podcast,
    // so an empty target would wipe out another episode the user is halfway through.
    Ok(())
}

/// The latest watch status of one container, as needed to rebuild its entry: what the user last
/// played, when, and how far they got.
#[derive(Debug, sqlx::FromRow)]
struct RecentEntry {
    /// The episode / movie / chapter / book / podcast episode the row is about.
    item_id: Uuid,
    /// Its container: the show of an episode, the book of a chapter; the item itself otherwise.
    group_id: Uuid,
    last_watched: DateTime<Utc>,
    watched: bool,
    progress_in_milliseconds: Option<i64>,
    reading_progress: Option<f64>,
}

impl RecentEntry {
    fn started_reading(&self) -> bool {
        self.reading_progress.is_some_and(|progress| progress > 0.0)
    }
}

const RECENT_COLUMNS: &str = "wse.date_updated as last_watched, wse.watched, wse.progress_in_milliseconds, \
                              wse.reading_progress";

async fn recent(
    conn: &mut PgConnection,
    select: &str,
    user_id: Uuid,
    cutoff: DateTime<Utc>,
) -> sqlx::Result<Vec<RecentEntry>> {
    sqlx::query_as(ister_db::sql(select.replace("{columns}", RECENT_COLUMNS)))
        .bind(user_id)
        .bind(cutoff)
        .fetch_all(conn)
        .await
}

/// Recomputes a user's entire list from their watch history. Also the backfill of an empty
/// table, and the repair for entries that drifted: the old rows are thrown away, so entries
/// whose media no longer exists disappear here.
pub async fn rebuild_for_user(conn: &mut PgConnection, user_id: Uuid, history_days: i64) -> sqlx::Result<()> {
    let cutoff = cutoff(history_days);
    sqlx::query("delete from continue_watching where user_entity_id = $1").bind(user_id).execute(&mut *conn).await?;

    // The episode the user last played of every show they touched since the cutoff.
    let episodes = recent(
        conn,
        "select distinct on (ee.show_entity_id) wse.episode_entity_id as item_id, ee.show_entity_id as group_id,
           {columns}
         from watch_status_entity wse join episode_entity ee on wse.episode_entity_id = ee.id
         where wse.user_entity_id = $1 and wse.date_updated >= $2
         order by ee.show_entity_id, wse.date_updated desc",
        user_id,
        cutoff,
    )
    .await?;
    for entry in episodes {
        let target = if entry.watched {
            let position: Option<(i32, i32)> = sqlx::query_as(
                "select s.number, e.number from episode_entity e
                 join season_entity s on s.id = e.season_entity_id where e.id = $1",
            )
            .bind(entry.item_id)
            .fetch_optional(&mut *conn)
            .await?;
            match position {
                Some((season, number)) => {
                    next_unwatched_episode(conn, entry.group_id, user_id, season, number).await?
                }
                None => None,
            }
        } else {
            Some(entry.item_id)
        };
        upsert(conn, user_id, MediaType::Episode, entry.group_id, Target::Episode(target), entry.last_watched).await?;
    }

    // Books whose latest chapter activity was reaching the end; the moment decides below
    // whether an epub position is stale (from before finishing) or a genuine re-read.
    let mut audio_finished_at: HashMap<Uuid, DateTime<Utc>> = HashMap::new();
    let chapters = recent(
        conn,
        "select distinct on (ce.book_entity_id) wse.chapter_entity_id as item_id, ce.book_entity_id as group_id,
           {columns}
         from watch_status_entity wse join chapter_entity ce on wse.chapter_entity_id = ce.id
         where wse.user_entity_id = $1 and wse.date_updated >= $2
         order by ce.book_entity_id, wse.date_updated desc",
        user_id,
        cutoff,
    )
    .await?;
    for entry in chapters {
        let target = if entry.watched {
            let number: Option<i32> = sqlx::query_scalar("select number from chapter_entity where id = $1")
                .bind(entry.item_id)
                .fetch_optional(&mut *conn)
                .await?;
            match number {
                Some(number) => next_unfinished_chapter(conn, entry.group_id, user_id, number).await?,
                None => None,
            }
        } else {
            Some(entry.item_id)
        };
        if entry.watched && target.is_none() {
            audio_finished_at.insert(entry.group_id, entry.last_watched);
        }
        upsert_book_audio(conn, user_id, entry.group_id, target, entry.last_watched).await?;
    }

    let movies = recent(
        conn,
        "select distinct on (wse.movie_entity_id) wse.movie_entity_id as item_id, wse.movie_entity_id as group_id,
           {columns}
         from watch_status_entity wse
         where wse.user_entity_id = $1 and wse.movie_entity_id is not null and wse.date_updated >= $2
         order by wse.movie_entity_id, wse.date_updated desc",
        user_id,
        cutoff,
    )
    .await?;
    for entry in movies {
        let target = (!entry.watched).then_some(entry.item_id);
        upsert(conn, user_id, MediaType::Movie, entry.group_id, Target::Movie(target), entry.last_watched).await?;
    }

    // Books the user read in. Comic volumes are left out: they group per series below, and one
    // volume must never produce both a BOOK and a COMIC entry.
    let books = recent(
        conn,
        "select distinct on (wse.book_entity_id) wse.book_entity_id as item_id, wse.book_entity_id as group_id,
           {columns}
         from watch_status_entity wse
         join book_entity b on wse.book_entity_id = b.id
         join library_entity l on b.library_entity_id = l.id
         where wse.user_entity_id = $1 and wse.date_updated >= $2 and l.library_type <> 'COMIC'
         order by wse.book_entity_id, wse.date_updated desc",
        user_id,
        cutoff,
    )
    .await?;
    for entry in books {
        // A reading position only counts when it is newer than the moment the user finished
        // the audiobook: an older one is a leftover of the listen-through.
        let stale = audio_finished_at.get(&entry.group_id).is_some_and(|finished| entry.last_watched <= *finished);
        let target = (!entry.watched && entry.started_reading() && !stale).then_some(entry.item_id);
        upsert_book_epub(conn, user_id, entry.group_id, target, entry.last_watched).await?;
    }

    // The comic volume the user last read of every series they touched.
    let comics = recent(
        conn,
        "select distinct on (b.series_entity_id) wse.book_entity_id as item_id, b.series_entity_id as group_id,
           {columns}
         from watch_status_entity wse
         join book_entity b on wse.book_entity_id = b.id
         join library_entity l on b.library_entity_id = l.id
         where wse.user_entity_id = $1 and wse.date_updated >= $2
           and l.library_type = 'COMIC' and b.series_entity_id is not null
         order by b.series_entity_id, wse.date_updated desc",
        user_id,
        cutoff,
    )
    .await?;
    for entry in comics {
        let target = if entry.watched {
            let volume: Option<(Option<f64>, String)> =
                sqlx::query_as("select series_index, name from book_entity where id = $1")
                    .bind(entry.item_id)
                    .fetch_optional(&mut *conn)
                    .await?;
            match volume {
                Some((index, name)) => {
                    next_unfinished_volume(conn, entry.group_id, user_id, Some((index, name.as_str()))).await?
                }
                None => None,
            }
        } else {
            entry.started_reading().then_some(entry.item_id)
        };
        upsert(conn, user_id, MediaType::Comic, entry.group_id, Target::Book(target), entry.last_watched).await?;
    }

    let podcast_episodes = recent(
        conn,
        "select distinct on (pe.podcast_entity_id) wse.podcast_episode_entity_id as item_id,
           pe.podcast_entity_id as group_id, {columns}
         from watch_status_entity wse join podcast_episode_entity pe on wse.podcast_episode_entity_id = pe.id
         where wse.user_entity_id = $1 and wse.date_updated >= $2
         order by pe.podcast_entity_id, wse.date_updated desc",
        user_id,
        cutoff,
    )
    .await?;
    for entry in podcast_episodes {
        let target = if entry.watched {
            next_unfinished_podcast_episode(conn, entry.group_id, user_id, entry.item_id).await?
        } else {
            (entry.progress_in_milliseconds.unwrap_or(0) > 0).then_some(entry.item_id)
        };
        upsert(conn, user_id, MediaType::PodcastEpisode, entry.group_id, Target::PodcastEpisode(target), entry.last_watched)
            .await?;
    }

    // A game is its own group.
    let games = recent(
        conn,
        "select wse.game_entity_id as item_id, wse.game_entity_id as group_id, {columns}
         from watch_status_entity wse
         where wse.user_entity_id = $1 and wse.date_updated >= $2 and wse.game_entity_id is not null
         order by wse.date_updated desc",
        user_id,
        cutoff,
    )
    .await?;
    for entry in games {
        upsert_game(conn, user_id, entry.group_id, entry.last_watched).await?;
    }
    tracing::debug!("Rebuilt continue watching for user: {user_id}");
    Ok(())
}

async fn exhausted(
    conn: &mut PgConnection,
    entry_type: MediaType,
    group_id: Uuid,
    empty_column: &'static str,
) -> sqlx::Result<Vec<(Uuid, Uuid)>> {
    sqlx::query_as(ister_db::sql(format!(
        "select id, user_entity_id from continue_watching
         where entry_type = $1 and group_id = $2 and {empty_column} is null"
    )))
    .bind(entry_type.as_str())
    .bind(group_id)
    .fetch_all(conn)
    .await
}

async fn retarget(conn: &mut PgConnection, entry_id: Uuid, column: &'static str, target: Uuid) -> sqlx::Result<()> {
    sqlx::query(ister_db::sql(format!("update continue_watching set {column} = $2, date_updated = $3 where id = $1")))
        .bind(entry_id)
        .bind(target)
        .bind(Utc::now())
        .execute(conn)
        .await?;
    Ok(())
}

/// Re-evaluates the entries of a show that had run out of episodes to continue with. Called
/// when the scanner adds an episode: without it, a show the user had finished would only come
/// back in their list after the nightly rebuild.
pub async fn recompute_for_show(conn: &mut PgConnection, show_id: Uuid) -> sqlx::Result<()> {
    for (entry_id, user_id) in exhausted(conn, MediaType::Episode, show_id, "episode_entity_id").await? {
        if let Some(episode_id) = next_unwatched_episode(conn, show_id, user_id, BEFORE_FIRST, BEFORE_FIRST).await? {
            retarget(conn, entry_id, "episode_entity_id", episode_id).await?;
            tracing::debug!("Show {show_id} continues for user {user_id} with new episode {episode_id}");
        }
    }
    Ok(())
}

/// The comic twin of [`recompute_for_show`]: a new volume revives a finished series.
pub async fn recompute_for_comic_series(conn: &mut PgConnection, series_id: Uuid) -> sqlx::Result<()> {
    for (entry_id, user_id) in exhausted(conn, MediaType::Comic, series_id, "book_entity_id").await? {
        if let Some(volume_id) = next_unfinished_volume(conn, series_id, user_id, None).await? {
            retarget(conn, entry_id, "book_entity_id", volume_id).await?;
            tracing::debug!("Comic series {series_id} continues for user {user_id} with new volume {volume_id}");
        }
    }
    Ok(())
}

/// The audiobook twin of [`recompute_for_show`].
pub async fn recompute_for_book(conn: &mut PgConnection, book_id: Uuid) -> sqlx::Result<()> {
    for (entry_id, user_id) in exhausted(conn, MediaType::Book, book_id, "chapter_entity_id").await? {
        // A book's entry is shared between reading and listening; an empty audio slot can just
        // mean that the user only ever read the epub. Only users who listened get the audio
        // slot filled, or a newly scanned chapter would give pure readers an audiobook to resume.
        let listened: bool = sqlx::query_scalar(
            "select exists (select 1 from watch_status_entity w join chapter_entity c on c.id = w.chapter_entity_id
                            where w.user_entity_id = $1 and c.book_entity_id = $2)",
        )
        .bind(user_id)
        .bind(book_id)
        .fetch_one(&mut *conn)
        .await?;
        if !listened {
            continue;
        }
        if let Some(chapter_id) = next_unfinished_chapter(conn, book_id, user_id, BEFORE_FIRST).await? {
            retarget(conn, entry_id, "chapter_entity_id", chapter_id).await?;
            tracing::debug!("Book {book_id} continues for user {user_id} with new chapter {chapter_id}");
        }
    }
    Ok(())
}

/// Removes the entries that resume the given movie.
pub async fn delete_by_movie(conn: &mut PgConnection, movie_id: Uuid) -> sqlx::Result<()> {
    sqlx::query("delete from continue_watching where movie_entity_id = $1").bind(movie_id).execute(conn).await?;
    Ok(())
}

/// The episode to continue a show with: the first one after the given position that the user
/// has not watched. Found with one indexed query, never by loading the show.
async fn next_unwatched_episode(
    conn: &mut PgConnection,
    show_id: Uuid,
    user_id: Uuid,
    after_season: i32,
    after_episode: i32,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        "select e.id from episode_entity e
         join season_entity s on e.season_entity_id = s.id
         where e.show_entity_id = $1
           and (s.number, e.number) > ($3, $4)
           and not exists (select 1 from watch_status_entity w
                           where w.episode_entity_id = e.id and w.user_entity_id = $2 and w.watched)
         order by s.number, e.number, e.id
         limit 1",
    )
    .bind(show_id)
    .bind(user_id)
    .bind(after_season)
    .bind(after_episode)
    .fetch_optional(conn)
    .await
}

async fn next_unfinished_chapter(
    conn: &mut PgConnection,
    book_id: Uuid,
    user_id: Uuid,
    after_number: i32,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        "select c.id from chapter_entity c
         where c.book_entity_id = $1
           and c.number > $3
           and not exists (select 1 from watch_status_entity w
                           where w.chapter_entity_id = c.id and w.user_entity_id = $2 and w.watched)
         order by c.number, c.id
         limit 1",
    )
    .bind(book_id)
    .bind(user_id)
    .bind(after_number)
    .fetch_optional(conn)
    .await
}

/// The next unfinished volume after a position in the series, or the first one when `after` is
/// `None`. Series order: volumes with an index first, unknown positions last, ties by name.
async fn next_unfinished_volume(
    conn: &mut PgConnection,
    series_id: Uuid,
    user_id: Uuid,
    after: Option<(Option<f64>, &str)>,
) -> sqlx::Result<Option<Uuid>> {
    let (null_rank, index, name) = match after {
        None => (-1, 0.0, ""),
        Some((Some(index), name)) => (0, index, name),
        Some((None, name)) => (1, 0.0, name),
    };
    sqlx::query_scalar(
        "select b.id from book_entity b
         where b.series_entity_id = $1
           and (case when b.series_index is null then 1 else 0 end, coalesce(b.series_index, 0), b.name)
               > ($3, $4, $5)
           and not exists (select 1 from watch_status_entity w
                           where w.book_entity_id = b.id and w.user_entity_id = $2 and w.watched)
         order by b.series_index asc nulls last, b.name asc
         limit 1",
    )
    .bind(series_id)
    .bind(user_id)
    .bind(null_rank)
    .bind(index)
    .bind(name)
    .fetch_optional(conn)
    .await
}

/// The next episode in the order they were published that the user has not finished. An
/// episode without a date counts as the oldest, which keeps the comparison total.
async fn next_unfinished_podcast_episode(
    conn: &mut PgConnection,
    podcast_id: Uuid,
    user_id: Uuid,
    after_episode_id: Uuid,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        "select e.id from podcast_episode_entity e
         join podcast_episode_entity cur on cur.id = $3
         where e.podcast_entity_id = $1
           and (coalesce(e.published_at, timestamptz 'epoch'), e.id)
             > (coalesce(cur.published_at, timestamptz 'epoch'), cur.id)
           and not exists (select 1 from watch_status_entity w
                           where w.podcast_episode_entity_id = e.id and w.user_entity_id = $2 and w.watched)
         order by coalesce(e.published_at, timestamptz 'epoch'), e.id
         limit 1",
    )
    .bind(podcast_id)
    .bind(user_id)
    .bind(after_episode_id)
    .fetch_optional(conn)
    .await
}

/// An epub only counts as "continue reading" once the user got somewhere in it.
fn started_reading(status: &WatchStatus) -> bool {
    !status.watched && status.reading_progress.is_some_and(|progress| progress > 0.0)
}

/// What an entry resumes with; `None` inside is "nothing left".
#[derive(Clone, Copy)]
enum Target {
    Episode(Option<Uuid>),
    Movie(Option<Uuid>),
    Book(Option<Uuid>),
    PodcastEpisode(Option<Uuid>),
}

/// Writes one entry, replacing every target of it. An upsert and not a find-then-save: two
/// heartbeats of one user must not race into the unique constraint on
/// (user, entry type, group), and a heartbeat must never fail on bookkeeping.
///
/// `last_watched` only moves forward, so a heartbeat that arrives out of order cannot pull an
/// entry back down the list.
async fn upsert(
    conn: &mut PgConnection,
    user_id: Uuid,
    entry_type: MediaType,
    group_id: Uuid,
    target: Target,
    last_watched: DateTime<Utc>,
) -> sqlx::Result<()> {
    let (episode, movie, book, podcast_episode) = match target {
        Target::Episode(id) => (id, None, None, None),
        Target::Movie(id) => (None, id, None, None),
        Target::Book(id) => (None, None, id, None),
        Target::PodcastEpisode(id) => (None, None, None, id),
    };
    sqlx::query(
        "insert into continue_watching (id, date_created, date_updated, user_entity_id, entry_type, group_id,
                                        episode_entity_id, movie_entity_id, chapter_entity_id, book_entity_id,
                                        podcast_episode_entity_id, last_watched)
         values (gen_random_uuid(), now(), now(), $1, $2, $3, $4, $5, null, $6, $7, $8)
         on conflict (user_entity_id, entry_type, group_id) do update set
             date_updated = now(),
             episode_entity_id = excluded.episode_entity_id,
             movie_entity_id = excluded.movie_entity_id,
             chapter_entity_id = excluded.chapter_entity_id,
             book_entity_id = excluded.book_entity_id,
             podcast_episode_entity_id = excluded.podcast_episode_entity_id,
             last_watched = greatest(continue_watching.last_watched, excluded.last_watched)",
    )
    .bind(user_id)
    .bind(entry_type.as_str())
    .bind(group_id)
    .bind(episode)
    .bind(movie)
    .bind(book)
    .bind(podcast_episode)
    .bind(last_watched)
    .execute(conn)
    .await?;
    Ok(())
}

/// The audio slot of a book's single `BOOK` entry. A book can be both read and listened to;
/// the two are independent slots on one row, so this touches only the chapter and leaves the
/// epub slot as it is. Otherwise a reading heartbeat would wipe the listening position.
async fn upsert_book_audio(
    conn: &mut PgConnection,
    user_id: Uuid,
    book_id: Uuid,
    chapter_id: Option<Uuid>,
    last_watched: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query(
        "insert into continue_watching (id, date_created, date_updated, user_entity_id, entry_type, group_id,
                                        episode_entity_id, movie_entity_id, chapter_entity_id, book_entity_id,
                                        podcast_episode_entity_id, last_watched)
         values (gen_random_uuid(), now(), now(), $1, 'BOOK', $2, null, null, $3, null, null, $4)
         on conflict (user_entity_id, entry_type, group_id) do update set
             date_updated = now(),
             chapter_entity_id = excluded.chapter_entity_id,
             last_watched = greatest(continue_watching.last_watched, excluded.last_watched)",
    )
    .bind(user_id)
    .bind(book_id)
    .bind(chapter_id)
    .bind(last_watched)
    .execute(conn)
    .await?;
    Ok(())
}

/// The reading slot of a book's single `BOOK` entry; the mirror of [`upsert_book_audio`].
async fn upsert_book_epub(
    conn: &mut PgConnection,
    user_id: Uuid,
    book_id: Uuid,
    target: Option<Uuid>,
    last_watched: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query(
        "insert into continue_watching (id, date_created, date_updated, user_entity_id, entry_type, group_id,
                                        episode_entity_id, movie_entity_id, chapter_entity_id, book_entity_id,
                                        podcast_episode_entity_id, last_watched)
         values (gen_random_uuid(), now(), now(), $1, 'BOOK', $2, null, null, null, $3, null, $4)
         on conflict (user_entity_id, entry_type, group_id) do update set
             date_updated = now(),
             book_entity_id = excluded.book_entity_id,
             last_watched = greatest(continue_watching.last_watched, excluded.last_watched)",
    )
    .bind(user_id)
    .bind(book_id)
    .bind(target)
    .bind(last_watched)
    .execute(conn)
    .await?;
    Ok(())
}

/// A game's single `GAME` entry: the game is both the group and the target.
async fn upsert_game(
    conn: &mut PgConnection,
    user_id: Uuid,
    game_id: Uuid,
    last_watched: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query(
        "insert into continue_watching (id, date_created, date_updated, user_entity_id, entry_type, group_id,
                                        game_entity_id, last_watched)
         values (gen_random_uuid(), now(), now(), $1, 'GAME', $2, $2, $3)
         on conflict (user_entity_id, entry_type, group_id) do update set
             date_updated = now(),
             game_entity_id = excluded.game_entity_id,
             last_watched = greatest(continue_watching.last_watched, excluded.last_watched)",
    )
    .bind(user_id)
    .bind(game_id)
    .bind(last_watched)
    .execute(conn)
    .await?;
    Ok(())
}
