//! Assigns books to a series ("De Grijze Jager") and derives the clean display title.
//!
//! Three sources, with fixed precedence: series metadata from the epub itself always wins and
//! (re)writes the link on every scan; the `<set>` of an album.nfo is explicit but only fills
//! (it creates or links a series only when the book has none, and fills a missing index); the
//! path-prefix heuristic only fills books that have no series yet. The heuristic needs at
//! least two books of one author sharing the prefix, so a standalone book with " - " in its
//! title is never split, and a title like "Harry Potter en de Steen der Wijzen" (no separator
//! after the series name) is never touched.

use chrono::Utc;
use ister_db::rows::{Book, Series};
use ister_wire::enums::SearchEntityType;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::events::Outbox;
use crate::removal;
use crate::text::{is_blank, is_whitespace, strip};

async fn find_series(conn: &mut PgConnection, person_id: Uuid, name: &str) -> sqlx::Result<Option<Series>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from series_entity where person_entity_id = $1 and name = $2",
        Series::COLUMNS
    )))
    .bind(person_id)
    .bind(name)
    .fetch_optional(conn)
    .await
}

pub async fn get_or_create_series(
    conn: &mut PgConnection,
    library_id: Uuid,
    person_id: Uuid,
    name: &str,
) -> sqlx::Result<Series> {
    if let Some(series) = find_series(conn, person_id, name).await? {
        return Ok(series);
    }
    sqlx::query_as(ister_db::sql(format!(
        "insert into series_entity (id, date_created, date_updated, library_entity_id, person_entity_id, name, start_year)
         values ($1, $2, $2, $3, $4, $5, 0) returning {}",
        Series::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(library_id)
    .bind(person_id)
    .bind(name)
    .fetch_one(conn)
    .await
}

/// Series assignment from epub metadata: authoritative, so it always overwrites. A scan or a
/// library analysis sends the epub's event again, which lets corrected epub metadata win over
/// any earlier assignment by the heuristic.
///
/// When this creates the series, the author's other books without a series get a fresh
/// `BOOK_FOUND`: their series discovery may have run before the series existed (scan order is
/// arbitrary) and only links into series that exist. Once per new series, so a large series
/// does not send them again for every volume; `BOOK_FOUND` never creates a series, so no loop.
pub async fn assign_from_epub(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    book: &mut Book,
    series_name: Option<&str>,
    series_index: Option<f64>,
) -> sqlx::Result<()> {
    let Some((author, name)) = assignable(book, series_name) else { return Ok(()) };
    link(conn, outbox, book, author, name, series_index).await
}

/// Series assignment from the `<set>` of an album.nfo: explicit like epub metadata (one book is
/// enough to create the series), but it only fills. A series or index the epub wrote is never
/// overwritten, which keeps the outcome independent of the order of the events. A book that is
/// in a series under another name is left alone.
pub async fn assign_from_nfo(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    book: &mut Book,
    series_name: Option<&str>,
    series_index: Option<f64>,
) -> sqlx::Result<()> {
    let Some((author, name)) = assignable(book, series_name) else { return Ok(()) };
    let Some(current) = series_name_of(conn, book).await? else {
        return link(conn, outbox, book, author, name, series_index).await;
    };
    if !equals_ignore_case(&current, name) {
        tracing::debug!("Nfo set '{name}' ignored for book '{}': already in series '{current}'", book.name);
        return Ok(());
    }
    if book.series_index.is_none() && series_index.is_some() {
        book.series_index = series_index;
        save(conn, book).await?;
        outbox.search_index(SearchEntityType::Book, book.id);
    }
    Ok(())
}

/// The author and the series name to assign, when there is something to assign. A comic volume
/// has no author: its series comes from the series directory, not from file metadata, and book
/// series are keyed per author.
fn assignable<'a>(book: &Book, series_name: Option<&'a str>) -> Option<(Uuid, &'a str)> {
    let name = series_name.filter(|name| !is_blank(name))?;
    Some((book.person_entity_id?, strip(name)))
}

async fn series_name_of(conn: &mut PgConnection, book: &Book) -> sqlx::Result<Option<String>> {
    let Some(series_id) = book.series_entity_id else { return Ok(None) };
    sqlx::query_scalar("select name from series_entity where id = $1").bind(series_id).fetch_optional(conn).await
}

async fn link(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    book: &mut Book,
    author: Uuid,
    name: &str,
    series_index: Option<f64>,
) -> sqlx::Result<()> {
    let is_new_series = find_series(conn, author, name).await?.is_none();
    let series = get_or_create_series(conn, book.library_entity_id, author, name).await?;
    book.series_entity_id = Some(series.id);
    book.series_index = series_index;
    update_display_title(conn, outbox, book).await?;
    if is_new_series {
        // BOOK_FOUND for the author's books still without a series, the linked book excluded.
        let others: Vec<Uuid> = sqlx::query_scalar(
            "select id from book_entity where person_entity_id = $1 and series_entity_id is null and id <> $2
             order by date_created, id",
        )
        .bind(author)
        .bind(book.id)
        .fetch_all(conn)
        .await?;
        for other in others {
            outbox.book_found(other);
        }
    }
    Ok(())
}

/// Path-prefix fallback: when at least two books of the author share the exact prefix before
/// the first separator, that prefix is the series. Only fills books without a series (epub
/// metadata keeps precedence); the position in the series stays unknown. Called after each new
/// book of the author (the second book of a series assigns the first as well) and from the
/// library analysis as the repair path.
pub async fn apply_prefix_heuristic(conn: &mut PgConnection, outbox: &mut Outbox, author_id: Uuid) -> sqlx::Result<()> {
    let books: Vec<Book> = sqlx::query_as(ister_db::sql(format!(
        "select {} from book_entity where person_entity_id = $1 order by date_created, id",
        Book::COLUMNS
    )))
    .bind(author_id)
    .fetch_all(&mut *conn)
    .await?;
    let mut groups: Vec<(String, Vec<Book>)> = Vec::new();
    for book in books {
        let Some(prefix) = prefix_of(&book.name) else { continue };
        let key = prefix.to_lowercase();
        match groups.iter_mut().find(|(known, _)| *known == key) {
            Some((_, group)) => group.push(book),
            None => groups.push((key, vec![book])),
        }
    }
    for (_, mut group) in groups {
        if group.len() < 2 {
            continue;
        }
        let first = &group[0];
        let Some(prefix) = prefix_of(&first.name) else { continue };
        let series = get_or_create_series(conn, first.library_entity_id, author_id, &prefix).await?;
        for book in group.iter_mut().filter(|book| book.series_entity_id.is_none()) {
            book.series_entity_id = Some(series.id);
            update_display_title(conn, outbox, book).await?;
        }
    }
    Ok(())
}

/// Sets the clean display title: the name with a leading "{series} - " / "{series}: " stripped
/// (case-insensitive, dash variants tolerated). Empty when the name does not start with the
/// series name, so a title that contains it without a separator stays whole. Never touches the
/// name, which is the scanner's identity of the book. Saves the book, and has it indexed again
/// when the title changed.
pub async fn update_display_title(conn: &mut PgConnection, outbox: &mut Outbox, book: &mut Book) -> sqlx::Result<()> {
    let series_name = series_name_of(conn, book).await?;
    let new_title = series_name.and_then(|series_name| clean_title(&book.name, &series_name));
    if new_title != book.title {
        book.title = new_title;
        outbox.search_index(SearchEntityType::Book, book.id);
    }
    save(conn, book).await
}

/// Writes the series link, the index and the title. A book that already has them as given is
/// left as it is, modification time included.
async fn save(conn: &mut PgConnection, book: &mut Book) -> sqlx::Result<()> {
    let updated: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        "update book_entity set series_entity_id = $2, series_index = $3, title = $4, date_updated = $5
         where id = $1 and (series_entity_id, series_index, title) is distinct from ($2::uuid, $3::float8, $4::varchar)
         returning date_updated",
    )
    .bind(book.id)
    .bind(book.series_entity_id)
    .bind(book.series_index)
    .bind(&book.title)
    .bind(Utc::now())
    .fetch_optional(conn)
    .await?;
    if let Some(updated) = updated {
        book.date_updated = updated;
    }
    Ok(())
}

/// Removes every series without a book: one whose last book was linked elsewhere (the epub
/// metadata changed) or deleted.
pub async fn cleanup_orphan_series(conn: &mut PgConnection) -> sqlx::Result<()> {
    let orphans: Vec<Uuid> = sqlx::query_scalar(
        "select s.id from series_entity s
         where not exists (select 1 from book_entity b where b.series_entity_id = s.id)",
    )
    .fetch_all(&mut *conn)
    .await?;
    for series_id in orphans {
        removal::delete_series(conn, series_id).await?;
    }
    Ok(())
}

fn equals_ignore_case(left: &str, right: &str) -> bool {
    let mut left = left.chars();
    let mut right = right.chars();
    loop {
        match (left.next(), right.next()) {
            (None, None) => return true,
            (Some(a), Some(b)) if same_letter(a, b) => {}
            _ => return false,
        }
    }
}

fn same_letter(a: char, b: char) -> bool {
    a == b || a.to_uppercase().eq(b.to_uppercase()) || a.to_lowercase().eq(b.to_lowercase())
}

fn clean_title(name: &str, series_name: &str) -> Option<String> {
    let name: Vec<char> = name.chars().collect();
    let series: Vec<char> = series_name.chars().collect();
    if name.len() <= series.len() || !name.iter().zip(&series).all(|(a, b)| same_letter(*a, *b)) {
        return None;
    }
    let remainder = &name[series.len()..];
    let (start, end) = find_separator(remainder)?;
    if start != 0 {
        return None;
    }
    let title: String = remainder[end..].iter().collect();
    let title = strip(&title);
    (!title.is_empty()).then(|| title.to_string())
}

/// The part of the name before the first separator.
fn prefix_of(name: &str) -> Option<String> {
    let chars: Vec<char> = name.chars().collect();
    let (start, _) = find_separator(&chars)?;
    if start == 0 {
        return None;
    }
    let prefix: String = chars[..start].iter().collect();
    Some(strip(&prefix).to_string())
}

/// The first series/title separator: a spaced dash (" - ", " – ", " — ") or a colon
/// (whitespace allowed before, required after). The start and end include the whitespace
/// around it.
fn find_separator(value: &[char]) -> Option<(usize, usize)> {
    for start in 0..value.len() {
        // A separator starts at the beginning of a run of whitespace.
        if start > 0 && is_whitespace(value[start - 1]) {
            continue;
        }
        let mark = skip_whitespace(value, start);
        if mark == value.len() {
            // Trailing whitespace: nothing can follow.
            return None;
        }
        // A dash needs whitespace before it, a colon does not; both need whitespace after.
        let c = value[mark];
        let spaced_dash = mark > start && matches!(c, '-' | '–' | '—');
        if !spaced_dash && c != ':' {
            continue;
        }
        let end = skip_whitespace(value, mark + 1);
        if end > mark + 1 {
            return Some((start, end));
        }
    }
    None
}

fn skip_whitespace(value: &[char], from: usize) -> usize {
    let mut mark = from;
    while mark < value.len() && is_whitespace(value[mark]) {
        mark += 1;
    }
    mark
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prefix_is_what_stands_before_the_first_separator() {
        assert_eq!(prefix_of("De Grijze Jager - De ruïnes van Gorlan").as_deref(), Some("De Grijze Jager"));
        assert_eq!(prefix_of("Reeks: Deel 1").as_deref(), Some("Reeks"));
        assert_eq!(prefix_of("Reeks – Deel 1").as_deref(), Some("Reeks"));
        assert_eq!(prefix_of("Harry Potter en de Steen der Wijzen"), None);
        assert_eq!(prefix_of("Half-Blood Prince"), None);
        assert_eq!(prefix_of("12:30 uur"), None);
    }

    #[test]
    fn the_title_is_the_name_without_the_series() {
        assert_eq!(clean_title("De Grijze Jager - Gorlan", "de grijze jager").as_deref(), Some("Gorlan"));
        assert_eq!(clean_title("Reeks: Deel 1", "Reeks").as_deref(), Some("Deel 1"));
        assert_eq!(clean_title("Reeksen - Deel 1", "Reeks"), None);
        assert_eq!(clean_title("Reeks", "Reeks"), None);
        assert_eq!(clean_title("Reeks - ", "Reeks"), None);
    }
}
