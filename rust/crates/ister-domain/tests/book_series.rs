//! Books and the series they belong to.

mod common;

use common::{World, raised};
use ister_db::rows::Book;
use ister_domain::book_series;
use ister_domain::events::Outbox;
use uuid::Uuid;

struct Shelf {
    world: World,
    library: Uuid,
    author: Uuid,
}

impl Shelf {
    async fn create() -> Option<Self> {
        let world = World::create().await?;
        let library = world.library("BOOK").await;
        let author = world.person(None, "John Flanagan").await;
        Some(Self { world, library, author })
    }

    async fn book(&self, name: &str) -> Book {
        let id = self.world.book(self.library, Some(self.author), name, 0).await;
        self.world.book_row(id).await
    }

    /// A book that already is in a series of this name.
    async fn book_in(&self, name: &str, series_name: &str, index: Option<f64>) -> (Book, Uuid) {
        let book = self.book(name).await;
        let series = match self.series_named(series_name).await {
            Some(series) => series,
            None => self.world.series(self.library, Some(self.author), series_name).await,
        };
        sqlx::query("update book_entity set series_entity_id = $2, series_index = $3 where id = $1")
            .bind(book.id)
            .bind(series)
            .bind(index)
            .execute(self.world.pool())
            .await
            .unwrap();
        (self.world.book_row(book.id).await, series)
    }

    async fn series_named(&self, name: &str) -> Option<Uuid> {
        sqlx::query_scalar("select id from series_entity where name = $1")
            .bind(name)
            .fetch_optional(self.world.pool())
            .await
            .unwrap()
    }

    async fn series_name(&self, book: &Book) -> Option<String> {
        sqlx::query_scalar("select name from series_entity where id = $1")
            .bind(book.series_entity_id?)
            .fetch_optional(self.world.pool())
            .await
            .unwrap()
    }

    async fn series_count(&self) -> i64 {
        self.world.count("series_entity", "true").await
    }

    async fn epub(&self, book: &mut Book, series: &str, index: f64) -> Outbox {
        let mut outbox = Outbox::new();
        book_series::assign_from_epub(&mut *self.world.conn().await, &mut outbox, book, Some(series), Some(index))
            .await
            .unwrap();
        outbox
    }

    async fn nfo(&self, book: &mut Book, series: &str, index: f64) -> Outbox {
        let mut outbox = Outbox::new();
        book_series::assign_from_nfo(&mut *self.world.conn().await, &mut outbox, book, Some(series), Some(index))
            .await
            .unwrap();
        outbox
    }

    async fn heuristic(&self) -> Outbox {
        let mut outbox = Outbox::new();
        book_series::apply_prefix_heuristic(&mut *self.world.conn().await, &mut outbox, self.author).await.unwrap();
        outbox
    }
}

fn index_event(book: &Book) -> String {
    format!("SearchIndexRequested upsert Book {}", book.id)
}

fn found_event(book: &Book) -> String {
    format!("BookFound {}", book.id)
}

// ===== assign_from_epub =====

#[tokio::test]
async fn assign_from_epub_links_the_series_and_strips_the_title_prefix() {
    let Some(shelf) = Shelf::create().await else { return };
    let mut book = shelf.book("De Grijze Jager - De ruïnes van Gorlan").await;
    let outbox = shelf.epub(&mut book, "De Grijze Jager", 1.0).await;

    assert_eq!(shelf.series_name(&book).await.as_deref(), Some("De Grijze Jager"));
    assert_eq!(book.series_index, Some(1.0));
    assert_eq!(book.title.as_deref(), Some("De ruïnes van Gorlan"));
    assert_eq!(shelf.world.book_row(book.id).await, book, "what was returned is what was stored");
    assert!(book.date_updated > book.date_created);
    assert_eq!(raised(&outbox), vec![index_event(&book)]);

    let series: (Uuid, Option<Uuid>) = sqlx::query_as("select library_entity_id, person_entity_id from series_entity")
        .fetch_one(shelf.world.pool())
        .await
        .unwrap();
    assert_eq!(series, (shelf.library, Some(shelf.author)));
    shelf.world.close().await;
}

