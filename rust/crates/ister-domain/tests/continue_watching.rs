mod common;

use chrono::{Duration, Utc};
use common::World;
use ister_db::rows::{ContinueWatching, WatchStatus};
use ister_domain::continue_watching::{self, DEFAULT_HISTORY_DAYS};
use uuid::Uuid;

struct Shows {
    world: World,
    user: Uuid,
    show: Uuid,
    episode1: Uuid,
    episode2: Uuid,
}

impl Shows {
    async fn create() -> Option<Self> {
        let world = World::create().await?;
        let user = world.user("sub-123").await;
        let library = world.library("SHOW").await;
        let show = world.show(library, "Show", 2020).await;
        let season = world.season(show, 1).await;
        let episode1 = world.episode(show, season, 1).await;
        let episode2 = world.episode(show, season, 2).await;
        Some(Self { world, user, show, episode1, episode2 })
    }
}

/// Plays something the way the heartbeat does: write the watch status, then update the list.
async fn played(
    world: &World,
    user: Uuid,
    column: &str,
    id: Uuid,
    watched: bool,
    progress: i64,
    reading: Option<f64>,
) -> WatchStatus {
    let status = world.watch_status_at(user, column, id, watched, progress, reading).await;
    changed(world, &status).await;
    status
}

async fn changed(world: &World, status: &WatchStatus) {
    continue_watching::on_watch_status_changed(&mut *world.conn().await, status).await.unwrap();
}

async fn entries(world: &World, user: Uuid) -> Vec<ContinueWatching> {
    continue_watching::entries_for(&mut *world.conn().await, user, DEFAULT_HISTORY_DAYS).await.unwrap()
}

async fn only_entry(world: &World, user: Uuid) -> ContinueWatching {
    let mut entries = entries(world, user).await;
    assert_eq!(entries.len(), 1, "one entry per container");
    entries.remove(0)
}

/// The one stored row of the user, whether it has a target or not.
async fn only_row(world: &World, user: Uuid) -> ContinueWatching {
    let mut rows = world.continue_watching(user).await;
    assert_eq!(rows.len(), 1);
    rows.remove(0)
}

async fn rebuild(world: &World, user: Uuid) {
    let mut tx = world.pool().begin().await.unwrap();
    continue_watching::rebuild_for_user(&mut tx, user, DEFAULT_HISTORY_DAYS).await.unwrap();
    tx.commit().await.unwrap();
}

// ===== Episodes =====

#[tokio::test]
async fn half_way_through_an_episode_the_list_resumes_that_episode() {
    let Some(s) = Shows::create().await else { return };
    played(&s.world, s.user, "episode_entity_id", s.episode1, false, 0, None).await;
    let entry = only_entry(&s.world, s.user).await;
    assert_eq!(entry.episode_entity_id, Some(s.episode1));
    assert_eq!(entry.entry_type, "EPISODE");
    assert_eq!(entry.group_id, s.show);
    s.world.close().await;
}

/// The behaviour this whole table exists for.
#[tokio::test]
async fn finishing_an_episode_moves_the_list_on_to_the_next_one() {
    let Some(s) = Shows::create().await else { return };
    let status = played(&s.world, s.user, "episode_entity_id", s.episode1, false, 0, None).await;
    assert_eq!(only_entry(&s.world, s.user).await.episode_entity_id, Some(s.episode1));

    // The heartbeat reaches the end of the episode: watched flips to true.
    let finished = s.world.heartbeat(status.id, true, 0).await;
    changed(&s.world, &finished).await;

    let entry = only_entry(&s.world, s.user).await;
    assert_eq!(entry.episode_entity_id, Some(s.episode2), "the next episode of the show");
    assert_eq!(entry.entry_type, "EPISODE");
    assert_eq!(entry.group_id, s.show, "still one entry for the show, not one per episode");
    s.world.close().await;
}

#[tokio::test]
async fn a_finished_episode_hands_over_to_the_next_unwatched_one_across_seasons() {
    let Some(s) = Shows::create().await else { return };
    let season2 = s.world.season(s.show, 2).await;
    let s2e5 = s.world.episode(s.show, season2, 5).await;
    let s2e6 = s.world.episode(s.show, season2, 6).await;
    let s2e7 = s.world.episode(s.show, season2, 7).await;
    // The one right after it was seen before: it is skipped.
    s.world.watch_status(s.user, "episode_entity_id", s2e6, true).await;

    played(&s.world, s.user, "episode_entity_id", s2e5, true, 0, None).await;

    // Season 1 lies before the position and is not gone back to.
    assert_eq!(only_entry(&s.world, s.user).await.episode_entity_id, Some(s2e7));
    s.world.close().await;
}

