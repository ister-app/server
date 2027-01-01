//! The events a change raises, and the jobs that keep the library tidy: merging duplicates,
//! removing what a scan left empty, transcoding ahead, and reporting what does not add up.

mod common;

use chrono::Utc;
use common::{World, raised};
use ister_db::rows::{PlayQueue, Rating};
use ister_domain::consistency::{self, Check};
use ister_domain::events::{self, Message, Outbox};
use ister_domain::prefetch::{PlayQueuePrefetch, PrefetchConfig};
use ister_domain::{continue_watching, merge, orphans, scanner};
use ister_wire::EventType;
use ister_wire::enums::{SearchEntityType, SearchIndexAction, SubtitleFormat};
use uuid::Uuid;

// ===== Events =====

#[tokio::test]
async fn every_found_event_carries_its_id_and_goes_to_its_own_queue() {
    let id = Uuid::new_v4();
    let mut outbox = Outbox::new();
    outbox.movie_found(id);
    outbox.show_found(id);
    outbox.episode_found(id);
    outbox.person_found(id);
    outbox.album_found(id);
    outbox.book_found(id);
    outbox.game_found(id);
    outbox.comic_series_found(id);

    let found: Vec<String> = raised(&outbox).into_iter().filter(|line| !line.starts_with("SearchIndex")).collect();
    assert_eq!(
        found,
        ["MovieFound", "ShowFound", "EpisodeFound", "PersonFound", "AlbumFound", "BookFound", "GameFound", "ComicSeriesFound"]
            .map(|queue| format!("{queue} {id}"))
    );
    let event_types: Vec<Option<EventType>> = outbox
        .events()
        .iter()
        .filter_map(|event| match &event.message {
            Message::MovieFound(data) => Some(data.event_type),
            Message::ShowFound(data) => Some(data.event_type),
            Message::EpisodeFound(data) => Some(data.event_type),
            Message::PersonFound(data) => Some(data.event_type),
            Message::AlbumFound(data) => Some(data.event_type),
            Message::BookFound(data) => Some(data.event_type),
            Message::GameFound(data) => Some(data.event_type),
            Message::ComicSeriesFound(data) => Some(data.event_type),
            _ => None,
        })
        .collect();
    assert_eq!(
        event_types,
        [
            EventType::MovieFound,
            EventType::ShowFound,
            EventType::EpisodeFound,
            EventType::PersonFound,
            EventType::AlbumFound,
            EventType::BookFound,
            EventType::GameFound,
            EventType::ComicSeriesFound,
        ]
        .map(Some)
    );
}

/// What is found is also made searchable, in the same breath; a comic series is not searchable.
#[tokio::test]
async fn a_found_event_also_indexes_what_was_found() {
    let id = Uuid::new_v4();
    let mut outbox = Outbox::new();
    outbox.movie_found(id);
    assert_eq!(outbox.events().len(), 2);
    let Message::SearchIndexRequested(data) = &outbox.events()[1].message else { panic!("not an index request") };
    assert_eq!(outbox.events()[1].queue, "app.ister.server.SearchIndexRequested");
    assert_eq!(data.event_type, Some(EventType::SearchIndexRequested));
    assert_eq!(data.entity_type, Some(SearchEntityType::Movie));
    assert_eq!(data.entity_id, Some(id));
    assert_eq!(data.action, Some(SearchIndexAction::Upsert));

    let mut all = Outbox::new();
    all.show_found(id);
    all.episode_found(id);
    all.person_found(id);
    all.album_found(id);
    all.book_found(id);
    all.game_found(id);
    all.comic_series_found(id);
    let indexed: Vec<String> = raised(&all).into_iter().filter(|line| line.starts_with("SearchIndex")).collect();
    assert_eq!(
        indexed,
        ["Show", "Episode", "Person", "Album", "Book", "Game"]
            .map(|entity| format!("SearchIndexRequested upsert {entity} {id}"))
    );
}

#[tokio::test]
async fn search_delete_and_reindex_and_taking_the_events_out() {
    let id = Uuid::new_v4();
    let mut outbox = Outbox::new();
    assert!(outbox.is_empty());
    outbox.search_delete(SearchEntityType::Show, id);
    outbox.search_reindex();

    let Message::SearchIndexRequested(delete) = &outbox.events()[0].message else { panic!("not an index request") };
    assert_eq!(delete.entity_type, Some(SearchEntityType::Show));
    assert_eq!(delete.entity_id, Some(id));
    assert_eq!(delete.action, Some(SearchIndexAction::Delete));
    let Message::SearchReindexRequested(reindex) = &outbox.events()[1].message else { panic!("not a reindex request") };
    assert_eq!(reindex.event_type, Some(EventType::SearchReindexRequested));
    assert_eq!(outbox.events()[1].queue, "app.ister.server.SearchReindexRequested");

    let taken = outbox.take();
    assert_eq!(taken.len(), 2);
    assert!(outbox.is_empty());
}

/// The outbox is what makes "after the commit" possible: its events reach the broker in the
/// order they were raised, each with the type name a consumer picks its message class by.
#[tokio::test]
async fn an_outbox_publishes_its_events_in_order_and_empties_itself() {
    use lapin::options::{BasicGetOptions, QueueDeclareOptions};
    use lapin::types::{AMQPValue, FieldTable};

    let Ok(uri) = std::env::var("ISTER_TEST_AMQP") else { return };
    let broker = ister_core::messaging::Broker::from_uri(&uri);
    // A queue of this test's own, so that nothing else on the broker sees these messages.
    let queue = format!("ister-domain-test.{}", Uuid::new_v4());
    let channel = broker.channel().await.unwrap();
    channel
        .queue_declare(
            queue.as_str().into(),
            QueueDeclareOptions { exclusive: true, auto_delete: true, ..Default::default() },
            FieldTable::default(),
        )
        .await
        .unwrap();

    let movie = Uuid::new_v4();
    let mut raised_first = Outbox::new();
    raised_first.movie_found(movie);
    let mut outbox = Outbox::new();
    for event in raised_first.take() {
        outbox.push(events::Event { queue: queue.clone(), message: event.message });
    }
    let sender = ister_core::messaging::MessageSender::new(broker);
    outbox.publish(&sender).await.unwrap();
    assert!(outbox.is_empty());

    let mut received = Vec::new();
    while let Some(message) = channel.basic_get(queue.as_str().into(), BasicGetOptions { no_ack: true }).await.unwrap() {
        let type_id = match message.delivery.properties.headers().as_ref().and_then(|headers| headers.inner().get("__TypeId__")) {
            Some(AMQPValue::LongString(text)) => String::from_utf8_lossy(text.as_bytes()).into_owned(),
            other => panic!("no type id header: {other:?}"),
        };
        let body: serde_json::Value = serde_json::from_slice(&message.delivery.data).unwrap();
        received.push((type_id, body));
    }
    assert_eq!(received.len(), 2);
    assert_eq!(received[0].0, "app.ister.core.eventdata.MovieFoundData");
    assert_eq!(received[0].1["movieId"], movie.to_string());
    assert_eq!(received[0].1["eventType"], "MOVIE_FOUND");
    assert_eq!(received[1].0, "app.ister.core.eventdata.SearchIndexRequestedData");
    assert_eq!(received[1].1["entityId"], movie.to_string());
    assert_eq!(received[1].1["action"], "UPSERT");
}