#[tokio::test]
async fn assign_from_epub_strips_the_series_prefix_variants() {
    let Some(shelf) = Shelf::create().await else { return };
    for (name, expected) in [
        ("De Grijze Jager: Losgeld voor Erak", "Losgeld voor Erak"),
        ("De Grijze Jager – Het ijzige land", "Het ijzige land"),
        ("De Grijze jager - De brandende brug", "De brandende brug"),
    ] {
        let mut book = shelf.book(name).await;
        shelf.epub(&mut book, "De Grijze Jager", 1.0).await;
        assert_eq!(book.title.as_deref(), Some(expected), "{name}");
    }
    assert_eq!(shelf.series_count().await, 1);
    shelf.world.close().await;
}

/// "Harry Potter en de Steen der Wijzen": series name in the title without a separator.
#[tokio::test]
async fn assign_from_epub_keeps_a_title_where_the_series_name_has_no_separator() {
    let Some(shelf) = Shelf::create().await else { return };
    let mut book = shelf.book("Harry Potter en de Steen der Wijzen").await;
    let outbox = shelf.epub(&mut book, "Harry Potter", 1.0).await;
    assert_eq!(shelf.series_name(&book).await.as_deref(), Some("Harry Potter"));
    assert_eq!(book.title, None);
    assert!(outbox.is_empty(), "the title did not change, so there is nothing to index again");
    shelf.world.close().await;
}

#[tokio::test]
async fn assign_from_epub_is_a_no_op_without_a_series_name() {
    let Some(shelf) = Shelf::create().await else { return };
    let mut book = shelf.book("De ruïnes van Gorlan").await;
    let before = book.clone();
    let mut outbox = shelf.epub(&mut book, "  ", 1.0).await;
    book_series::assign_from_epub(&mut *shelf.world.conn().await, &mut outbox, &mut book, None, Some(1.0)).await.unwrap();
    assert_eq!(book, before);
    assert_eq!(shelf.world.book_row(book.id).await, before);
    assert_eq!(shelf.series_count().await, 0);
    assert!(outbox.is_empty());
    shelf.world.close().await;
}

/// Volume two of an existing series must not re-fire: once per new series is the bound.
#[tokio::test]
async fn assign_from_epub_reuses_an_existing_series_of_the_author_without_refiring() {
    let Some(shelf) = Shelf::create().await else { return };
    let existing = shelf.world.series(shelf.library, Some(shelf.author), "De Grijze Jager").await;
    shelf.book("Alleen - maar niet eenzaam").await;
    let mut book = shelf.book("De Grijze Jager - Het ijzige land").await;
    let outbox = shelf.epub(&mut book, "De Grijze Jager", 3.0).await;
    assert_eq!(book.series_entity_id, Some(existing));
    assert_eq!(shelf.series_count().await, 1);
    assert_eq!(raised(&outbox), vec![index_event(&book)]);
    shelf.world.close().await;
}

/// A new series re-fires BOOK_FOUND for the author's series-less books (their lookup may have
/// run before the series existed), but never for the book that just got linked.
#[tokio::test]
async fn assign_from_epub_refires_seriesless_siblings_when_the_series_is_new() {
    let Some(shelf) = Shelf::create().await else { return };
    let mut linked = shelf.book("De Grijze Jager - De ruïnes van Gorlan").await;
    let seriesless = shelf.book("Alleen - maar niet eenzaam").await;
    let (already_in_series, _) = shelf.book_in("Elders - deel 1", "Elders", None).await;
    let other_author = shelf.world.person(None, "Someone Else").await;
    let stranger = shelf.world.book(shelf.library, Some(other_author), "Los boek", 0).await;

    let outbox = shelf.epub(&mut linked, "De Grijze Jager", 1.0).await;

    let events = raised(&outbox);
    assert!(events.contains(&found_event(&seriesless)));
    assert!(!events.contains(&found_event(&linked)));
    assert!(!events.contains(&found_event(&already_in_series)));
    assert!(!events.iter().any(|event| event.contains(&stranger.to_string())), "only this author's books");
    shelf.world.close().await;
}

// ===== assign_from_nfo =====

#[tokio::test]
async fn assign_from_nfo_creates_the_series_from_a_single_book() {
    let Some(shelf) = Shelf::create().await else { return };
    let mut book = shelf.book("Broederband - De indringers").await;
    let outbox = shelf.nfo(&mut book, "Broederband", 2.0).await;
    assert_eq!(shelf.series_name(&book).await.as_deref(), Some("Broederband"));
    assert_eq!(book.series_index, Some(2.0));
    assert_eq!(book.title.as_deref(), Some("De indringers"));
    assert_eq!(shelf.world.book_row(book.id).await, book);
    assert_eq!(raised(&outbox), vec![index_event(&book)]);
    shelf.world.close().await;
}

