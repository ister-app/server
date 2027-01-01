//! What a scan finds or makes: one row per thing on disk, however many files and consumers
//! arrive at it, and an event only for a row that is new.

mod common;

use std::time::Duration;

use common::{World, raised};
use ister_domain::enums::{GameForm, GamePlatform};
use ister_domain::events::Outbox;
use ister_domain::{continue_watching, scanner};
use uuid::Uuid;

// ===== Movies =====

#[tokio::test]
async fn get_or_create_movie_creates_once_and_then_returns_the_existing_movie() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MOVIE").await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();

    let created = scanner::get_or_create_movie(&mut conn, &mut outbox, library, "Movie", 2024).await.unwrap();
    assert_eq!((created.name.as_str(), created.release_year), ("Movie", 2024));
    assert_eq!(created.library_entity_id, library);
    assert_eq!(created.date_created, created.date_updated);
    assert_eq!(raised(&outbox), vec![format!("MovieFound {}", created.id), format!("SearchIndexRequested upsert Movie {}", created.id)]);

    let mut second = Outbox::new();
    let again = scanner::get_or_create_movie(&mut conn, &mut second, library, "Movie", 2024).await.unwrap();
    assert_eq!(again, created);
    assert!(second.is_empty());

    // The year and the library are part of what a movie is.
    let remake = scanner::get_or_create_movie(&mut conn, &mut second, library, "Movie", 1984).await.unwrap();
    assert_ne!(remake.id, created.id);
    assert_eq!(world.count("movie_entity", "true").await, 2);
    drop(conn);
    world.close().await;
}

/// A title merged into its TMDB twin is resolved through the moved files, not recreated.
#[tokio::test]
async fn get_or_create_movie_resolves_a_merged_title_through_its_files() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MOVIE").await;
    let other_library = world.library("MOVIE").await;
    let directory = world.directory("films", Some(library)).await;
    let twin = world.movie(library, "The Smurfs", 2011).await;
    world.media_file(directory, "/films/De Smurfen (2011).mkv", "movie_entity_id", twin).await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();

    let found = scanner::get_or_create_movie(&mut conn, &mut outbox, library, "De Smurfen", 2011).await.unwrap();
    assert_eq!(found.id, twin);
    assert!(outbox.is_empty());
    assert_eq!(world.count("movie_entity", "true").await, 1);

    // A wildcard in a title is text, not a pattern.
    let literal = scanner::get_or_create_movie(&mut conn, &mut outbox, library, "De %", 2011).await.unwrap();
    assert_ne!(literal.id, twin);

    // The files of another library's movie say nothing about this library.
    let elsewhere = scanner::get_or_create_movie(&mut conn, &mut outbox, other_library, "De Smurfen", 2011).await.unwrap();
    assert_ne!(elsewhere.id, twin);
    drop(conn);
    world.close().await;
}

// ===== Shows, seasons, episodes =====

#[tokio::test]
async fn get_or_create_show_creates_once_and_then_returns_the_existing_show() {
    let Some(world) = World::create().await else { return };
    let library = world.library("SHOW").await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();

    let created = scanner::get_or_create_show(&mut conn, &mut outbox, library, "Show", 2024).await.unwrap();
    assert_eq!((created.name.as_str(), created.release_year, created.library_entity_id), ("Show", 2024, library));
    assert_eq!(raised(&outbox), vec![format!("ShowFound {}", created.id), format!("SearchIndexRequested upsert Show {}", created.id)]);

    let mut second = Outbox::new();
    assert_eq!(scanner::get_or_create_show(&mut conn, &mut second, library, "Show", 2024).await.unwrap(), created);
    assert!(second.is_empty());
    drop(conn);
    world.close().await;
}