// ===== Analysis events =====

#[tokio::test]
async fn the_analysis_event_follows_from_what_the_file_is() {
    let Some(world) = World::create().await else { return };
    let w = &world;
    let movies = w.library("MOVIE").await;
    let shows = w.library("SHOW").await;
    let music = w.library("MUSIC").await;
    let books = w.library("BOOK").await;
    let comics = w.library("COMIC").await;
    let movie_dir = w.directory_row(w.directory("movies-1", Some(movies)).await).await;
    let show_dir = w.directory_row(w.directory("shows-1", Some(shows)).await).await;
    let music_dir = w.directory_row(w.directory("music-1", Some(music)).await).await;
    let book_dir = w.directory_row(w.directory("books-1", Some(books)).await).await;
    let comic_dir = w.directory_row(w.directory("comics-1", Some(comics)).await).await;
    let mut conn = w.conn().await;

    // A film.
    let movie = w.movie(movies, "Film", 2020).await;
    let film = w.media_file_row(w.media_file(movie_dir.id, "/m/film.mkv", "movie_entity_id", movie).await).await;
    assert!(events::has_analysis_event(&film));
    let event = events::analysis_event(&mut conn, &movie_dir, &film).await.unwrap();
    assert_eq!(event.queue, "app.ister.server.MediaFileFound.movies-1");
    let Message::MediaFileFound(data) = event.message else { panic!("not a media file event") };
    assert_eq!(data.event_type, Some(EventType::MediaFileFound));
    assert_eq!(data.directory_entity_uuid, Some(movie_dir.id));
    assert_eq!(data.movie_entity_uuid, Some(movie));
    assert_eq!(data.episode_entity_uuid, None);
    assert_eq!(data.episode_entity_uui_ds, None);
    assert_eq!(data.path.as_deref(), Some("/m/film.mkv"));

    // A file with two episodes names both, in the order they are in the file.
    let show = w.show(shows, "Show", 2020).await;
    let season = w.season(show, 1).await;
    let episode1 = w.episode(show, season, 1).await;
    let episode2 = w.episode(show, season, 2).await;
    let double = w.media_file(show_dir.id, "/s/s01e01-e02.mkv", "episode_entity_id", episode1).await;
    for (part, episode) in [(2, episode2), (1, episode1)] {
        sqlx::query(
            "insert into media_file_episode_entity
               (id, date_created, date_updated, media_file_entity_id, episode_entity_id, part_number,
                start_in_milliseconds, duration_in_milliseconds)
             values (gen_random_uuid(), now(), now(), $1, $2, $3, 0, 1)",
        )
        .bind(double)
        .bind(episode)
        .bind(part)
        .execute(w.pool())
        .await
        .unwrap();
    }
    let event = events::analysis_event(&mut conn, &show_dir, &w.media_file_row(double).await).await.unwrap();
    assert_eq!(event.queue, "app.ister.server.MediaFileFound.shows-1");
    let Message::MediaFileFound(data) = event.message else { panic!("not a media file event") };
    assert_eq!(data.episode_entity_uuid, Some(episode1));
    assert_eq!(data.episode_entity_uui_ds, Some(vec![episode1, episode2]));

    // A track and an audiobook chapter are audio.
    let artist = w.person(Some(music), "Artist").await;
    let album = w.album(music, artist, "Album", 2020).await;
    let track = w.track(artist, album, 1, 1).await;
    let song = w.media_file_row(w.media_file(music_dir.id, "/a/01.flac", "track_entity_id", track).await).await;
    let event = events::analysis_event(&mut conn, &music_dir, &song).await.unwrap();
    assert_eq!(event.queue, "app.ister.server.AudioFileFound.music-1");
    let Message::AudioFileFound(data) = event.message else { panic!("not an audio event") };
    assert_eq!(data.event_type, Some(EventType::AudioFileFound));
    assert_eq!((data.directory_entity_uuid, data.track_entity_uuid, data.chapter_entity_uuid), (Some(music_dir.id), Some(track), None));
    assert_eq!(data.path.as_deref(), Some("/a/01.flac"));

    let book = w.book(books, Some(artist), "Book", 0).await;
    let chapter = w.chapter(artist, book, 1).await;
    let spoken = w.media_file_row(w.media_file(book_dir.id, "/b/001.mp3", "chapter_entity_id", chapter).await).await;
    let event = events::analysis_event(&mut conn, &book_dir, &spoken).await.unwrap();
    assert_eq!(event.queue, "app.ister.server.AudioFileFound.books-1");
    let Message::AudioFileFound(data) = event.message else { panic!("not an audio event") };
    assert_eq!((data.track_entity_uuid, data.chapter_entity_uuid), (None, Some(chapter)));

    // An epub, in a book library and in a comic library alike.
    let epub = w.media_file_row(w.media_file(book_dir.id, "/b/Book.epub", "book_entity_id", book).await).await;
    let event = events::analysis_event(&mut conn, &book_dir, &epub).await.unwrap();
    assert_eq!(event.queue, "app.ister.server.EpubFileFound.books-1");
    let Message::EpubFileFound(data) = event.message else { panic!("not an epub event") };
    assert_eq!(data.event_type, Some(EventType::EpubFileFound));
    assert_eq!((data.directory_entity_uuid, data.book_entity_uuid, data.media_file_entity_uuid), (Some(book_dir.id), Some(book), Some(epub.id)));

    let series = w.series(comics, None, "Series").await;
    let volume = w.comic_volume(comics, series, "vol1", Some(1.0)).await;
    let comic_epub = w.media_file_row(w.media_file(comic_dir.id, "/c/vol1.EPUB", "book_entity_id", volume).await).await;
    let event = events::analysis_event(&mut conn, &comic_dir, &comic_epub).await.unwrap();
    assert_eq!(event.queue, "app.ister.server.EpubFileFound.comics-1");

    // Anything else in a comic library is a comic archive.
    let archive = w.media_file_row(w.media_file(comic_dir.id, "/c/vol1.cbz", "book_entity_id", volume).await).await;
    let event = events::analysis_event(&mut conn, &comic_dir, &archive).await.unwrap();
    assert_eq!(event.queue, "app.ister.server.ComicFileFound.comics-1");
    let Message::ComicFileFound(data) = event.message else { panic!("not a comic event") };
    assert_eq!(data.event_type, Some(EventType::ComicFileFound));
    assert_eq!((data.book_entity_uuid, data.media_file_entity_uuid), (Some(volume), Some(archive.id)));
    assert_eq!(data.path.as_deref(), Some("/c/vol1.cbz"));

    // A game file and a podcast download have no analysis event of their own.
    let game = w.game(w.library("GAME").await, "Game").await;
    let rom = w.media_file_row(w.media_file(movie_dir.id, "/g/game.sfc", "game_entity_id", game).await).await;
    assert!(!events::has_analysis_event(&rom));
    let podcast = w.podcast(w.library("PODCAST").await).await;
    let podcast_episode = w.podcast_episode(podcast, "g1", None).await;
    let download =
        w.media_file_row(w.media_file(movie_dir.id, "/p/1.mp3", "podcast_episode_entity_id", podcast_episode).await).await;
    assert!(!events::has_analysis_event(&download));
    drop(conn);
    world.close().await;
}

