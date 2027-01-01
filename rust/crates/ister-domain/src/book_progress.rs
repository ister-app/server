//! Where a user stands in a book as a whole, whether they read it or listen to it, and which
//! chapter a listener continues with.
//!
//! Reading progress is book-wide already; listening progress is stored per chapter, so a
//! listener halfway through chapter 12 of 30 would otherwise look like they just started. The
//! chapters are added up: a chapter counts for its full duration once it is finished, for its
//! stored position while it is playing, and not at all when its duration is unknown.
//!
//! Someone who both reads and listens to one book gets the mode they touched last.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use ister_db::rows::Chapter;
use sqlx::PgConnection;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookProgressMode {
    Reading,
    Listening,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BookProgress {
    pub mode: BookProgressMode,
    /// 0.0–1.0 over the whole book.
    pub progress: f64,
    pub finished: bool,
    /// Total audiobook duration; `None` when reading.
    pub duration_in_milliseconds: Option<i64>,
    /// Position in that total; `None` when reading.
    pub position_in_milliseconds: Option<i64>,
    pub updated_at: DateTime<Utc>,
}

/// `None` when the user never started this book in either form.
pub async fn for_book(conn: &mut PgConnection, user_id: Uuid, book_id: Uuid) -> sqlx::Result<Option<BookProgress>> {
    Ok(for_books(conn, user_id, &[book_id]).await?.remove(&book_id))
}

/// Keyed by book id, with books the user never started left out. Two queries for the whole
/// batch, so a carousel of books costs no more than a single book page.
pub async fn for_books(
    conn: &mut PgConnection,
    user_id: Uuid,
    book_ids: &[Uuid],
) -> sqlx::Result<HashMap<Uuid, BookProgress>> {
    if book_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut progress = listening_progress(conn, user_id, book_ids).await?;
    for (book_id, read) in reading_progress(conn, user_id, book_ids).await? {
        match progress.get(&book_id) {
            // Both modes started: the one touched last is the one the user is in.
            Some(listened) if read.updated_at <= listened.updated_at => {}
            _ => {
                progress.insert(book_id, read);
            }
        }
    }
    Ok(progress)
}

/// One chapter of a book, with its duration and how far the user got in it.
#[derive(sqlx::FromRow)]
struct ChapterProgressRow {
    book_id: Uuid,
    /// `None` when the chapter has no media file, or it was never analysed.
    duration_in_milliseconds: Option<i64>,
    /// `None` when the user never played this chapter.
    watched: Option<bool>,
    progress_in_milliseconds: Option<i64>,
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Default)]
struct ListeningTally {
    duration: i64,
    position: i64,
    started: bool,
    unfinished_chapter: bool,
    updated_at: Option<DateTime<Utc>>,
}

impl ListeningTally {
    fn add(&mut self, row: &ChapterProgressRow) {
        let watched = row.watched == Some(true);
        let progress = row.progress_in_milliseconds.unwrap_or(0);
        if watched || progress > 0 {
            self.started = true;
            let row_updated = row.updated_at.unwrap_or(DateTime::UNIX_EPOCH);
            if self.updated_at.is_none_or(|latest| row_updated > latest) {
                self.updated_at = Some(row_updated);
            }
        }
        if !watched {
            self.unfinished_chapter = true;
        }
        // Not analysed yet: counting it in the denominator only would drag the bar down.
        let Some(duration) = row.duration_in_milliseconds.filter(|duration| *duration > 0) else { return };
        self.duration += duration;
        self.position += if watched { duration } else { progress.min(duration) };
    }

    fn into_progress(self) -> Option<BookProgress> {
        if !self.started || self.duration <= 0 {
            return None;
        }
        Some(BookProgress {
            mode: BookProgressMode::Listening,
            progress: (self.position as f64 / self.duration as f64).clamp(0.0, 1.0),
            finished: !self.unfinished_chapter,
            duration_in_milliseconds: Some(self.duration),
            position_in_milliseconds: Some(self.position),
            updated_at: self.updated_at.unwrap_or(DateTime::UNIX_EPOCH),
        })
    }
}

