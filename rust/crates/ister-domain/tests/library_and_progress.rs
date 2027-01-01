//! Which library something belongs to, the files of an episode, how far a user is in a book,
//! and what is transcoded ahead of time.

mod common;

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};
use common::{World, jwt};
use ister_db::rows::{Image, PlayQueueItem};
use ister_domain::book_progress::{self, BookProgressMode};
use ister_domain::continue_watching::{self, DEFAULT_HISTORY_DAYS};
use ister_domain::enums::PlayQueueSourceType;
use ister_domain::settings::{self, UserSettings};
use ister_domain::{media_files, media_library, pre_transcode};
use uuid::Uuid;

// ===== Media library resolver =====

struct Catalogue {
    world: World,
    directory: Uuid,
    movies: Uuid,
    movie: Uuid,
    shows: Uuid,
    show: Uuid,
    season: Uuid,
    episode: Uuid,
    music: Uuid,
    artist: Uuid,
    album: Uuid,
    track: Uuid,
    books: Uuid,
    book: Uuid,
    chapter: Uuid,
    podcasts: Uuid,
    podcast: Uuid,
    podcast_episode: Uuid,
    games: Uuid,
    game: Uuid,
}

impl Catalogue {
    async fn create() -> Option<Self> {
        let world = World::create().await?;
        let movies = world.library("MOVIE").await;
        let shows = world.library("SHOW").await;
        let music = world.library("MUSIC").await;
        let books = world.library("BOOK").await;
        let podcasts = world.library("PODCAST").await;
        let games = world.library("GAME").await;
        let directory = world.directory("disk1", None).await;
        let movie = world.movie(movies, "Movie", 2020).await;
        let show = world.show(shows, "Show", 2020).await;
        let season = world.season(show, 1).await;
        let episode = world.episode(show, season, 1).await;
        let artist = world.person(Some(music), "Artist").await;
        let album = world.album(music, artist, "Album", 2020).await;
        let track = world.track(artist, album, 1, 1).await;
        let book = world.book(books, Some(artist), "Book", 0).await;
        let chapter = world.chapter(artist, book, 1).await;
        let podcast = world.podcast(podcasts).await;
        let podcast_episode = world.podcast_episode(podcast, "g1", None).await;
        let game = world.game(games, "Game").await;
        Some(Self {
            world,
            directory,
            movies,
            movie,
            shows,
            show,
            season,
            episode,
            music,
            artist,
            album,
            track,
            books,
            book,
            chapter,
            podcasts,
            podcast,
            podcast_episode,
            games,
            game,
        })
    }

    async fn image_row(&self, id: Uuid) -> Image {
        sqlx::query_as(sqlx::AssertSqlSafe(format!("select {} from image_entity where id = $1", Image::COLUMNS)))
            .bind(id)
            .fetch_one(self.world.pool())
            .await
            .unwrap()
    }
}

fn id_of(library: Option<ister_db::rows::Library>) -> Option<Uuid> {
    library.map(|library| library.id)
}

#[tokio::test]
async fn a_media_file_resolves_through_whatever_it_belongs_to() {
    let Some(c) = Catalogue::create().await else { return };
    let w = &c.world;
    let mut conn = w.conn().await;
    for (column, owner, library) in [
        ("movie_entity_id", c.movie, c.movies),
        ("episode_entity_id", c.episode, c.shows),
        ("track_entity_id", c.track, c.music),
        ("book_entity_id", c.book, c.books),
        ("chapter_entity_id", c.chapter, c.books),
        ("podcast_episode_entity_id", c.podcast_episode, c.podcasts),
        ("game_entity_id", c.game, c.games),
    ] {
        let file = w.media_file(c.directory, &format!("/media/disk1/{column}"), column, owner).await;
        assert_eq!(id_of(media_library::of_media_file_id(&mut conn, file).await.unwrap()), Some(library), "{column}");
        let row = w.media_file_row(file).await;
        assert_eq!(id_of(media_library::of_media_file(&mut conn, &row).await.unwrap()), Some(library), "{column}");
    }
    assert_eq!(media_library::of_media_file_id(&mut conn, Uuid::new_v4()).await.unwrap(), None);
    drop(conn);
    c.world.close().await;
}