// ===== Movie merge =====

struct Twins {
    world: World,
    library: Uuid,
    directory: Uuid,
    source: Uuid,
    target: Uuid,
    user: Uuid,
}

impl Twins {
    async fn create() -> Option<Self> {
        let world = World::create().await?;
        let library = world.library("MOVIE").await;
        let directory = world.directory("films", Some(library)).await;
        let source = world.movie(library, "De Smurfen", 2011).await;
        let target = world.movie(library, "The Smurfs", 2011).await;
        sqlx::query("update movie_entity set tmdb_id = 41513 where id = $1").bind(target).execute(world.pool()).await.unwrap();
        let user = world.user("user-1").await;
        Some(Self { world, library, directory, source, target, user })
    }

    async fn merge(&self) -> Outbox {
        let mut outbox = Outbox::new();
        let source = self.world.movie_row(self.source).await;
        let target = self.world.movie_row(self.target).await;
        let mut tx = self.world.pool().begin().await.unwrap();
        merge::merge_movie_into(&mut tx, &mut outbox, &source, &target).await.unwrap();
        tx.commit().await.unwrap();
        outbox
    }
}

async fn queue_with(world: &World, user: Uuid, items: &[(&str, &str, Uuid)]) -> (Uuid, Vec<Uuid>) {
    let queue: Uuid = sqlx::query_scalar(
        "insert into play_queue_entity (id, date_created, date_updated, user_entity_id)
         values (gen_random_uuid(), now(), now(), $1) returning id",
    )
    .bind(user)
    .fetch_one(world.pool())
    .await
    .unwrap();
    let mut ids = Vec::new();
    for (position, (item_type, column, id)) in items.iter().enumerate() {
        ids.push(
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "insert into play_queue_item_entity (id, date_created, date_updated, play_queue_entity_id, position, type, {column})
                 values (gen_random_uuid(), now() - interval '1 hour', now() - interval '1 hour', $1, $2, $3, $4) returning id"
            )))
            .bind(queue)
            .bind(position as i32 + 1)
            .bind(item_type)
            .bind(id)
            .fetch_one(world.pool())
            .await
            .unwrap(),
        );
    }
    (queue, ids)
}

async fn playlist_with(world: &World, user: Uuid, library: Uuid, item_type: &str, column: &str, id: Uuid) -> Uuid {
    let playlist: Uuid = sqlx::query_scalar(
        "insert into playlist_entity (id, date_created, date_updated, user_entity_id, library_entity_id, name, type)
         values (gen_random_uuid(), now(), now(), $1, $2, 'List', $3) returning id",
    )
    .bind(user)
    .bind(library)
    .bind(item_type)
    .fetch_one(world.pool())
    .await
    .unwrap();
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "insert into playlist_item_entity (id, date_created, date_updated, playlist_entity_id, position, type, {column})
         values (gen_random_uuid(), now(), now(), $1, 1, $2, $3) returning id"
    )))
    .bind(playlist)
    .bind(item_type)
    .bind(id)
    .fetch_one(world.pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn a_movie_merge_moves_files_queues_and_playlists_then_drops_the_source_row() {
    let Some(t) = Twins::create().await else { return };
    let w = &t.world;
    let file = w.media_file(t.directory, "/films/De Smurfen (2011).mkv", "movie_entity_id", t.source).await;
    let file_before = w.media_file_row(file).await;
    let (_, queued) = queue_with(w, t.user, &[("MOVIE", "movie_entity_id", t.source)]).await;
    let listed = playlist_with(w, t.user, t.library, "MOVIE", "movie_entity_id", t.source).await;
    let actor = w.person(None, "Actor").await;
    sqlx::query(
        "insert into credit_entity (id, date_created, date_updated, person_entity_id, credit_type, movie_entity_id)
         values (gen_random_uuid(), now(), now(), $1, 'CAST', $2), (gen_random_uuid(), now(), now(), $1, 'CAST', $3)",
    )
    .bind(actor)
    .bind(t.source)
    .bind(t.target)
    .execute(w.pool())
    .await
    .unwrap();
    let source_image = w.image(t.directory, "movie_entity_id", t.source).await;
    let target_image = w.image(t.directory, "movie_entity_id", t.target).await;
    let source_metadata = w.metadata("movie_entity_id", t.source, Some("De Smurfen"), None).await;
    let target_metadata = w.metadata("movie_entity_id", t.target, Some("The Smurfs"), None).await;

    let outbox = t.merge().await;

    assert!(!w.exists("movie_entity", t.source).await);
    let moved = w.media_file_row(file).await;
    assert_eq!(moved.movie_entity_id, Some(t.target));
    assert_eq!(moved.date_updated, file_before.date_updated, "moving a file is not a change to it");
    assert_eq!(w.count("play_queue_item_entity", &format!("id = '{}' and movie_entity_id = '{}'", queued[0], t.target)).await, 1);
    assert_eq!(w.count("playlist_item_entity", &format!("id = '{listed}' and movie_entity_id = '{}'", t.target)).await, 1);
    // The newcomer's own credits, images and metadata go; the target keeps its own.
    assert_eq!(w.count("credit_entity", "true").await, 1);
    assert_eq!(w.count("credit_entity", &format!("movie_entity_id = '{}'", t.target)).await, 1);
    assert!(!w.exists("image_entity", source_image).await && w.exists("image_entity", target_image).await);
    assert!(!w.exists("metadata_entity", source_metadata).await && w.exists("metadata_entity", target_metadata).await);
    assert!(w.exists("person_entity", actor).await);
    assert_eq!(
        raised(&outbox),
        vec![
            format!("SearchIndexRequested delete Movie {}", t.source),
            format!("SearchIndexRequested upsert Movie {}", t.target),
        ]
    );

    // A rescan of the folder that was merged away finds the twin, and makes nothing.
    let mut rescan = Outbox::new();
    let found = scanner::get_or_create_movie(&mut *w.conn().await, &mut rescan, t.library, "De Smurfen", 2011).await.unwrap();
    assert_eq!(found.id, t.target);
    assert!(rescan.is_empty());
    t.world.close().await;
}

#[tokio::test]
async fn a_movie_merge_moves_watch_statuses_and_recomputes_continue_watching() {
    let Some(t) = Twins::create().await else { return };
    let w = &t.world;
    let status = w.watch_status_at(t.user, "movie_entity_id", t.source, false, 600_000, None).await;
    continue_watching::on_watch_status_changed(&mut *w.conn().await, &status).await.unwrap();
    assert_eq!(w.continue_watching(t.user).await[0].group_id, t.source);

    t.merge().await;

    assert_eq!(w.count("watch_status_entity", &format!("id = '{}' and movie_entity_id = '{}'", status.id, t.target)).await, 1);
    let entries = w.continue_watching(t.user).await;
    assert_eq!(entries.len(), 1, "the source's entry is gone, the target has one");
    assert_eq!((entries[0].entry_type.as_str(), entries[0].group_id, entries[0].movie_entity_id), ("MOVIE", t.target, Some(t.target)));
    t.world.close().await;
}

#[tokio::test]
async fn a_movie_merge_moves_a_rating_unless_the_user_already_rated_the_target() {
    let Some(t) = Twins::create().await else { return };
    let w = &t.world;
    let other = w.user("user-2").await;
    let moved = w.rating(t.user, "movie_entity_id", t.source, 8).await;
    let dropped = w.rating(other, "movie_entity_id", t.source, 3).await;
    let kept = w.rating(other, "movie_entity_id", t.target, 9).await;

    t.merge().await;

    let ratings: Vec<Rating> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!("select {} from rating_entity order by value", Rating::COLUMNS)))
            .fetch_all(w.pool())
            .await
            .unwrap();
    assert_eq!(ratings.iter().map(|rating| (rating.id, rating.value)).collect::<Vec<_>>(), vec![(moved, 8), (kept, 9)]);
    assert!(ratings.iter().all(|rating| rating.movie_entity_id == Some(t.target)));
    assert!(!w.exists("rating_entity", dropped).await);
    t.world.close().await;
}