/// The user is up to date with the show: the entry survives, with nothing to resume.
#[tokio::test]
async fn finishing_the_last_episode_empties_the_list_but_keeps_the_entry() {
    let Some(s) = Shows::create().await else { return };
    played(&s.world, s.user, "episode_entity_id", s.episode1, true, 0, None).await;
    played(&s.world, s.user, "episode_entity_id", s.episode2, true, 0, None).await;
    assert!(entries(&s.world, s.user).await.is_empty(), "nothing left to continue with");
    let row = only_row(&s.world, s.user).await;
    assert_eq!((row.entry_type.as_str(), row.group_id, row.episode_entity_id), ("EPISODE", s.show, None));

    // A newly scanned episode brings the show back into the list.
    let season2 = s.world.season(s.show, 2).await;
    let episode3 = s.world.episode(s.show, season2, 1).await;
    continue_watching::recompute_for_show(&mut *s.world.conn().await, s.show).await.unwrap();

    assert_eq!(only_entry(&s.world, s.user).await.episode_entity_id, Some(episode3));
    s.world.close().await;
}

#[tokio::test]
async fn a_show_without_new_episodes_is_left_alone() {
    let Some(s) = Shows::create().await else { return };
    played(&s.world, s.user, "episode_entity_id", s.episode1, true, 0, None).await;
    played(&s.world, s.user, "episode_entity_id", s.episode2, true, 0, None).await;
    let before = only_row(&s.world, s.user).await;

    continue_watching::recompute_for_show(&mut *s.world.conn().await, s.show).await.unwrap();

    assert_eq!(only_row(&s.world, s.user).await, before);
    s.world.close().await;
}

#[tokio::test]
async fn last_watched_only_moves_forward() {
    let Some(s) = Shows::create().await else { return };
    played(&s.world, s.user, "episode_entity_id", s.episode1, false, 0, None).await;
    let first = only_row(&s.world, s.user).await;
    sqlx::query("update continue_watching set last_watched = now() + interval '1 hour' where id = $1")
        .bind(first.id)
        .execute(s.world.pool())
        .await
        .unwrap();
    let ahead = only_row(&s.world, s.user).await.last_watched;

    // A heartbeat that arrives late still changes the target, not the place in the list.
    played(&s.world, s.user, "episode_entity_id", s.episode2, false, 0, None).await;

    let row = only_row(&s.world, s.user).await;
    assert_eq!(row.episode_entity_id, Some(s.episode2));
    assert_eq!(row.last_watched, ahead);
    assert_eq!(row.id, first.id);
    s.world.close().await;
}

#[tokio::test]
async fn entries_older_than_the_history_window_are_left_out() {
    let Some(s) = Shows::create().await else { return };
    played(&s.world, s.user, "episode_entity_id", s.episode1, false, 0, None).await;
    sqlx::query("update continue_watching set last_watched = now() - interval '151 days'")
        .execute(s.world.pool())
        .await
        .unwrap();
    assert!(entries(&s.world, s.user).await.is_empty());
    let longer = continue_watching::entries_for(&mut *s.world.conn().await, s.user, 200).await.unwrap();
    assert_eq!(longer.len(), 1);
    s.world.close().await;
}

// ===== Rebuild =====

/// The nightly repair reaches the same conclusion as the heartbeat did, from the history alone.
#[tokio::test]
async fn rebuild_reproduces_the_list_from_the_watch_history() {
    let Some(s) = Shows::create().await else { return };
    let status = s.world.watch_status(s.user, "episode_entity_id", s.episode1, true).await;

    rebuild(&s.world, s.user).await;

    let entry = only_entry(&s.world, s.user).await;
    assert_eq!(entry.episode_entity_id, Some(s.episode2));
    assert_eq!(entry.last_watched, status.date_updated, "when it was played, not when it was rebuilt");
    s.world.close().await;
}