#[tokio::test]
async fn a_media_file_without_any_parent_has_no_library_and_the_movie_goes_first() {
    let Some(c) = Catalogue::create().await else { return };
    let w = &c.world;
    let file = w.media_file(c.directory, "/media/disk1/both.mkv", "movie_entity_id", c.movie).await;
    sqlx::query("update media_file_entity set episode_entity_id = $2 where id = $1")
        .bind(file)
        .bind(c.episode)
        .execute(w.pool())
        .await
        .unwrap();
    let mut conn = w.conn().await;
    let both = w.media_file_row(file).await;
    assert_eq!(id_of(media_library::of_media_file(&mut conn, &both).await.unwrap()), Some(c.movies));

    let mut orphan = both.clone();
    orphan.movie_entity_id = None;
    orphan.episode_entity_id = None;
    assert_eq!(media_library::of_media_file(&mut conn, &orphan).await.unwrap(), None);

    // A parent that is gone resolves nothing rather than failing.
    let mut dangling = orphan.clone();
    dangling.movie_entity_id = Some(Uuid::new_v4());
    assert_eq!(media_library::of_media_file(&mut conn, &dangling).await.unwrap(), None);
    drop(conn);
    c.world.close().await;
}

#[tokio::test]
async fn a_game_resolves_its_library() {
    let Some(c) = Catalogue::create().await else { return };
    let mut conn = c.world.conn().await;
    assert_eq!(id_of(media_library::of_game_id(&mut conn, c.game).await.unwrap()), Some(c.games));
    assert_eq!(media_library::of_game_id(&mut conn, Uuid::new_v4()).await.unwrap(), None);
    drop(conn);
    c.world.close().await;
}

#[tokio::test]
async fn an_image_resolves_through_whatever_it_shows() {
    let Some(c) = Catalogue::create().await else { return };
    let w = &c.world;
    let comics = w.library("COMIC").await;
    let series = w.series(comics, None, "Series").await;
    let mut conn = w.conn().await;
    for (column, owner, library) in [
        ("movie_entity_id", c.movie, c.movies),
        ("show_entity_id", c.show, c.shows),
        ("season_entity_id", c.season, c.shows),
        ("episode_entity_id", c.episode, c.shows),
        ("album_entity_id", c.album, c.music),
        ("book_entity_id", c.book, c.books),
        ("series_entity_id", series, comics),
        ("podcast_entity_id", c.podcast, c.podcasts),
        ("podcast_episode_entity_id", c.podcast_episode, c.podcasts),
        ("game_entity_id", c.game, c.games),
    ] {
        let image = w.image(c.directory, column, owner).await;
        assert_eq!(id_of(media_library::of_image_id(&mut conn, image).await.unwrap()), Some(library), "{column}");
        let row = c.image_row(image).await;
        assert_eq!(id_of(media_library::of_image(&mut conn, &row).await.unwrap()), Some(library), "{column}");
    }
    assert_eq!(media_library::of_image_id(&mut conn, Uuid::new_v4()).await.unwrap(), None);

    // A person spans libraries: a portrait belongs to none.
    let portrait = w.image(c.directory, "person_entity_id", c.artist).await;
    assert_eq!(media_library::of_image_id(&mut conn, portrait).await.unwrap(), None);
    assert_eq!(media_library::of_image(&mut conn, &c.image_row(portrait).await).await.unwrap(), None);
    drop(conn);
    c.world.close().await;
}

#[tokio::test]
async fn a_play_queue_source_resolves_its_library() {
    let Some(c) = Catalogue::create().await else { return };
    let w = &c.world;
    let user = w.user("user-1").await;
    let playlist: Uuid = sqlx::query_scalar(
        "insert into playlist_entity (id, date_created, date_updated, user_entity_id, library_entity_id, name, type)
         values (gen_random_uuid(), now(), now(), $1, $2, 'Mix', 'TRACK') returning id",
    )
    .bind(user)
    .bind(c.music)
    .fetch_one(w.pool())
    .await
    .unwrap();
    let mut conn = w.conn().await;
    for (source, id, library) in [
        (PlayQueueSourceType::Movie, c.movie, c.movies),
        (PlayQueueSourceType::Show, c.show, c.shows),
        (PlayQueueSourceType::Album, c.album, c.music),
        (PlayQueueSourceType::Book, c.book, c.books),
        (PlayQueueSourceType::Podcast, c.podcast, c.podcasts),
        (PlayQueueSourceType::Library, c.movies, c.movies),
        (PlayQueueSourceType::Playlist, playlist, c.music),
    ] {
        assert_eq!(id_of(media_library::of_source(&mut conn, source, id).await.unwrap()), Some(library), "{source:?}");
    }
    assert_eq!(media_library::of_source(&mut conn, PlayQueueSourceType::Playlist, Uuid::new_v4()).await.unwrap(), None);
    assert_eq!(media_library::of_source(&mut conn, PlayQueueSourceType::Movie, Uuid::new_v4()).await.unwrap(), None);
    // An artist and a filter span libraries: the items are checked one by one instead.
    assert_eq!(media_library::of_source(&mut conn, PlayQueueSourceType::Artist, c.artist).await.unwrap(), None);
    assert_eq!(media_library::of_source(&mut conn, PlayQueueSourceType::Filter, c.movies).await.unwrap(), None);
    drop(conn);
    c.world.close().await;
}