/// The consumer that loses the insert race re-reads the winner's row and fires no event.
#[tokio::test]
async fn get_or_create_show_lost_race_returns_the_winners_row_without_event() {
    let Some(world) = World::create().await else { return };
    let library = world.library("SHOW").await;

    let mut winner_tx = world.pool().begin().await.unwrap();
    let mut winner_outbox = Outbox::new();
    let winner = scanner::get_or_create_show(&mut winner_tx, &mut winner_outbox, library, "Show", 2024).await.unwrap();

    let pool = world.pool().clone();
    let loser = tokio::spawn(async move {
        let mut tx = pool.begin().await.unwrap();
        let mut outbox = Outbox::new();
        // Does not see the uncommitted row, and then waits for it on the unique index.
        let show = scanner::get_or_create_show(&mut tx, &mut outbox, library, "Show", 2024).await.unwrap();
        tx.commit().await.unwrap();
        (show, outbox)
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!loser.is_finished(), "the second insert waits for the first transaction");
    winner_tx.commit().await.unwrap();
    let (lost, loser_outbox) = loser.await.unwrap();

    assert_eq!(lost.id, winner.id);
    assert!(loser_outbox.is_empty());
    assert_eq!(winner_outbox.events().len(), 2);
    assert_eq!(world.count("show_entity", "true").await, 1);
    world.close().await;
}

#[tokio::test]
async fn get_or_create_season_makes_the_show_and_the_season_once() {
    let Some(world) = World::create().await else { return };
    let library = world.library("SHOW").await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();

    let created = scanner::get_or_create_season(&mut conn, &mut outbox, library, "Show", 2024, 1).await.unwrap();
    assert_eq!(created.number, 1);
    assert_eq!(world.count("show_entity", &format!("id = '{}'", created.show_entity_id)).await, 1);
    // A season is nothing to look up or to search for: only the show raised something.
    assert_eq!(outbox.events().len(), 2);

    let mut second = Outbox::new();
    assert_eq!(scanner::get_or_create_season(&mut conn, &mut second, library, "Show", 2024, 1).await.unwrap(), created);
    assert!(second.is_empty());
    let season2 = scanner::get_or_create_season(&mut conn, &mut second, library, "Show", 2024, 2).await.unwrap();
    assert_eq!(season2.show_entity_id, created.show_entity_id);
    assert_eq!(world.count("season_entity", "true").await, 2);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn get_or_create_episode_creates_once_and_then_returns_the_existing_episode() {
    let Some(world) = World::create().await else { return };
    let library = world.library("SHOW").await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();

    let created = scanner::get_or_create_episode(&mut conn, &mut outbox, library, "Show", 2024, 1, 1).await.unwrap();
    assert_eq!(created.number, 1);
    let show = created.show_entity_id;
    assert_eq!(
        raised(&outbox),
        vec![
            format!("ShowFound {show}"),
            format!("SearchIndexRequested upsert Show {show}"),
            format!("EpisodeFound {}", created.id),
            format!("SearchIndexRequested upsert Episode {}", created.id),
        ]
    );

    let mut second = Outbox::new();
    let again = scanner::get_or_create_episode(&mut conn, &mut second, library, "Show", 2024, 1, 1).await.unwrap();
    assert_eq!(again, created);
    assert!(second.is_empty());
    assert_eq!(world.count("episode_entity", "true").await, 1);
    drop(conn);
    world.close().await;
}

/// A newly scanned episode puts a show the user was up to date with back in their list.
#[tokio::test]
async fn a_new_episode_revives_the_shows_continue_watching_entry() {
    let Some(world) = World::create().await else { return };
    let library = world.library("SHOW").await;
    let user = world.user("user-1").await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();
    let first = scanner::get_or_create_episode(&mut conn, &mut outbox, library, "Show", 2024, 1, 1).await.unwrap();
    let status = world.watch_status(user, "episode_entity_id", first.id, true).await;
    continue_watching::on_watch_status_changed(&mut conn, &status).await.unwrap();
    assert_eq!(world.continue_watching(user).await[0].episode_entity_id, None);

    // Finding the same episode again changes nothing.
    scanner::get_or_create_episode(&mut conn, &mut outbox, library, "Show", 2024, 1, 1).await.unwrap();
    assert_eq!(world.continue_watching(user).await[0].episode_entity_id, None);

    let second = scanner::get_or_create_episode(&mut conn, &mut outbox, library, "Show", 2024, 1, 2).await.unwrap();
    assert_eq!(world.continue_watching(user).await[0].episode_entity_id, Some(second.id));
    drop(conn);
    world.close().await;
}

/// Losing the episode race (an nfo and the media file at once) re-reads the winner, no events.
#[tokio::test]
async fn get_or_create_episode_lost_race_returns_the_winners_row_without_event() {
    let Some(world) = World::create().await else { return };
    let library = world.library("SHOW").await;
    let show = world.show(library, "Show", 2024).await;
    world.season(show, 1).await;

    let mut winner_tx = world.pool().begin().await.unwrap();
    let mut winner_outbox = Outbox::new();
    let winner =
        scanner::get_or_create_episode(&mut winner_tx, &mut winner_outbox, library, "Show", 2024, 1, 1).await.unwrap();

    let pool = world.pool().clone();
    let loser = tokio::spawn(async move {
        let mut tx = pool.begin().await.unwrap();
        let mut outbox = Outbox::new();
        let episode = scanner::get_or_create_episode(&mut tx, &mut outbox, library, "Show", 2024, 1, 1).await.unwrap();
        tx.commit().await.unwrap();
        (episode, outbox)
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    winner_tx.commit().await.unwrap();
    let (lost, loser_outbox) = loser.await.unwrap();

    assert_eq!(lost.id, winner.id);
    assert!(loser_outbox.is_empty());
    assert_eq!(raised(&winner_outbox)[0], format!("EpisodeFound {}", winner.id));
    assert_eq!(world.count("episode_entity", "true").await, 1);
    world.close().await;
}

// ===== People =====

#[tokio::test]
async fn find_person_prefers_the_librarys_own_artist() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MUSIC").await;
    world.person(None, "Victoria Justice").await;
    let own = world.person(Some(library), "Victoria Justice").await;
    let found = scanner::find_person(&mut *world.conn().await, library, "Victoria  JUSTICE").await.unwrap();
    assert_eq!(found.map(|person| person.id), Some(own));
    world.close().await;
}

#[tokio::test]
async fn find_person_falls_back_to_a_libraryless_person_without_creating_one() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MUSIC").await;
    let other_library = world.library("MUSIC").await;
    world.person(Some(other_library), "Elizabeth Gillies").await;
    let actor = world.person(None, "Elizabeth Gillies").await;
    // Several people of one name without a library: the oldest one is the one.
    world.person(None, "Elizabeth Gillies").await;
    let mut conn = world.conn().await;

    let found = scanner::find_person(&mut conn, library, "Elizabeth Gillies").await.unwrap().unwrap();
    assert_eq!(found.id, actor);
    assert_eq!(found.library_entity_id, None, "looking does not claim");
    assert_eq!(scanner::find_person(&mut conn, library, "Nobody").await.unwrap(), None);
    assert_eq!(world.count("person_entity", "true").await, 3);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn get_or_create_person_returns_the_existing_artist_regardless_of_case_and_spacing() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MUSIC").await;
    let existing = world.person(Some(library), "ABBA").await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();
    for name in ["ABBA", "  Abba "] {
        let found = scanner::get_or_create_person(&mut conn, &mut outbox, library, name, 0).await.unwrap();
        assert_eq!(found.id, existing, "{name:?}");
        assert_eq!(found.name, "ABBA");
    }
    assert!(outbox.is_empty());
    assert_eq!(world.count("person_entity", "true").await, 1);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn get_or_create_person_creates_a_new_artist() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MUSIC").await;
    let mut outbox = Outbox::new();
    let person =
        scanner::get_or_create_person(&mut *world.conn().await, &mut outbox, library, "The Beatles", 0).await.unwrap();
    assert_eq!(person.name, "The Beatles");
    assert_eq!(person.library_entity_id, Some(library));
    assert_eq!(person.birth_year, None);
    assert_eq!(
        raised(&outbox),
        vec![format!("PersonFound {}", person.id), format!("SearchIndexRequested upsert Person {}", person.id)]
    );
    world.close().await;
}

/// An actor made from a film's cast becomes this library's artist: one person, not two.
#[tokio::test]
async fn get_or_create_person_claims_a_libraryless_person() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MUSIC").await;
    let actor = world.person(None, "Lady Gaga").await;
    let mut outbox = Outbox::new();
    let person =
        scanner::get_or_create_person(&mut *world.conn().await, &mut outbox, library, "Lady Gaga", 0).await.unwrap();
    assert_eq!(person.id, actor);
    assert_eq!(person.library_entity_id, Some(library));
    assert!(person.date_updated > person.date_created);
    assert_eq!(raised(&outbox)[0], format!("PersonFound {actor}"));
    assert_eq!(world.count("person_entity", "true").await, 1);
    world.close().await;
}

#[tokio::test]
async fn the_birth_year_of_the_folder_seeds_a_new_artist_and_fills_a_missing_one_but_never_overrides() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MUSIC").await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();

    let created = scanner::get_or_create_person(&mut conn, &mut outbox, library, "Ariana Grande", 1993).await.unwrap();
    assert_eq!(created.birth_year, Some(1993));
    assert_eq!(outbox.events().len(), 2);

    // Already known with a year: the folder does not correct it.
    let mut quiet = Outbox::new();
    let kept = scanner::get_or_create_person(&mut conn, &mut quiet, library, "Ariana Grande", 1990).await.unwrap();
    assert_eq!(kept, created);

    let without = world.person(Some(library), "Dua Lipa").await;
    let filled = scanner::get_or_create_person(&mut conn, &mut quiet, library, "Dua Lipa", 1995).await.unwrap();
    assert_eq!((filled.id, filled.birth_year), (without, Some(1995)));
    assert!(quiet.is_empty(), "an artist that was already there is not looked up again");

    let claimed_id = world.person(None, "Selena Gomez").await;
    let claimed = scanner::get_or_create_person(&mut conn, &mut quiet, library, "Selena Gomez", 1992).await.unwrap();
    assert_eq!((claimed.id, claimed.birth_year), (claimed_id, Some(1992)));
    drop(conn);
    world.close().await;
}

