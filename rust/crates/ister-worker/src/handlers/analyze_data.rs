//! The forced refresh: throws away what is stored about an item (metadata, artwork, stream
//! info) and sends the `*_FOUND` events again, so that everything is fetched anew.
//!
//! An image an administrator chose is kept: the other rows of the item go and are fetched
//! again, the choice stays on top. Deleting an image row leaves its cache file behind on the
//! node that downloaded it (this handler may run on any node); the daily cache cleanup takes
//! those away.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_db::rows::{Directory, MediaFile};
use ister_wire::EventType;
use ister_wire::messages::AnalyzeData;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::deps::WorkerDeps;
use crate::events::{self, AudioFile, BookFile, DirectoryRef};
use crate::outbox::Events;
use crate::store;

pub struct AnalyzeDataHandler {
    deps: Arc<WorkerDeps>,
}

impl AnalyzeDataHandler {
    pub fn new(deps: Arc<WorkerDeps>) -> Self {
        Self { deps }
    }

    /// Does the work up to and including its commit; what it returns is published afterwards.
    /// The consumers of the `*_FOUND` events look for existing metadata and image rows, so
    /// they must not see the rows this deletes.
    pub async fn run(&self, message: &AnalyzeData) -> Result<Events, HandlerError> {
        let mut events = Events::new();
        let mut tx = self.deps.pool.begin().await?;
        refresh(&mut tx, &mut events, message).await?;
        tx.commit().await?;
        Ok(events)
    }
}

#[async_trait]
impl Handler for AnalyzeDataHandler {
    type Message = AnalyzeData;

    fn handles(&self) -> EventType {
        EventType::AnalyzeData
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let events = self.run(&message).await?;
        events.publish(&self.deps.sender).await?;
        Ok(())
    }
}

/// The message names one thing; the first id that is set decides which.
async fn refresh(conn: &mut PgConnection, events: &mut Events, data: &AnalyzeData) -> Result<(), HandlerError> {
    if let Some(person_id) = data.person_id {
        person(conn, events, person_id).await?;
    } else if let Some(album_id) = data.album_id {
        album(conn, events, album_id).await?;
    } else if let Some(track_id) = data.track_id {
        track(conn, events, track_id).await?;
    } else if let Some(book_id) = data.book_id {
        book(conn, events, book_id).await?;
    } else if let Some(series_id) = data.series_id {
        series(conn, events, series_id).await?;
    } else if let Some(library_id) = data.library_id {
        library(conn, events, library_id).await?;
    } else if let Some(show_id) = data.show_id {
        show(conn, events, show_id).await?;
    } else if let Some(episode_id) = data.episode_id {
        if exists(conn, "episode_entity", episode_id).await? {
            let files = wipe_video(conn, "episode_entity_id", episode_id).await?;
            events::episode_found(&mut events.outbox, episode_id);
            analyze_directories(conn, events, &files, data).await?;
        }
    } else if let Some(movie_id) = data.movie_id {
        if exists(conn, "movie_entity", movie_id).await? {
            let files = wipe_video(conn, "movie_entity_id", movie_id).await?;
            events::movie_found(&mut events.outbox, movie_id);
            analyze_directories(conn, events, &files, data).await?;
        }
    }
    Ok(())
}

fn analyze(change: impl FnOnce(&mut AnalyzeData)) -> AnalyzeData {
    let mut data = AnalyzeData { event_type: Some(EventType::AnalyzeData), ..Default::default() };
    change(&mut data);
    data
}

/// A further refresh, for any node.
fn fan_out(events: &mut Events, change: impl FnOnce(&mut AnalyzeData)) {
    events.outbox.push(EventType::AnalyzeData, &analyze(change));
}

async fn exists(conn: &mut PgConnection, table: &str, id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(ister_db::sql(format!("select exists (select 1 from {table} where id = $1)")))
        .bind(id)
        .fetch_one(conn)
        .await
}

/// The ids of the rows of `table` whose `column` is `id`, in the given order.
async fn ids_where(conn: &mut PgConnection, table: &str, column: &str, order: &str, id: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(ister_db::sql(format!("select id from {table} where {column} = $1 order by {order}")))
        .bind(id)
        .fetch_all(conn)
        .await
}