fn queue_item(item_type: &str) -> PlayQueueItem {
    PlayQueueItem {
        id: Uuid::new_v4(),
        date_created: Utc::now(),
        date_updated: Utc::now(),
        play_queue_entity_id: Uuid::new_v4(),
        position: 1.into(),
        r#type: item_type.to_string(),
        movie_entity_id: None,
        episode_entity_id: None,
        track_entity_id: None,
        chapter_entity_id: None,
        podcast_episode_entity_id: None,
    }
}

#[tokio::test]
async fn a_play_queue_item_walks_to_the_library_of_what_it_plays() {
    let Some(c) = Catalogue::create().await else { return };
    let mut conn = c.world.conn().await;
    let cases = [
        (PlayQueueItem { movie_entity_id: Some(c.movie), ..queue_item("MOVIE") }, c.movies),
        (PlayQueueItem { episode_entity_id: Some(c.episode), ..queue_item("EPISODE") }, c.shows),
        (PlayQueueItem { track_entity_id: Some(c.track), ..queue_item("TRACK") }, c.music),
        (PlayQueueItem { chapter_entity_id: Some(c.chapter), ..queue_item("CHAPTER") }, c.books),
        (PlayQueueItem { podcast_episode_entity_id: Some(c.podcast_episode), ..queue_item("PODCAST_EPISODE") }, c.podcasts),
    ];
    for (item, library) in cases {
        assert_eq!(
            id_of(media_library::of_play_queue_item(&mut conn, &item).await.unwrap()),
            Some(library),
            "{}",
            item.r#type
        );
    }
    for item_type in ["MOVIE", "EPISODE", "TRACK", "CHAPTER", "PODCAST_EPISODE"] {
        let without_id = queue_item(item_type);
        assert_eq!(media_library::of_play_queue_item(&mut conn, &without_id).await.unwrap(), None, "{item_type}");
    }
    let deleted = PlayQueueItem { movie_entity_id: Some(Uuid::new_v4()), ..queue_item("MOVIE") };
    assert_eq!(media_library::of_play_queue_item(&mut conn, &deleted).await.unwrap(), None);
    // Types that are never queued resolve nothing, whatever ids the row carries.
    for item_type in ["BOOK", "COMIC", "GAME"] {
        let item = PlayQueueItem { movie_entity_id: Some(c.movie), ..queue_item(item_type) };
        assert_eq!(media_library::of_play_queue_item(&mut conn, &item).await.unwrap(), None, "{item_type}");
    }
    drop(conn);
    c.world.close().await;
}

// ===== Files of an episode =====

#[tokio::test]
async fn the_files_of_an_episode_are_its_own_and_the_ones_that_span_it() {
    let Some(c) = Catalogue::create().await else { return };
    let w = &c.world;
    let episode2 = w.episode(c.show, c.season, 2).await;
    let own = w.media_file(c.directory, "/media/disk1/s01e02.mkv", "episode_entity_id", episode2).await;
    // One file holding episodes 1 and 2: it hangs off the first and links to both.
    let double = w.media_file(c.directory, "/media/disk1/s01e01-e02.mkv", "episode_entity_id", c.episode).await;
    for (part, episode, start) in [(1, c.episode, 0_i64), (2, episode2, 1_200_000)] {
        sqlx::query(
            "insert into media_file_episode_entity
               (id, date_created, date_updated, media_file_entity_id, episode_entity_id, part_number,
                start_in_milliseconds, duration_in_milliseconds)
             values (gen_random_uuid(), now(), now(), $1, $2, $3, $4, 1200000)",
        )
        .bind(double)
        .bind(episode)
        .bind(part)
        .bind(start)
        .execute(w.pool())
        .await
        .unwrap();
    }
    let mut conn = w.conn().await;

    let of_first: Vec<Uuid> =
        media_files::files_for_episode(&mut conn, c.episode).await.unwrap().iter().map(|file| file.id).collect();
    assert_eq!(of_first, vec![double]);
    let mut of_second: Vec<Uuid> =
        media_files::files_for_episode(&mut conn, episode2).await.unwrap().iter().map(|file| file.id).collect();
    of_second.sort();
    let mut expected = vec![own, double];
    expected.sort();
    assert_eq!(of_second, expected);

    let slice = media_files::segment_for(&mut conn, double, episode2).await.unwrap().unwrap();
    assert_eq!((slice.part_number, slice.start_in_milliseconds, slice.duration_in_milliseconds), (2, 1_200_000, 1_200_000));
    assert_eq!(media_files::segment_for(&mut conn, own, episode2).await.unwrap(), None, "a file with one episode");
    drop(conn);
    c.world.close().await;
}