#[tokio::test]
async fn assign_from_nfo_refires_seriesless_siblings_when_the_series_is_new() {
    let Some(shelf) = Shelf::create().await else { return };
    let mut linked = shelf.book("Broederband - De indringers").await;
    let seriesless = shelf.book("Alleen - maar niet eenzaam").await;
    let outbox = shelf.nfo(&mut linked, "Broederband", 2.0).await;
    let events = raised(&outbox);
    assert!(events.contains(&found_event(&seriesless)));
    assert!(!events.contains(&found_event(&linked)));
    shelf.world.close().await;
}

/// The fill case: the prefix heuristic assigned the series but left the position unknown.
#[tokio::test]
async fn assign_from_nfo_fills_a_missing_index_on_the_same_series() {
    let Some(shelf) = Shelf::create().await else { return };
    let (mut book, series) = shelf.book_in("Broederband - De indringers", "broederband", None).await;
    let outbox = shelf.nfo(&mut book, "Broederband", 2.0).await;
    assert_eq!(book.series_index, Some(2.0));
    assert_eq!(book.series_entity_id, Some(series));
    assert_eq!(shelf.world.book_row(book.id).await, book);
    assert_eq!(raised(&outbox), vec![index_event(&book)]);
    assert_eq!(shelf.series_count().await, 1, "the same series under another capitalisation");
    shelf.world.close().await;
}

/// Fill-only: an index the epub wrote survives a later nfo parse, whatever the order.
#[tokio::test]
async fn assign_from_nfo_never_overwrites_an_existing_index() {
    let Some(shelf) = Shelf::create().await else { return };
    let (mut book, _) = shelf.book_in("Broederband - De indringers", "Broederband", Some(2.0)).await;
    let before = book.clone();
    let outbox = shelf.nfo(&mut book, "Broederband", 5.0).await;
    assert_eq!(book.series_index, Some(2.0));
    assert_eq!(shelf.world.book_row(book.id).await, before);
    assert!(outbox.is_empty());
    shelf.world.close().await;
}

/// A series assigned by epub metadata under another name is authoritative: nfo backs off.
#[tokio::test]
async fn assign_from_nfo_leaves_a_book_in_a_different_series_alone() {
    let Some(shelf) = Shelf::create().await else { return };
    let (mut book, _) = shelf.book_in("Broederband - De indringers", "Brotherband", None).await;
    let before = book.clone();
    let outbox = shelf.nfo(&mut book, "Broederband", 2.0).await;
    assert_eq!(shelf.series_name(&book).await.as_deref(), Some("Brotherband"));
    assert_eq!(book.series_index, None);
    assert_eq!(shelf.world.book_row(book.id).await, before);
    assert_eq!(shelf.series_count().await, 1);
    assert!(outbox.is_empty());
    shelf.world.close().await;
}

#[tokio::test]
async fn assign_from_nfo_is_a_no_op_without_a_series_name() {
    let Some(shelf) = Shelf::create().await else { return };
    let mut book = shelf.book("De indringers").await;
    let before = book.clone();
    let outbox = shelf.nfo(&mut book, "  ", 2.0).await;
    assert_eq!(book, before);
    assert_eq!(shelf.series_count().await, 0);
    assert!(outbox.is_empty());
    shelf.world.close().await;
}

/// A comic volume has no author; its series comes from its folder, never from an nfo.
#[tokio::test]
async fn assign_from_nfo_skips_comic_volumes() {
    let Some(shelf) = Shelf::create().await else { return };
    let id = shelf.world.book(shelf.library, None, "Volume 1", 0).await;
    let mut volume = shelf.world.book_row(id).await;
    let outbox = shelf.nfo(&mut volume, "Some Series", 1.0).await;
    assert_eq!(volume.series_entity_id, None);
    assert_eq!(shelf.series_count().await, 0);
    assert!(outbox.is_empty());
    shelf.world.close().await;
}

// ===== apply_prefix_heuristic =====

