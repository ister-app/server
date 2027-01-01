//! Finds the row a path stands for, and makes it when the scan sees it for the first time.
//!
//! Several consumers scan one directory at the same time. Where they are known to meet on the
//! same new row (a show, its seasons and episodes, a comic series and its volumes) the insert
//! ignores a row that is already there, and only the one that really inserted raises the
//! events. Everywhere else the loser fails on the unique constraint and its message is retried.

use chrono::{Datelike, Utc};
use ister_db::rows::{Album, Book, Chapter, Episode, Game, Movie, Person, Season, Series, Show, Track};
use ister_wire::enums::SearchEntityType;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::book_series;
use crate::continue_watching;
use crate::enums::{GameForm, GamePlatform};
use crate::error::{DomainError, Result};
use crate::events::Outbox;
use crate::text::normalize_person_name;

fn select(columns: &str, rest: &str) -> sqlx::AssertSqlSafe<String> {
    ister_db::sql(format!("select {columns} from {rest}"))
}

pub async fn get_or_create_movie(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    library_id: Uuid,
    name: &str,
    release_year: i32,
) -> sqlx::Result<Movie> {
    let existing: Option<Movie> = sqlx::query_as(select(
        Movie::COLUMNS,
        "movie_entity where library_entity_id = $1 and name = $2 and release_year = $3",
    ))
    .bind(library_id)
    .bind(name)
    .bind(release_year)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(movie) = existing {
        return Ok(movie);
    }
    // A title that was folded into its TMDB twin has no row of its own any more, but its files
    // still carry "Name (year)" in their path and point at the twin. Without this a rescan
    // would make the duplicate again on every pass.
    let columns: String = Movie::COLUMNS.split(", ").map(|column| format!("mv.{column}")).collect::<Vec<_>>().join(", ");
    let merged: Option<Movie> = sqlx::query_as(ister_db::sql(format!(
        "select {columns} from media_file_entity mf join movie_entity mv on mv.id = mf.movie_entity_id
         where mv.library_entity_id = $1 and position($2 in mf.path) > 0
         limit 1"
    )))
    .bind(library_id)
    .bind(format!("{name} ({release_year})"))
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(movie) = merged {
        return Ok(movie);
    }
    let movie: Movie = sqlx::query_as(ister_db::sql(format!(
        "insert into movie_entity (id, date_created, date_updated, library_entity_id, name, release_year)
         values ($1, $2, $2, $3, $4, $5) returning {}",
        Movie::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(library_id)
    .bind(name)
    .bind(release_year)
    .fetch_one(conn)
    .await?;
    outbox.movie_found(movie.id);
    Ok(movie)
}

async fn find_show(conn: &mut PgConnection, library_id: Uuid, name: &str, release_year: i32) -> sqlx::Result<Option<Show>> {
    sqlx::query_as(select(
        Show::COLUMNS,
        "show_entity where library_entity_id = $1 and name = $2 and release_year = $3",
    ))
    .bind(library_id)
    .bind(name)
    .bind(release_year)
    .fetch_optional(conn)
    .await
}

pub async fn get_or_create_show(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    library_id: Uuid,
    name: &str,
    release_year: i32,
) -> Result<Show> {
    if let Some(show) = find_show(conn, library_id, name, release_year).await? {
        return Ok(show);
    }
    // An episode file, its nfo and tvshow.nfo are scanned by parallel consumers. With show,
    // season and episode each racing, a message could lose a different race on every retry and
    // end up dead-lettered, after which the episode's file was never indexed.
    let inserted = sqlx::query(
        "insert into show_entity (id, date_created, date_updated, library_entity_id, name, release_year)
         values ($1, now(), now(), $2, $3, $4)
         on conflict (library_entity_id, name, release_year) do nothing",
    )
    .bind(Uuid::new_v4())
    .bind(library_id)
    .bind(name)
    .bind(release_year)
    .execute(&mut *conn)
    .await?
    .rows_affected()
        == 1;
    let show = find_show(conn, library_id, name, release_year)
        .await?
        .ok_or_else(|| DomainError::State(format!("Show vanished right after upsert: {name} ({release_year})")))?;
    if inserted {
        outbox.show_found(show.id);
    }
    Ok(show)
}

async fn find_season(conn: &mut PgConnection, show_id: Uuid, number: i32) -> sqlx::Result<Option<Season>> {
    sqlx::query_as(select(Season::COLUMNS, "season_entity where show_entity_id = $1 and number = $2"))
        .bind(show_id)
        .bind(number)
        .fetch_optional(conn)
        .await
}

pub async fn get_or_create_season(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    library_id: Uuid,
    show_name: &str,
    release_year: i32,
    season_number: i32,
) -> Result<Season> {
    let show = get_or_create_show(conn, outbox, library_id, show_name, release_year).await?;
    if let Some(season) = find_season(conn, show.id, season_number).await? {
        return Ok(season);
    }
    sqlx::query(
        "insert into season_entity (id, date_created, date_updated, show_entity_id, number)
         values ($1, now(), now(), $2, $3)
         on conflict (show_entity_id, number) do nothing",
    )
    .bind(Uuid::new_v4())
    .bind(show.id)
    .bind(season_number)
    .execute(&mut *conn)
    .await?;
    find_season(conn, show.id, season_number).await?.ok_or_else(|| {
        DomainError::State(format!("Season vanished right after upsert: {show_name} season {season_number}"))
    })
}

async fn find_episode(conn: &mut PgConnection, show_id: Uuid, season_id: Uuid, number: i32) -> sqlx::Result<Option<Episode>> {
    sqlx::query_as(select(
        Episode::COLUMNS,
        "episode_entity where show_entity_id = $1 and season_entity_id = $2 and number = $3",
    ))
    .bind(show_id)
    .bind(season_id)
    .bind(number)
    .fetch_optional(conn)
    .await
}

pub async fn get_or_create_episode(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    library_id: Uuid,
    show_name: &str,
    release_year: i32,
    season_number: i32,
    episode_number: i32,
) -> Result<Episode> {
    let season = get_or_create_season(conn, outbox, library_id, show_name, release_year, season_number).await?;
    let show_id = season.show_entity_id;
    if let Some(episode) = find_episode(conn, show_id, season.id, episode_number).await? {
        return Ok(episode);
    }
    let inserted = sqlx::query(
        "insert into episode_entity (id, date_created, date_updated, show_entity_id, season_entity_id, number)
         values ($1, now(), now(), $2, $3, $4)
         on conflict (show_entity_id, season_entity_id, number) do nothing",
    )
    .bind(Uuid::new_v4())
    .bind(show_id)
    .bind(season.id)
    .bind(episode_number)
    .execute(&mut *conn)
    .await?
    .rows_affected()
        == 1;
    let episode = find_episode(conn, show_id, season.id, episode_number).await?.ok_or_else(|| {
        DomainError::State(format!(
            "Episode vanished right after upsert: {show_name} s{season_number}e{episode_number}"
        ))
    })?;
    if inserted {
        outbox.episode_found(episode.id);
        // A new episode of a show someone had watched to the end puts that show back in their
        // continue-watching list at once, not only after the nightly rebuild.
        continue_watching::recompute_for_show(conn, show_id).await?;
    }
    Ok(episode)
}

async fn find_library_person(conn: &mut PgConnection, library_id: Uuid, normalized: &str) -> sqlx::Result<Option<Person>> {
    sqlx::query_as(select(
        Person::COLUMNS,
        "person_entity where library_entity_id = $1 and name_normalized = $2 order by date_created asc limit 1",
    ))
    .bind(library_id)
    .bind(normalized)
    .fetch_optional(conn)
    .await
}

async fn find_libraryless_person(conn: &mut PgConnection, normalized: &str) -> sqlx::Result<Option<Person>> {
    sqlx::query_as(select(
        Person::COLUMNS,
        "person_entity where name_normalized = $1 and library_entity_id is null order by date_created asc limit 1",
    ))
    .bind(normalized)
    .fetch_optional(conn)
    .await
}

/// The person with this name in the library; made, or taken over, when there is none.
///
/// The lookup is on the normalized name, so "ABBA" on one album and "Abba" on the next are one
/// artist; the stored name keeps the spelling that was seen first. A person without a library
/// (made from the cast of a film) with the same name is claimed for this library, so a band
/// named like an actor is merged with them: an accepted trade-off.
///
/// `birth_year` is the "(YYYY)" at the end of the artist's folder; zero or less is unknown,
/// and MusicBrainz then fills it in. The birth year is what links a music artist to the same
/// person as an actor.
pub async fn get_or_create_person(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    library_id: Uuid,
    name: &str,
    birth_year: i32,
) -> sqlx::Result<Person> {
    let year = (birth_year > 0).then_some(birth_year);
    let normalized = normalize_person_name(name);
    if let Some(existing) = find_library_person(conn, library_id, &normalized).await? {
        return match year {
            Some(year) if existing.birth_year.is_none() => {
                sqlx::query_as(ister_db::sql(format!(
                    "update person_entity set birth_year = $2, date_updated = $3 where id = $1 returning {}",
                    Person::COLUMNS
                )))
                .bind(existing.id)
                .bind(year)
                .bind(Utc::now())
                .fetch_one(conn)
                .await
            }
            _ => Ok(existing),
        };
    }
    let person: Person = match find_libraryless_person(conn, &normalized).await? {
        Some(unclaimed) => {
            sqlx::query_as(ister_db::sql(format!(
                "update person_entity set library_entity_id = $2, birth_year = coalesce(birth_year, $3),
                   date_updated = $4
                 where id = $1 returning {}",
                Person::COLUMNS
            )))
            .bind(unclaimed.id)
            .bind(library_id)
            .bind(year)
            .bind(Utc::now())
            .fetch_one(&mut *conn)
            .await?
        }
        None => {
            sqlx::query_as(ister_db::sql(format!(
                "insert into person_entity (id, date_created, date_updated, library_entity_id, name, birth_year)
                 values ($1, $2, $2, $3, $4, $5) returning {}",
                Person::COLUMNS
            )))
            .bind(Uuid::new_v4())
            .bind(Utc::now())
            .bind(library_id)
            .bind(name)
            .bind(year)
            .fetch_one(&mut *conn)
            .await?
        }
    };
    outbox.person_found(person.id);
    Ok(person)
}

/// The person [`get_or_create_person`] would return for this name, without making one: the
/// library's own artist, else a person without a library.
pub async fn find_person(conn: &mut PgConnection, library_id: Uuid, name: &str) -> sqlx::Result<Option<Person>> {
    let normalized = normalize_person_name(name);
    match find_library_person(conn, library_id, &normalized).await? {
        Some(person) => Ok(Some(person)),
        None => find_libraryless_person(conn, &normalized).await,
    }
}

/// The album of this artist with this name and year.
///
/// Both come from the album's folder, and the audio, image and nfo scanners derive them the
/// same way: that is what lets a cover.jpg find the album its sibling tracks created. A folder
/// only carries a year when it ends in "(YYYY)"; without one `release_year` is 0 and the name
/// alone identifies the album, so two albums of one name by one artist in folders without a
/// year are one album.
pub async fn get_or_create_album(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    library_id: Uuid,
    person_id: Uuid,
    name: &str,
    release_year: i32,
) -> sqlx::Result<Album> {
    let existing: Option<Album> = if release_year > 0 {
        sqlx::query_as(select(
            Album::COLUMNS,
            "album_entity where person_entity_id = $1 and name = $2 and release_year = $3",
        ))
        .bind(person_id)
        .bind(name)
        .bind(release_year)
        .fetch_optional(&mut *conn)
        .await?
    } else {
        sqlx::query_as(select(
            Album::COLUMNS,
            "album_entity where person_entity_id = $1 and name = $2 order by date_created asc limit 1",
        ))
        .bind(person_id)
        .bind(name)
        .fetch_optional(&mut *conn)
        .await?
    };
    if let Some(album) = existing {
        return Ok(album);
    }
    let album: Album = sqlx::query_as(ister_db::sql(format!(
        "insert into album_entity (id, date_created, date_updated, library_entity_id, person_entity_id, name, release_year)
         values ($1, $2, $2, $3, $4, $5, $6) returning {}",
        Album::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(library_id)
    .bind(person_id)
    .bind(name)
    .bind(release_year)
    .fetch_one(conn)
    .await?;
    outbox.album_found(album.id);
    Ok(album)
}

pub async fn get_or_create_track(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    person_id: Uuid,
    album_id: Uuid,
    track_number: i32,
    disc_number: i32,
) -> sqlx::Result<Track> {
    let existing: Option<Track> = sqlx::query_as(select(
        Track::COLUMNS,
        "track_entity where album_entity_id = $1 and number = $2 and disc_number = $3",
    ))
    .bind(album_id)
    .bind(track_number)
    .bind(disc_number)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(track) = existing {
        return Ok(track);
    }
    let track: Track = sqlx::query_as(ister_db::sql(format!(
        "insert into track_entity (id, date_created, date_updated, person_entity_id, album_entity_id, number, disc_number)
         values ($1, $2, $2, $3, $4, $5, $6) returning {}",
        Track::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(person_id)
    .bind(album_id)
    .bind(track_number)
    .bind(disc_number)
    .fetch_one(conn)
    .await?;
    outbox.search_index(SearchEntityType::Track, track.id);
    Ok(track)
}

async fn find_book(conn: &mut PgConnection, person_id: Uuid, name: &str, path_year: i32) -> sqlx::Result<Option<Book>> {
    sqlx::query_as(select(
        Book::COLUMNS,
        "book_entity where person_entity_id = $1 and name = $2 and path_year = $3",
    ))
    .bind(person_id)
    .bind(name)
    .bind(path_year)
    .fetch_optional(conn)
    .await
}

/// The book of this author with this name and "(YYYY)" year.
///
/// When the path carries a year but only a row without one exists, that row is adopted: the
/// user added "(YYYY)" to an existing book's folder. The name comes from the epub's file name
/// or the book's folder, so the epub, the audiobook folder and a karaoke epub of one book all
/// arrive at one row. Identity is `path_year`, never the displayed `release_year`, so that
/// enrichment can correct the displayed year without breaking the match on a rescan. A
/// `path_year` of 0 is unknown, and then the name alone identifies the book.
pub async fn get_or_create_book(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    library_id: Uuid,
    person_id: Uuid,
    name: &str,
    path_year: i32,
) -> sqlx::Result<Book> {
    let existing: Option<Book> = if path_year > 0 {
        find_book(conn, person_id, name, path_year).await?
    } else {
        sqlx::query_as(select(
            Book::COLUMNS,
            "book_entity where person_entity_id = $1 and name = $2 order by date_created asc limit 1",
        ))
        .bind(person_id)
        .bind(name)
        .fetch_optional(&mut *conn)
        .await?
    };
    if let Some(book) = existing {
        return Ok(book);
    }
    if path_year > 0 {
        // At most one row without a year exists, and a really different book of the same name
        // has a row with its own year and is not touched.
        if let Some(yearless) = find_book(conn, person_id, name, 0).await? {
            let mut book: Book = sqlx::query_as(ister_db::sql(format!(
                "update book_entity set path_year = $2, date_updated = $3 where id = $1 returning {}",
                Book::COLUMNS
            )))
            .bind(yearless.id)
            .bind(path_year)
            .bind(Utc::now())
            .fetch_one(&mut *conn)
            .await?;
            refresh_book_release_year(conn, &mut book).await?;
            return Ok(book);
        }
    }
    let book: Book = sqlx::query_as(ister_db::sql(format!(
        "insert into book_entity
           (id, date_created, date_updated, library_entity_id, person_entity_id, name, path_year, release_year)
         values ($1, $2, $2, $3, $4, $5, $6, $6) returning {}",
        Book::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(library_id)
    .bind(person_id)
    .bind(name)
    .bind(path_year)
    .fetch_one(&mut *conn)
    .await?;
    outbox.book_found(book.id);
    // The second book sharing a "Series - " prefix pulls the first one into the series too.
    book_series::apply_prefix_heuristic(conn, outbox, person_id).await?;
    // The heuristic may just have given this very book its series and title.
    sqlx::query_as(select(Book::COLUMNS, "book_entity where id = $1")).bind(book.id).fetch_one(conn).await
}

/// Recomputes the displayed (and sorted on) `release_year`. A "(YYYY)" in the path is what the
/// user meant and always wins; otherwise the Wikidata year (the original edition: Open Library
/// often matches a translation and reports its year); otherwise the Open Library year;
/// otherwise the earliest year of the local metadata. Called whenever a metadata row is written
/// for the book.
pub async fn refresh_book_release_year(conn: &mut PgConnection, book: &mut Book) -> sqlx::Result<()> {
    let year = if book.path_year > 0 { book.path_year } else { best_metadata_year(conn, book.id).await? };
    if year > 0 && year != book.release_year {
        let updated: chrono::DateTime<Utc> =
            sqlx::query_scalar("update book_entity set release_year = $2, date_updated = $3 where id = $1 returning date_updated")
                .bind(book.id)
                .bind(year)
                .bind(Utc::now())
                .fetch_one(conn)
                .await?;
        book.release_year = year;
        book.date_updated = updated;
    }
    Ok(())
}

async fn best_metadata_year(conn: &mut PgConnection, book_id: Uuid) -> sqlx::Result<i32> {
    let rows: Vec<(Option<String>, chrono::NaiveDate)> = sqlx::query_as(
        "select source_uri, released from metadata_entity where book_entity_id = $1 and released is not null",
    )
    .bind(book_id)
    .fetch_all(conn)
    .await?;
    let dated: Vec<(Option<String>, i32)> =
        rows.into_iter().map(|(uri, released)| (uri, released.year())).filter(|(_, year)| *year > 0).collect();
    let from_source = |prefix: &str| {
        dated
            .iter()
            .filter(|(uri, _)| uri.as_deref().is_some_and(|uri| uri.starts_with(prefix)))
            .map(|(_, year)| *year)
            .min()
    };
    Ok(from_source("wikidata://")
        .or_else(|| from_source("openlibrary://"))
        .or_else(|| dated.iter().map(|(_, year)| *year).min())
        .unwrap_or(0))
}

async fn find_comic_series(conn: &mut PgConnection, library_id: Uuid, name: &str, start_year: i32) -> sqlx::Result<Option<Series>> {
    sqlx::query_as(select(
        Series::COLUMNS,
        "series_entity where library_entity_id = $1 and name = $2 and start_year = $3",
    ))
    .bind(library_id)
    .bind(name)
    .bind(start_year)
    .fetch_optional(conn)
    .await
}

/// A comic series, from a series folder of a comic library. It has no author: its identity is
/// the library plus the folder's name and "(YYYY)" year. The worker enriches a new one.
pub async fn get_or_create_comic_series(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    library_id: Uuid,
    name: &str,
    start_year: i32,
) -> Result<Series> {
    if let Some(series) = find_comic_series(conn, library_id, name, start_year).await? {
        return Ok(series);
    }
    // Parallel consumers scanning one series folder race on the series' identity. The loser
    // reads the winner's row; only the winner raises the event.
    let inserted = sqlx::query(
        "insert into series_entity (id, date_created, date_updated, library_entity_id, name, start_year)
         values ($1, now(), now(), $2, $3, $4)
         on conflict (library_entity_id, name, start_year) where person_entity_id is null do nothing",
    )
    .bind(Uuid::new_v4())
    .bind(library_id)
    .bind(name)
    .bind(start_year)
    .execute(&mut *conn)
    .await?
    .rows_affected()
        == 1;
    let series = find_comic_series(conn, library_id, name, start_year).await?.ok_or_else(|| {
        DomainError::State(format!("Comic series vanished right after upsert: {name} ({start_year})"))
    })?;
    if inserted {
        outbox.comic_series_found(series.id);
    }
    Ok(series)
}

async fn find_comic_volume(conn: &mut PgConnection, series_id: Uuid, name: &str, path_year: i32) -> sqlx::Result<Option<Book>> {
    sqlx::query_as(select(
        Book::COLUMNS,
        "book_entity where series_entity_id = $1 and name = $2 and path_year = $3",
    ))
    .bind(series_id)
    .bind(name)
    .bind(path_year)
    .fetch_optional(conn)
    .await
}

/// A comic volume: a book without an author, within its series. Kept apart from
/// [`get_or_create_book`], which asks Open Library (wrong for comics) and runs the series-prefix
/// heuristic. Several formats of one volume (pdf/cbz/epub of one base name) arrive at one row
/// through the name.
#[allow(clippy::too_many_arguments)]
pub async fn get_or_create_comic_volume(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    library_id: Uuid,
    series_id: Uuid,
    volume_name: &str,
    path_year: i32,
    series_index: Option<f64>,
    title: Option<&str>,
) -> Result<Book> {
    if let Some(volume) = find_comic_volume(conn, series_id, volume_name, path_year).await? {
        return Ok(volume);
    }
    // The formats of one volume are scanned by parallel consumers racing on its identity.
    let inserted = sqlx::query(
        "insert into book_entity (id, date_created, date_updated, library_entity_id, series_entity_id,
                                  name, title, series_index, path_year, release_year)
         values ($1, now(), now(), $2, $3, $4, $5, $6, $7, $7)
         on conflict (series_entity_id, name, path_year) where person_entity_id is null do nothing",
    )
    .bind(Uuid::new_v4())
    .bind(library_id)
    .bind(series_id)
    .bind(volume_name)
    .bind(title)
    .bind(series_index)
    .bind(path_year)
    .execute(&mut *conn)
    .await?
    .rows_affected()
        == 1;
    let volume = find_comic_volume(conn, series_id, volume_name, path_year).await?.ok_or_else(|| {
        DomainError::State(format!("Comic volume vanished right after upsert: {volume_name} ({path_year})"))
    })?;
    if inserted {
        outbox.search_index(SearchEntityType::Book, volume.id);
        // A new volume puts a finished series back in continue-watching.
        continue_watching::recompute_for_comic_series(conn, series_id).await?;
    }
    Ok(volume)
}

/// The game at (library, platform, name, path year). `form` may be unknown when the caller only
/// knows the folder (a cover image scanned before the game's file): the platform's natural form
/// is assumed, and the game scanner corrects it from the real file.
pub async fn get_or_create_game(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    library_id: Uuid,
    platform: GamePlatform,
    name: &str,
    path_year: i32,
    form: Option<GameForm>,
) -> sqlx::Result<Game> {
    let existing: Option<Game> = sqlx::query_as(select(
        Game::COLUMNS,
        "game_entity where library_entity_id = $1 and platform = $2 and name = $3 and path_year = $4",
    ))
    .bind(library_id)
    .bind(platform.as_str())
    .bind(name)
    .bind(path_year)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(game) = existing {
        return Ok(game);
    }
    let game: Game = sqlx::query_as(ister_db::sql(format!(
        "insert into game_entity
           (id, date_created, date_updated, library_entity_id, platform, form, name, path_year, release_year,
            steam_cloud, size_bytes, file_count)
         values ($1, $2, $2, $3, $4, $5, $6, $7, $7, false, 0, 0) returning {}",
        Game::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(library_id)
    .bind(platform.as_str())
    .bind(form.unwrap_or_else(|| GameForm::default_of(platform)).as_str())
    .bind(name)
    .bind(path_year)
    .fetch_one(conn)
    .await?;
    outbox.game_found(game.id);
    Ok(game)
}

pub async fn get_or_create_chapter(
    conn: &mut PgConnection,
    person_id: Uuid,
    book_id: Uuid,
    chapter_number: i32,
) -> sqlx::Result<Chapter> {
    let existing: Option<Chapter> = sqlx::query_as(select(
        Chapter::COLUMNS,
        "chapter_entity where book_entity_id = $1 and number = $2",
    ))
    .bind(book_id)
    .bind(chapter_number)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(chapter) = existing {
        return Ok(chapter);
    }
    let chapter: Chapter = sqlx::query_as(ister_db::sql(format!(
        "insert into chapter_entity (id, date_created, date_updated, person_entity_id, book_entity_id, number)
         values ($1, $2, $2, $3, $4, $5) returning {}",
        Chapter::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(person_id)
    .bind(book_id)
    .bind(chapter_number)
    .fetch_one(&mut *conn)
    .await?;
    continue_watching::recompute_for_book(conn, book_id).await?;
    Ok(chapter)
}