// ===== Albums and tracks =====

#[tokio::test]
async fn get_or_create_album_creates_once_and_then_returns_the_existing_album() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MUSIC").await;
    let artist = world.person(Some(library), "The Beatles").await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();

    let created = scanner::get_or_create_album(&mut conn, &mut outbox, library, artist, "Abbey Road", 1969).await.unwrap();
    assert_eq!((created.name.as_str(), created.release_year), ("Abbey Road", 1969));
    assert_eq!((created.library_entity_id, created.person_entity_id), (library, artist));
    assert_eq!(
        raised(&outbox),
        vec![format!("AlbumFound {}", created.id), format!("SearchIndexRequested upsert Album {}", created.id)]
    );

    let mut second = Outbox::new();
    let again = scanner::get_or_create_album(&mut conn, &mut second, library, artist, "Abbey Road", 1969).await.unwrap();
    assert_eq!(again, created);
    assert!(second.is_empty());
    drop(conn);
    world.close().await;
}

/// A cover.jpg in a folder without "(YYYY)" must find the album its tracks made, whatever year
/// that album has.
#[tokio::test]
async fn get_or_create_album_matches_on_name_alone_when_the_directory_has_no_year() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MUSIC").await;
    let artist = world.person(Some(library), "Adele").await;
    let existing = world.album(library, artist, "19", 2008).await;
    world.album(library, artist, "19", 2019).await;
    let mut outbox = Outbox::new();
    let found =
        scanner::get_or_create_album(&mut *world.conn().await, &mut outbox, library, artist, "19", 0).await.unwrap();
    assert_eq!(found.id, existing, "the oldest of that name");
    assert!(outbox.is_empty());
    assert_eq!(world.count("album_entity", "true").await, 2);
    world.close().await;
}

