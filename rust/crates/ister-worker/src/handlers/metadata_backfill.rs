//! The backfill of missing metadata: sends the `*_FOUND` events again for every item that
//! lacks metadata, artwork or its enrichment, for one library or for all of them.
//!
//! Its queue is shared by every node, so one consumer wins and the backfill runs once in the
//! cluster. It is not one long transaction: every step reads on its own and only sends events,
//! so a backfill that stops half-way has done no harm and the next one finishes it. No handler
//! of a `*_FOUND` event needs a guard against a needless fetch: the scan sends on creation,
//! this only for what is missing, and the forced refresh after deleting.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_db::rows::Directory;
use ister_domain::book_series;
use ister_domain::events::Outbox as DomainOutbox;
use ister_wire::EventType;
use ister_wire::messages::MetadataBackfillRequestedData;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::deps::WorkerDeps;
use crate::events::{self, AudioFile, BookFile, DirectoryRef};
use crate::outbox::Events;
use crate::store;

/// The steps, in the order they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Video,
    Persons,
    Music,
    Books,
    BookSeriesHeuristics,
    BookSeriesNfo,
    Comics,
    GameArtwork,
}

impl Step {
    pub const ALL: [Step; 8] = [
        Step::Video,
        Step::Persons,
        Step::Music,
        Step::Books,
        Step::BookSeriesHeuristics,
        Step::BookSeriesNfo,
        Step::Comics,
        Step::GameArtwork,
    ];

    /// Runs the step for one library, or for all of them.
    pub async fn run(self, pool: &PgPool, library_id: Option<Uuid>) -> sqlx::Result<Events> {
        match self {
            Step::Video => dispatch_missing_video_metadata(pool, library_id).await,
            Step::Persons => dispatch_missing_person_metadata(pool, library_id).await,
            Step::Music => dispatch_missing_music_metadata(pool, library_id).await,
            Step::Books => dispatch_missing_book_metadata(pool, library_id).await,
            Step::BookSeriesHeuristics => apply_book_series_heuristics(pool, library_id).await,
            Step::BookSeriesNfo => dispatch_book_series_nfo(pool, library_id).await,
            Step::Comics => dispatch_missing_comic_metadata(pool, library_id).await,
            Step::GameArtwork => dispatch_missing_game_artwork(pool, library_id).await,
        }
    }
}

pub struct MetadataBackfillHandler {
    deps: Arc<WorkerDeps>,
}

impl MetadataBackfillHandler {
    pub fn new(deps: Arc<WorkerDeps>) -> Self {
        Self { deps }
    }

    /// Every step, with what they would send together. [`Handler::handle`] sends after each
    /// step instead, so that a failure in a later step does not hold back the earlier ones.
    pub async fn run(&self, message: &MetadataBackfillRequestedData) -> Result<Events, HandlerError> {
        let mut events = Events::new();
        for step in Step::ALL {
            events.append(step.run(&self.deps.pool, message.library_id).await?);
        }
        Ok(events)
    }
}

#[async_trait]
impl Handler for MetadataBackfillHandler {
    type Message = MetadataBackfillRequestedData;

    fn handles(&self) -> EventType {
        EventType::MetadataBackfillRequested
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        tracing::debug!("Starting metadata backfill, libraryId: {:?}", message.library_id);
        for step in Step::ALL {
            let events = step.run(&self.deps.pool, message.library_id).await?;
            events.publish(&self.deps.sender).await?;
        }
        Ok(())
    }
}

/// Ids of one kind of row, oldest first.
async fn ids(conn: &mut PgConnection, sql: &'static str, library_id: Option<Uuid>) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(sql).bind(library_id).fetch_all(conn).await
}

/// Shows, episodes and movies without metadata, and shows and movies whose TMDB details were
/// never filled in (every successful fetch sets the TMDB id, so a missing one marks exactly
/// those). An episode has no such marker: one that has metadata is only fetched again by the
/// forced refresh.
pub async fn dispatch_missing_video_metadata(pool: &PgPool, library_id: Option<Uuid>) -> sqlx::Result<Events> {
    let mut conn = pool.acquire().await?;
    let mut events = Events::new();
    let shows = ids(
        &mut conn,
        "select s.id from show_entity s
         where (s.tmdb_id is null or not exists (select 1 from metadata_entity m where m.show_entity_id = s.id))
           and ($1::uuid is null or s.library_entity_id = $1)
         order by s.date_created, s.id",
        library_id,
    )
    .await?;
    for show_id in shows {
        events::show_found(&mut events.outbox, show_id);
    }
    let episodes = ids(
        &mut conn,
        "select e.id from episode_entity e join show_entity s on s.id = e.show_entity_id
         where not exists (select 1 from metadata_entity m where m.episode_entity_id = e.id)
           and ($1::uuid is null or s.library_entity_id = $1)
         order by e.date_created, e.id",
        library_id,
    )
    .await?;
    for episode_id in episodes {
        events::episode_found(&mut events.outbox, episode_id);
    }
    let movies = ids(
        &mut conn,
        "select mv.id from movie_entity mv
         where (mv.tmdb_id is null or not exists (select 1 from metadata_entity m where m.movie_entity_id = mv.id))
           and ($1::uuid is null or mv.library_entity_id = $1)
         order by mv.date_created, mv.id",
        library_id,
    )
    .await?;
    for movie_id in movies {
        events::movie_found(&mut events.outbox, movie_id);
    }
    Ok(events)
}