#[tokio::test]
async fn rebuild_resumes_an_unfinished_episode_with_itself() {
    let Some(s) = Shows::create().await else { return };
    let earlier = s.world.watch_status(s.user, "episode_entity_id", s.episode1, true).await;
    s.world.set_updated("watch_status_entity", earlier.id, Utc::now() - Duration::seconds(120)).await;
    let latest = s.world.watch_status(s.user, "episode_entity_id", s.episode2, false).await;
    let last_watched = Utc::now() - Duration::seconds(60);
    s.world.set_updated("watch_status_entity", latest.id, last_watched).await;

    rebuild(&s.world, s.user).await;

    let entry = only_entry(&s.world, s.user).await;
    assert_eq!(entry.episode_entity_id, Some(s.episode2), "the latest row of the show decides");
    assert_eq!(entry.last_watched.timestamp_micros(), last_watched.timestamp_micros());
    s.world.close().await;
}

#[tokio::test]
async fn rebuild_drops_entries_the_watch_history_no_longer_supports() {
    let Some(s) = Shows::create().await else { return };
    // An entry for a watch status that is no longer in the history.
    let status = played(&s.world, s.user, "episode_entity_id", s.episode1, false, 0, None).await;
    sqlx::query("delete from watch_status_entity where id = $1").bind(status.id).execute(s.world.pool()).await.unwrap();
    assert_eq!(entries(&s.world, s.user).await.len(), 1);

    rebuild(&s.world, s.user).await;

    assert!(entries(&s.world, s.user).await.is_empty());
    assert!(s.world.continue_watching(s.user).await.is_empty());
    s.world.close().await;
}

#[tokio::test]
async fn rebuild_ignores_history_from_before_the_window_and_of_other_users() {
    let Some(s) = Shows::create().await else { return };
    let old = s.world.watch_status(s.user, "episode_entity_id", s.episode1, false).await;
    s.world.set_updated("watch_status_entity", old.id, Utc::now() - Duration::days(200)).await;
    let other = s.world.user("someone-else").await;
    s.world.watch_status(other, "episode_entity_id", s.episode2, false).await;

    rebuild(&s.world, s.user).await;

    assert!(s.world.continue_watching(s.user).await.is_empty());
    assert!(s.world.continue_watching(other).await.is_empty(), "only the user asked for is rebuilt");
    s.world.close().await;
}

#[tokio::test]
async fn rebuild_covers_movies_podcasts_comics_and_games() {
    let Some(s) = Shows::create().await else { return };
    let w = &s.world;
    let movies = w.library("MOVIE").await;
    let unfinished_movie = w.movie(movies, "Unfinished", 2020).await;
    let finished_movie = w.movie(movies, "Finished", 2021).await;
    w.watch_status_at(s.user, "movie_entity_id", unfinished_movie, false, 5, None).await;
    w.watch_status(s.user, "movie_entity_id", finished_movie, true).await;

    let podcast = w.podcast(w.library("PODCAST").await).await;
    let pod1 = w.podcast_episode(podcast, "g1", Some("2025-01-01T00:00:00Z")).await;
    let pod2 = w.podcast_episode(podcast, "g2", Some("2025-01-08T00:00:00Z")).await;
    w.watch_status_at(s.user, "podcast_episode_entity_id", pod1, true, 120_000, None).await;

    let comics = w.library("COMIC").await;
    let series = w.series(comics, None, "Series").await;
    let volume1 = w.comic_volume(comics, series, "vol1", Some(1.0)).await;
    let volume2 = w.comic_volume(comics, series, "vol2", Some(2.0)).await;
    w.watch_status_at(s.user, "book_entity_id", volume1, true, 0, Some(1.0)).await;

    let game = w.game(w.library("GAME").await, "Game").await;
    w.watch_status(s.user, "game_entity_id", game, false).await;

    rebuild(w, s.user).await;

    let rows = w.continue_watching(s.user).await;
    let find = |entry_type: &str, group: Uuid| {
        rows.iter().find(|row| row.entry_type == entry_type && row.group_id == group).cloned().unwrap()
    };
    assert_eq!(find("MOVIE", unfinished_movie).movie_entity_id, Some(unfinished_movie));
    assert_eq!(find("MOVIE", finished_movie).movie_entity_id, None);
    assert_eq!(find("PODCAST_EPISODE", podcast).podcast_episode_entity_id, Some(pod2));
    let comic = find("COMIC", series);
    assert_eq!(comic.book_entity_id, Some(volume2));
    assert!(!rows.iter().any(|row| row.entry_type == "BOOK"), "a comic volume is never a BOOK entry as well");
    assert_eq!(find("GAME", game).game_entity_id, Some(game));
    assert_eq!(rows.len(), 5);
    s.world.close().await;
}

