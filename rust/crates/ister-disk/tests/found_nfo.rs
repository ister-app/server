
mod common;
mod found_support;

use std::path::Path;

use common::world::World;
use found_support::{SEARCH_INDEX, date, metadata_rows, on_queue, the_metadata};
use ister_core::messaging::Handler;
use ister_disk::found::NfoFileFoundHandler;
use ister_disk::store::DirectoryContext;
use ister_wire::EventType;
use ister_wire::messages::NfoFileFoundData;
use uuid::Uuid;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/nfo").join(name)).unwrap()
}

fn nfo_found(ctx: &DirectoryContext, path: &str) -> NfoFileFoundData {
    NfoFileFoundData {
        event_type: Some(EventType::NfoFileFound),
        directory_entity_uuid: Some(ctx.directory.id),
        path: Some(path.to_string()),
        ..Default::default()
    }
}

async fn handle(world: &World, ctx: &DirectoryContext, path: &str) {
    NfoFileFoundHandler::new(world.deps.clone()).handle(nfo_found(ctx, path)).await.unwrap();
}

/// The id of the one row of a table.
async fn only_id(world: &World, table: &str) -> Uuid {
    assert_eq!(world.count(table).await, 1, "{table}");
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("select id from {table}"))).fetch_one(world.pool()).await.unwrap()
}

#[tokio::test]
async fn found_nfo_handles_nfo_file_found() {
    let Some(world) = World::create().await else { return };
    assert_eq!(NfoFileFoundHandler::new(world.deps.clone()).handles(), EventType::NfoFileFound);
    world.close().await;
}

/// The nfo is not there: nothing can be read, so no metadata is written.
#[tokio::test]
async fn found_nfo_of_a_file_that_is_not_there_writes_no_metadata() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;

    handle(&world, &ctx, "/disk/movies/Movie (2024)/movie.nfo").await;

    assert_eq!(world.count("metadata_entity").await, 0);
    assert_eq!(world.count("other_path_file_entity").await, 0);
    world.close().await;
}

#[tokio::test]
async fn found_nfo_a_show_path_finds_or_makes_the_show() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;

    handle(&world, &ctx, "/disk/shows/Show (2024)/tvshow.nfo").await;

    let show: (String, i32) =
        sqlx::query_as("select name, release_year from show_entity").fetch_one(world.pool()).await.unwrap();
    assert_eq!(show, ("Show".to_string(), 2024));
    assert_eq!(world.count("metadata_entity").await, 0);
    assert_eq!(world.sent_queues(), ["app.ister.server.ShowFound"]);
    world.close().await;
}

#[tokio::test]
async fn found_nfo_an_episode_path_finds_or_makes_the_episode() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;

    handle(&world, &ctx, "/disk/shows/Show (2024)/Season 01/s01e01.nfo").await;

    let episode: (String, i32, i32, i32) = sqlx::query_as(
        "select s.name, s.release_year, se.number, e.number from episode_entity e
         join show_entity s on s.id = e.show_entity_id join season_entity se on se.id = e.season_entity_id",
    )
    .fetch_one(world.pool())
    .await
    .unwrap();
    assert_eq!(episode, ("Show".to_string(), 2024, 1, 1));
    assert_eq!(world.count("metadata_entity").await, 0);
    world.close().await;
}

#[tokio::test]
async fn found_nfo_a_show_nfo_becomes_the_metadata_of_the_show() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let path = world.write(&ctx, "Show (2024)/tvshow.nfo", &fixture("tvshow.nfo"));

    handle(&world, &ctx, &path).await;

    let saved = the_metadata(world.pool()).await;
    assert_eq!(saved.title.as_deref(), Some("Star Trek: Discovery"));
    assert_eq!(
        saved.description.as_deref(),
        Some(
            "Follow the voyages of Starfleet on their missions to discover new worlds and new life forms, \
             and one Starfleet officer who must learn that to truly understand all things alien, \
             you must first understand yourself."
        )
    );
    assert_eq!(saved.released, date(2017, 9, 24));
    assert_eq!(saved.show_entity_id, Some(only_id(&world, "show_entity").await));
    assert_eq!(saved.source_uri, Some(format!("file://{path}")));
    assert_eq!(saved.source.as_deref(), Some("LOCAL_FILE"));
    assert_eq!(saved.genre, None);
    assert_eq!(saved.language, None);
    let sent = world.sent();
    // one for the new show, one for its metadata
    assert_eq!(on_queue(&sent, SEARCH_INDEX).len(), 2);
    assert_eq!(sent.last().unwrap().body["entityType"], "SHOW");
    world.close().await;
}