// ===== Book progress =====

const HOUR: i64 = 3_600_000;

struct Audiobook {
    world: World,
    user: Uuid,
    author: Uuid,
    book: Uuid,
    directory: Uuid,
    now: DateTime<Utc>,
    chapters: i32,
}

impl Audiobook {
    async fn create() -> Option<Self> {
        let world = World::create().await?;
        let user = world.user("sub-123").await;
        let library = world.library("BOOK").await;
        let author = world.person(None, "Author").await;
        let book = world.book(library, Some(author), "De wolven van Arazan", 0).await;
        let directory = world.directory("books", Some(library)).await;
        // Whole microseconds, as the column keeps them.
        let now = DateTime::from_timestamp_micros(Utc::now().timestamp_micros()).unwrap();
        Some(Self { world, user, author, book, directory, now, chapters: 0 })
    }

    /// The next chapter, with the duration of its file (`None`: not analysed yet).
    async fn unplayed(&mut self, duration: Option<i64>) -> Uuid {
        self.chapters += 1;
        let chapter = self.world.chapter(self.author, self.book, self.chapters).await;
        let path = format!("/media/books/{}.mp3", self.chapters);
        let file = self.world.media_file(self.directory, &path, "chapter_entity_id", chapter).await;
        if let Some(duration) = duration {
            self.world.set_duration(file, duration).await;
        }
        chapter
    }

    async fn chapter(&mut self, duration: Option<i64>, watched: bool, progress: i64, updated: DateTime<Utc>) -> Uuid {
        let chapter = self.unplayed(duration).await;
        self.listened(chapter, watched, progress, updated).await;
        chapter
    }

    async fn listened(&self, chapter: Uuid, watched: bool, progress: i64, updated: DateTime<Utc>) {
        let status = self.world.watch_status_at(self.user, "chapter_entity_id", chapter, watched, progress, None).await;
        self.world.set_updated("watch_status_entity", status.id, updated).await;
    }

    async fn reading(&self, location: Option<&str>, progress: Option<f64>, updated: DateTime<Utc>) {
        let status = self.world.watch_status_at(self.user, "book_entity_id", self.book, false, 0, progress).await;
        sqlx::query("update watch_status_entity set reading_location = $2, date_updated = $3 where id = $1")
            .bind(status.id)
            .bind(location)
            .bind(updated)
            .execute(self.world.pool())
            .await
            .unwrap();
    }

    async fn progress(&self) -> Option<book_progress::BookProgress> {
        book_progress::for_book(&mut *self.world.conn().await, self.user, self.book).await.unwrap()
    }
}

/// The whole point: two finished hours plus half of the third is half the book, not half a chapter.
#[tokio::test]
async fn counts_finished_chapters_in_full_towards_the_whole_book() {
    let Some(mut a) = Audiobook::create().await else { return };
    a.chapter(Some(HOUR), true, HOUR, a.now - Duration::days(2)).await;
    a.chapter(Some(HOUR), true, HOUR, a.now - Duration::days(1)).await;
    a.chapter(Some(HOUR), false, HOUR / 2, a.now).await;
    a.unplayed(Some(HOUR)).await;

    let progress = a.progress().await.unwrap();
    assert_eq!(progress.mode, BookProgressMode::Listening);
    assert!((progress.progress - 2.5 / 4.0).abs() < 0.0001);
    assert_eq!(progress.duration_in_milliseconds, Some(4 * HOUR));
    assert_eq!(progress.position_in_milliseconds, Some(5 * HOUR / 2));
    assert!(!progress.finished);
    assert_eq!(progress.updated_at, a.now);

    // The same answer for a list of books, and nothing for someone else.
    let other = a.world.user("someone-else").await;
    let mut conn = a.world.conn().await;
    let many = book_progress::for_books(&mut conn, a.user, &[a.book, Uuid::new_v4()]).await.unwrap();
    assert_eq!(many.len(), 1);
    assert_eq!(many.get(&a.book), Some(&progress));
    assert!(book_progress::for_books(&mut conn, other, &[a.book]).await.unwrap().is_empty());
    assert!(book_progress::for_books(&mut conn, a.user, &[]).await.unwrap().is_empty());
    drop(conn);
    a.world.close().await;
}