/// The files of an item; `owner` is the column that points at it.
async fn media_files_of(conn: &mut PgConnection, owner: &str, id: Uuid) -> sqlx::Result<Vec<MediaFile>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from media_file_entity where {owner} = $1 order by id",
        MediaFile::COLUMNS
    )))
    .bind(id)
    .fetch_all(conn)
    .await
}

/// Metadata, artwork and the stream rows of the files of a movie or an episode.
async fn wipe_video(conn: &mut PgConnection, owner: &str, id: Uuid) -> sqlx::Result<Vec<MediaFile>> {
    store::delete_metadata_of(conn, owner, id).await?;
    store::delete_unselected_images_of(conn, owner, id).await?;
    let files = media_files_of(conn, owner, id).await?;
    let file_ids: Vec<Uuid> = files.iter().map(|file| file.id).collect();
    sqlx::query("delete from media_file_stream_entity where media_file_entity_id = any($1)")
        .bind(&file_ids)
        .execute(&mut *conn)
        .await?;
    Ok(files)
}

/// One event per directory the files lie in, for the node that has it: images, NFO files and
/// subtitles are read per directory.
async fn analyze_directories(
    conn: &mut PgConnection,
    events: &mut Events,
    files: &[MediaFile],
    data: &AnalyzeData,
) -> sqlx::Result<()> {
    let directories = store::directories_by_id(conn).await?;
    let mut seen = Vec::new();
    for file in files {
        if seen.contains(&file.directory_entity_id) {
            continue;
        }
        seen.push(file.directory_entity_id);
        if let Some(directory) = directories.get(&file.directory_entity_id) {
            let message = analyze(|message| {
                message.episode_id = data.episode_id;
                message.movie_id = data.movie_id;
                message.directory_id = Some(directory.id);
            });
            events.outbox.push_scoped(EventType::AnalyzeData, &directory.name, &message);
        }
    }
    Ok(())
}