// ===== Album rename and merge =====

struct Discography {
    world: World,
    library: Uuid,
    directory: Uuid,
    artist: Uuid,
    user: Uuid,
}

impl Discography {
    async fn create() -> Option<Self> {
        let world = World::create().await?;
        let library = world.library("MUSIC").await;
        let directory = world.directory("music", Some(library)).await;
        let artist = world.person(Some(library), "Miracle Of Sound").await;
        let user = world.user("user-1").await;
        Some(Self { world, library, directory, artist, user })
    }

    async fn track_with_file(&self, album: Uuid, number: i32, title: &str) -> (Uuid, Uuid) {
        let track = self.world.track(self.artist, album, number, 1).await;
        self.world.metadata("track_entity_id", track, Some(title), None).await;
        let path = format!("/music/{}.flac", Uuid::new_v4());
        let file = self.world.media_file(self.directory, &path, "track_entity_id", track).await;
        (track, file)
    }

    async fn library_row(&self) -> ister_db::rows::Library {
        self.world.library_row(self.library).await
    }
}

#[tokio::test]
async fn renaming_an_album_to_a_free_name_changes_the_row_and_looks_it_up_again() {
    let Some(d) = Discography::create().await else { return };
    let w = &d.world;
    let album = w.album(d.library, d.artist, "Level 4 [FLAC]", 0).await;
    let mut outbox = Outbox::new();
    merge::rename_album(&mut *w.conn().await, &mut outbox, &w.album_row(album).await, "Level 4", 2013).await.unwrap();

    let renamed = w.album_row(album).await;
    assert_eq!((renamed.name.as_str(), renamed.release_year), ("Level 4", 2013));
    assert!(renamed.date_updated > renamed.date_created);
    assert_eq!(raised(&outbox), vec![format!("AlbumFound {album}"), format!("SearchIndexRequested upsert Album {album}")]);

    // Already what it should be: nothing happens.
    let mut quiet = Outbox::new();
    merge::rename_album(&mut *w.conn().await, &mut quiet, &renamed, "Level 4", 2013).await.unwrap();
    assert!(quiet.is_empty());
    assert_eq!(w.album_row(album).await, renamed);
    d.world.close().await;
}

#[tokio::test]
async fn renaming_an_album_onto_an_existing_one_folds_the_two_together() {
    let Some(d) = Discography::create().await else { return };
    let w = &d.world;
    let source = w.album(d.library, d.artist, "Level 4 [FLAC]", 0).await;
    let target = w.album(d.library, d.artist, "Level 4", 2013).await;
    // Track 1 is on both; track 2 only on the album that goes.
    let (source_track1, source_file1) = d.track_with_file(source, 1, "Kickback").await;
    let (target_track1, target_file1) = d.track_with_file(target, 1, "Kickback").await;
    let (source_track2, source_file2) = d.track_with_file(source, 2, "Sovngarde Song").await;
    let play = w.watch_status(d.user, "track_entity_id", source_track1, true).await;
    w.rating(d.user, "track_entity_id", source_track1, 4).await;
    let (_, queued) = queue_with(w, d.user, &[("TRACK", "track_entity_id", source_track1)]).await;
    let listed = playlist_with(w, d.user, d.library, "TRACK", "track_entity_id", source_track1).await;

    let source_cover = w.image(d.directory, "album_entity_id", source).await;
    let moved_metadata = w.metadata("album_entity_id", source, Some("Level 4"), Some("file:///music/album.nfo")).await;
    let stale_metadata = w.metadata("album_entity_id", source, Some("Level 4"), Some("musicbrainz://release/1")).await;
    let target_metadata = w.metadata("album_entity_id", target, Some("Level 4"), Some("musicbrainz://release/1")).await;
    let other = w.user("user-2").await;
    let moved_rating = w.rating(d.user, "album_entity_id", source, 7).await;
    let dropped_rating = w.rating(other, "album_entity_id", source, 2).await;
    let kept_rating = w.rating(other, "album_entity_id", target, 9).await;

    let mut outbox = Outbox::new();
    let mut tx = w.pool().begin().await.unwrap();
    merge::rename_album(&mut tx, &mut outbox, &w.album_row(source).await, "Level 4", 2013).await.unwrap();
    tx.commit().await.unwrap();

    assert!(!w.exists("album_entity", source).await);
    assert_eq!(w.count("album_entity", "true").await, 1);
    // Of the track both had, the files and the history went to the one that stays.
    assert!(!w.exists("track_entity", source_track1).await);
    assert_eq!(w.media_file_row(source_file1).await.track_entity_id, Some(target_track1));
    assert_eq!(w.media_file_row(target_file1).await.track_entity_id, Some(target_track1));
    let track_filter = format!("track_entity_id = '{target_track1}'");
    assert_eq!(w.count("watch_status_entity", &format!("id = '{}' and {track_filter}", play.id)).await, 1);
    assert_eq!(w.count("rating_entity", &format!("{track_filter} and value = 4")).await, 1);
    assert_eq!(w.count("play_queue_item_entity", &format!("id = '{}' and {track_filter}", queued[0])).await, 1);
    assert_eq!(w.count("playlist_item_entity", &format!("id = '{listed}' and {track_filter}")).await, 1);
    // The track only the source had moved over as it is.
    assert_eq!(w.count("track_entity", &format!("id = '{source_track2}' and album_entity_id = '{target}'")).await, 1);
    assert_eq!(w.media_file_row(source_file2).await.track_entity_id, Some(source_track2));

    assert_eq!(w.count("image_entity", &format!("id = '{source_cover}' and album_entity_id = '{target}'")).await, 1);
    assert_eq!(w.count("metadata_entity", &format!("id = '{moved_metadata}' and album_entity_id = '{target}'")).await, 1);
    assert!(!w.exists("metadata_entity", stale_metadata).await, "the target already has that source's metadata");
    assert!(w.exists("metadata_entity", target_metadata).await);
    assert_eq!(w.count("rating_entity", &format!("id = '{moved_rating}' and album_entity_id = '{target}'")).await, 1);
    assert!(!w.exists("rating_entity", dropped_rating).await && w.exists("rating_entity", kept_rating).await);

    assert_eq!(
        raised(&outbox),
        vec![
            format!("SearchIndexRequested delete Track {source_track1}"),
            format!("SearchIndexRequested delete Album {source}"),
            format!("SearchIndexRequested upsert Album {target}"),
        ]
    );
    d.world.close().await;
}