/// A chapter without a duration is left out of both sides of the fraction, not counted as zero.
#[tokio::test]
async fn ignores_chapters_that_were_never_analysed() {
    let Some(mut a) = Audiobook::create().await else { return };
    a.chapter(Some(HOUR), true, HOUR, a.now).await;
    a.unplayed(None).await;
    a.unplayed(Some(HOUR)).await;
    assert!((a.progress().await.unwrap().progress - 0.5).abs() < 0.0001);
    a.world.close().await;
}

#[tokio::test]
async fn reports_a_finished_audiobook() {
    let Some(mut a) = Audiobook::create().await else { return };
    a.chapter(Some(HOUR), true, HOUR, a.now - Duration::days(1)).await;
    a.chapter(Some(HOUR), true, HOUR, a.now).await;
    let progress = a.progress().await.unwrap();
    assert!((progress.progress - 1.0).abs() < 0.0001);
    assert!(progress.finished);
    a.world.close().await;
}

#[tokio::test]
async fn has_no_progress_for_a_book_that_was_never_started() {
    let Some(mut a) = Audiobook::create().await else { return };
    a.unplayed(Some(HOUR)).await;
    a.unplayed(Some(HOUR)).await;
    a.reading(None, None, a.now).await;
    assert_eq!(a.progress().await, None);
    a.world.close().await;
}

/// No durations yet means no fraction to show: the chapters are still being analysed.
#[tokio::test]
async fn has_no_progress_while_the_audiobook_has_no_durations() {
    let Some(mut a) = Audiobook::create().await else { return };
    a.chapter(None, false, HOUR / 2, a.now).await;
    assert_eq!(a.progress().await, None);
    a.world.close().await;
}

/// Early in an epub the fraction still rounds to zero; the saved position is what marks it started.
#[tokio::test]
async fn counts_a_saved_reading_location_without_a_fraction() {
    let Some(a) = Audiobook::create().await else { return };
    a.reading(Some("ister:v1;spine=2;block=3"), None, a.now).await;
    let progress = a.progress().await.unwrap();
    assert_eq!(progress.mode, BookProgressMode::Reading);
    assert!(progress.progress.abs() < 0.0001);
    assert_eq!(progress.updated_at, a.now);
    a.world.close().await;
}

#[tokio::test]
async fn reading_wins_when_it_was_touched_last() {
    let Some(mut a) = Audiobook::create().await else { return };
    a.chapter(Some(HOUR), false, HOUR / 4, a.now - Duration::days(3)).await;
    a.reading(Some("ister:v1;spine=5;block=1"), Some(0.6), a.now).await;
    let progress = a.progress().await.unwrap();
    assert_eq!(progress.mode, BookProgressMode::Reading);
    assert!((progress.progress - 0.6).abs() < 0.0001);
    a.world.close().await;
}

#[tokio::test]
async fn listening_wins_when_it_was_touched_last() {
    let Some(mut a) = Audiobook::create().await else { return };
    a.chapter(Some(HOUR), true, HOUR, a.now - Duration::days(1)).await;
    a.chapter(Some(HOUR), false, HOUR / 2, a.now).await;
    a.reading(Some("ister:v1;spine=5;block=1"), Some(0.6), a.now - Duration::days(3)).await;
    let progress = a.progress().await.unwrap();
    assert_eq!(progress.mode, BookProgressMode::Listening);
    assert!((progress.progress - 0.75).abs() < 0.0001);
    a.world.close().await;
}

#[tokio::test]
async fn has_no_progress_for_a_book_without_chapters_or_reading_row() {
    let Some(a) = Audiobook::create().await else { return };
    assert_eq!(a.progress().await, None);
    a.world.close().await;
}

// ===== Book resume =====

async fn twelve_chapters(a: &mut Audiobook) -> Vec<Uuid> {
    let mut chapters = Vec::new();
    for _ in 0..12 {
        chapters.push(a.unplayed(Some(HOUR)).await);
    }
    chapters
}

async fn resume(a: &Audiobook) -> Option<book_progress::ChapterResume> {
    book_progress::resume(&mut *a.world.conn().await, a.user, a.book).await.unwrap()
}

/// Chapters skipped earlier in the book do not pull the listener back.
#[tokio::test]
async fn resumes_at_the_chapter_still_being_listened_to() {
    let Some(mut a) = Audiobook::create().await else { return };
    let chapters = twelve_chapters(&mut a).await;
    a.listened(chapters[0], true, 0, a.now - Duration::days(3)).await;
    a.listened(chapters[9], false, 0, a.now).await;
    let found = resume(&a).await.unwrap();
    assert_eq!((found.chapter.id, found.chapter.number), (chapters[9], 10));
    assert_eq!(found.last_played, a.now);
    a.world.close().await;
}