#[tokio::test]
async fn get_or_create_album_separates_same_named_albums_when_directories_carry_a_year() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MUSIC").await;
    let artist = world.person(Some(library), "Artist").await;
    let from_2010 = world.album(library, artist, "Simple Folk Recording", 2010).await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();

    let found =
        scanner::get_or_create_album(&mut conn, &mut outbox, library, artist, "Simple Folk Recording", 2010).await.unwrap();
    assert_eq!(found.id, from_2010);
    assert!(outbox.is_empty());

    let from_2013 =
        scanner::get_or_create_album(&mut conn, &mut outbox, library, artist, "Simple Folk Recording", 2013).await.unwrap();
    assert_ne!(from_2013.id, from_2010);
    assert_eq!(from_2013.release_year, 2013);
    assert_eq!(raised(&outbox)[0], format!("AlbumFound {}", from_2013.id));
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn get_or_create_track_creates_once_and_then_returns_the_existing_track() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MUSIC").await;
    let artist = world.person(Some(library), "Artist").await;
    let album = world.album(library, artist, "Album", 2020).await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();

    let created = scanner::get_or_create_track(&mut conn, &mut outbox, artist, album, 1, 1).await.unwrap();
    assert_eq!((created.number, created.disc_number), (1, 1));
    // A track has nothing to look up; it only becomes searchable.
    assert_eq!(raised(&outbox), vec![format!("SearchIndexRequested upsert Track {}", created.id)]);

    let mut second = Outbox::new();
    assert_eq!(scanner::get_or_create_track(&mut conn, &mut second, artist, album, 1, 1).await.unwrap(), created);
    assert!(second.is_empty());

    let other_disc = scanner::get_or_create_track(&mut conn, &mut second, artist, album, 1, 2).await.unwrap();
    assert_ne!(other_disc.id, created.id);
    drop(conn);
    world.close().await;
}