async fn listening_progress(
    conn: &mut PgConnection,
    user_id: Uuid,
    book_ids: &[Uuid],
) -> sqlx::Result<HashMap<Uuid, BookProgress>> {
    // Every chapter of the books with the user's position in it; chapters the user never
    // touched come back with empty watch columns.
    let rows: Vec<ChapterProgressRow> = sqlx::query_as(
        "select c.book_entity_id as book_id,
                mf.duration_in_milliseconds,
                w.watched,
                w.progress_in_milliseconds,
                w.date_updated as updated_at
         from chapter_entity c
         left join lateral (select m.duration_in_milliseconds
                            from media_file_entity m
                            where m.chapter_entity_id = c.id
                            order by m.id
                            limit 1) mf on true
         left join watch_status_entity w on w.chapter_entity_id = c.id and w.user_entity_id = $1
         where c.book_entity_id = any($2)",
    )
    .bind(user_id)
    .bind(book_ids)
    .fetch_all(conn)
    .await?;
    let mut tallies: HashMap<Uuid, ListeningTally> = HashMap::new();
    for row in &rows {
        tallies.entry(row.book_id).or_default().add(row);
    }
    Ok(tallies.into_iter().filter_map(|(book_id, tally)| Some((book_id, tally.into_progress()?))).collect())
}

async fn reading_progress(
    conn: &mut PgConnection,
    user_id: Uuid,
    book_ids: &[Uuid],
) -> sqlx::Result<HashMap<Uuid, BookProgress>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        book_entity_id: Uuid,
        watched: bool,
        reading_location: Option<String>,
        reading_progress: Option<f64>,
        date_updated: DateTime<Utc>,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "select book_entity_id, watched, reading_location, reading_progress, date_updated
         from watch_status_entity
         where user_entity_id = $1 and book_entity_id = any($2)
         order by date_updated desc",
    )
    .bind(user_id)
    .bind(book_ids)
    .fetch_all(conn)
    .await?;
    let mut progress = HashMap::new();
    for row in rows {
        // A saved position counts even without a fraction: early in a book the fraction still
        // rounds to zero. An empty row, made by simply opening the book, does not.
        let started = row.reading_location.is_some() || row.reading_progress.is_some() || row.watched;
        if progress.contains_key(&row.book_entity_id) || !started {
            continue;
        }
        progress.insert(
            row.book_entity_id,
            BookProgress {
                mode: BookProgressMode::Reading,
                progress: row.reading_progress.unwrap_or(0.0).clamp(0.0, 1.0),
                finished: row.watched,
                duration_in_milliseconds: None,
                position_in_milliseconds: None,
                updated_at: row.date_updated,
            },
        );
    }
    Ok(progress)
}

/// The chapter to resume at, plus when the user last listened to this book.
#[derive(Debug, Clone, PartialEq)]
pub struct ChapterResume {
    pub chapter: Chapter,
    pub last_played: DateTime<Utc>,
}

/// Where a listener continues an audiobook: the chapter they last played, or the next
/// unfinished one when they finished it. Chapters skipped earlier in the book are left behind:
/// continuing means continuing, not going back.
///
/// `None` when the book has no chapters, was never started, or was played through to the end.
pub async fn resume(conn: &mut PgConnection, user_id: Uuid, book_id: Uuid) -> sqlx::Result<Option<ChapterResume>> {
    let chapters: Vec<Chapter> = sqlx::query_as(ister_db::sql(format!(
        "select {} from chapter_entity where book_entity_id = $1 order by number asc",
        Chapter::COLUMNS
    )))
    .bind(book_id)
    .fetch_all(&mut *conn)
    .await?;
    if chapters.is_empty() {
        return Ok(None);
    }
    let chapter_ids: Vec<Uuid> = chapters.iter().map(|chapter| chapter.id).collect();
    let statuses: Vec<(Uuid, bool, DateTime<Utc>)> = sqlx::query_as(
        "select chapter_entity_id, watched, date_updated from watch_status_entity
         where user_entity_id = $1 and chapter_entity_id = any($2)
         order by date_updated desc",
    )
    .bind(user_id)
    .bind(&chapter_ids)
    .fetch_all(conn)
    .await?;
    let Some((last_chapter, _, last_played)) = statuses.first().copied() else { return Ok(None) };
    let mut watched_by_chapter: HashMap<Uuid, bool> = HashMap::new();
    for (chapter_id, watched, _) in &statuses {
        // The most recent row of a chapter is the one that counts.
        watched_by_chapter.entry(*chapter_id).or_insert(*watched);
    }
    let Some(index) = chapters.iter().position(|chapter| chapter.id == last_chapter) else { return Ok(None) };
    Ok(chapters
        .into_iter()
        .skip(index)
        .find(|chapter| !watched_by_chapter.get(&chapter.id).copied().unwrap_or(false))
        .map(|chapter| ChapterResume { chapter, last_played }))
}