// ===== Chapters and books =====

struct Books {
    world: World,
    user: Uuid,
    author: Uuid,
    book: Uuid,
    chapter1: Uuid,
    chapter2: Uuid,
}

impl Books {
    async fn create() -> Option<Self> {
        let world = World::create().await?;
        let user = world.user("sub-123").await;
        let library = world.library("BOOK").await;
        let author = world.person(None, "Author").await;
        let book = world.book(library, Some(author), "Book", 2021).await;
        let chapter1 = world.chapter(author, book, 1).await;
        let chapter2 = world.chapter(author, book, 2).await;
        Some(Self { world, user, author, book, chapter1, chapter2 })
    }
}

/// A book is one entry with two slots; a chapter heartbeat writes only the audio slot.
#[tokio::test]
async fn an_unfinished_chapter_resumes_itself_in_the_audio_slot() {
    let Some(b) = Books::create().await else { return };
    played(&b.world, b.user, "chapter_entity_id", b.chapter1, false, 0, None).await;
    let entry = only_entry(&b.world, b.user).await;
    assert_eq!((entry.entry_type.as_str(), entry.group_id), ("BOOK", b.book));
    assert_eq!(entry.chapter_entity_id, Some(b.chapter1));
    assert_eq!(entry.book_entity_id, None);
    b.world.close().await;
}

#[tokio::test]
async fn a_finished_chapter_hands_over_to_the_next_unfinished_one() {
    let Some(b) = Books::create().await else { return };
    // The reading slot is set, and stays as it is.
    played(&b.world, b.user, "book_entity_id", b.book, false, 0, Some(0.3)).await;
    played(&b.world, b.user, "chapter_entity_id", b.chapter1, true, 0, None).await;
    let entry = only_entry(&b.world, b.user).await;
    assert_eq!(entry.chapter_entity_id, Some(b.chapter2));
    assert_eq!(entry.book_entity_id, Some(b.book), "the epub slot is not touched");
    b.world.close().await;
}

/// A book that is both read and listened to is a single entry with two independent slots;
/// writing one must not clear the other.
#[tokio::test]
async fn a_book_read_and_listened_to_is_one_entry_with_both_slots() {
    let Some(b) = Books::create().await else { return };
    played(&b.world, b.user, "chapter_entity_id", b.chapter1, false, 30_000, None).await;
    played(&b.world, b.user, "book_entity_id", b.book, false, 0, Some(0.3)).await;

    let entry = only_entry(&b.world, b.user).await;
    assert_eq!(entry.entry_type, "BOOK");
    assert_eq!(entry.group_id, b.book, "one entry for the book, not one per format");
    assert_eq!(entry.chapter_entity_id, Some(b.chapter1), "audio slot still set after reading");
    assert_eq!(entry.book_entity_id, Some(b.book), "reading slot set");
    b.world.close().await;
}

/// Finishing the last chapter completes the book: an older epub position must not keep it listed.
#[tokio::test]
async fn finishing_the_last_chapter_completes_the_book_despite_a_stale_reading_position() {
    let Some(b) = Books::create().await else { return };
    // Read a bit of the epub, then listen the audiobook through to the end.
    played(&b.world, b.user, "book_entity_id", b.book, false, 0, Some(0.19)).await;
    let chapter1_status = played(&b.world, b.user, "chapter_entity_id", b.chapter1, true, 30_000, None).await;
    played(&b.world, b.user, "chapter_entity_id", b.chapter2, true, 30_000, None).await;
    assert!(
        entries(&b.world, b.user).await.is_empty(),
        "audiobook finished: the stale reading position must not keep the book in the list"
    );
    let row = only_row(&b.world, b.user).await;
    assert_eq!((row.chapter_entity_id, row.book_entity_id), (None, None));

    // Starting an earlier chapter again is a fresh start: the heartbeat reuses the row (one
    // watch status per user and chapter) and flips watched back. The book returns.
    let restarted = b.world.heartbeat(chapter1_status.id, false, 10_000).await;
    changed(&b.world, &restarted).await;

    assert_eq!(only_entry(&b.world, b.user).await.chapter_entity_id, Some(b.chapter1));
    b.world.close().await;
}