// ===== Books =====

#[tokio::test]
async fn get_or_create_book_creates_once_and_then_returns_the_existing_book() {
    let Some(world) = World::create().await else { return };
    let library = world.library("BOOK").await;
    let author = world.person(None, "J.R.R. Tolkien").await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();

    let created = scanner::get_or_create_book(&mut conn, &mut outbox, library, author, "The Hobbit", 1937).await.unwrap();
    assert_eq!(created.name, "The Hobbit");
    assert_eq!((created.path_year, created.release_year), (1937, 1937));
    assert_eq!(created.person_entity_id, Some(author));
    assert_eq!(
        raised(&outbox),
        vec![format!("BookFound {}", created.id), format!("SearchIndexRequested upsert Book {}", created.id)]
    );

    let mut second = Outbox::new();
    let again = scanner::get_or_create_book(&mut conn, &mut second, library, author, "The Hobbit", 1937).await.unwrap();
    assert_eq!(again, created);
    assert!(second.is_empty());
    drop(conn);
    world.close().await;
}

/// A folder without a year finds the book whatever year its row has: the epub and the audiobook
/// folder of one book must not become two books.
#[tokio::test]
async fn get_or_create_book_matches_on_name_alone_when_the_directory_has_no_year() {
    let Some(world) = World::create().await else { return };
    let library = world.library("BOOK").await;
    let author = world.person(None, "J.R.R. Tolkien").await;
    let existing = world.book(library, Some(author), "The Hobbit", 1937).await;
    let mut outbox = Outbox::new();
    let found =
        scanner::get_or_create_book(&mut *world.conn().await, &mut outbox, library, author, "The Hobbit", 0).await.unwrap();
    assert_eq!(found.id, existing);
    assert!(outbox.is_empty());
    assert_eq!(world.count("book_entity", "true").await, 1);
    world.close().await;
}

/// The user added "(1937)" to the folder of a book that was already there: the same book.
#[tokio::test]
async fn get_or_create_book_adopts_the_year_less_row_when_the_path_gains_a_year() {
    let Some(world) = World::create().await else { return };
    let library = world.library("BOOK").await;
    let author = world.person(None, "J.R.R. Tolkien").await;
    let existing = world.book(library, Some(author), "The Hobbit", 0).await;
    let mut outbox = Outbox::new();
    let adopted = scanner::get_or_create_book(&mut *world.conn().await, &mut outbox, library, author, "The Hobbit", 1937)
        .await
        .unwrap();
    assert_eq!(adopted.id, existing);
    assert_eq!((adopted.path_year, adopted.release_year), (1937, 1937));
    assert!(outbox.is_empty());
    assert_eq!(world.book_row(existing).await, adopted);
    assert_eq!(world.count("book_entity", "true").await, 1);
    world.close().await;
}

/// The second book sharing a "Series - " prefix pulls the first one into the series too.
#[tokio::test]
async fn a_new_book_runs_the_series_prefix_heuristic_for_its_author() {
    let Some(world) = World::create().await else { return };
    let library = world.library("BOOK").await;
    let author = world.person(None, "Author").await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();
    let first = scanner::get_or_create_book(&mut conn, &mut outbox, library, author, "Saga - Eerste deel", 0).await.unwrap();
    assert_eq!(first.series_entity_id, None);

    let second = scanner::get_or_create_book(&mut conn, &mut outbox, library, author, "Saga - Tweede deel", 0).await.unwrap();
    let series = second.series_entity_id.expect("the returned row already carries its series");
    assert_eq!(second.title.as_deref(), Some("Tweede deel"));
    let first = world.book_row(first.id).await;
    assert_eq!(first.series_entity_id, Some(series));
    assert_eq!(first.title.as_deref(), Some("Eerste deel"));
    assert_eq!(world.count("series_entity", "name = 'Saga'").await, 1);
    drop(conn);
    world.close().await;
}