#[tokio::test]
async fn found_nfo_an_episode_nfo_becomes_the_metadata_of_the_episode() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let path = world.write(&ctx, "Show (2024)/Season 01/s01e01.nfo", &fixture("episode.nfo"));

    handle(&world, &ctx, &path).await;

    let saved = the_metadata(world.pool()).await;
    assert_eq!(saved.title.as_deref(), Some("Filmed Before a Live Studio Audience"));
    assert_eq!(
        saved.description.as_deref(),
        Some("Wanda and Vision struggle to conceal their powers during dinner with Vision’s boss and his wife.")
    );
    assert_eq!(saved.released, date(2021, 1, 15));
    assert_eq!(saved.episode_entity_id, Some(only_id(&world, "episode_entity").await));
    assert_eq!(saved.source_uri, Some(format!("file://{path}")));
    world.close().await;
}

#[tokio::test]
async fn found_nfo_a_movie_path_finds_or_makes_the_movie() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;

    handle(&world, &ctx, "/disk/movies/Movie (2024).nfo").await;

    let movie: (String, i32) =
        sqlx::query_as("select name, release_year from movie_entity").fetch_one(world.pool()).await.unwrap();
    assert_eq!(movie, ("Movie".to_string(), 2024));
    assert_eq!(world.count("metadata_entity").await, 0);
    world.close().await;
}

#[tokio::test]
async fn found_nfo_a_movie_nfo_becomes_the_metadata_of_the_movie() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = world.write(&ctx, "Inception (2010).nfo", &fixture("movie.nfo"));

    handle(&world, &ctx, &path).await;

    let movie: (Uuid, String, i32) =
        sqlx::query_as("select id, name, release_year from movie_entity").fetch_one(world.pool()).await.unwrap();
    assert_eq!((movie.1.as_str(), movie.2), ("Inception", 2010));
    let saved = the_metadata(world.pool()).await;
    assert_eq!(saved.title.as_deref(), Some("Inception"));
    assert_eq!(
        saved.description.as_deref(),
        Some(
            "A thief who steals corporate secrets through the use of dream-sharing technology is given \
             the inverse task of planting an idea into the mind of a C.E.O."
        )
    );
    assert_eq!(saved.released, date(2010, 7, 16));
    assert_eq!(saved.movie_entity_id, Some(movie.0));
    assert_eq!(saved.source_uri, Some(format!("file://{path}")));
    world.close().await;
}

/// Reading the same nfo again keeps its one row, and a changed nfo changes that row.
#[tokio::test]
async fn found_nfo_read_again_updates_its_own_row() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = world.write(&ctx, "Inception (2010).nfo", &fixture("movie.nfo"));
    handle(&world, &ctx, &path).await;
    let first = the_metadata(world.pool()).await;

    handle(&world, &ctx, &path).await;
    assert_eq!(the_metadata(world.pool()).await, first);

    let changed = String::from_utf8(fixture("movie.nfo")).unwrap().replace("<title>Inception</title>", "<title>Begin</title>");
    assert!(changed.contains("Begin"));
    world.write(&ctx, "Inception (2010).nfo", changed.as_bytes());
    handle(&world, &ctx, &path).await;
    let second = the_metadata(world.pool()).await;
    assert_eq!(second.id, first.id);
    assert_eq!(second.title.as_deref(), Some("Begin"));
    assert_eq!(second.description, first.description);
    assert!(second.date_updated > first.date_updated);
    world.close().await;
}

#[tokio::test]
async fn found_nfo_an_artist_path_finds_or_makes_the_artist() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;
    let path = format!("{}/The Beatles/artist.nfo", ctx.directory.path);

    handle(&world, &ctx, &path).await;

    let artist: (String, Option<i32>) =
        sqlx::query_as("select name, birth_year from person_entity").fetch_one(world.pool()).await.unwrap();
    assert_eq!(artist, ("The Beatles".to_string(), None));
    assert_eq!(world.count("metadata_entity").await, 0);
    world.close().await;
}

#[tokio::test]
async fn found_nfo_an_artist_nfo_becomes_the_metadata_of_the_artist() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;
    let path = world.write(&ctx, "The Beatles/artist.nfo", &fixture("artist.nfo"));

    handle(&world, &ctx, &path).await;

    let saved = the_metadata(world.pool()).await;
    assert_eq!(saved.title.as_deref(), Some("The Beatles"));
    assert_eq!(
        saved.description.as_deref(),
        Some("The Beatles were an English rock band formed in Liverpool in 1960.")
    );
    assert_eq!(saved.genre.as_deref(), Some("Rock"));
    assert_eq!(saved.person_entity_id, Some(only_id(&world, "person_entity").await));
    assert_eq!(saved.source_uri, Some(format!("file://{path}")));
    assert_eq!(world.sent().last().unwrap().body["entityType"], "PERSON");
    world.close().await;
}