/// Music artists and book authors without metadata. To every node on purpose: the lookup at
/// the metadata providers listens there; a node's own queue only reaches the handler that
/// reads `artist.nfo` again.
pub async fn dispatch_missing_person_metadata(pool: &PgPool, library_id: Option<Uuid>) -> sqlx::Result<Events> {
    let mut conn = pool.acquire().await?;
    let mut events = Events::new();
    for library_type in ["MUSIC", "BOOK"] {
        let persons: Vec<Uuid> = sqlx::query_scalar(
            "select p.id from person_entity p join library_entity l on l.id = p.library_entity_id
             where l.library_type = $1
               and not exists (select 1 from metadata_entity m where m.person_entity_id = p.id)
               and ($2::uuid is null or l.id = $2)
             order by p.date_created, p.id",
        )
        .bind(library_type)
        .bind(library_id)
        .fetch_all(&mut *conn)
        .await?;
        for person_id in persons {
            events::person_found_global(&mut events.outbox, person_id);
        }
    }
    Ok(events)
}

/// The names of the nodes that hold a library directory, per library.
async fn library_node_names(conn: &mut PgConnection) -> sqlx::Result<HashMap<Uuid, BTreeSet<String>>> {
    let mut names: HashMap<Uuid, BTreeSet<String>> = HashMap::new();
    for directory in store::directories_by_id(conn).await?.into_values() {
        let Some(library_id) = directory.library_entity_id.filter(|_| directory.directory_type == "LIBRARY") else {
            continue;
        };
        names.entry(library_id).or_default().extend(store::node_names_of(conn, &directory).await?);
    }
    Ok(names)
}

/// An album without metadata goes to every node that holds a directory of its library
/// (`album.nfo` and the folder's artwork are read again there), an album without an image to
/// every node (the cover lookup). A track without metadata has its files read again.
pub async fn dispatch_missing_music_metadata(pool: &PgPool, library_id: Option<Uuid>) -> sqlx::Result<Events> {
    let mut conn = pool.acquire().await?;
    let mut events = Events::new();
    let nodes_by_library = library_node_names(&mut conn).await?;
    let without_metadata: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "select a.id, a.library_entity_id from album_entity a join library_entity l on l.id = a.library_entity_id
         where l.library_type = 'MUSIC'
           and not exists (select 1 from metadata_entity m where m.album_entity_id = a.id)
           and ($1::uuid is null or l.id = $1)
         order by a.date_created, a.id",
    )
    .bind(library_id)
    .fetch_all(&mut *conn)
    .await?;
    for (album_id, album_library) in without_metadata {
        for node_name in nodes_by_library.get(&album_library).into_iter().flatten() {
            events::album_found_to_node(&mut events.outbox, album_id, node_name);
        }
    }
    let without_image = ids(
        &mut conn,
        "select a.id from album_entity a join library_entity l on l.id = a.library_entity_id
         where l.library_type = 'MUSIC'
           and not exists (select 1 from image_entity i where i.album_entity_id = a.id)
           and ($1::uuid is null or l.id = $1)
         order by a.date_created, a.id",
        library_id,
    )
    .await?;
    for album_id in without_image {
        events::album_found_global(&mut events.outbox, album_id);
    }
    let files: Vec<(Uuid, String, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        "select mf.directory_entity_id, mf.path, mf.track_entity_id, mf.chapter_entity_id
         from media_file_entity mf
         join track_entity t on t.id = mf.track_entity_id
         join album_entity a on a.id = t.album_entity_id
         join library_entity l on l.id = a.library_entity_id
         where l.library_type = 'MUSIC'
           and not exists (select 1 from metadata_entity m where m.track_entity_id = t.id)
           and ($1::uuid is null or l.id = $1)
         order by t.date_created, t.id, mf.id",
    )
    .bind(library_id)
    .fetch_all(&mut *conn)
    .await?;
    let directories = store::directories_by_id(&mut conn).await?;
    for (directory_id, path, track_id, chapter_id) in files {
        if let Some(directory) = directories.get(&directory_id) {
            let file = AudioFile { directory_id: Some(directory_id), track_id, chapter_id, path: &path };
            events::audio_file_found(&mut events.outbox, &file, &directory.name);
        }
    }
    Ok(events)
}

/// The files attached to books, per book: `(book, media file, directory, path)` rows in a
/// stable order.
async fn files_of_books(conn: &mut PgConnection, book_ids: &[Uuid]) -> sqlx::Result<HashMap<Uuid, Vec<BookFileRow>>> {
    let rows: Vec<(Uuid, Uuid, Uuid, String)> = sqlx::query_as(
        "select book_entity_id, id, directory_entity_id, path from media_file_entity
         where book_entity_id = any($1) order by id",
    )
    .bind(book_ids)
    .fetch_all(conn)
    .await?;
    let mut by_book: HashMap<Uuid, Vec<BookFileRow>> = HashMap::new();
    for (book_id, media_file_id, directory_id, path) in rows {
        by_book.entry(book_id).or_default().push(BookFileRow { media_file_id, directory_id, path });
    }
    Ok(by_book)
}