// ===== Orphaned tracks =====

#[tokio::test]
async fn a_non_music_library_is_left_alone() {
    let Some(d) = Discography::create().await else { return };
    let w = &d.world;
    let album = w.album(d.library, d.artist, "Album", 2020).await;
    let orphan = w.track(d.artist, album, 1, 1).await;
    let shows = w.library_row(w.library("SHOW").await).await;
    let mut outbox = Outbox::new();
    let mut conn = w.conn().await;
    assert_eq!(orphans::clean_up(&mut conn, &mut outbox, Some(&shows)).await.unwrap(), 0);
    assert_eq!(orphans::clean_up(&mut conn, &mut outbox, None).await.unwrap(), 0);
    assert!(w.exists("track_entity", orphan).await);
    assert!(outbox.is_empty());
    drop(conn);
    d.world.close().await;
}

#[tokio::test]
async fn history_moves_to_the_track_that_still_has_a_file() {
    let Some(d) = Discography::create().await else { return };
    let w = &d.world;
    let old_album = w.album(d.library, d.artist, "Level 4 [FLAC]", 0).await;
    let new_album = w.album(d.library, d.artist, "Level 4", 2013).await;
    let orphan = w.track(d.artist, old_album, 1, 1).await;
    let orphan_metadata = w.metadata("track_entity_id", orphan, Some("Kickback"), None).await;
    // Kept so the old album itself survives this run.
    d.track_with_file(old_album, 2, "Other").await;
    let (successor, _) = d.track_with_file(new_album, 1, "kickback").await;
    let guest = w.person(Some(d.library), "Guest").await;
    sqlx::query(
        "insert into track_credit_entity (id, date_created, date_updated, track_entity_id, person_entity_id, credit_type)
         values (gen_random_uuid(), now(), now(), $1, $2, 'FEATURED'), (gen_random_uuid(), now(), now(), $3, $2, 'FEATURED')",
    )
    .bind(orphan)
    .bind(guest)
    .bind(successor)
    .execute(w.pool())
    .await
    .unwrap();
    let status = w.watch_status(d.user, "track_entity_id", orphan, true).await;
    let rating = w.rating(d.user, "track_entity_id", orphan, 4).await;
    let (_, queued) = queue_with(w, d.user, &[("TRACK", "track_entity_id", orphan)]).await;
    let listed = playlist_with(w, d.user, d.library, "TRACK", "track_entity_id", orphan).await;

    let mut outbox = Outbox::new();
    let mut tx = w.pool().begin().await.unwrap();
    let removed = orphans::clean_up(&mut tx, &mut outbox, Some(&d.library_row().await)).await.unwrap();
    tx.commit().await.unwrap();

    assert_eq!(removed, 1);
    assert!(!w.exists("track_entity", orphan).await);
    assert!(!w.exists("metadata_entity", orphan_metadata).await);
    let on_successor = format!("track_entity_id = '{successor}'");
    assert_eq!(w.count("watch_status_entity", &format!("id = '{}' and {on_successor}", status.id)).await, 1);
    assert_eq!(w.count("rating_entity", &format!("id = '{rating}' and {on_successor} and value = 4")).await, 1);
    assert_eq!(w.count("play_queue_item_entity", &format!("id = '{}' and {on_successor}", queued[0])).await, 1);
    assert_eq!(w.count("playlist_item_entity", &format!("id = '{listed}' and {on_successor}")).await, 1);
    assert_eq!(w.count("track_credit_entity", "true").await, 1, "the orphan's own credits go with it");
    assert_eq!(raised(&outbox), vec![format!("SearchIndexRequested delete Track {orphan}")]);
    d.world.close().await;
}

#[tokio::test]
async fn history_is_dropped_when_the_successor_already_has_it_or_there_is_none() {
    let Some(d) = Discography::create().await else { return };
    let w = &d.world;
    let old_album = w.album(d.library, d.artist, "Old", 0).await;
    let new_album = w.album(d.library, d.artist, "New", 2013).await;
    d.track_with_file(old_album, 9, "Keeps the album").await;
    let orphan = w.track(d.artist, old_album, 1, 1).await;
    w.metadata("track_entity_id", orphan, Some("Kickback"), None).await;
    let (successor, _) = d.track_with_file(new_album, 1, "Kickback").await;
    // The same play of the same queue item is already on the successor; so is the user's rating.
    let status = w.watch_status(d.user, "track_entity_id", orphan, true).await;
    let already: Uuid = sqlx::query_scalar(
        "insert into watch_status_entity
           (id, date_created, date_updated, play_queue_item_id, user_entity_id, track_entity_id, watched)
         values (gen_random_uuid(), now(), now(), $1, $2, $3, true) returning id",
    )
    .bind(status.play_queue_item_id)
    .bind(d.user)
    .bind(successor)
    .fetch_one(w.pool())
    .await
    .unwrap();
    let own_rating = w.rating(d.user, "track_entity_id", successor, 9).await;
    let orphan_rating = w.rating(d.user, "track_entity_id", orphan, 2).await;

    // A track without a title to recognise it by: nothing can take its history over.
    let loner = w.track(d.artist, old_album, 2, 1).await;
    let loner_status = w.watch_status(d.user, "track_entity_id", loner, true).await;
    let loner_rating = w.rating(d.user, "track_entity_id", loner, 5).await;
    let (_, queued) = queue_with(w, d.user, &[("TRACK", "track_entity_id", loner)]).await;
    let listed = playlist_with(w, d.user, d.library, "TRACK", "track_entity_id", loner).await;

    let mut outbox = Outbox::new();
    let removed = orphans::clean_up(&mut *w.conn().await, &mut outbox, Some(&d.library_row().await)).await.unwrap();

    assert_eq!(removed, 2);
    assert!(!w.exists("track_entity", orphan).await && !w.exists("track_entity", loner).await);
    assert!(!w.exists("watch_status_entity", status.id).await, "not doubled on the successor");
    assert!(w.exists("watch_status_entity", already).await);
    assert!(!w.exists("rating_entity", orphan_rating).await);
    assert_eq!(w.count("rating_entity", &format!("id = '{own_rating}' and value = 9")).await, 1);
    assert!(!w.exists("watch_status_entity", loner_status.id).await);
    assert!(!w.exists("rating_entity", loner_rating).await);
    assert!(!w.exists("play_queue_item_entity", queued[0]).await);
    assert!(!w.exists("playlist_item_entity", listed).await);
    d.world.close().await;
}