/// A newly scanned chapter revives a book, but only for listeners.
#[tokio::test]
async fn a_new_chapter_revives_the_book_entry_for_a_listener() {
    let Some(b) = Books::create().await else { return };
    played(&b.world, b.user, "chapter_entity_id", b.chapter1, true, 30_000, None).await;
    played(&b.world, b.user, "chapter_entity_id", b.chapter2, true, 30_000, None).await;
    assert!(entries(&b.world, b.user).await.is_empty());

    let chapter3 = b.world.chapter(b.author, b.book, 3).await;
    continue_watching::recompute_for_book(&mut *b.world.conn().await, b.book).await.unwrap();

    assert_eq!(only_entry(&b.world, b.user).await.chapter_entity_id, Some(chapter3));
    b.world.close().await;
}

/// A book the user only ever read must not gain an audiobook to resume.
#[tokio::test]
async fn a_new_chapter_leaves_a_pure_readers_book_alone() {
    let Some(b) = Books::create().await else { return };
    played(&b.world, b.user, "book_entity_id", b.book, false, 0, Some(0.3)).await;
    let before = only_row(&b.world, b.user).await;
    assert_eq!(before.chapter_entity_id, None);

    b.world.chapter(b.author, b.book, 3).await;
    continue_watching::recompute_for_book(&mut *b.world.conn().await, b.book).await.unwrap();

    assert_eq!(only_row(&b.world, b.user).await, before);
    b.world.close().await;
}

/// An epub the user opened but never got anywhere in is not something to continue.
#[tokio::test]
async fn a_book_without_reading_progress_is_not_something_to_continue() {
    let Some(b) = Books::create().await else { return };
    played(&b.world, b.user, "book_entity_id", b.book, false, 0, Some(0.0)).await;
    assert!(entries(&b.world, b.user).await.is_empty());
    let row = only_row(&b.world, b.user).await;
    assert_eq!((row.entry_type.as_str(), row.group_id, row.book_entity_id), ("BOOK", b.book, None));
    b.world.close().await;
}

#[tokio::test]
async fn a_book_being_read_resumes_its_epub_slot() {
    let Some(b) = Books::create().await else { return };
    played(&b.world, b.user, "book_entity_id", b.book, false, 0, Some(0.3)).await;
    let entry = only_entry(&b.world, b.user).await;
    assert_eq!((entry.book_entity_id, entry.chapter_entity_id), (Some(b.book), None));
    b.world.close().await;
}

/// The rebuild reproduces the completion rule: an epub position older than the audio finish is stale.
#[tokio::test]
async fn rebuild_drops_a_reading_position_older_than_the_audiobook_finish() {
    let Some(b) = Books::create().await else { return };
    let finished_at = Utc::now() - Duration::seconds(60);
    let first = b.world.watch_status(b.user, "chapter_entity_id", b.chapter1, true).await;
    b.world.set_updated("watch_status_entity", first.id, finished_at - Duration::seconds(600)).await;
    let last = b.world.watch_status(b.user, "chapter_entity_id", b.chapter2, true).await;
    b.world.set_updated("watch_status_entity", last.id, finished_at).await;
    let reading = b.world.watch_status_at(b.user, "book_entity_id", b.book, false, 0, Some(0.19)).await;
    b.world.set_updated("watch_status_entity", reading.id, finished_at - Duration::seconds(3600)).await;

    rebuild(&b.world, b.user).await;

    let row = only_row(&b.world, b.user).await;
    assert_eq!((row.chapter_entity_id, row.book_entity_id), (None, None));
    assert_eq!(row.last_watched.timestamp_micros(), finished_at.timestamp_micros());
    assert!(entries(&b.world, b.user).await.is_empty());
    b.world.close().await;
}