struct BookFileRow {
    media_file_id: Uuid,
    directory_id: Uuid,
    path: String,
}

impl BookFileRow {
    fn located<'a>(&'a self, directories: &'a HashMap<Uuid, Directory>) -> Option<(DirectoryRef<'a>, BookFile<'a>)> {
        let directory = directories.get(&self.directory_id)?;
        Some((
            DirectoryRef { id: directory.id, name: &directory.name },
            BookFile { media_file_id: self.media_file_id, path: &self.path },
        ))
    }
}

/// Books. A plain scan skips an epub whose file is known, so this is the only way an existing
/// book is enriched again.
///
/// A book without a row from Open Library has its epubs parsed again: that writes the release
/// date and the ISBN and then sends `BOOK_FOUND` itself (sending it directly would have the
/// lookup run before the ISBN is stored). Straight to `BOOK_FOUND` go: such a book without
/// any epub (audiobook only), a book without a cover, a book in a series whose position or
/// original year Wikidata has not given yet, and a book without a series whose author has one
/// (its discovery may have run before that series existed, or failed at the time). Each book
/// is sent once.
pub async fn dispatch_missing_book_metadata(pool: &PgPool, library_id: Option<Uuid>) -> sqlx::Result<Events> {
    let mut conn = pool.acquire().await?;
    let mut events = Events::new();
    let directories = store::directories_by_id(&mut conn).await?;
    let mut dispatched: HashSet<Uuid> = HashSet::new();
    let without_open_library = ids(
        &mut conn,
        "select b.id from book_entity b join library_entity l on l.id = b.library_entity_id
         where l.library_type = 'BOOK'
           and not exists (select 1 from metadata_entity m
                           where m.book_entity_id = b.id and left(m.source_uri, 14) = 'openlibrary://')
           and ($1::uuid is null or l.id = $1)
         order by b.date_created, b.id",
        library_id,
    )
    .await?;
    let epubs_by_book = files_of_books(&mut conn, &without_open_library).await?;
    for book_id in without_open_library {
        dispatched.insert(book_id);
        match epubs_by_book.get(&book_id) {
            None => events::book_found(&mut events.outbox, book_id),
            Some(epubs) => {
                for (directory, file) in epubs.iter().filter_map(|epub| epub.located(&directories)) {
                    events::epub_file_found(&mut events.outbox, directory, book_id, file);
                }
            }
        }
    }
    let without_cover = ids(
        &mut conn,
        "select b.id from book_entity b join library_entity l on l.id = b.library_entity_id
         where l.library_type = 'BOOK'
           and not exists (select 1 from image_entity i where i.book_entity_id = b.id)
           and ($1::uuid is null or l.id = $1)
         order by b.date_created, b.id",
        library_id,
    )
    .await?;
    let missing_wikidata = ids(
        &mut conn,
        "select b.id from book_entity b join library_entity l on l.id = b.library_entity_id
         where l.library_type = 'BOOK'
           and b.series_entity_id is not null
           and (b.series_index is null
                or not exists (select 1 from metadata_entity m
                               where m.book_entity_id = b.id and left(m.source_uri, 11) = 'wikidata://'))
           and ($1::uuid is null or l.id = $1)
         order by b.date_created, b.id",
        library_id,
    )
    .await?;
    let seriesless = ids(
        &mut conn,
        "select b.id from book_entity b join library_entity l on l.id = b.library_entity_id
         where l.library_type = 'BOOK'
           and b.series_entity_id is null
           and b.person_entity_id is not null
           and exists (select 1 from series_entity s where s.person_entity_id = b.person_entity_id)
           and ($1::uuid is null or l.id = $1)
         order by b.date_created, b.id",
        library_id,
    )
    .await?;
    for book_id in without_cover.into_iter().chain(missing_wikidata).chain(seriesless) {
        if dispatched.insert(book_id) {
            events::book_found(&mut events.outbox, book_id);
        }
    }
    Ok(events)
}

/// The series-by-prefix heuristic per author, and the removal of series no book is in any
/// more, in one transaction of its own.
pub async fn apply_book_series_heuristics(pool: &PgPool, library_id: Option<Uuid>) -> sqlx::Result<Events> {
    let mut tx = pool.begin().await?;
    let mut raised = DomainOutbox::new();
    let authors = ids(
        &mut tx,
        "select distinct b.person_entity_id from book_entity b join library_entity l on l.id = b.library_entity_id
         where l.library_type = 'BOOK'
           and b.person_entity_id is not null
           and ($1::uuid is null or l.id = $1)
         order by b.person_entity_id",
        library_id,
    )
    .await?;
    for author_id in authors {
        book_series::apply_prefix_heuristic(&mut tx, &mut raised, author_id).await?;
    }
    book_series::cleanup_orphan_series(&mut tx).await?;
    tx.commit().await?;
    let mut events = Events::new();
    events.absorb(raised);
    Ok(events)
}