#[tokio::test]
async fn empty_albums_are_deleted_with_their_ratings_and_search_documents() {
    let Some(d) = Discography::create().await else { return };
    let w = &d.world;
    let empty = w.album(d.library, d.artist, "Digital Shadow 2014", 0).await;
    let rating = w.rating(d.user, "album_entity_id", empty, 5).await;
    let cover = w.image(d.directory, "album_entity_id", empty).await;
    let metadata = w.metadata("album_entity_id", empty, Some("Digital Shadow"), None).await;
    // An album whose only track is an orphan is empty by the time albums are looked at.
    let emptied = w.album(d.library, d.artist, "Emptied", 0).await;
    let orphan = w.track(d.artist, emptied, 1, 1).await;
    let full = w.album(d.library, d.artist, "Full", 0).await;
    d.track_with_file(full, 1, "Song").await;
    let elsewhere_library = w.library("MUSIC").await;
    let elsewhere_artist = w.person(Some(elsewhere_library), "Elsewhere").await;
    let elsewhere = w.album(elsewhere_library, elsewhere_artist, "Empty elsewhere", 0).await;

    let mut outbox = Outbox::new();
    let removed = orphans::clean_up(&mut *w.conn().await, &mut outbox, Some(&d.library_row().await)).await.unwrap();

    assert_eq!(removed, 1);
    for (table, id) in [("album_entity", empty), ("rating_entity", rating), ("image_entity", cover), ("metadata_entity", metadata), ("album_entity", emptied)] {
        assert!(!w.exists(table, id).await, "{table}");
    }
    assert!(w.exists("album_entity", full).await);
    assert!(w.exists("album_entity", elsewhere).await, "another library is not this run's business");
    let events = raised(&outbox);
    assert_eq!(events[0], format!("SearchIndexRequested delete Track {orphan}"));
    assert!(events.contains(&format!("SearchIndexRequested delete Album {empty}")));
    assert!(events.contains(&format!("SearchIndexRequested delete Album {emptied}")));
    assert_eq!(events.len(), 3);
    d.world.close().await;
}

#[tokio::test]
async fn artists_nothing_refers_to_are_deleted_with_their_search_documents() {
    let Some(d) = Discography::create().await else { return };
    let w = &d.world;
    let album = w.album(d.library, d.artist, "Album", 0).await;
    let (track, _) = d.track_with_file(album, 1, "Song").await;
    let duet = w.person(Some(d.library), "Victoria Justice & Elizabeth Gillies").await;
    let portrait = w.image(d.directory, "person_entity_id", duet).await;
    let bio = w.metadata("person_entity_id", duet, None, None).await;
    // Still referred to, each in another way.
    let guest = w.person(Some(d.library), "Guest").await;
    sqlx::query(
        "insert into track_credit_entity (id, date_created, date_updated, track_entity_id, person_entity_id, credit_type)
         values (gen_random_uuid(), now(), now(), $1, $2, 'FEATURED')",
    )
    .bind(track)
    .bind(guest)
    .execute(w.pool())
    .await
    .unwrap();
    let actor = w.person(Some(d.library), "Actor").await;
    let movie = w.movie(w.library("MOVIE").await, "Film", 2020).await;
    sqlx::query(
        "insert into credit_entity (id, date_created, date_updated, person_entity_id, credit_type, movie_entity_id)
         values (gen_random_uuid(), now(), now(), $1, 'CAST', $2)",
    )
    .bind(actor)
    .bind(movie)
    .execute(w.pool())
    .await
    .unwrap();
    let author = w.person(Some(d.library), "Author").await;
    w.book(w.library("BOOK").await, Some(author), "Book", 0).await;
    let libraryless = w.person(None, "Nobody's").await;

    let mut outbox = Outbox::new();
    let removed = orphans::clean_up(&mut *w.conn().await, &mut outbox, Some(&d.library_row().await)).await.unwrap();

    assert_eq!(removed, 0);
    assert!(!w.exists("person_entity", duet).await);
    assert!(!w.exists("image_entity", portrait).await && !w.exists("metadata_entity", bio).await);
    for kept in [d.artist, guest, actor, author, libraryless] {
        assert!(w.exists("person_entity", kept).await);
    }
    assert_eq!(raised(&outbox), vec![format!("SearchIndexRequested delete Person {duet}")]);
    d.world.close().await;
}

// ===== Play queue prefetch =====

const TEN_MINUTES_MS: i64 = 10 * 60 * 1000;

struct Queue {
    world: World,
    user: Uuid,
    queue: PlayQueue,
    items: Vec<Uuid>,
    files: Vec<Uuid>,
}

impl Queue {
    /// A queue of episodes or tracks, each with one analysed file of this length on `disk`.
    async fn create(item_type: &str, count: usize, disk: &str, duration: i64) -> Option<Self> {
        let world = World::create().await?;
        let user = world.user("user-1").await;
        let directory = world.directory(disk, None).await;
        let mut subjects = Vec::new();
        let mut files = Vec::new();
        let column = if item_type == "EPISODE" { "episode_entity_id" } else { "track_entity_id" };
        let shows = world.library("SHOW").await;
        let show = world.show(shows, "Show", 2020).await;
        let season = world.season(show, 1).await;
        let music = world.library("MUSIC").await;
        let artist = world.person(Some(music), "Artist").await;
        let album = world.album(music, artist, "Album", 2020).await;
        for number in 1..=count as i32 {
            let subject = if item_type == "EPISODE" {
                world.episode(show, season, number).await
            } else {
                world.track(artist, album, number, 1).await
            };
            let file = world.media_file(directory, &format!("/test/{number}.mkv"), column, subject).await;
            world.set_duration(file, duration).await;
            world.stream(file).await;
            subjects.push((item_type, column, subject));
            files.push(file);
        }
        let (queue, items) = queue_with(&world, user, &subjects).await;
        let queue = Self::row(&world, queue).await;
        Some(Self { world, user, queue, items, files })
    }

    async fn row(world: &World, id: Uuid) -> PlayQueue {
        sqlx::query_as(sqlx::AssertSqlSafe(format!("select {} from play_queue_entity where id = $1", PlayQueue::COLUMNS)))
            .bind(id)
            .fetch_one(world.pool())
            .await
            .unwrap()
    }