async fn released(world: &World, book: Uuid, source_uri: &str, year: i32) {
    let metadata = world.metadata("book_entity_id", book, None, Some(source_uri)).await;
    sqlx::query("update metadata_entity set released = make_date($2, 1, 1) where id = $1")
        .bind(metadata)
        .bind(year)
        .execute(world.pool())
        .await
        .unwrap();
}

async fn book_with_years(world: &World, path_year: i32, release_year: i32) -> ister_db::rows::Book {
    let library = world.library("BOOK").await;
    let author = world.person(None, "Author").await;
    let book = world.book(library, Some(author), "Book", path_year).await;
    sqlx::query("update book_entity set release_year = $2 where id = $1")
        .bind(book)
        .bind(release_year)
        .execute(world.pool())
        .await
        .unwrap();
    world.book_row(book).await
}

#[tokio::test]
async fn refresh_book_release_year_the_path_year_always_wins() {
    let Some(world) = World::create().await else { return };
    let mut book = book_with_years(&world, 2004, 2011).await;
    released(&world, book.id, "openlibrary://works/OL1W", 1999).await;
    scanner::refresh_book_release_year(&mut *world.conn().await, &mut book).await.unwrap();
    assert_eq!(book.release_year, 2004);
    assert_eq!(world.book_row(book.id).await, book);
    world.close().await;
}

#[tokio::test]
async fn refresh_book_release_year_prefers_the_open_library_row_over_local_rows() {
    let Some(world) = World::create().await else { return };
    let mut book = book_with_years(&world, 0, 2011).await;
    released(&world, book.id, "file:///books/x.nfo", 2001).await;
    released(&world, book.id, "openlibrary://works/OL1W", 2004).await;
    scanner::refresh_book_release_year(&mut *world.conn().await, &mut book).await.unwrap();
    assert_eq!(book.release_year, 2004);
    assert_eq!(world.book_row(book.id).await, book);
    world.close().await;
}

/// Open Library often matches a translation; Wikidata has the year of the original.
#[tokio::test]
async fn refresh_book_release_year_prefers_wikidata_over_open_library() {
    let Some(world) = World::create().await else { return };
    let mut book = book_with_years(&world, 0, 0).await;
    released(&world, book.id, "openlibrary://works/OL1W", 1990).await;
    released(&world, book.id, "wikidata://Q1", 2004).await;
    scanner::refresh_book_release_year(&mut *world.conn().await, &mut book).await.unwrap();
    assert_eq!(book.release_year, 2004);
    world.close().await;
}

#[tokio::test]
async fn refresh_book_release_year_falls_back_to_the_earliest_local_year() {
    let Some(world) = World::create().await else { return };
    let mut book = book_with_years(&world, 0, 0).await;
    released(&world, book.id, "file:///books/x.nfo", 2011).await;
    released(&world, book.id, "file:///books/x.epub", 2008).await;
    scanner::refresh_book_release_year(&mut *world.conn().await, &mut book).await.unwrap();
    assert_eq!(book.release_year, 2008);
    world.close().await;
}

#[tokio::test]
async fn refresh_book_release_year_leaves_the_book_alone_without_any_year_source() {
    let Some(world) = World::create().await else { return };
    let mut book = book_with_years(&world, 0, 2010).await;
    let before = book.clone();
    world.metadata("book_entity_id", book.id, Some("No date"), Some("file:///books/x.nfo")).await;
    scanner::refresh_book_release_year(&mut *world.conn().await, &mut book).await.unwrap();
    assert_eq!(book, before);
    assert_eq!(world.book_row(book.id).await, before);
    world.close().await;
}