/// The names of the nodes that hold a library directory of the library, each once.
async fn node_names_of_library(conn: &mut PgConnection, library_id: Option<Uuid>) -> sqlx::Result<Vec<String>> {
    let Some(library_id) = library_id else { return Ok(Vec::new()) };
    let mut names: Vec<String> = Vec::new();
    for directory in store::library_directories_of(conn, library_id).await? {
        for name in store::node_names_of(conn, &directory).await? {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    Ok(names)
}

async fn library_of(conn: &mut PgConnection, table: &str, id: Uuid) -> sqlx::Result<Option<Option<Uuid>>> {
    sqlx::query_scalar(ister_db::sql(format!("select library_entity_id from {table} where id = $1")))
        .bind(id)
        .fetch_optional(conn)
        .await
}

/// To the nodes that hold the person's folder (`artist.nfo`, folder artwork) and to every node
/// (the lookup at the metadata providers): the first alone never reaches the providers.
async fn person(conn: &mut PgConnection, events: &mut Events, person_id: Uuid) -> sqlx::Result<()> {
    let Some(library_id) = library_of(conn, "person_entity", person_id).await? else { return Ok(()) };
    store::delete_metadata_of(conn, "person_entity_id", person_id).await?;
    store::delete_unselected_images_of(conn, "person_entity_id", person_id).await?;
    for node_name in node_names_of_library(conn, library_id).await? {
        events::person_found_to_node(&mut events.outbox, person_id, &node_name);
    }
    events::person_found_global(&mut events.outbox, person_id);
    for album_id in ids_where(conn, "album_entity", "person_entity_id", "date_created, id", person_id).await? {
        fan_out(events, |message| message.album_id = Some(album_id));
    }
    for book_id in ids_where(conn, "book_entity", "person_entity_id", "date_created, id", person_id).await? {
        fan_out(events, |message| message.book_id = Some(book_id));
    }
    Ok(())
}

async fn album(conn: &mut PgConnection, events: &mut Events, album_id: Uuid) -> sqlx::Result<()> {
    let Some(library_id) = library_of(conn, "album_entity", album_id).await? else { return Ok(()) };
    store::delete_metadata_of(conn, "album_entity_id", album_id).await?;
    store::delete_unselected_images_of(conn, "album_entity_id", album_id).await?;
    for node_name in node_names_of_library(conn, library_id).await? {
        events::album_found_to_node(&mut events.outbox, album_id, &node_name);
    }
    events::album_found_global(&mut events.outbox, album_id);
    for track_id in ids_where(conn, "track_entity", "album_entity_id", "disc_number, number, id", album_id).await? {
        fan_out(events, |message| message.track_id = Some(track_id));
    }
    Ok(())
}

/// A track's tags are read again from each of its files.
async fn track(conn: &mut PgConnection, events: &mut Events, track_id: Uuid) -> sqlx::Result<()> {
    if !exists(conn, "track_entity", track_id).await? {
        return Ok(());
    }
    store::delete_metadata_of(conn, "track_entity_id", track_id).await?;
    let directories = store::directories_by_id(conn).await?;
    for file in media_files_of(conn, "track_entity_id", track_id).await? {
        if let Some(directory) = directories.get(&file.directory_entity_id) {
            let audio = AudioFile {
                directory_id: Some(file.directory_entity_id),
                track_id: file.track_entity_id,
                chapter_id: file.chapter_entity_id,
                path: &file.path,
            };
            events::audio_file_found(&mut events.outbox, &audio, &directory.name);
        }
    }
    Ok(())
}

/// A book comes back in through the parse of its epubs, which writes the release date and the
/// ISBN and then sends `BOOK_FOUND` itself: sending that directly would have the lookup of
/// the book run before its ISBN is stored. A book without an epub (audiobook only) has nothing
/// to parse and goes straight to `BOOK_FOUND`.
async fn book(conn: &mut PgConnection, events: &mut Events, book_id: Uuid) -> sqlx::Result<()> {
    if !exists(conn, "book_entity", book_id).await? {
        return Ok(());
    }
    store::delete_metadata_of(conn, "book_entity_id", book_id).await?;
    store::delete_unselected_images_of(conn, "book_entity_id", book_id).await?;
    let directories = store::directories_by_id(conn).await?;
    let files = media_files_of(conn, "book_entity_id", book_id).await?;
    if files.is_empty() {
        events::book_found(&mut events.outbox, book_id);
        return Ok(());
    }
    for (directory, file) in located(&directories, &files) {
        events::epub_file_found(&mut events.outbox, directory, book_id, file);
    }
    Ok(())
}

/// A comic series: its own metadata and artwork go and are looked up again, and every volume's
/// file is parsed again (cover, page count, the `ComicInfo.xml` inside).
async fn series(conn: &mut PgConnection, events: &mut Events, series_id: Uuid) -> sqlx::Result<()> {
    if !exists(conn, "series_entity", series_id).await? {
        return Ok(());
    }
    store::delete_metadata_of(conn, "series_entity_id", series_id).await?;
    store::delete_unselected_images_of(conn, "series_entity_id", series_id).await?;
    events::comic_series_found(&mut events.outbox, series_id);
    let directories = store::directories_by_id(conn).await?;
    for volume_id in ids_where(conn, "book_entity", "series_entity_id", "date_created, id", series_id).await? {
        store::delete_unselected_images_of(conn, "book_entity_id", volume_id).await?;
        let files = media_files_of(conn, "book_entity_id", volume_id).await?;
        for (directory, file) in located(&directories, &files) {
            events::comic_volume_file_found(&mut events.outbox, directory, volume_id, file);
        }
    }
    Ok(())
}

/// Each file with the directory it lies in; a file whose directory is unknown is left out.
fn located<'a>(
    directories: &'a HashMap<Uuid, Directory>,
    files: &'a [MediaFile],
) -> impl Iterator<Item = (DirectoryRef<'a>, BookFile<'a>)> {
    files.iter().filter_map(|file| {
        let directory = directories.get(&file.directory_entity_id)?;
        Some((
            DirectoryRef { id: directory.id, name: &directory.name },
            BookFile { media_file_id: file.id, path: &file.path },
        ))
    })
}

/// A library is refreshed item by item: one further refresh per show, movie, person or series.
/// A game has nothing stored to throw away: its files are read again and its save locations
/// resolved again through `GAME_FOUND`.
async fn library(conn: &mut PgConnection, events: &mut Events, library_id: Uuid) -> Result<(), HandlerError> {
    let found: Option<(String, String)> =
        sqlx::query_as("select library_type, name from library_entity where id = $1")
            .bind(library_id)
            .fetch_optional(&mut *conn)
            .await?;
    let Some((library_type, name)) = found else {
        return Err(HandlerError::permanent(format!("Library not found: {library_id}")));
    };
    let order = "date_created, id";
    match library_type.as_str() {
        "SHOW" => {
            for id in ids_where(conn, "show_entity", "library_entity_id", order, library_id).await? {
                fan_out(events, |message| message.show_id = Some(id));
            }
        }
        "MOVIE" => {
            for id in ids_where(conn, "movie_entity", "library_entity_id", order, library_id).await? {
                fan_out(events, |message| message.movie_id = Some(id));
            }
        }
        "MUSIC" | "BOOK" => {
            for id in ids_where(conn, "person_entity", "library_entity_id", order, library_id).await? {
                fan_out(events, |message| message.person_id = Some(id));
            }
        }
        "COMIC" => {
            for id in ids_where(conn, "series_entity", "library_entity_id", order, library_id).await? {
                fan_out(events, |message| message.series_id = Some(id));
            }
        }
        "GAME" => {
            for id in ids_where(conn, "game_entity", "library_entity_id", order, library_id).await? {
                events::game_found(&mut events.outbox, id);
            }
        }
        other => tracing::warn!("Force refresh is not supported for library {name} of type {other}; skipping"),
    }
    Ok(())
}

async fn show(conn: &mut PgConnection, events: &mut Events, show_id: Uuid) -> sqlx::Result<()> {
    if !exists(conn, "show_entity", show_id).await? {
        return Ok(());
    }
    store::delete_metadata_of(conn, "show_entity_id", show_id).await?;
    store::delete_unselected_images_of(conn, "show_entity_id", show_id).await?;
    events::show_found(&mut events.outbox, show_id);
    for episode_id in ids_where(conn, "episode_entity", "show_entity_id", "number, id", show_id).await? {
        fan_out(events, |message| message.episode_id = Some(episode_id));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::NewMetadata;
    use crate::testing::{V, World};
    use ister_wire::messages::{
        AlbumFoundData, AudioFileFoundData, BookFoundData, ComicFileFoundData, ComicSeriesFoundData, EpisodeFoundData,
        EpubFileFoundData, GameFoundData, MovieFoundData, PersonFoundData, ShowFoundData,
    };

    const ANALYZE: &str = "app.ister.server.AnalyzeData";

    fn handler(world: &World) -> AnalyzeDataHandler {
        AnalyzeDataHandler::new(world.deps.clone())
    }

    async fn metadata(world: &World, owner: impl FnOnce(&mut NewMetadata)) {
        let mut new = NewMetadata::default();
        owner(&mut new);
        store::insert_metadata(&mut *world.conn().await, &new).await.unwrap();
    }

    async fn metadata_count(world: &World, owner: &str, id: Uuid) -> i64 {
        world.count(&format!("select count(*) from metadata_entity where {owner} = $1"), Some(id)).await
    }

    async fn image_ids(world: &World, owner: &str, id: Uuid) -> Vec<Uuid> {
        store::images_of(&mut *world.conn().await, owner, id).await.unwrap().into_iter().map(|image| image.id).collect()
    }

    async fn stream(world: &World, media_file: Uuid) {
        world
            .insert(
                "media_file_stream_entity",
                &[
                    ("media_file_entity_id", V::from(media_file)),
                    ("codec_name", V::from("h264")),
                    ("codec_type", V::from("video")),
                    ("width", V::from(1920)),
                    ("height", V::from(1080)),
                    ("path", V::from("/x")),
                ],
            )
            .await;
    }

    async fn track(world: &World, album: Uuid, person: Uuid, number: i32) -> Uuid {
        world
            .insert(
                "track_entity",
                &[
                    ("album_entity_id", V::from(album)),
                    ("person_entity_id", V::from(person)),
                    ("number", V::from(number)),
                    ("disc_number", V::from(1)),
                ],
            )
            .await
    }

    #[tokio::test]
    async fn a_library_fans_out_per_show_movie_person_series_or_game() {
        let Some(world) = World::create().await else { return };
        let handler = handler(&world);
        assert_eq!(handler.handles(), EventType::AnalyzeData);
        let run = |library: Uuid| {
            let handler = &handler;
            async move { handler.run(&analyze(|message| message.library_id = Some(library))).await.unwrap() }
        };

        let shows = world.library("SHOW").await;
        let (show1, show2) = (world.show(shows, "A", 2000).await, world.show(shows, "B", 2001).await);
        let sent = run(shows).await.sent::<AnalyzeData>();
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|(queue, data)| queue == ANALYZE && data.event_type == Some(EventType::AnalyzeData)));
        let ids: Vec<_> = sent.iter().filter_map(|(_, data)| data.show_id).collect();
        assert!(ids.contains(&show1) && ids.contains(&show2));

        let movies = world.library("MOVIE").await;
        let movie = world.movie(movies, "Alien", 1979).await;
        world.movie(shows, "Elsewhere", 1980).await;
        let sent = run(movies).await.sent::<AnalyzeData>();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1.movie_id, Some(movie));
        assert_eq!(sent[0].1.event_type, Some(EventType::AnalyzeData));

        let books = world.library("BOOK").await;
        let author = world.person(Some(books), "Author").await;
        let sent = run(books).await.sent::<AnalyzeData>();
        assert_eq!(sent.iter().map(|(_, data)| data.person_id).collect::<Vec<_>>(), [Some(author)]);

        let music = world.library("MUSIC").await;
        let (artist1, artist2) = (world.person(Some(music), "One").await, world.person(Some(music), "Two").await);
        let ids: Vec<_> = run(music).await.sent::<AnalyzeData>().into_iter().filter_map(|(_, data)| data.person_id).collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&artist1) && ids.contains(&artist2));

        let comics = world.library("COMIC").await;
        let series = world.series(comics, None, "Series").await;
        let sent = run(comics).await.sent::<AnalyzeData>();
        assert_eq!(sent.iter().map(|(_, data)| data.series_id).collect::<Vec<_>>(), [Some(series)]);

        let games = world.library("GAME").await;
        let game = world
            .insert(
                "game_entity",
                &[
                    ("library_entity_id", V::from(games)),
                    ("platform", V::from("PC")),
                    ("form", V::from("STEAM")),
                    ("name", V::from("Portal 2")),
                ],
            )
            .await;
        let events = run(games).await;
        assert!(events.sent::<AnalyzeData>().is_empty());
        let sent = events.sent::<GameFoundData>();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "app.ister.server.GameFound");
        assert_eq!(sent[0].1.game_id, Some(game));
        world.close().await;
    }

    #[tokio::test]
    async fn a_library_of_a_type_without_a_refresh_sends_nothing_and_an_unknown_one_fails() {
        let Some(world) = World::create().await else { return };
        let podcasts = world.library("PODCAST").await;
        let events = handler(&world).run(&analyze(|message| message.library_id = Some(podcasts))).await.unwrap();
        assert!(events.is_empty());

        let error = handler(&world).run(&analyze(|message| message.library_id = Some(Uuid::new_v4()))).await.unwrap_err();
        assert!(matches!(error, HandlerError::Permanent(_)));
        world.close().await;
    }

    #[tokio::test]
    async fn a_show_is_wiped_found_again_and_fans_out_per_episode() {
        let Some(world) = World::create().await else { return };
        let library = world.library("SHOW").await;
        let show = world.show(library, "Show", 2000).await;
        let season = world.season(show, 1).await;
        let second = world.episode(show, season, 2).await;
        let first = world.episode(show, season, 1).await;
        metadata(&world, |new| new.show_entity_id = Some(show)).await;
        world.image("show_entity_id", show, "COVER", false).await;

        let events = handler(&world).run(&analyze(|message| message.show_id = Some(show))).await.unwrap();

        assert_eq!(metadata_count(&world, "show_entity_id", show).await, 0);
        assert!(image_ids(&world, "show_entity_id", show).await.is_empty());
        let found = events.sent::<ShowFoundData>();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].0.as_str(), found[0].1.show_id), ("app.ister.server.ShowFound", Some(show)));
        let episodes: Vec<_> = events.sent::<AnalyzeData>().into_iter().map(|(_, data)| data.episode_id).collect();
        assert_eq!(episodes, [Some(first), Some(second)]);

        let none = handler(&world).run(&analyze(|message| message.show_id = Some(Uuid::new_v4()))).await.unwrap();
        assert!(none.is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn an_episode_is_wiped_found_again_and_analyzed_once_per_directory() {
        let Some(world) = World::create().await else { return };
        let library = world.library("SHOW").await;
        let show = world.show(library, "Show", 2000).await;
        let season = world.season(show, 1).await;
        let episode = world.episode(show, season, 1).await;
        let directory = world.directory("dir1", Some(library)).await;
        let file = world.media_file(directory, "/media/dir1/s01e01.mkv", "episode_entity_id", episode).await;
        world.media_file(directory, "/media/dir1/s01e01.1080p.mkv", "episode_entity_id", episode).await;
        stream(&world, file).await;
        metadata(&world, |new| new.episode_entity_id = Some(episode)).await;

        let events = handler(&world).run(&analyze(|message| message.episode_id = Some(episode))).await.unwrap();

        assert_eq!(metadata_count(&world, "episode_entity_id", episode).await, 0);
        assert_eq!(world.count("select count(*) from media_file_stream_entity", None).await, 0);
        let found = events.sent::<EpisodeFoundData>();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1.episode_id, Some(episode));
        let sent = events.sent::<AnalyzeData>();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "app.ister.server.AnalyzeData.dir1");
        assert_eq!(sent[0].1.episode_id, Some(episode));
        assert_eq!(sent[0].1.movie_id, None);
        assert_eq!(sent[0].1.directory_id, Some(directory));
        world.close().await;
    }

    #[tokio::test]
    async fn a_movie_is_found_again_analyzed_per_directory_and_keeps_the_chosen_image() {
        let Some(world) = World::create().await else { return };
        let library = world.library("MOVIE").await;
        let movie = world.movie(library, "Alien", 1979).await;
        let directory = world.directory("movies", Some(library)).await;
        let file = world.media_file(directory, "/media/movies/Alien (1979)/Alien.mkv", "movie_entity_id", movie).await;
        stream(&world, file).await;
        world.image("movie_entity_id", movie, "COVER", false).await;
        let chosen = world.image("movie_entity_id", movie, "BACKGROUND", true).await;
        metadata(&world, |new| new.movie_entity_id = Some(movie)).await;

        let events = handler(&world).run(&analyze(|message| message.movie_id = Some(movie))).await.unwrap();

        assert_eq!(image_ids(&world, "movie_entity_id", movie).await, [chosen]);
        assert_eq!(metadata_count(&world, "movie_entity_id", movie).await, 0);
        assert_eq!(world.count("select count(*) from media_file_stream_entity", None).await, 0);
        let found = events.sent::<MovieFoundData>();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1.movie_id, Some(movie));
        let sent = events.sent::<AnalyzeData>();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "app.ister.server.AnalyzeData.movies");
        assert_eq!(sent[0].1.movie_id, Some(movie));
        assert_eq!(sent[0].1.directory_id, Some(directory));

        // Without files there is no directory to analyze, and the movie is still found again.
        let bare = world.movie(library, "Aliens", 1986).await;
        let events = handler(&world).run(&analyze(|message| message.movie_id = Some(bare))).await.unwrap();
        assert_eq!(events.sent::<MovieFoundData>().len(), 1);
        assert!(events.sent::<AnalyzeData>().is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn a_person_is_found_on_every_node_and_globally_and_fans_out_to_albums_and_books() {
        let Some(world) = World::create().await else { return };
        let library = world.library("MUSIC").await;
        let disk1 = world.node("disk1").await;
        world.directory_on("music-a", Some(library), disk1).await;
        world.directory_on("music-b", Some(library), disk1).await;
        let person = world.person(Some(library), "Artist").await;
        let album = world.album(library, person, "Album", 2000).await;
        let book = world.book(library, Some(person), "Book").await;
        metadata(&world, |new| new.person_entity_id = Some(person)).await;
        world.image("person_entity_id", person, "COVER", false).await;

        let events = handler(&world).run(&analyze(|message| message.person_id = Some(person))).await.unwrap();

        assert_eq!(metadata_count(&world, "person_entity_id", person).await, 0);
        assert!(image_ids(&world, "person_entity_id", person).await.is_empty());
        let found = events.sent::<PersonFoundData>();
        let queues: Vec<_> = found.iter().map(|(queue, _)| queue.as_str()).collect();
        assert_eq!(queues, ["app.ister.server.PersonFound.disk1", "app.ister.server.PersonFound"]);
        assert!(found.iter().all(|(_, data)| data.person_id == Some(person)));
        let sent = events.sent::<AnalyzeData>();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].1.album_id, Some(album));
        assert_eq!(sent[1].1.book_id, Some(book));

        // A person only TMDB knows has no library, so no node holds a folder of theirs.
        let actor = world.person(None, "Actor").await;
        let events = handler(&world).run(&analyze(|message| message.person_id = Some(actor))).await.unwrap();
        let queues: Vec<_> = events.sent::<PersonFoundData>().into_iter().map(|(queue, _)| queue).collect();
        assert_eq!(queues, ["app.ister.server.PersonFound"]);
        world.close().await;
    }

    #[tokio::test]
    async fn an_album_is_found_on_its_nodes_and_globally_after_the_wipe_and_fans_out_per_track() {
        let Some(world) = World::create().await else { return };
        let library = world.library("MUSIC").await;
        let disk1 = world.node("disk1").await;
        world.directory_on("music", Some(library), disk1).await;
        let person = world.person(Some(library), "Artist").await;
        let album = world.album(library, person, "Album", 2000).await;
        let second = track(&world, album, person, 2).await;
        let first = track(&world, album, person, 1).await;
        metadata(&world, |new| new.album_entity_id = Some(album)).await;
        world.image("album_entity_id", album, "COVER", false).await;

        let events = handler(&world).run(&analyze(|message| message.album_id = Some(album))).await.unwrap();

        // What is returned is only published after the commit: by now the rows are gone for
        // every other connection, which is what the consumers of ALBUM_FOUND look at.
        assert_eq!(metadata_count(&world, "album_entity_id", album).await, 0);
        assert!(image_ids(&world, "album_entity_id", album).await.is_empty());
        let found = events.sent::<AlbumFoundData>();
        let queues: Vec<_> = found.iter().map(|(queue, _)| queue.as_str()).collect();
        assert_eq!(queues, ["app.ister.server.AlbumFound.disk1", "app.ister.server.AlbumFound"]);
        assert!(found.iter().all(|(_, data)| data.album_id == Some(album)));
        let tracks: Vec<_> = events.sent::<AnalyzeData>().into_iter().map(|(_, data)| data.track_id).collect();
        assert_eq!(tracks, [Some(first), Some(second)]);
        world.close().await;
    }

    #[tokio::test]
    async fn a_track_has_each_of_its_files_read_again() {
        let Some(world) = World::create().await else { return };
        let library = world.library("MUSIC").await;
        let directory = world.directory("music-dir", Some(library)).await;
        let person = world.person(Some(library), "Artist").await;
        let album = world.album(library, person, "Album", 2000).await;
        let track_id = track(&world, album, person, 1).await;
        world.media_file(directory, "/music/track.mp3", "track_entity_id", track_id).await;
        world.insert("metadata_entity", &[("track_entity_id", V::from(track_id)), ("title", V::from("Track"))]).await;

        let events = handler(&world).run(&analyze(|message| message.track_id = Some(track_id))).await.unwrap();

        assert_eq!(metadata_count(&world, "track_entity_id", track_id).await, 0);
        let sent = events.sent::<AudioFileFoundData>();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "app.ister.server.AudioFileFound.music-dir");
        assert_eq!(sent[0].1.directory_entity_uuid, Some(directory));
        assert_eq!(sent[0].1.track_entity_uuid, Some(track_id));
        assert_eq!(sent[0].1.chapter_entity_uuid, None);
        assert_eq!(sent[0].1.path.as_deref(), Some("/music/track.mp3"));

        let bare = track(&world, album, person, 2).await;
        assert!(handler(&world).run(&analyze(|message| message.track_id = Some(bare))).await.unwrap().is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn a_book_has_its_epubs_parsed_again_and_without_one_is_found_directly() {
        let Some(world) = World::create().await else { return };
        let library = world.library("BOOK").await;
        let directory = world.directory("books-dir", Some(library)).await;
        let author = world.person(Some(library), "Author").await;
        let book = world.book(library, Some(author), "Book").await;
        let epub = world.media_file(directory, "/books/Author/Book.epub", "book_entity_id", book).await;
        metadata(&world, |new| new.book_entity_id = Some(book)).await;
        world.image("book_entity_id", book, "COVER", false).await;

        let events = handler(&world).run(&analyze(|message| message.book_id = Some(book))).await.unwrap();

        assert_eq!(metadata_count(&world, "book_entity_id", book).await, 0);
        assert!(image_ids(&world, "book_entity_id", book).await.is_empty());
        let sent = events.sent::<EpubFileFoundData>();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "app.ister.server.EpubFileFound.books-dir");
        assert_eq!(sent[0].1.directory_entity_uuid, Some(directory));
        assert_eq!(sent[0].1.book_entity_uuid, Some(book));
        assert_eq!(sent[0].1.media_file_entity_uuid, Some(epub));
        assert_eq!(sent[0].1.path.as_deref(), Some("/books/Author/Book.epub"));
        assert!(events.sent::<BookFoundData>().is_empty());

        let audiobook = world.book(library, Some(author), "Audiobook").await;
        let events = handler(&world).run(&analyze(|message| message.book_id = Some(audiobook))).await.unwrap();
        let sent = events.sent::<BookFoundData>();
        assert_eq!(sent.len(), 1);
        assert_eq!((sent[0].0.as_str(), sent[0].1.book_id), ("app.ister.server.BookFound", Some(audiobook)));
        world.close().await;
    }

    #[tokio::test]
    async fn a_comic_series_is_looked_up_again_and_every_volume_is_parsed_again() {
        let Some(world) = World::create().await else { return };
        let library = world.library("COMIC").await;
        let directory = world.directory("comics-dir", Some(library)).await;
        let series = world.series(library, None, "Series").await;
        let volume = world.book(library, None, "Vol 1").await;
        world.update("book_entity", volume, &[("series_entity_id", V::from(series))]).await;
        let cbz = world.media_file(directory, "/comics/Series/Vol 1.cbz", "book_entity_id", volume).await;
        metadata(&world, |new| new.series_entity_id = Some(series)).await;
        world.image("series_entity_id", series, "COVER", false).await;
        world.image("book_entity_id", volume, "COVER", false).await;
        let chosen = world.image("book_entity_id", volume, "COVER", true).await;

        let events = handler(&world).run(&analyze(|message| message.series_id = Some(series))).await.unwrap();

        assert_eq!(metadata_count(&world, "series_entity_id", series).await, 0);
        assert!(image_ids(&world, "series_entity_id", series).await.is_empty());
        assert_eq!(image_ids(&world, "book_entity_id", volume).await, [chosen]);
        let found = events.sent::<ComicSeriesFoundData>();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1.series_id, Some(series));
        let sent = events.sent::<ComicFileFoundData>();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "app.ister.server.ComicFileFound.comics-dir");
        assert_eq!(sent[0].1.book_entity_uuid, Some(volume));
        assert_eq!(sent[0].1.media_file_entity_uuid, Some(cbz));
        world.close().await;
    }

    #[tokio::test]
    async fn a_message_that_names_nothing_or_something_that_is_gone_does_nothing() {
        let Some(world) = World::create().await else { return };
        let handler = handler(&world);
        assert!(handler.run(&analyze(|_| {})).await.unwrap().is_empty());
        let gone = Uuid::new_v4();
        for message in [
            analyze(|message| message.person_id = Some(gone)),
            analyze(|message| message.album_id = Some(gone)),
            analyze(|message| message.track_id = Some(gone)),
            analyze(|message| message.book_id = Some(gone)),
            analyze(|message| message.series_id = Some(gone)),
            analyze(|message| message.episode_id = Some(gone)),
            analyze(|message| message.movie_id = Some(gone)),
        ] {
            assert!(handler.run(&message).await.unwrap().is_empty());
        }
        world.close().await;
    }
}