    async fn progress(&self, prefetch: &PlayQueuePrefetch, outbox: &mut Outbox, progress: i64) {
        prefetch
            .maybe_prefetch_next(&mut *self.world.conn().await, outbox, &self.queue, self.items[0], progress)
            .await
            .unwrap();
    }
}

fn prefetch() -> PlayQueuePrefetch {
    PlayQueuePrefetch::new(PrefetchConfig::default(), vec!["nl".to_string(), "en".to_string()])
}

#[tokio::test]
async fn prefetches_the_next_episode_near_the_end_of_the_current_one() {
    let Some(q) = Queue::create("EPISODE", 3, "disk1", TEN_MINUTES_MS).await else { return };
    let mut outbox = Outbox::new();
    // 60 seconds remaining of a 10-minute episode.
    q.progress(&prefetch(), &mut outbox, TEN_MINUTES_MS - 60_000).await;

    assert_eq!(outbox.events().len(), 1, "only the next item of a video queue");
    let event = &outbox.events()[0];
    assert_eq!(event.queue, "app.ister.server.TranscodeRequested.disk1");
    let Message::TranscodeRequested(sent) = &event.message else { panic!("not a transcode request") };
    assert_eq!(sent.event_type, Some(EventType::TranscodeRequested));
    assert_eq!(sent.media_file_id, Some(q.files[1]));
    assert_eq!(sent.pre_transcode, Some(true));
    assert!(
        sent.keep_until_epoch_millis.unwrap() > Utc::now().timestamp_millis() + 23 * 3_600_000,
        "a prefetched item is kept for about 24 hours"
    );
    // The defaults, for a client that never reported its stream settings.
    assert_eq!(sent.direct, Some(false));
    assert_eq!(sent.transcode, Some(true));
    assert_eq!(sent.subtitle_format, Some(SubtitleFormat::Webvtt));
    // Only what the owner of the queue will play.
    assert_eq!(sent.audio_languages, Some(vec!["nl".to_string(), "en".to_string()]));
    assert_eq!(sent.max_video_height, None);
    q.world.close().await;
}

#[tokio::test]
async fn does_not_prefetch_when_far_from_the_end() {
    let Some(q) = Queue::create("EPISODE", 2, "disk1", TEN_MINUTES_MS).await else { return };
    let mut outbox = Outbox::new();
    q.progress(&prefetch(), &mut outbox, 60_000).await;
    assert!(outbox.is_empty());
    q.world.close().await;
}

#[tokio::test]
async fn prefetch_uses_the_reported_stream_settings_and_the_owners_settings() {
    let Some(mut q) = Queue::create("EPISODE", 2, "disk1", TEN_MINUTES_MS).await else { return };
    sqlx::query(
        "update play_queue_entity set stream_direct = true, stream_transcode = false, stream_subtitle_format = 'SRT'
         where id = $1",
    )
    .bind(q.queue.id)
    .execute(q.world.pool())
    .await
    .unwrap();
    q.queue = Queue::row(&q.world, q.queue.id).await;
    sqlx::query(
        "insert into user_settings (id, date_created, date_updated, user_entity_id, preferred_audio_languages, max_video_height)
         values (gen_random_uuid(), now(), now(), $1, 'de', 720)",
    )
    .bind(q.user)
    .execute(q.world.pool())
    .await
    .unwrap();

    let mut outbox = Outbox::new();
    q.progress(&prefetch(), &mut outbox, TEN_MINUTES_MS - 60_000).await;

    let Message::TranscodeRequested(sent) = &outbox.events()[0].message else { panic!("not a transcode request") };
    assert_eq!(sent.direct, Some(true));
    assert_eq!(sent.transcode, Some(false));
    assert_eq!(sent.subtitle_format, Some(SubtitleFormat::Srt));
    assert_eq!(sent.audio_languages, Some(vec!["de".to_string()]));
    assert_eq!(sent.max_video_height, Some(720));
    q.world.close().await;
}

#[tokio::test]
async fn prefetch_is_idempotent_across_progress_updates() {
    let Some(q) = Queue::create("EPISODE", 2, "disk1", TEN_MINUTES_MS).await else { return };
    let prefetch = prefetch();
    let mut outbox = Outbox::new();
    q.progress(&prefetch, &mut outbox, TEN_MINUTES_MS - 60_000).await;
    q.progress(&prefetch, &mut outbox, TEN_MINUTES_MS - 50_000).await;
    assert_eq!(outbox.events().len(), 1);
    q.world.close().await;
}

#[tokio::test]
async fn an_unanalyzed_next_media_file_is_skipped() {
    let Some(q) = Queue::create("EPISODE", 2, "disk1", TEN_MINUTES_MS).await else { return };
    sqlx::query("delete from media_file_stream_entity where media_file_entity_id = $1")
        .bind(q.files[1])
        .execute(q.world.pool())
        .await
        .unwrap();
    let mut outbox = Outbox::new();
    q.progress(&prefetch(), &mut outbox, TEN_MINUTES_MS - 60_000).await;
    assert!(outbox.is_empty());
    q.world.close().await;
}

#[tokio::test]
async fn disabled_prefetch_sends_nothing() {
    let Some(q) = Queue::create("EPISODE", 2, "disk1", TEN_MINUTES_MS).await else { return };
    let disabled =
        PlayQueuePrefetch::new(PrefetchConfig { enabled: false, ..PrefetchConfig::default() }, vec!["en".to_string()]);
    let mut outbox = Outbox::new();
    q.progress(&disabled, &mut outbox, TEN_MINUTES_MS - 60_000).await;
    assert!(outbox.is_empty());
    q.world.close().await;
}