/// Reading again after finishing the audiobook is a fresh start: the book comes back.
#[tokio::test]
async fn rebuild_keeps_a_reading_position_newer_than_the_audiobook_finish() {
    let Some(b) = Books::create().await else { return };
    let finished_at = Utc::now() - Duration::seconds(3600);
    let first = b.world.watch_status(b.user, "chapter_entity_id", b.chapter1, true).await;
    b.world.set_updated("watch_status_entity", first.id, finished_at - Duration::seconds(600)).await;
    let last = b.world.watch_status(b.user, "chapter_entity_id", b.chapter2, true).await;
    b.world.set_updated("watch_status_entity", last.id, finished_at).await;
    let reading = b.world.watch_status_at(b.user, "book_entity_id", b.book, false, 0, Some(0.05)).await;
    b.world.set_updated("watch_status_entity", reading.id, finished_at + Duration::seconds(60)).await;

    rebuild(&b.world, b.user).await;

    let entry = only_entry(&b.world, b.user).await;
    assert_eq!((entry.chapter_entity_id, entry.book_entity_id), (None, Some(b.book)));
    b.world.close().await;
}

// ===== Movies and games =====

#[tokio::test]
async fn an_unfinished_movie_resumes_itself_and_a_finished_one_leaves_nothing() {
    let Some(world) = World::create().await else { return };
    let user = world.user("sub-123").await;
    let movie = world.movie(world.library("MOVIE").await, "Test Movie", 2024).await;

    let status = played(&world, user, "movie_entity_id", movie, false, 0, None).await;
    let entry = only_entry(&world, user).await;
    assert_eq!((entry.entry_type.as_str(), entry.group_id, entry.movie_entity_id), ("MOVIE", movie, Some(movie)));

    let finished = world.heartbeat(status.id, true, 0).await;
    changed(&world, &finished).await;
    assert!(entries(&world, user).await.is_empty());
    let row = only_row(&world, user).await;
    assert_eq!((row.group_id, row.movie_entity_id), (movie, None));
    world.close().await;
}

/// A game is never finished: every play session puts it at the top.
#[tokio::test]
async fn a_game_is_its_own_entry() {
    let Some(world) = World::create().await else { return };
    let user = world.user("sub-123").await;
    let game = world.game(world.library("GAME").await, "Game").await;
    played(&world, user, "game_entity_id", game, false, 0, None).await;
    played(&world, user, "game_entity_id", game, true, 0, None).await;
    let entry = only_entry(&world, user).await;
    assert_eq!((entry.entry_type.as_str(), entry.group_id, entry.game_entity_id), ("GAME", game, Some(game)));
    world.close().await;
}

// ===== Comics =====

struct Comics {
    world: World,
    user: Uuid,
    library: Uuid,
    series: Uuid,
    volume3: Uuid,
}

impl Comics {
    async fn create() -> Option<Self> {
        let world = World::create().await?;
        let user = world.user("sub-123").await;
        let library = world.library("COMIC").await;
        let series = world.series(library, None, "Test Series").await;
        let volume3 = world.comic_volume(library, series, "test_vol3.0", Some(3.0)).await;
        Some(Self { world, user, library, series, volume3 })
    }
}

/// A comic volume in progress resumes itself, keyed per series.
#[tokio::test]
async fn a_comic_volume_being_read_resumes_itself_under_its_series() {
    let Some(c) = Comics::create().await else { return };
    played(&c.world, c.user, "book_entity_id", c.volume3, false, 0, Some(0.4)).await;
    let entry = only_entry(&c.world, c.user).await;
    assert_eq!((entry.entry_type.as_str(), entry.group_id, entry.book_entity_id), ("COMIC", c.series, Some(c.volume3)));
    c.world.close().await;
}

/// A finished volume hands over to the next unfinished one in series order.
#[tokio::test]
async fn a_finished_comic_volume_hands_over_to_the_next_volume() {
    let Some(c) = Comics::create().await else { return };
    c.world.comic_volume(c.library, c.series, "test_vol1.0", Some(1.0)).await;
    let volume4 = c.world.comic_volume(c.library, c.series, "test_vol4.0", Some(4.0)).await;
    let special = c.world.comic_volume(c.library, c.series, "a special", None).await;

    played(&c.world, c.user, "book_entity_id", c.volume3, true, 0, Some(1.0)).await;
    assert_eq!(only_entry(&c.world, c.user).await.book_entity_id, Some(volume4), "not the earlier volume 1");

    // A volume without a position comes after every numbered one.
    played(&c.world, c.user, "book_entity_id", volume4, true, 0, Some(1.0)).await;
    assert_eq!(only_entry(&c.world, c.user).await.book_entity_id, Some(special));

    played(&c.world, c.user, "book_entity_id", special, true, 0, Some(1.0)).await;
    assert!(entries(&c.world, c.user).await.is_empty());
    c.world.close().await;
}