#[tokio::test]
async fn heuristic_groups_two_books_sharing_a_prefix_into_one_series() {
    let Some(shelf) = Shelf::create().await else { return };
    let first = shelf.book("De Grijze Jager - De ruïnes van Gorlan").await;
    let second = shelf.book("De Grijze Jager - De brandende brug").await;
    let outbox = shelf.heuristic().await;

    let first = shelf.world.book_row(first.id).await;
    let second = shelf.world.book_row(second.id).await;
    assert_eq!(shelf.series_name(&first).await.as_deref(), Some("De Grijze Jager"));
    assert_eq!(first.series_entity_id, second.series_entity_id);
    assert_eq!(first.title.as_deref(), Some("De ruïnes van Gorlan"));
    assert_eq!(second.title.as_deref(), Some("De brandende brug"));
    assert_eq!(first.series_index, None, "the heuristic knows no position");
    let events = raised(&outbox);
    assert!(events.contains(&index_event(&first)) && events.contains(&index_event(&second)));

    // Running it again finds everything in place.
    let again = shelf.heuristic().await;
    assert!(again.is_empty());
    assert_eq!(shelf.world.book_row(first.id).await, first);
    assert_eq!(shelf.series_count().await, 1);
    shelf.world.close().await;
}

/// A standalone book with " - " in its title must never be split.
#[tokio::test]
async fn heuristic_skips_a_single_book_with_a_separator() {
    let Some(shelf) = Shelf::create().await else { return };
    let single = shelf.book("Alleen - maar niet eenzaam").await;
    let outbox = shelf.heuristic().await;
    assert_eq!(shelf.world.book_row(single.id).await, single);
    assert_eq!(shelf.series_count().await, 0);
    assert!(outbox.is_empty());
    shelf.world.close().await;
}

#[tokio::test]
async fn heuristic_never_overwrites_an_epub_assigned_series() {
    let Some(shelf) = Shelf::create().await else { return };
    let (first, epub_series) =
        shelf.book_in("De Grijze Jager - De ruïnes van Gorlan", "Ranger's Apprentice", Some(1.0)).await;
    let second = shelf.book("De Grijze Jager - De brandende brug").await;
    shelf.heuristic().await;

    assert_eq!(shelf.world.book_row(first.id).await, first);
    assert_eq!(first.series_entity_id, Some(epub_series));
    let second = shelf.world.book_row(second.id).await;
    assert_eq!(shelf.series_name(&second).await.as_deref(), Some("De Grijze Jager"));
    shelf.world.close().await;
}

#[tokio::test]
async fn heuristic_ignores_books_without_a_separator() {
    let Some(shelf) = Shelf::create().await else { return };
    let first = shelf.book("Harry Potter en de Steen der Wijzen").await;
    let second = shelf.book("Harry Potter en de Geheime Kamer").await;
    let outbox = shelf.heuristic().await;
    assert_eq!(shelf.world.book_row(first.id).await.series_entity_id, None);
    assert_eq!(shelf.world.book_row(second.id).await.series_entity_id, None);
    assert_eq!(shelf.series_count().await, 0);
    assert!(outbox.is_empty());
    shelf.world.close().await;
}

#[tokio::test]
async fn heuristic_groups_prefixes_case_insensitively() {
    let Some(shelf) = Shelf::create().await else { return };
    let first = shelf.book("De Grijze Jager - De ruïnes van Gorlan").await;
    let second = shelf.book("De Grijze jager - De brandende brug").await;
    shelf.heuristic().await;
    let first = shelf.world.book_row(first.id).await;
    let second = shelf.world.book_row(second.id).await;
    assert!(first.series_entity_id.is_some());
    assert_eq!(first.series_entity_id, second.series_entity_id);
    assert_eq!(shelf.series_name(&first).await.as_deref(), Some("De Grijze Jager"), "named as the first book spells it");
    shelf.world.close().await;
}

// ===== update_display_title, cleanup =====