/// Tracks are short: from half way, the next two are made ready.
#[tokio::test]
async fn prefetches_the_next_two_tracks_when_half_of_the_track_is_played() {
    let track_duration = 3 * 60 * 1000;
    let Some(q) = Queue::create("TRACK", 4, "music", track_duration).await else { return };
    let mut outbox = Outbox::new();
    let prefetch = prefetch();
    q.progress(&prefetch, &mut outbox, track_duration / 2 - 1_000).await;
    assert!(outbox.is_empty(), "not half way yet, and more than a minute to go");

    q.progress(&prefetch, &mut outbox, track_duration / 2 + 1_000).await;
    let sent: Vec<(String, Option<Uuid>)> = outbox
        .events()
        .iter()
        .map(|event| match &event.message {
            Message::TranscodeRequested(data) => (event.queue.clone(), data.media_file_id),
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    let queue = "app.ister.server.TranscodeRequested.music".to_string();
    assert_eq!(sent, vec![(queue.clone(), Some(q.files[1])), (queue, Some(q.files[2]))]);
    q.world.close().await;
}

#[test]
fn the_prefetch_defaults_are_the_servers() {
    let config = PrefetchConfig::default();
    assert!(config.enabled);
    assert_eq!(
        (config.video_threshold_seconds, config.track_threshold_seconds, config.track_depth, config.keep_hours),
        (120, 60, 2, 24)
    );
}

#[test]
fn the_prefetch_settings_are_read_from_the_servers_keys() {
    let mut config = ister_config::Config::with_defaults(Vec::new()).unwrap();
    assert_eq!(PrefetchConfig::from_config(&config).unwrap().keep_hours, 24);
    config.set("app.ister.server.prefetch.enabled", "false");
    config.set("app.ister.server.prefetch.video-threshold-seconds", "90");
    config.set("app.ister.server.prefetch.track-threshold-seconds", "30");
    config.set("app.ister.server.prefetch.track-depth", "3");
    config.set("app.ister.server.prefetch.keep-hours", "48");
    let read = PrefetchConfig::from_config(&config).unwrap();
    assert!(!read.enabled);
    assert_eq!(
        (read.video_threshold_seconds, read.track_threshold_seconds, read.track_depth, read.keep_hours),
        (90, 30, 3, 48)
    );
    config.set("app.ister.server.prefetch.track-depth", "many");
    assert!(PrefetchConfig::from_config(&config).is_err());
}

// ===== Consistency report =====

#[tokio::test]
async fn the_consistency_report_lists_what_misses_metadata_or_artwork() {
    let Some(world) = World::create().await else { return };
    let w = &world;
    let movies = w.library("MOVIE").await;
    let shows = w.library("SHOW").await;
    let music = w.library("MUSIC").await;
    let books = w.library("BOOK").await;
    let directory = w.directory("disk", Some(movies)).await;
    let bare_movie = w.movie(movies, "Bare", 2020).await;
    let full_movie = w.movie(movies, "Full", 2021).await;
    w.metadata("movie_entity_id", full_movie, Some("Full"), None).await;
    w.image(directory, "movie_entity_id", full_movie).await;
    let show = w.show(shows, "Show", 0).await;
    let season = w.season(show, 2).await;
    let episode = w.episode(show, season, 3).await;
    let artist = w.person(Some(music), "Artist").await;
    let album = w.album(music, artist, "Album", 1999).await;
    let book = w.book(books, Some(artist), "Book", 0).await;
    let mut conn = w.conn().await;

    let report = consistency::report(&mut conn, Check::ItemsWithoutMetadata, None, None).await.unwrap();
    assert_eq!(report.check, Check::ItemsWithoutMetadata);
    assert_eq!(report.total, 5);
    let listed: Vec<(&str, Uuid, Option<&str>, Option<&str>)> =
        report.items.iter().map(|item| (item.r#type, item.id, item.title.as_deref(), item.detail.as_deref())).collect();
    assert_eq!(
        listed,
        vec![
            ("MOVIE", bare_movie, Some("Bare (2020)"), None),
            ("SHOW", show, Some("Show"), None),
            ("EPISODE", episode, Some("Show S02E03"), None),
            ("ALBUM", album, Some("Album (1999)"), None),
            ("BOOK", book, Some("Book"), None),
        ]
    );

    let artwork = consistency::report(&mut conn, Check::ItemsWithoutArtwork, None, None).await.unwrap();
    let types: Vec<&str> = artwork.items.iter().map(|item| item.r#type).collect();
    assert_eq!(types, vec!["MOVIE", "SHOW", "ALBUM", "BOOK"], "an episode needs no artwork of its own");
    assert_eq!(artwork.items[0].id, bare_movie);

    // Narrowed to one library, and the limit cuts the list but not the count.
    let in_shows = consistency::report(&mut conn, Check::ItemsWithoutMetadata, Some(shows), None).await.unwrap();
    assert_eq!(in_shows.total, 2);
    assert_eq!(in_shows.items.iter().map(|item| item.id).collect::<Vec<_>>(), vec![show, episode]);
    let limited = consistency::report(&mut conn, Check::ItemsWithoutMetadata, None, Some(2)).await.unwrap();
    assert_eq!((limited.total, limited.items.len()), (5, 2));
    let at_least_one = consistency::report(&mut conn, Check::ItemsWithoutMetadata, None, Some(0)).await.unwrap();
    assert_eq!((at_least_one.total, at_least_one.items.len()), (5, 1));
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn the_consistency_report_lists_unanalysed_files_and_shared_tmdb_ids() {
    let Some(world) = World::create().await else { return };
    let w = &world;
    let movies = w.library("MOVIE").await;
    let other_movies = w.library("MOVIE").await;
    let directory = w.directory("disk", Some(movies)).await;
    let first = w.movie(movies, "De Smurfen", 2011).await;
    let second = w.movie(movies, "The Smurfs", 2011).await;
    let elsewhere = w.movie(other_movies, "The Smurfs", 2011).await;
    let unique = w.movie(movies, "Unique", 2000).await;
    for (movie, tmdb) in [(first, 41513), (second, 41513), (elsewhere, 41513), (unique, 7)] {
        sqlx::query("update movie_entity set tmdb_id = $2 where id = $1").bind(movie).bind(tmdb).execute(w.pool()).await.unwrap();
    }
    let unanalysed = w.media_file(directory, "/disk/De Smurfen (2011)/film.mkv", "movie_entity_id", first).await;
    let analysed = w.media_file(directory, "/disk/The Smurfs (2011)/film.mkv", "movie_entity_id", second).await;
    w.stream(analysed).await;
    // Audio is analysed another way and is no finding here.
    let music = w.library("MUSIC").await;
    let artist = w.person(Some(music), "Artist").await;
    let album = w.album(music, artist, "Album", 0).await;
    let track = w.track(artist, album, 1, 1).await;
    w.media_file(directory, "/disk/song.flac", "track_entity_id", track).await;
    let mut conn = w.conn().await;

    let files = consistency::report(&mut conn, Check::MediaFilesWithoutStreams, None, None).await.unwrap();
    assert_eq!(files.total, 1);
    let item = &files.items[0];
    assert_eq!((item.r#type, item.id), ("MEDIA_FILE", unanalysed));
    assert_eq!(item.title.as_deref(), Some("film.mkv"));
    assert_eq!(item.detail.as_deref(), Some("/disk/De Smurfen (2011)/film.mkv"));
    let in_library = consistency::report(&mut conn, Check::MediaFilesWithoutStreams, Some(movies), None).await.unwrap();
    assert_eq!(in_library.total, 1);
    let in_other = consistency::report(&mut conn, Check::MediaFilesWithoutStreams, Some(other_movies), None).await.unwrap();
    assert_eq!((in_other.total, in_other.items.len()), (0, 0));

    let duplicates = consistency::report(&mut conn, Check::DuplicateTmdbIds, None, None).await.unwrap();
    assert_eq!(duplicates.total, 2, "the same id in another library is no duplicate");
    let listed: Vec<(Uuid, Option<&str>, Option<&str>)> =
        duplicates.items.iter().map(|item| (item.id, item.title.as_deref(), item.detail.as_deref())).collect();
    assert_eq!(
        listed,
        vec![(first, Some("De Smurfen (2011)"), Some("TMDB 41513")), (second, Some("The Smurfs (2011)"), Some("TMDB 41513"))]
    );
    drop(conn);
    world.close().await;
}