/// A book that still lacks a series or its position has its `album.nfo` read again: for a
/// book without an epub that file is the only local source, and a plain scan never sends
/// `NFO_FILE_FOUND` again for a file it knows. Runs after the prefix heuristic, so that a
/// series assigned there gets its position in the same pass. The handler only fills what is
/// missing, so sending again does no harm and stops once both are set.
pub async fn dispatch_book_series_nfo(pool: &PgPool, library_id: Option<Uuid>) -> sqlx::Result<Events> {
    let mut conn = pool.acquire().await?;
    let mut events = Events::new();
    let directories = store::directories_by_id(&mut conn).await?;
    let nfo_files: Vec<(Uuid, String)> = sqlx::query_as(
        "select o.directory_entity_id, o.path
         from book_entity b
         join library_entity l on l.id = b.library_entity_id
         join metadata_entity m on m.book_entity_id = b.id
         join other_path_file_entity o on o.metadata_entity_id = m.id
         where l.library_type = 'BOOK'
           and (b.series_entity_id is null or b.series_index is null)
           and left(m.source_uri, 7) = 'file://'
           and right(m.source_uri, 4) = '.nfo'
           and ($1::uuid is null or l.id = $1)
         order by b.date_created, b.id, m.date_created, m.id, o.id",
    )
    .bind(library_id)
    .fetch_all(&mut *conn)
    .await?;
    for (directory_id, path) in nfo_files {
        if let Some(directory) = directories.get(&directory_id) {
            events::nfo_file_found(&mut events.outbox, DirectoryRef { id: directory.id, name: &directory.name }, &path);
        }
    }
    Ok(events)
}

/// Comics: a series without metadata is looked up again, and a volume without a cover has its
/// files parsed again (which also reads the page count and the `ComicInfo.xml` inside). An
/// epub volume goes the way of a book's epub.
pub async fn dispatch_missing_comic_metadata(pool: &PgPool, library_id: Option<Uuid>) -> sqlx::Result<Events> {
    let mut conn = pool.acquire().await?;
    let mut events = Events::new();
    let series = ids(
        &mut conn,
        "select s.id from series_entity s join library_entity l on l.id = s.library_entity_id
         where l.library_type = 'COMIC'
           and not exists (select 1 from metadata_entity m where m.series_entity_id = s.id)
           and ($1::uuid is null or l.id = $1)
         order by s.date_created, s.id",
        library_id,
    )
    .await?;
    for series_id in series {
        events::comic_series_found(&mut events.outbox, series_id);
    }
    let directories = store::directories_by_id(&mut conn).await?;
    let without_cover = ids(
        &mut conn,
        "select b.id from book_entity b join library_entity l on l.id = b.library_entity_id
         where l.library_type = 'COMIC'
           and not exists (select 1 from image_entity i where i.book_entity_id = b.id)
           and ($1::uuid is null or l.id = $1)
         order by b.date_created, b.id",
        library_id,
    )
    .await?;
    let files_by_volume = files_of_books(&mut conn, &without_cover).await?;
    for volume_id in without_cover {
        for file in files_by_volume.get(&volume_id).into_iter().flatten() {
            if let Some((directory, file)) = file.located(&directories) {
                events::comic_volume_file_found(&mut events.outbox, directory, volume_id, file);
            }
        }
    }
    Ok(events)
}