#[tokio::test]
async fn found_nfo_an_album_path_finds_or_makes_the_album() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;
    let path = format!("{}/The Beatles/Abbey Road (1969)/album.nfo", ctx.directory.path);

    handle(&world, &ctx, &path).await;

    let album: (String, i32, String) = sqlx::query_as(
        "select a.name, a.release_year, p.name from album_entity a join person_entity p on p.id = a.person_entity_id",
    )
    .fetch_one(world.pool())
    .await
    .unwrap();
    assert_eq!(album, ("Abbey Road".to_string(), 1969, "The Beatles".to_string()));
    assert_eq!(world.count("metadata_entity").await, 0);
    world.close().await;
}

#[tokio::test]
async fn found_nfo_an_album_nfo_becomes_the_metadata_of_the_album() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;
    let path = world.write(&ctx, "The Beatles/Abbey Road (1969)/album.nfo", &fixture("album.nfo"));

    handle(&world, &ctx, &path).await;

    let saved = the_metadata(world.pool()).await;
    assert_eq!(saved.title.as_deref(), Some("Abbey Road"));
    assert_eq!(
        saved.description.as_deref(),
        Some("The eleventh studio album by the English rock band the Beatles.")
    );
    assert_eq!(saved.genre.as_deref(), Some("Rock"));
    assert_eq!(saved.released, date(1969, 9, 26));
    assert_eq!(saved.album_entity_id, Some(only_id(&world, "album_entity").await));
    assert_eq!(saved.source_uri, Some(format!("file://{path}")));
    assert_eq!(world.sent().last().unwrap().body["entityType"], "ALBUM");
    world.close().await;
}

/// An album.nfo that only knows its year is released on the first of January of that year, and
/// one without a title is named after its folder.
#[tokio::test]
async fn found_nfo_a_minimal_album_nfo_falls_back_on_the_folder_and_the_year() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;
    let nfo = b"<album><year>1969</year></album>";
    let path = world.write(&ctx, "The Beatles/Abbey Road (1969)/album.nfo", nfo);

    handle(&world, &ctx, &path).await;

    let saved = the_metadata(world.pool()).await;
    assert_eq!(saved.title.as_deref(), Some("Abbey Road"));
    assert_eq!(saved.released, date(1969, 1, 1));
    assert_eq!(saved.description, None);
    world.close().await;
}

/// The author's nfo of a book library has the shape of the artist.nfo of music: the name is the
/// title, the biography the description.
#[tokio::test]
async fn found_nfo_an_author_nfo_in_a_book_library() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("BOOK", "books").await;
    let path = world.write(&ctx, "Author/artist.nfo", &fixture("artist.nfo"));

    handle(&world, &ctx, &path).await;

    let author: (Uuid, String) =
        sqlx::query_as("select id, name from person_entity").fetch_one(world.pool()).await.unwrap();
    assert_eq!(author.1, "Author");
    let saved = the_metadata(world.pool()).await;
    assert_eq!(saved.title.as_deref(), Some("The Beatles"));
    assert_eq!(
        saved.description.as_deref(),
        Some("The Beatles were an English rock band formed in Liverpool in 1960.")
    );
    assert_eq!(saved.genre.as_deref(), Some("Rock"));
    assert_eq!(saved.person_entity_id, Some(author.0));
    assert_eq!(saved.source_uri, Some(format!("file://{path}")));
    world.close().await;
}

#[tokio::test]
async fn found_nfo_a_book_nfo_in_a_book_library() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("BOOK", "books").await;
    let path = world.write(&ctx, "Author/Abbey Road (1969)/album.nfo", &fixture("album.nfo"));

    handle(&world, &ctx, &path).await;

    let book = found_support::book_by_id(world.pool(), only_id(&world, "book_entity").await).await;
    assert_eq!((book.name.as_str(), book.path_year, book.release_year), ("Abbey Road", 1969, 1969));
    let saved = the_metadata(world.pool()).await;
    assert_eq!(saved.title.as_deref(), Some("Abbey Road"));
    assert_eq!(
        saved.description.as_deref(),
        Some("The eleventh studio album by the English rock band the Beatles.")
    );
    assert_eq!(saved.genre.as_deref(), Some("Rock"));
    assert_eq!(saved.released, date(1969, 9, 26));
    assert_eq!(saved.book_entity_id, Some(book.id));
    assert_eq!(saved.source_uri, Some(format!("file://{path}")));
    // no <set> in the nfo: no series
    assert_eq!(book.series_entity_id, None);
    assert_eq!(world.count("series_entity").await, 0);
    assert_eq!(world.sent().last().unwrap().body["entityType"], "BOOK");
    world.close().await;
}