/// Finishing chapter 10 moves on to 11, even though 3 was never listened to.
#[tokio::test]
async fn resumes_after_the_finished_chapter_instead_of_an_earlier_gap() {
    let Some(mut a) = Audiobook::create().await else { return };
    let chapters = twelve_chapters(&mut a).await;
    a.listened(chapters[1], true, 0, a.now - Duration::days(3)).await;
    a.listened(chapters[9], true, 0, a.now).await;
    assert_eq!(resume(&a).await.unwrap().chapter.id, chapters[10]);
    a.world.close().await;
}

/// Chapters already finished after the last played one are skipped too.
#[tokio::test]
async fn skips_chapters_already_finished_after_the_last_played_one() {
    let Some(mut a) = Audiobook::create().await else { return };
    let chapters = twelve_chapters(&mut a).await;
    a.listened(chapters[10], true, 0, a.now - Duration::days(1)).await;
    a.listened(chapters[9], true, 0, a.now).await;
    assert_eq!(resume(&a).await.unwrap().chapter.id, chapters[11]);
    a.world.close().await;
}

#[tokio::test]
async fn has_nothing_to_resume_before_the_start_after_the_end_or_without_chapters() {
    let Some(mut a) = Audiobook::create().await else { return };
    assert_eq!(resume(&a).await, None, "a book without chapters");
    let chapters = twelve_chapters(&mut a).await;
    // Never started: the caller starts at the first chapter itself.
    assert_eq!(resume(&a).await, None);
    // Listened to the end: nothing left to continue with.
    a.listened(chapters[11], true, 0, a.now).await;
    assert_eq!(resume(&a).await, None);
    a.world.close().await;
}

// ===== Pre-transcode =====

struct Watching {
    world: World,
    user: Uuid,
    disk1: Uuid,
    disk2: Uuid,
    show: Uuid,
    season: Uuid,
    episode: Uuid,
    languages: Vec<String>,
}

impl Watching {
    async fn create() -> Option<Self> {
        let world = World::create().await?;
        let user = world.user("user-1").await;
        let library = world.library("SHOW").await;
        let disk1 = world.directory("disk1", Some(library)).await;
        let disk2 = world.directory("disk2", Some(library)).await;
        let show = world.show(library, "Test Show", 2024).await;
        let season = world.season(show, 1).await;
        let episode = world.episode(show, season, 1).await;
        Some(Self { world, user, disk1, disk2, show, season, episode, languages: vec!["en".into(), "nl".into()] })
    }

    /// An analysed file: it has streams.
    async fn file(&self, directory: Uuid, column: &str, owner: Uuid) -> Uuid {
        let file = self.unanalyzed(directory, column, owner).await;
        self.world.stream(file).await;
        file
    }

    async fn unanalyzed(&self, directory: Uuid, column: &str, owner: Uuid) -> Uuid {
        let path = format!("/test/{}.mkv", Uuid::new_v4());
        self.world.media_file(directory, &path, column, owner).await
    }

    async fn watches(&self, user: Uuid, column: &str, id: Uuid, watched: bool, progress: i64) {
        let status = self.world.watch_status_at(user, column, id, watched, progress, None).await;
        continue_watching::on_watch_status_changed(&mut *self.world.conn().await, &status).await.unwrap();
    }