/// Games without artwork have their enrichment run again: that is where a PS3 game's icon and
/// a Steam game's store artwork are picked up, and a scan never enriches an unchanged game
/// again. The icons of achievements hang off the game too but are no artwork.
pub async fn dispatch_missing_game_artwork(pool: &PgPool, library_id: Option<Uuid>) -> sqlx::Result<Events> {
    let mut conn = pool.acquire().await?;
    let mut events = Events::new();
    let games = ids(
        &mut conn,
        "select g.id from game_entity g
         where not exists (select 1 from image_entity i where i.game_entity_id = g.id and i.type is distinct from 'ICON')
           and ($1::uuid is null or g.library_entity_id = $1)
         order by g.date_created, g.id",
        library_id,
    )
    .await?;
    for game_id in games {
        events::game_found(&mut events.outbox, game_id);
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{V, World};
    use ister_wire::messages::{
        AlbumFoundData, AudioFileFoundData, BookFoundData, ComicFileFoundData, ComicSeriesFoundData, EpisodeFoundData,
        EpubFileFoundData, GameFoundData, MovieFoundData, NfoFileFoundData, PersonFoundData, SearchIndexRequestedData,
        ShowFoundData,
    };
    use ister_wire::WireMessage;

    /// A metadata row of an item, with the source it came from.
    async fn metadata(world: &World, owner: &str, id: Uuid, source_uri: Option<&str>) -> Uuid {
        let mut columns = vec![(owner, V::from(id))];
        if let Some(source_uri) = source_uri {
            columns.push(("source_uri", V::from(source_uri)));
        }
        world.insert("metadata_entity", &columns).await
    }

    async fn game(world: &World, library: Uuid, name: &str) -> Uuid {
        world
            .insert(
                "game_entity",
                &[
                    ("library_entity_id", V::from(library)),
                    ("platform", V::from("PS3")),
                    ("form", V::from("PS3_FOLDER")),
                    ("name", V::from(name)),
                ],
            )
            .await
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
    async fn video_without_metadata_or_tmdb_details_is_found_again_once_each() {
        let Some(world) = World::create().await else { return };
        let shows = world.library("SHOW").await;
        let movies = world.library("MOVIE").await;
        let show = world.show(shows, "Bare", 2000).await;
        let season = world.season(show, 1).await;
        let episode = world.episode(show, season, 1).await;
        let movie = world.movie(movies, "Bare", 2000).await;
        // Metadata from an NFO file, but TMDB never filled in the details.
        let unenriched_show = world.show(shows, "Nfo only", 2001).await;
        metadata(&world, "show_entity_id", unenriched_show, None).await;
        let unenriched_movie = world.movie(movies, "Nfo only", 2001).await;
        metadata(&world, "movie_entity_id", unenriched_movie, None).await;
        // Complete: left alone.
        let complete_show = world.show(shows, "Complete", 2002).await;
        world.update("show_entity", complete_show, &[("tmdb_id", V::from(1))]).await;
        metadata(&world, "show_entity_id", complete_show, None).await;
        let complete_episode = world.episode(complete_show, world.season(complete_show, 1).await, 1).await;
        metadata(&world, "episode_entity_id", complete_episode, None).await;
        let complete_movie = world.movie(movies, "Complete", 2002).await;
        world.update("movie_entity", complete_movie, &[("tmdb_id", V::from(2))]).await;
        metadata(&world, "movie_entity_id", complete_movie, None).await;

        let events = dispatch_missing_video_metadata(world.pool(), None).await.unwrap();

        let found: Vec<_> = events.sent::<ShowFoundData>().into_iter().map(|(_, data)| data.show_id).collect();
        assert_eq!(found, [Some(show), Some(unenriched_show)]);
        let found: Vec<_> = events.sent::<EpisodeFoundData>().into_iter().map(|(_, data)| data.episode_id).collect();
        assert_eq!(found, [Some(episode)]);
        let found: Vec<_> = events.sent::<MovieFoundData>().into_iter().map(|(_, data)| data.movie_id).collect();
        assert_eq!(found, [Some(movie), Some(unenriched_movie)]);

        let events = dispatch_missing_video_metadata(world.pool(), Some(movies)).await.unwrap();
        assert!(events.sent::<ShowFoundData>().is_empty() && events.sent::<EpisodeFoundData>().is_empty());
        assert_eq!(events.sent::<MovieFoundData>().len(), 2);
        let events = dispatch_missing_video_metadata(world.pool(), Some(shows)).await.unwrap();
        assert_eq!(events.sent::<ShowFoundData>().len(), 2);
        assert_eq!(events.sent::<EpisodeFoundData>().len(), 1);
        assert!(events.sent::<MovieFoundData>().is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn persons_without_metadata_go_to_every_node_and_never_to_one() {
        let Some(world) = World::create().await else { return };
        let music = world.library("MUSIC").await;
        let books = world.library("BOOK").await;
        world.directory("music", Some(music)).await;
        let author = world.person(Some(books), "Author").await;
        let artist = world.person(Some(music), "Artist").await;
        let known = world.person(Some(music), "Known").await;
        metadata(&world, "person_entity_id", known, None).await;
        // Only TMDB knows this one: a cast member is not part of the backfill.
        world.person(None, "Actor").await;

        let events = dispatch_missing_person_metadata(world.pool(), None).await.unwrap();

        let sent = events.sent::<PersonFoundData>();
        assert!(sent.iter().all(|(queue, _)| queue == "app.ister.server.PersonFound"));
        let ids: Vec<_> = sent.iter().map(|(_, data)| data.person_id).collect();
        assert_eq!(ids, [Some(artist), Some(author)]);

        let events = dispatch_missing_person_metadata(world.pool(), Some(books)).await.unwrap();
        let ids: Vec<_> = events.sent::<PersonFoundData>().into_iter().map(|(_, data)| data.person_id).collect();
        assert_eq!(ids, [Some(author)]);
        world.close().await;
    }

    #[tokio::test]
    async fn an_album_without_metadata_goes_to_its_nodes_and_one_without_an_image_to_every_node() {
        let Some(world) = World::create().await else { return };
        let music = world.library("MUSIC").await;
        let (node1, node2) = (world.node("node1").await, world.node("node2").await);
        let directory = world.directory_on("music-1", Some(music), node1).await;
        world.directory_on("music-2", Some(music), node2).await;
        world.directory_on("music-3", Some(music), node2).await;
        let artist = world.person(Some(music), "Artist").await;
        let no_metadata = world.album(music, artist, "No metadata", 2000).await;
        world.image("album_entity_id", no_metadata, "COVER", false).await;
        let no_image = world.album(music, artist, "No image", 2001).await;
        metadata(&world, "album_entity_id", no_image, None).await;
        let bare_track = track(&world, no_image, artist, 1).await;
        world.media_file(directory, "/media/music-1/a/01.flac", "track_entity_id", bare_track).await;
        let known_track = track(&world, no_image, artist, 2).await;
        world.media_file(directory, "/media/music-1/a/02.flac", "track_entity_id", known_track).await;
        metadata(&world, "track_entity_id", known_track, None).await;
        // Another library's albums are not in a scoped run.
        let other = world.library("MUSIC").await;
        let other_album = world.album(other, world.person(Some(other), "Other").await, "Other", 2002).await;

        let events = dispatch_missing_music_metadata(world.pool(), Some(music)).await.unwrap();

        let found: Vec<_> = events.sent::<AlbumFoundData>().into_iter().map(|(queue, data)| (queue, data.album_id)).collect();
        assert_eq!(
            found,
            [
                ("app.ister.server.AlbumFound.node1".to_string(), Some(no_metadata)),
                ("app.ister.server.AlbumFound.node2".to_string(), Some(no_metadata)),
                ("app.ister.server.AlbumFound".to_string(), Some(no_image)),
            ]
        );
        let files = events.sent::<AudioFileFoundData>();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, "app.ister.server.AudioFileFound.music-1");
        assert_eq!(files[0].1.directory_entity_uuid, Some(directory));
        assert_eq!(files[0].1.track_entity_uuid, Some(bare_track));
        assert_eq!(files[0].1.path.as_deref(), Some("/media/music-1/a/01.flac"));

        // The other library has no directory: its album reaches no node, only the cover lookup.
        let events = dispatch_missing_music_metadata(world.pool(), None).await.unwrap();
        let found = events.sent::<AlbumFoundData>();
        assert_eq!(found.len(), 4);
        assert_eq!(found[3], ("app.ister.server.AlbumFound".to_string(), found[3].1.clone()));
        assert_eq!(found[3].1.album_id, Some(other_album));
        world.close().await;
    }

    #[tokio::test]
    async fn a_book_without_an_open_library_row_has_its_epub_parsed_again() {
        let Some(world) = World::create().await else { return };
        let books = world.library("BOOK").await;
        let directory = world.directory("books", Some(books)).await;
        let author = world.person(Some(books), "Author").await;
        let book = world.book(books, Some(author), "Book").await;
        world.image("book_entity_id", book, "COVER", false).await;
        metadata(&world, "book_entity_id", book, Some("file:///media/books/Author/Book.epub")).await;
        let epub = world.media_file(directory, "/media/books/Author/Book.epub", "book_entity_id", book).await;
        // Complete: an Open Library row and a cover.
        let complete = world.book(books, Some(author), "Complete").await;
        world.image("book_entity_id", complete, "COVER", false).await;
        metadata(&world, "book_entity_id", complete, Some("openlibrary://works/OL1W")).await;
        world.media_file(directory, "/media/books/Author/Complete.epub", "book_entity_id", complete).await;

        let events = dispatch_missing_book_metadata(world.pool(), None).await.unwrap();

        let sent = events.sent::<EpubFileFoundData>();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "app.ister.server.EpubFileFound.books");
        assert_eq!(sent[0].1.directory_entity_uuid, Some(directory));
        assert_eq!(sent[0].1.book_entity_uuid, Some(book));
        assert_eq!(sent[0].1.media_file_entity_uuid, Some(epub));
        // BOOK_FOUND follows from the parse, once the ISBN is stored.
        assert!(events.sent::<BookFoundData>().is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn books_that_need_only_the_lookup_are_found_directly_and_once() {
        let Some(world) = World::create().await else { return };
        let books = world.library("BOOK").await;
        let author = world.person(Some(books), "Author").await;
        let open_library = |book| metadata(&world, "book_entity_id", book, Some("openlibrary://works/OL1W"));
        // No Open Library row and no epub (audiobook only), and no cover either: still once.
        let audiobook = world.book(books, Some(author), "Audiobook").await;
        let coverless = world.book(books, Some(author), "Coverless").await;
        open_library(coverless).await;
        // In a series, but Wikidata gave no position yet.
        let series = world.series(books, Some(author), "Series").await;
        let unplaced = world.book(books, Some(author), "Unplaced").await;
        world.update("book_entity", unplaced, &[("series_entity_id", V::from(series))]).await;
        world.image("book_entity_id", unplaced, "COVER", false).await;
        open_library(unplaced).await;
        // In a series with a position, but no Wikidata row (the original year is missing).
        let no_wikidata = world.book(books, Some(author), "No wikidata").await;
        world
            .update("book_entity", no_wikidata, &[("series_entity_id", V::from(series)), ("series_index", V::from(2.0))])
            .await;
        world.image("book_entity_id", no_wikidata, "COVER", false).await;
        open_library(no_wikidata).await;
        // Complete in its series.
        let placed = world.book(books, Some(author), "Placed").await;
        world.update("book_entity", placed, &[("series_entity_id", V::from(series)), ("series_index", V::from(1.0))]).await;
        world.image("book_entity_id", placed, "COVER", false).await;
        open_library(placed).await;
        metadata(&world, "book_entity_id", placed, Some("wikidata://Q1")).await;
        // Without a series, while its author has one.
        let seriesless = world.book(books, Some(author), "Seriesless").await;
        world.image("book_entity_id", seriesless, "COVER", false).await;
        open_library(seriesless).await;
        // Without a series, and its author has none: nothing to discover.
        let loner = world.person(Some(books), "Loner").await;
        let standalone = world.book(books, Some(loner), "Standalone").await;
        world.image("book_entity_id", standalone, "COVER", false).await;
        open_library(standalone).await;

        let events = dispatch_missing_book_metadata(world.pool(), Some(books)).await.unwrap();

        assert!(events.sent::<EpubFileFoundData>().is_empty());
        let sent = events.sent::<BookFoundData>();
        assert!(sent.iter().all(|(queue, _)| queue == "app.ister.server.BookFound"));
        let ids: Vec<_> = sent.iter().map(|(_, data)| data.book_id).collect();
        assert_eq!(ids, [Some(audiobook), Some(coverless), Some(unplaced), Some(no_wikidata), Some(seriesless)]);

        let other = world.library("BOOK").await;
        assert!(dispatch_missing_book_metadata(world.pool(), Some(other)).await.unwrap().is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn the_series_heuristic_runs_once_per_author_and_orphan_series_are_removed() {
        let Some(world) = World::create().await else { return };
        let books = world.library("BOOK").await;
        let author = world.person(Some(books), "Author").await;
        let first = world.book(books, Some(author), "Saga - One").await;
        let second = world.book(books, Some(author), "Saga - Two").await;
        let single = world.book(books, Some(author), "Other - Alone").await;
        let orphan = world.series(books, Some(author), "Nobody is in this").await;
        // An author elsewhere is not part of a scoped run.
        let other = world.library("BOOK").await;
        let other_author = world.person(Some(other), "Elsewhere").await;
        let elsewhere = world.book(other, Some(other_author), "Cycle - One").await;
        world.book(other, Some(other_author), "Cycle - Two").await;

        let events = apply_book_series_heuristics(world.pool(), Some(books)).await.unwrap();

        let series_of = |book| world.row::<(Option<Uuid>, Option<String>)>("book_entity", "series_entity_id, title", book);
        let (series, title) = series_of(first).await;
        assert!(series.is_some());
        assert_eq!(title.as_deref(), Some("One"));
        assert_eq!(series_of(second).await.0, series);
        assert_eq!(series_of(single).await, (None, None));
        assert_eq!(series_of(elsewhere).await.0, None);
        let names: Vec<(String,)> = world.rows("select name from series_entity order by name", None).await;
        assert_eq!(names, [("Saga".to_string(),)]);
        assert_eq!(world.count("select count(*) from series_entity where id = $1", Some(orphan)).await, 0);
        // The two books got a display title: both are indexed again, and nothing else is sent.
        assert_eq!(events.sent::<SearchIndexRequestedData>().len(), 2);
        assert_eq!(events.messages().len(), 2);

        let again = apply_book_series_heuristics(world.pool(), None).await.unwrap();
        assert_eq!(again.sent::<SearchIndexRequestedData>().len(), 2);
        assert!(series_of(elsewhere).await.0.is_some());
        world.close().await;
    }

    #[tokio::test]
    async fn a_book_without_series_or_position_has_its_nfo_read_again() {
        let Some(world) = World::create().await else { return };
        let books = world.library("BOOK").await;
        let directory = world.directory("books", Some(books)).await;
        let author = world.person(Some(books), "Author").await;
        let series = world.series(books, Some(author), "Series").await;
        let nfo_file = |book: Uuid, path: &'static str, source: &'static str| {
            let world = &world;
            async move {
                let row = metadata(world, "book_entity_id", book, Some(source)).await;
                world
                    .insert(
                        "other_path_file_entity",
                        &[
                            ("directory_entity_id", V::from(directory)),
                            ("path", V::from(path)),
                            ("path_file_type", V::from("NFO")),
                            ("metadata_entity_id", V::from(row)),
                        ],
                    )
                    .await
            }
        };
        // In a series without a position: only the NFO row counts, not the epub's own row.
        let book = world.book(books, Some(author), "Book").await;
        world.update("book_entity", book, &[("series_entity_id", V::from(series))]).await;
        nfo_file(book, "/media/books/Author/Book/album.nfo", "file:///media/books/Author/Book/album.nfo").await;
        nfo_file(book, "/media/books/Author/Book.epub", "file:///media/books/Author/Book.epub").await;
        metadata(&world, "book_entity_id", book, Some("openlibrary://works/OL1W")).await;
        // An NFO row whose file row is gone has nothing to send.
        metadata(&world, "book_entity_id", book, Some("file:///media/books/Author/Book/gone.nfo")).await;
        // Series and position known: left alone.
        let placed = world.book(books, Some(author), "Placed").await;
        world.update("book_entity", placed, &[("series_entity_id", V::from(series)), ("series_index", V::from(1.0))]).await;
        nfo_file(placed, "/media/books/Author/Placed/album.nfo", "file:///media/books/Author/Placed/album.nfo").await;

        let events = dispatch_book_series_nfo(world.pool(), None).await.unwrap();

        let sent = events.sent::<NfoFileFoundData>();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "app.ister.server.NfoFileFound.books");
        assert_eq!(sent[0].1.directory_entity_uuid, Some(directory));
        assert_eq!(sent[0].1.path.as_deref(), Some("/media/books/Author/Book/album.nfo"));

        let other = world.library("BOOK").await;
        assert!(dispatch_book_series_nfo(world.pool(), Some(other)).await.unwrap().is_empty());
        assert_eq!(dispatch_book_series_nfo(world.pool(), Some(books)).await.unwrap().messages().len(), 1);
        world.close().await;
    }

    #[tokio::test]
    async fn a_comic_series_without_metadata_is_looked_up_and_a_coverless_volume_parsed_again() {
        let Some(world) = World::create().await else { return };
        let comics = world.library("COMIC").await;
        let directory = world.directory("comics", Some(comics)).await;
        let series = world.series(comics, None, "Series").await;
        let known = world.series(comics, None, "Known").await;
        metadata(&world, "series_entity_id", known, None).await;
        let volume = world.book(comics, None, "Vol 1").await;
        world.update("book_entity", volume, &[("series_entity_id", V::from(series))]).await;
        let cbz = world.media_file(directory, "/media/comics/Series/Vol 1.cbz", "book_entity_id", volume).await;
        let covered = world.book(comics, None, "Vol 2").await;
        world.image("book_entity_id", covered, "COVER", false).await;
        world.media_file(directory, "/media/comics/Series/Vol 2.cbz", "book_entity_id", covered).await;

        let events = dispatch_missing_comic_metadata(world.pool(), Some(comics)).await.unwrap();

        let found = events.sent::<ComicSeriesFoundData>();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1.series_id, Some(series));
        let sent = events.sent::<ComicFileFoundData>();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "app.ister.server.ComicFileFound.comics");
        assert_eq!(sent[0].1.directory_entity_uuid, Some(directory));
        assert_eq!(sent[0].1.book_entity_uuid, Some(volume));
        assert_eq!(sent[0].1.media_file_entity_uuid, Some(cbz));
        assert_eq!(sent[0].1.path.as_deref(), Some("/media/comics/Series/Vol 1.cbz"));

        let other = world.library("COMIC").await;
        assert!(dispatch_missing_comic_metadata(world.pool(), Some(other)).await.unwrap().is_empty());
        assert_eq!(dispatch_missing_comic_metadata(world.pool(), None).await.unwrap().messages().len(), 2);
        world.close().await;
    }

    #[tokio::test]
    async fn games_without_artwork_are_enriched_again_only_in_the_given_library() {
        let Some(world) = World::create().await else { return };
        let games = world.library("GAME").await;
        let bare = game(&world, games, "Bare").await;
        // An achievement's icon is no artwork.
        let icons_only = game(&world, games, "Icons only").await;
        world.image("game_entity_id", icons_only, "ICON", false).await;
        let covered = game(&world, games, "Covered").await;
        world.image("game_entity_id", covered, "COVER", false).await;
        world.image("game_entity_id", covered, "ICON", false).await;
        let other = world.library("GAME").await;
        let elsewhere = game(&world, other, "Elsewhere").await;

        let events = dispatch_missing_game_artwork(world.pool(), Some(games)).await.unwrap();

        let sent = events.sent::<GameFoundData>();
        assert!(sent.iter().all(|(queue, _)| queue == "app.ister.server.GameFound"));
        let ids: Vec<_> = sent.iter().map(|(_, data)| data.game_id).collect();
        assert_eq!(ids, [Some(bare), Some(icons_only)]);

        let events = dispatch_missing_game_artwork(world.pool(), None).await.unwrap();
        let ids: Vec<_> = events.sent::<GameFoundData>().into_iter().map(|(_, data)| data.game_id).collect();
        assert_eq!(ids, [Some(bare), Some(icons_only), Some(elsewhere)]);
        world.close().await;
    }

    #[tokio::test]
    async fn the_handler_runs_all_eight_steps_in_order_for_the_library() {
        let Some(world) = World::create().await else { return };
        let handler = MetadataBackfillHandler::new(world.deps.clone());
        assert_eq!(handler.handles(), EventType::MetadataBackfillRequested);
        let books = world.library("BOOK").await;
        let directory = world.directory("books", Some(books)).await;
        let author = world.person(Some(books), "Author").await;
        let first = world.book(books, Some(author), "Saga - One").await;
        let second = world.book(books, Some(author), "Saga - Two").await;
        let nfo = metadata(&world, "book_entity_id", first, Some("file:///media/books/Author/Saga - One/album.nfo")).await;
        world
            .insert(
                "other_path_file_entity",
                &[
                    ("directory_entity_id", V::from(directory)),
                    ("path", V::from("/media/books/Author/Saga - One/album.nfo")),
                    ("path_file_type", V::from("NFO")),
                    ("metadata_entity_id", V::from(nfo)),
                ],
            )
            .await;
        // Another library's movie: out of scope.
        let movies = world.library("MOVIE").await;
        world.movie(movies, "Alien", 1979).await;
        let message = |library_id| MetadataBackfillRequestedData {
            event_type: Some(EventType::MetadataBackfillRequested),
            library_id,
            ..Default::default()
        };

        let events = handler.run(&message(Some(books))).await.unwrap();

        assert!(events.sent::<MovieFoundData>().is_empty());
        let types: Vec<_> = events.messages().iter().map(|message| message.type_id).collect();
        assert_eq!(
            types,
            [
                PersonFoundData::TYPE_ID,
                BookFoundData::TYPE_ID,
                BookFoundData::TYPE_ID,
                SearchIndexRequestedData::TYPE_ID,
                SearchIndexRequestedData::TYPE_ID,
                NfoFileFoundData::TYPE_ID,
            ]
        );
        let found: Vec<_> = events.sent::<BookFoundData>().into_iter().map(|(_, data)| data.book_id).collect();
        assert_eq!(found, [Some(first), Some(second)]);
        // The heuristic step ran between the book step and the NFO step.
        assert_eq!(world.count("select count(*) from series_entity", None).await, 1);
        assert_eq!(events.sent::<SearchIndexRequestedData>().len(), 2);

        let events = handler.run(&message(None)).await.unwrap();
        assert_eq!(events.sent::<MovieFoundData>().len(), 1);
        world.close().await;
    }
}