#[tokio::test]
async fn update_display_title_clears_the_title_when_the_book_leaves_its_series() {
    let Some(shelf) = Shelf::create().await else { return };
    let book = shelf.book("De Grijze Jager - De ruïnes van Gorlan").await;
    sqlx::query("update book_entity set title = 'De ruïnes van Gorlan' where id = $1")
        .bind(book.id)
        .execute(shelf.world.pool())
        .await
        .unwrap();
    let mut book = shelf.world.book_row(book.id).await;
    let mut outbox = Outbox::new();
    let mut conn = shelf.world.conn().await;

    book_series::update_display_title(&mut conn, &mut outbox, &mut book).await.unwrap();
    assert_eq!(book.title, None);
    assert_eq!(shelf.world.book_row(book.id).await, book);
    assert_eq!(raised(&outbox), vec![index_event(&book)]);

    // In step already: nothing to write or to index.
    let mut quiet = Outbox::new();
    let before = book.clone();
    book_series::update_display_title(&mut conn, &mut quiet, &mut book).await.unwrap();
    assert_eq!(book, before);
    assert!(quiet.is_empty());
    drop(conn);
    shelf.world.close().await;
}

#[tokio::test]
async fn update_display_title_strips_the_prefix_of_the_series_the_book_is_in() {
    let Some(shelf) = Shelf::create().await else { return };
    let (mut book, _) = shelf.book_in("De Grijze Jager - De ruïnes van Gorlan", "De Grijze Jager", None).await;
    let mut outbox = Outbox::new();
    book_series::update_display_title(&mut *shelf.world.conn().await, &mut outbox, &mut book).await.unwrap();
    assert_eq!(book.title.as_deref(), Some("De ruïnes van Gorlan"));
    assert_eq!(shelf.world.book_row(book.id).await, book);
    assert_eq!(raised(&outbox), vec![index_event(&book)]);
    shelf.world.close().await;
}

#[tokio::test]
async fn cleanup_removes_series_without_books_and_what_hangs_off_them() {
    let Some(shelf) = Shelf::create().await else { return };
    let w = &shelf.world;
    let (_, kept) = shelf.book_in("Kept - deel 1", "Kept", None).await;
    let orphan = w.series(shelf.library, Some(shelf.author), "Orphan").await;
    let directory = w.directory("cache", None).await;
    let metadata = w.metadata("series_entity_id", orphan, Some("Orphan"), None).await;
    let image = w.image(directory, "series_entity_id", orphan).await;
    book_series::cleanup_orphan_series(&mut *w.conn().await).await.unwrap();

    assert!(!w.exists("series_entity", orphan).await);
    assert!(!w.exists("metadata_entity", metadata).await);
    assert!(!w.exists("image_entity", image).await);
    assert!(w.exists("series_entity", kept).await);
    shelf.world.close().await;
}

/// A known gap: a reading direction a user chose for the series still points at
/// it, the database refuses the delete and the cleanup fails as a whole.
#[tokio::test]
async fn cleanup_fails_on_an_orphan_series_a_user_has_a_preference_for() {
    let Some(shelf) = Shelf::create().await else { return };
    let w = &shelf.world;
    let orphan = w.series(shelf.library, Some(shelf.author), "Orphan").await;
    let user = w.user("user-1").await;
    sqlx::query(
        "insert into user_series_preference (id, date_created, date_updated, user_entity_id, series_entity_id, reading_direction)
         values (gen_random_uuid(), now(), now(), $1, $2, 'RTL')",
    )
    .bind(user)
    .bind(orphan)
    .execute(w.pool())
    .await
    .unwrap();

    let mut tx = w.pool().begin().await.unwrap();
    let result = book_series::cleanup_orphan_series(&mut tx).await;
    let error = result.unwrap_err();
    assert_eq!(error.as_database_error().and_then(|error| error.code()).as_deref(), Some("23503"));
    drop(tx);
    assert!(w.exists("series_entity", orphan).await);
    shelf.world.close().await;
}

#[tokio::test]
async fn get_or_create_series_is_one_series_per_author_and_name() {
    let Some(shelf) = Shelf::create().await else { return };
    let other_author = shelf.world.person(None, "Someone Else").await;
    let mut conn = shelf.world.conn().await;
    let created = book_series::get_or_create_series(&mut conn, shelf.library, shelf.author, "Saga").await.unwrap();
    assert_eq!((created.name.as_str(), created.person_entity_id, created.library_entity_id), ("Saga", Some(shelf.author), shelf.library));
    assert_eq!(book_series::get_or_create_series(&mut conn, shelf.library, shelf.author, "Saga").await.unwrap(), created);
    let theirs = book_series::get_or_create_series(&mut conn, shelf.library, other_author, "Saga").await.unwrap();
    assert_ne!(theirs.id, created.id);
    drop(conn);
    shelf.world.close().await;
}