    async fn collect(&self) -> pre_transcode::PreTranscodeCollection {
        pre_transcode::collect_media_files_to_pre_transcode(
            &mut *self.world.conn().await,
            "disk1",
            &self.languages,
            DEFAULT_HISTORY_DAYS,
        )
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn the_episode_to_continue_with_is_included_and_nothing_follows_the_last_one() {
    let Some(w) = Watching::create().await else { return };
    let file = w.file(w.disk1, "episode_entity_id", w.episode).await;
    w.watches(w.user, "episode_entity_id", w.episode, false, 0).await;

    let collection = w.collect().await;
    assert_eq!(collection.media_file_ids(), vec![file]);
    assert!(collection.unanalyzed_files.is_empty());
    let target = &collection.targets[0];
    assert_eq!(target.audio_languages, BTreeSet::from(["en".to_string(), "nl".to_string()]), "the app languages");
    assert_eq!(target.max_video_height, None);
    // Opened but never got anywhere: transcoded from its start.
    assert_eq!(target.resume_milliseconds, None);
    w.world.close().await;
}

#[tokio::test]
async fn the_episode_after_it_is_kept_warm_for_autoplay() {
    let Some(w) = Watching::create().await else { return };
    let episode2 = w.world.episode(w.show, w.season, 2).await;
    let episode3 = w.world.episode(w.show, w.season, 3).await;
    let file1 = w.file(w.disk1, "episode_entity_id", w.episode).await;
    let file2 = w.file(w.disk1, "episode_entity_id", episode2).await;
    let file3 = w.file(w.disk1, "episode_entity_id", episode3).await;
    w.watches(w.user, "episode_entity_id", w.episode, false, 60_000).await;

    let ids = w.collect().await.media_file_ids();
    assert!(ids.contains(&file1), "the episode the user continues with");
    assert!(ids.contains(&file2), "and the one after it");
    assert!(!ids.contains(&file3), "but not the whole season");
    w.world.close().await;
}

/// A show whose episodes the user has all seen has no target; there is nothing to keep warm.
#[tokio::test]
async fn an_entry_without_a_target_is_skipped() {
    let Some(w) = Watching::create().await else { return };
    w.file(w.disk1, "episode_entity_id", w.episode).await;
    w.watches(w.user, "episode_entity_id", w.episode, true, 0).await;
    assert_eq!(w.world.continue_watching(w.user).await.len(), 1);
    let collection = w.collect().await;
    assert!(collection.media_file_ids().is_empty());
    assert!(collection.unanalyzed_files.is_empty());
    w.world.close().await;
}

#[tokio::test]
async fn a_half_watched_episode_carries_the_position_to_resume_at() {
    let Some(w) = Watching::create().await else { return };
    w.file(w.disk1, "episode_entity_id", w.episode).await;
    // An older viewing from another queue, then the latest one.
    w.watches(w.user, "episode_entity_id", w.episode, false, 60_000).await;
    w.watches(w.user, "episode_entity_id", w.episode, false, 1_800_000).await;

    let collection = w.collect().await;
    assert_eq!(collection.targets.len(), 1);
    assert_eq!(collection.targets[0].resume_milliseconds, Some(1_800_000), "the latest viewing counts");
    w.world.close().await;
}

#[tokio::test]
async fn a_finished_viewing_gives_no_resume_position() {
    let Some(w) = Watching::create().await else { return };
    let movie = w.world.movie(w.world.library("MOVIE").await, "Test Movie", 2024).await;
    w.file(w.disk1, "movie_entity_id", movie).await;
    // Half way first, which is what puts the movie in the list ...
    w.watches(w.user, "movie_entity_id", movie, false, 1_000_000).await;
    // ... and then the latest viewing of it is a finished one, written without the list knowing.
    w.world.watch_status_at(w.user, "movie_entity_id", movie, true, 2_500_000, None).await;

    let collection = w.collect().await;
    assert_eq!(collection.targets.len(), 1);
    assert_eq!(collection.targets[0].resume_milliseconds, None);
    w.world.close().await;
}

#[tokio::test]
async fn a_movie_to_continue_with_is_included_unless_it_is_on_another_disk() {
    let Some(w) = Watching::create().await else { return };
    let movies = w.world.library("MOVIE").await;
    let here = w.world.movie(movies, "Here", 2024).await;
    let elsewhere = w.world.movie(movies, "Elsewhere", 2024).await;
    let file_here = w.file(w.disk1, "movie_entity_id", here).await;
    w.file(w.disk2, "movie_entity_id", elsewhere).await;
    w.watches(w.user, "movie_entity_id", here, false, 600_000).await;
    w.watches(w.user, "movie_entity_id", elsewhere, false, 0).await;

    let collection = w.collect().await;
    assert_eq!(collection.media_file_ids(), vec![file_here]);
    assert_eq!(collection.targets[0].resume_milliseconds, Some(600_000));
    w.world.close().await;
}

/// Audio-only entries are not video work.
#[tokio::test]
async fn chapter_podcast_and_book_entries_are_not_pre_transcoded() {
    let Some(w) = Watching::create().await else { return };
    let author = w.world.person(None, "Author").await;
    let book = w.world.book(w.world.library("BOOK").await, Some(author), "Book", 0).await;
    let chapter = w.world.chapter(author, book, 1).await;
    w.file(w.disk1, "chapter_entity_id", chapter).await;
    w.file(w.disk1, "book_entity_id", book).await;
    let podcast = w.world.podcast(w.world.library("PODCAST").await).await;
    let podcast_episode = w.world.podcast_episode(podcast, "g1", None).await;
    w.file(w.disk1, "podcast_episode_entity_id", podcast_episode).await;
    w.watches(w.user, "chapter_entity_id", chapter, false, 30_000).await;
    w.watches(w.user, "podcast_episode_entity_id", podcast_episode, false, 120_000).await;
    let reading = w.world.watch_status_at(w.user, "book_entity_id", book, false, 0, Some(0.3)).await;
    continue_watching::on_watch_status_changed(&mut *w.world.conn().await, &reading).await.unwrap();
    assert_eq!(w.world.continue_watching(w.user).await.len(), 2);

    let collection = w.collect().await;
    assert!(collection.media_file_ids().is_empty());
    assert!(collection.unanalyzed_files.is_empty());
    w.world.close().await;
}

#[tokio::test]
async fn an_unanalyzed_media_file_is_reported_separately_and_not_queued() {
    let Some(w) = Watching::create().await else { return };
    let file = w.unanalyzed(w.disk1, "episode_entity_id", w.episode).await;
    w.watches(w.user, "episode_entity_id", w.episode, false, 0).await;

    let collection = w.collect().await;
    assert!(!collection.media_file_ids().contains(&file), "an unanalyzed file is not queued for transcode");
    assert_eq!(collection.unanalyzed_files.len(), 1);
    let unanalyzed = &collection.unanalyzed_files[0];
    assert_eq!(unanalyzed.media_file_id, file);
    assert_eq!(unanalyzed.directory_id, w.disk1);
    assert_eq!(unanalyzed.episode_id, Some(w.episode));
    assert_eq!(unanalyzed.path, w.world.media_file_row(file).await.path);
    assert_eq!(unanalyzed.movie_id, None);
    w.world.close().await;
}

#[tokio::test]
async fn media_files_on_another_disk_are_excluded() {
    let Some(w) = Watching::create().await else { return };
    let on_disk1 = w.file(w.disk1, "episode_entity_id", w.episode).await;
    let on_disk2 = w.file(w.disk2, "episode_entity_id", w.episode).await;
    w.watches(w.user, "episode_entity_id", w.episode, false, 0).await;
    let ids = w.collect().await.media_file_ids();
    assert!(ids.contains(&on_disk1));
    assert!(!ids.contains(&on_disk2));
    w.world.close().await;
}

async fn save_settings(w: &Watching, external_id: &str, language: &str, max_video_height: Option<i32>) {
    let wanted = UserSettings {
        preferred_audio_languages: vec![language.to_string()],
        preferred_subtitle_languages: vec![language.to_string()],
        direct_play: true,
        transcode: true,
        max_video_height,
        auto_skip_intro: false,
        hide_subtitles_matching_audio: false,
    };
    settings::update(&mut *w.world.conn().await, &jwt(external_id), &wanted).await.unwrap();
}

/// What gets transcoded follows the settings of every user that pulled the file in.
#[tokio::test]
async fn the_same_episode_continued_by_two_users_is_one_target_with_their_settings_merged() {
    let Some(w) = Watching::create().await else { return };
    let second = w.world.user("user-2").await;
    let file = w.file(w.disk1, "episode_entity_id", w.episode).await;
    save_settings(&w, "user-1", "nl", Some(480)).await;
    save_settings(&w, "user-2", "en", Some(720)).await;
    w.watches(w.user, "episode_entity_id", w.episode, false, 0).await;
    w.watches(second, "episode_entity_id", w.episode, false, 0).await;

    let collection = w.collect().await;
    assert_eq!(collection.targets.len(), 1);
    let target = &collection.targets[0];
    assert_eq!(target.media_file_id, file);
    assert_eq!(
        target.audio_languages,
        BTreeSet::from(["en".to_string(), "nl".to_string()]),
        "both users must get their language"
    );
    assert_eq!(target.max_video_height, Some(720), "the highest cap of the interested users wins");
    w.world.close().await;
}

#[tokio::test]
async fn one_user_without_a_quality_cap_lifts_it_for_the_file() {
    let Some(w) = Watching::create().await else { return };
    let second = w.world.user("user-2").await;
    w.file(w.disk1, "episode_entity_id", w.episode).await;
    save_settings(&w, "user-1", "nl", Some(480)).await;
    save_settings(&w, "user-2", "nl", None).await;
    w.watches(w.user, "episode_entity_id", w.episode, false, 0).await;
    w.watches(second, "episode_entity_id", w.episode, false, 0).await;

    let collection = w.collect().await;
    assert_eq!(collection.targets.len(), 1);
    assert_eq!(collection.targets[0].max_video_height, None);
    assert_eq!(collection.targets[0].audio_languages, BTreeSet::from(["nl".to_string()]));
    w.world.close().await;
}