#[tokio::test]
async fn get_or_create_chapter_creates_once_and_revives_the_book_for_a_listener() {
    let Some(world) = World::create().await else { return };
    let library = world.library("BOOK").await;
    let user = world.user("user-1").await;
    let author = world.person(None, "Author").await;
    let book = world.book(library, Some(author), "Book", 0).await;
    let mut conn = world.conn().await;

    let first = scanner::get_or_create_chapter(&mut conn, author, book, 1).await.unwrap();
    assert_eq!((first.number, first.book_entity_id, first.person_entity_id), (1, book, author));
    assert_eq!(scanner::get_or_create_chapter(&mut conn, author, book, 1).await.unwrap(), first);
    assert_eq!(world.count("chapter_entity", "true").await, 1);

    let status = world.watch_status(user, "chapter_entity_id", first.id, true).await;
    continue_watching::on_watch_status_changed(&mut conn, &status).await.unwrap();
    assert_eq!(world.continue_watching(user).await[0].chapter_entity_id, None);

    let second = scanner::get_or_create_chapter(&mut conn, author, book, 2).await.unwrap();
    assert_eq!(world.continue_watching(user).await[0].chapter_entity_id, Some(second.id));
    drop(conn);
    world.close().await;
}

// ===== Comics =====

#[tokio::test]
async fn get_or_create_comic_series_creates_and_fires_the_worker_event_once() {
    let Some(world) = World::create().await else { return };
    let library = world.library("COMIC").await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();

    let created = scanner::get_or_create_comic_series(&mut conn, &mut outbox, library, "Attack on Titan", 2009).await.unwrap();
    assert_eq!((created.name.as_str(), created.start_year), ("Attack on Titan", 2009));
    assert_eq!(created.person_entity_id, None);
    // A series is not searchable by itself: only the worker hears of it.
    assert_eq!(raised(&outbox), vec![format!("ComicSeriesFound {}", created.id)]);

    let mut second = Outbox::new();
    let again = scanner::get_or_create_comic_series(&mut conn, &mut second, library, "Attack on Titan", 2009).await.unwrap();
    assert_eq!(again, created);
    assert!(second.is_empty());
    drop(conn);
    world.close().await;
}