/// A volume that was opened but not read must not wipe out another volume in progress.
#[tokio::test]
async fn an_unstarted_comic_volume_leaves_the_series_entry_alone() {
    let Some(c) = Comics::create().await else { return };
    let volume4 = c.world.comic_volume(c.library, c.series, "test_vol4.0", Some(4.0)).await;
    played(&c.world, c.user, "book_entity_id", c.volume3, false, 0, Some(0.4)).await;
    let before = only_row(&c.world, c.user).await;

    played(&c.world, c.user, "book_entity_id", volume4, false, 0, Some(0.0)).await;

    assert_eq!(only_row(&c.world, c.user).await, before);
    c.world.close().await;
}

#[tokio::test]
async fn an_unstarted_comic_volume_makes_no_entry() {
    let Some(c) = Comics::create().await else { return };
    played(&c.world, c.user, "book_entity_id", c.volume3, false, 0, Some(0.0)).await;
    assert!(c.world.continue_watching(c.user).await.is_empty());
    c.world.close().await;
}

/// A new volume revives the series entry of users who had finished everything.
#[tokio::test]
async fn recompute_for_comic_series_targets_the_first_unfinished_volume() {
    let Some(c) = Comics::create().await else { return };
    played(&c.world, c.user, "book_entity_id", c.volume3, true, 0, Some(1.0)).await;
    assert!(entries(&c.world, c.user).await.is_empty());

    let volume4 = c.world.comic_volume(c.library, c.series, "test_vol4.0", Some(4.0)).await;
    continue_watching::recompute_for_comic_series(&mut *c.world.conn().await, c.series).await.unwrap();

    assert_eq!(only_entry(&c.world, c.user).await.book_entity_id, Some(volume4));
    c.world.close().await;
}

// ===== Podcasts =====

/// All episodes of a podcast collapse to one entry, and finishing one hands over to the next.
#[tokio::test]
async fn podcast_episodes_group_under_their_podcast_and_hand_over() {
    let Some(world) = World::create().await else { return };
    let user = world.user("sub-123").await;
    let podcast = world.podcast(world.library("PODCAST").await).await;
    let ep1 = world.podcast_episode(podcast, "g1", Some("2025-01-01T00:00:00Z")).await;
    let ep2 = world.podcast_episode(podcast, "g2", Some("2025-01-08T00:00:00Z")).await;

    // Two episodes of one podcast, both halfway: still one entry.
    played(&world, user, "podcast_episode_entity_id", ep1, false, 120_000, None).await;
    played(&world, user, "podcast_episode_entity_id", ep2, false, 120_000, None).await;
    let entry = only_entry(&world, user).await;
    assert_eq!(entry.entry_type, "PODCAST_EPISODE");
    assert_eq!(entry.group_id, podcast, "one entry for the podcast, not one per episode");
    assert_eq!(entry.podcast_episode_entity_id, Some(ep2), "resumes the last one played");

    // Finishing ep1 hands the podcast over to the next unfinished episode by publish date.
    played(&world, user, "podcast_episode_entity_id", ep1, true, 120_000, None).await;
    assert_eq!(only_entry(&world, user).await.podcast_episode_entity_id, Some(ep2));

    // Nothing newer left after the last one.
    played(&world, user, "podcast_episode_entity_id", ep2, true, 120_000, None).await;
    assert!(entries(&world, user).await.is_empty());
    world.close().await;
}

/// A "just opened" heartbeat without progress must not wipe out another episode of the podcast.
#[tokio::test]
async fn a_podcast_episode_not_started_yet_leaves_the_entry_untouched() {
    let Some(world) = World::create().await else { return };
    let user = world.user("sub-123").await;
    let podcast = world.podcast(world.library("PODCAST").await).await;
    let ep1 = world.podcast_episode(podcast, "g1", Some("2025-01-01T00:00:00Z")).await;
    let ep2 = world.podcast_episode(podcast, "g2", None).await;

    played(&world, user, "podcast_episode_entity_id", ep2, false, 0, None).await;
    assert!(world.continue_watching(user).await.is_empty());

    played(&world, user, "podcast_episode_entity_id", ep1, false, 120_000, None).await;
    let before = only_row(&world, user).await;
    played(&world, user, "podcast_episode_entity_id", ep2, false, 0, None).await;
    assert_eq!(only_row(&world, user).await, before);
    world.close().await;
}