/// A book's album.nfo with a set: the series and the position in it come from the nfo, the
/// language from its own element.
#[tokio::test]
async fn found_nfo_a_book_nfo_with_a_set_puts_the_book_in_the_series() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("BOOK", "books").await;
    let path =
        world.write(&ctx, "John Flanagan/Broederband - De indringers/album.nfo", &fixture("album_book.nfo"));

    handle(&world, &ctx, &path).await;

    let book = found_support::book_by_id(world.pool(), only_id(&world, "book_entity").await).await;
    assert_eq!(book.name, "Broederband - De indringers");
    // the position comes from the review, which opens with "Broederband 2 - ...": the title has none
    assert_eq!(book.series_index, Some(2.0));
    let series: (Uuid, String) =
        sqlx::query_as("select id, name from series_entity").fetch_one(world.pool()).await.unwrap();
    assert_eq!(series.1, "Broederband");
    assert_eq!(book.series_entity_id, Some(series.0));
    let saved = the_metadata(world.pool()).await;
    assert_eq!(saved.language.as_deref(), Some("nld"));
    assert_eq!(saved.book_entity_id, Some(book.id));
    world.close().await;
}

#[tokio::test]
async fn found_nfo_a_book_nfo_that_is_not_there_writes_no_metadata() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("BOOK", "books").await;
    let path = format!("{}/Author/Book/album.nfo", ctx.directory.path);

    handle(&world, &ctx, &path).await;

    assert_eq!(world.count("book_entity").await, 1);
    assert_eq!(world.count("metadata_entity").await, 0);
    world.close().await;
}

#[tokio::test]
async fn found_nfo_in_a_music_library_outside_the_grammar_is_ignored() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;

    handle(&world, &ctx, "/other/place/artist.nfo").await;

    assert_eq!(world.count("person_entity").await, 0);
    assert_eq!(world.count("metadata_entity").await, 0);
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn found_nfo_the_row_of_the_nfo_file_points_at_its_metadata() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let path = world.write(&ctx, "Show (2024)/Season 01/s01e01.nfo", &fixture("episode.nfo"));
    let other_file = Uuid::new_v4();
    sqlx::query(
        "insert into other_path_file_entity (id, date_created, date_updated, directory_entity_id, path, path_file_type)
         values ($1, now(), now(), $2, $3, 'NFO')",
    )
    .bind(other_file)
    .bind(ctx.directory.id)
    .bind(&path)
    .execute(world.pool())
    .await
    .unwrap();

    handle(&world, &ctx, &path).await;

    let linked: Option<Uuid> = sqlx::query_scalar("select metadata_entity_id from other_path_file_entity where id = $1")
        .bind(other_file)
        .fetch_one(world.pool())
        .await
        .unwrap();
    assert_eq!(linked, Some(the_metadata(world.pool()).await.id));
    world.close().await;
}

#[tokio::test]
async fn found_nfo_in_a_bucket_is_read_from_the_bucket() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MOVIE").await;
    let ctx = world.s3_directory("bucket-movies", &library, "movies").await;
    let path = world.put(&ctx, "Inception (2010).nfo", &fixture("movie.nfo"));

    handle(&world, &ctx, &path).await;

    let saved = the_metadata(world.pool()).await;
    assert_eq!(saved.title.as_deref(), Some("Inception"));
    assert_eq!(saved.source_uri, Some(format!("file://{path}")));
    assert_eq!(metadata_rows(world.pool()).await.len(), 1);

    // an object that is gone is a missing file, not a failure
    handle(&world, &ctx, &format!("{}/Gone (2011).nfo", ctx.directory.path)).await;
    assert_eq!(world.count("movie_entity").await, 2);
    assert_eq!(metadata_rows(world.pool()).await.len(), 1);
    world.close().await;
}

#[tokio::test]
async fn found_nfo_a_directory_without_a_library_cannot_hold_what_the_nfo_describes() {
    let Some(world) = World::create().await else { return };
    let cache = ister_disk::store::context_of(world.pool(), world.cache.clone()).await.unwrap();

    let error = NfoFileFoundHandler::new(world.deps.clone())
        .handle(nfo_found(&cache, "/disk/movies/Movie (2024).nfo"))
        .await
        .unwrap_err();

    assert!(!error.is_retryable());
    world.close().await;
}