/// The consumer that loses the insert race re-reads the winner's row and fires no event.
#[tokio::test]
async fn get_or_create_comic_series_lost_race_returns_the_winners_row_without_event() {
    let Some(world) = World::create().await else { return };
    let library = world.library("COMIC").await;

    let mut winner_tx = world.pool().begin().await.unwrap();
    let mut winner_outbox = Outbox::new();
    let winner = scanner::get_or_create_comic_series(&mut winner_tx, &mut winner_outbox, library, "Attack on Titan", 2009)
        .await
        .unwrap();
    let pool = world.pool().clone();
    let loser = tokio::spawn(async move {
        let mut tx = pool.begin().await.unwrap();
        let mut outbox = Outbox::new();
        let series =
            scanner::get_or_create_comic_series(&mut tx, &mut outbox, library, "Attack on Titan", 2009).await.unwrap();
        tx.commit().await.unwrap();
        (series, outbox)
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    winner_tx.commit().await.unwrap();
    let (lost, loser_outbox) = loser.await.unwrap();

    assert_eq!(lost.id, winner.id);
    assert!(loser_outbox.is_empty());
    assert_eq!(winner_outbox.events().len(), 1);
    assert_eq!(world.count("series_entity", "true").await, 1);
    world.close().await;
}

/// A comic volume has no author and never fires BOOK_FOUND (Open Library is for books). The
/// pdf, cbz and epub of one volume share the name and arrive at one row.
#[tokio::test]
async fn get_or_create_comic_volume_creates_an_authorless_volume_once() {
    let Some(world) = World::create().await else { return };
    let library = world.library("COMIC").await;
    let user = world.user("user-1").await;
    let series = world.series(library, None, "Attack on Titan").await;
    let earlier = world.comic_volume(library, series, "attackontitan_vol26", Some(26.0)).await;
    let status = world.watch_status_at(user, "book_entity_id", earlier, true, 0, Some(1.0)).await;
    let mut conn = world.conn().await;
    continue_watching::on_watch_status_changed(&mut conn, &status).await.unwrap();
    assert_eq!(world.continue_watching(user).await[0].book_entity_id, None);
    let mut outbox = Outbox::new();

    let created = scanner::get_or_create_comic_volume(
        &mut conn,
        &mut outbox,
        library,
        series,
        "attackontitan_vol27",
        0,
        Some(27.0),
        Some("Volume 27"),
    )
    .await
    .unwrap();
    assert_eq!(created.person_entity_id, None);
    assert_eq!(created.series_entity_id, Some(series));
    assert_eq!(created.series_index, Some(27.0));
    assert_eq!(created.title.as_deref(), Some("Volume 27"));
    assert_eq!(raised(&outbox), vec![format!("SearchIndexRequested upsert Book {}", created.id)]);
    // A new volume puts the series the user had finished back in their list.
    assert_eq!(world.continue_watching(user).await[0].book_entity_id, Some(created.id));

    let mut second = Outbox::new();
    let again = scanner::get_or_create_comic_volume(
        &mut conn,
        &mut second,
        library,
        series,
        "attackontitan_vol27",
        0,
        Some(27.0),
        Some("Volume 27"),
    )
    .await
    .unwrap();
    assert_eq!(again, created);
    assert!(second.is_empty());
    assert_eq!(world.count("book_entity", "true").await, 2);
    drop(conn);
    world.close().await;
}

/// The consumer that loses the volume insert race re-reads the winner's row, no side effects.
#[tokio::test]
async fn get_or_create_comic_volume_lost_race_returns_the_winners_row_without_side_effects() {
    let Some(world) = World::create().await else { return };
    let library = world.library("COMIC").await;
    let series = world.series(library, None, "Attack on Titan").await;

    let mut winner_tx = world.pool().begin().await.unwrap();
    let mut winner_outbox = Outbox::new();
    let winner = scanner::get_or_create_comic_volume(
        &mut winner_tx,
        &mut winner_outbox,
        library,
        series,
        "attackontitan_vol27",
        0,
        Some(27.0),
        Some("Volume 27"),
    )
    .await
    .unwrap();
    let pool = world.pool().clone();
    let loser = tokio::spawn(async move {
        let mut tx = pool.begin().await.unwrap();
        let mut outbox = Outbox::new();
        let volume = scanner::get_or_create_comic_volume(
            &mut tx,
            &mut outbox,
            library,
            series,
            "attackontitan_vol27",
            0,
            Some(27.0),
            Some("Volume 27"),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        (volume, outbox)
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    winner_tx.commit().await.unwrap();
    let (lost, loser_outbox) = loser.await.unwrap();

    assert_eq!(lost.id, winner.id);
    assert!(loser_outbox.is_empty());
    assert_eq!(winner_outbox.events().len(), 1);
    assert_eq!(world.count("book_entity", "true").await, 1);
    world.close().await;
}

// ===== Games =====

#[tokio::test]
async fn get_or_create_game_creates_once_with_the_platforms_natural_form_when_none_is_known() {
    let Some(world) = World::create().await else { return };
    let library = world.library("GAME").await;
    let mut conn = world.conn().await;
    let mut outbox = Outbox::new();

    let created =
        scanner::get_or_create_game(&mut conn, &mut outbox, library, GamePlatform::Ps3, "Journey", 2012, None).await.unwrap();
    assert_eq!((created.name.as_str(), created.platform.as_str()), ("Journey", "PS3"));
    assert_eq!(created.form, GameForm::default_of(GamePlatform::Ps3).as_str());
    assert_eq!(
        raised(&outbox),
        vec![format!("GameFound {}", created.id), format!("SearchIndexRequested upsert Game {}", created.id)]
    );

    // The form is no part of what a game is: the same game is found whatever form is passed.
    let mut second = Outbox::new();
    let again = scanner::get_or_create_game(
        &mut conn,
        &mut second,
        library,
        GamePlatform::Ps3,
        "Journey",
        2012,
        Some(GameForm::Rom),
    )
    .await
    .unwrap();
    assert_eq!(again, created);
    assert!(second.is_empty());

    let rom = scanner::get_or_create_game(
        &mut conn,
        &mut second,
        library,
        GamePlatform::Snes,
        "Journey",
        2012,
        Some(GameForm::Rom),
    )
    .await
    .unwrap();
    assert_ne!(rom.id, created.id, "another platform is another game");
    assert_eq!(rom.form, "ROM");
    drop(conn);
    world.close().await;
}
