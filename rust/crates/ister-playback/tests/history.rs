mod common;

use std::collections::HashSet;

use common::World;
use ister_db::rows::WatchStatus;
use ister_playback::enums::TrackHistoryScope;
use ister_playback::{Caller, Error, history};
use ister_wire::enums::MediaType;
use uuid::Uuid;

fn ids(rows: &[WatchStatus]) -> Vec<Uuid> {
    rows.iter().map(|row| row.id).collect()
}

async fn game(world: &World, library: Uuid) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into game_entity (id, date_created, date_updated, library_entity_id, platform, form, name)
         values ($1, now(), now(), $2, 'SNES', 'ROM', $3)",
    )
    .bind(id)
    .bind(library)
    .bind(format!("game-{id}"))
    .execute(world.pool())
    .await
    .unwrap();
    id
}

/// `count` plays of a track, each a second older than the one before.
async fn plays(world: &World, user: &Caller, track: Uuid, count: i32) {
    sqlx::query(
        "insert into watch_status_entity
           (id, date_created, date_updated, play_queue_item_id, user_entity_id, track_entity_id, watched,
            progress_in_milliseconds, play_time_ms)
         select gen_random_uuid(), now() - make_interval(secs => n), now() - make_interval(secs => n),
                gen_random_uuid(), $1, $2, true, 0, 0
         from generate_series(1, $3) n",
    )
    .bind(user.user_id)
    .bind(track)
    .bind(count)
    .execute(world.pool())
    .await
    .unwrap();
}

fn not_found_message<T: std::fmt::Debug>(result: ister_playback::Result<T>) -> String {
    match result {
        Err(Error::NotFound(message)) => message,
        other => panic!("expected not found, got {other:?}"),
    }
}

// --- history ---

#[tokio::test]
async fn movie_history_comes_back_newest_first() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let other = world.user().await;
    let library = world.library("MOVIE").await;
    let movie = world.movie(library).await;
    let another_movie = world.movie(library).await;
    let older = world.watch_status(&user, "movie_entity_id", movie, true, 500).await;
    let newer = world.watch_status(&user, "movie_entity_id", movie, false, 5).await;
    world.watch_status(&other, "movie_entity_id", movie, true, 1).await;
    world.watch_status(&user, "movie_entity_id", another_movie, true, 1).await;

    let rows = history::history(world.pool(), &user, MediaType::Movie, movie).await.unwrap();

    assert_eq!(ids(&rows), vec![newer, older]);
    assert!(rows.iter().all(|row| row.movie_entity_id == Some(movie) && row.user_entity_id == user.user_id));
    world.close().await;
}

#[tokio::test]
async fn book_history_merges_chapter_listens_sorted_newest_first() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("BOOK").await;
    let (book, chapters) = world.book_with_chapters(library, 2).await;
    let older = world.watch_status(&user, "book_entity_id", book, false, 1000).await;
    let newer = world.watch_status(&user, "chapter_entity_id", chapters[0], false, 10).await;

    let rows = history::history(world.pool(), &user, MediaType::Book, book).await.unwrap();

    assert_eq!(ids(&rows), vec![newer, older]);
    world.close().await;
}

#[tokio::test]
async fn an_unknown_movie_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    let result = history::history(world.pool(), &user, MediaType::Movie, Uuid::new_v4()).await;

    assert!(matches!(result, Err(Error::NotFound(_))));
    world.close().await;
}

// --- track_history ---

#[tokio::test]
async fn album_history_asks_for_the_albums_tracks_newest_first() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let other = world.user().await;
    let library = world.library("MUSIC").await;
    let (_, album, tracks) = world.album_with_tracks(library, 2).await;
    let (_, _, elsewhere) = world.album_with_tracks(library, 1).await;
    let oldest = world.watch_status(&user, "track_entity_id", tracks[0], true, 300).await;
    let newest = world.watch_status(&user, "track_entity_id", tracks[1], true, 3).await;
    let middle = world.watch_status(&user, "track_entity_id", tracks[0], true, 30).await;
    world.watch_status(&user, "track_entity_id", elsewhere[0], true, 1).await;
    world.watch_status(&other, "track_entity_id", tracks[0], true, 1).await;

    let rows = history::track_history(world.pool(), &user, TrackHistoryScope::Album, album, None, None).await.unwrap();
    assert_eq!(ids(&rows), vec![newest, middle, oldest]);

    // Without a limit the newest hundred come back.
    plays(&world, &user, tracks[0], 120).await;
    let rows = history::track_history(world.pool(), &user, TrackHistoryScope::Album, album, None, None).await.unwrap();
    assert_eq!(rows.len(), 100);
    assert!(rows.windows(2).all(|pair| pair[0].date_updated >= pair[1].date_updated));
    world.close().await;
}

#[tokio::test]
async fn a_too_large_limit_is_clamped() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("MUSIC").await;
    let (_, album, tracks) = world.album_with_tracks(library, 1).await;
    plays(&world, &user, tracks[0], 510).await;

    let rows = history::track_history(world.pool(), &user, TrackHistoryScope::Album, album, Some(10_000), None)
        .await
        .unwrap();

    assert_eq!(rows.len(), 500);
    world.close().await;
}

#[tokio::test]
async fn an_unrestricted_caller_gets_the_artist_history_without_a_library_filter() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let first_library = world.library("MUSIC").await;
    let second_library = world.library("MUSIC").await;
    let (artist, _, own_tracks) = world.album_with_tracks(first_library, 1).await;
    // A track on someone else's album, in another library, that the artist is credited on.
    let (_, _, guest_tracks) = world.album_with_tracks(second_library, 2).await;
    world.track_credit(guest_tracks[0], artist).await;
    let own = world.watch_status(&user, "track_entity_id", own_tracks[0], true, 100).await;
    let guest = world.watch_status(&user, "track_entity_id", guest_tracks[0], true, 10).await;
    world.watch_status(&user, "track_entity_id", guest_tracks[1], true, 1).await;

    let rows = history::track_history(world.pool(), &user, TrackHistoryScope::Artist, artist, None, None).await.unwrap();

    assert_eq!(ids(&rows), vec![guest, own]);
    world.close().await;
}

#[tokio::test]
async fn a_restricted_caller_gets_the_artist_history_of_their_own_libraries_only() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let allowed_library = world.library("MUSIC").await;
    let other_library = world.library("MUSIC").await;
    let artist = world.person().await;
    let allowed_album = world.album(allowed_library, artist).await;
    let other_album = world.album(other_library, artist).await;
    let allowed_track = world.track(allowed_album, artist, 1, 1).await;
    let other_track = world.track(other_album, artist, 1, 1).await;
    let allowed = world.watch_status(&user, "track_entity_id", allowed_track, true, 100).await;
    world.watch_status(&user, "track_entity_id", other_track, true, 10).await;

    let libraries = HashSet::from([allowed_library]);
    let rows = history::track_history(world.pool(), &user, TrackHistoryScope::Artist, artist, None, Some(&libraries))
        .await
        .unwrap();

    assert_eq!(ids(&rows), vec![allowed]);
    world.close().await;
}

#[tokio::test]
async fn a_caller_without_any_library_gets_an_empty_artist_history() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("MUSIC").await;
    let (artist, _, tracks) = world.album_with_tracks(library, 1).await;
    world.watch_status(&user, "track_entity_id", tracks[0], true, 10).await;

    let none = HashSet::new();
    let rows = history::track_history(world.pool(), &user, TrackHistoryScope::Artist, artist, None, Some(&none))
        .await
        .unwrap();

    assert!(rows.is_empty());
    world.close().await;
}

// --- mark_played ---

#[tokio::test]
async fn mark_played_movie_creates_a_fresh_watched_row() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("MOVIE").await;
    let movie = world.movie(library).await;

    let result = history::mark_played(world.pool(), &world.seams(), &user, MediaType::Movie, movie).await.unwrap();

    assert!(result.watched);
    let stored = world.watch_statuses().await;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].id, result.id);
    assert!(stored[0].watched);
    assert_eq!(stored[0].movie_entity_id, Some(movie));
    assert_eq!(stored[0].user_entity_id, user.user_id);
    assert_eq!(world.continue_watching.changed(), vec![result]);
    world.close().await;
}

#[tokio::test]
async fn mark_played_track_uses_a_fresh_play_queue_item_id() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("MUSIC").await;
    let (_, _, tracks) = world.album_with_tracks(library, 1).await;

    let first = history::mark_played(world.pool(), &world.seams(), &user, MediaType::Track, tracks[0]).await.unwrap();
    // The id of the track itself would collide with itself on a second mark by hand.
    assert_ne!(first.play_queue_item_id, tracks[0]);
    let second = history::mark_played(world.pool(), &world.seams(), &user, MediaType::Track, tracks[0]).await.unwrap();
    assert_ne!(second.play_queue_item_id, first.play_queue_item_id);
    assert_eq!(world.watch_statuses().await.len(), 2);
    world.close().await;
}

#[tokio::test]
async fn mark_played_book_marks_the_single_row_finished() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("BOOK").await;
    let book = world.book(library).await;
    let row = world.watch_status(&user, "book_entity_id", book, false, 100).await;

    let result = history::mark_played(world.pool(), &world.seams(), &user, MediaType::Book, book).await.unwrap();

    assert_eq!(result.id, row);
    assert!(result.watched);
    assert_eq!(result.reading_progress, Some(1.0));
    let stored = world.watch_statuses().await;
    assert_eq!(stored.len(), 1);
    assert!(stored[0].watched);
    assert_eq!(stored[0].reading_progress, Some(1.0));
    assert_eq!(world.continue_watching.changed(), vec![result]);
    world.close().await;
}

#[tokio::test]
async fn mark_played_chapter_marks_the_single_row_watched() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("BOOK").await;
    let (_, chapters) = world.book_with_chapters(library, 1).await;
    let row = world.watch_status(&user, "chapter_entity_id", chapters[0], false, 100).await;

    let result = history::mark_played(world.pool(), &world.seams(), &user, MediaType::Chapter, chapters[0]).await.unwrap();

    assert_eq!(result.id, row);
    assert!(result.watched);
    assert!(world.watch_statuses().await[0].watched);
    assert_eq!(world.continue_watching.changed(), vec![result]);
    world.close().await;
}

// --- delete_watch_status ---

#[tokio::test]
async fn deletes_an_own_row_and_rebuilds_continue_watching() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("MOVIE").await;
    let movie = world.movie(library).await;
    let row = world.watch_status(&user, "movie_entity_id", movie, true, 10).await;

    assert!(history::delete_watch_status(world.pool(), &world.seams(), &user, row).await.unwrap());

    assert!(world.watch_statuses().await.is_empty());
    assert_eq!(world.continue_watching.rebuilt(), vec![user.user_id]);
    world.close().await;
}

#[tokio::test]
async fn refuses_to_delete_another_users_row() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let other = world.user().await;
    let library = world.library("MOVIE").await;
    let movie = world.movie(library).await;
    let row = world.watch_status(&other, "movie_entity_id", movie, true, 10).await;

    assert!(!history::delete_watch_status(world.pool(), &world.seams(), &user, row).await.unwrap());

    assert_eq!(world.watch_statuses().await.len(), 1);
    assert!(world.continue_watching.rebuilt().is_empty());
    world.close().await;
}

#[tokio::test]
async fn deleting_a_missing_row_returns_false() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("MOVIE").await;
    let movie = world.movie(library).await;
    world.watch_status(&user, "movie_entity_id", movie, true, 10).await;

    assert!(!history::delete_watch_status(world.pool(), &world.seams(), &user, Uuid::new_v4()).await.unwrap());

    assert_eq!(world.watch_statuses().await.len(), 1);
    assert!(world.continue_watching.rebuilt().is_empty());
    world.close().await;
}

// --- history of the other media types ---

#[tokio::test]
async fn episode_history_asks_for_that_episode_of_the_caller() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let other = world.user().await;
    let library = world.library("SHOW").await;
    let (_, episodes) = world.show_with_episodes(library, 2).await;
    let older = world.watch_status(&user, "episode_entity_id", episodes[0], true, 100).await;
    let newer = world.watch_status(&user, "episode_entity_id", episodes[0], false, 10).await;
    world.watch_status(&user, "episode_entity_id", episodes[1], true, 1).await;
    world.watch_status(&other, "episode_entity_id", episodes[0], true, 1).await;

    let rows = history::history(world.pool(), &user, MediaType::Episode, episodes[0]).await.unwrap();

    assert_eq!(ids(&rows), vec![newer, older]);
    world.close().await;
}

#[tokio::test]
async fn track_history_of_one_track_asks_for_that_track_of_the_caller() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let other = world.user().await;
    let library = world.library("MUSIC").await;
    let (_, _, tracks) = world.album_with_tracks(library, 2).await;
    let older = world.watch_status(&user, "track_entity_id", tracks[0], true, 100).await;
    let newer = world.watch_status(&user, "track_entity_id", tracks[0], true, 10).await;
    world.watch_status(&user, "track_entity_id", tracks[1], true, 1).await;
    world.watch_status(&other, "track_entity_id", tracks[0], true, 1).await;

    let rows = history::history(world.pool(), &user, MediaType::Track, tracks[0]).await.unwrap();

    assert_eq!(ids(&rows), vec![newer, older]);
    world.close().await;
}

#[tokio::test]
async fn podcast_episode_history_asks_for_that_episode_of_the_caller() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let other = world.user().await;
    let library = world.library("PODCAST").await;
    let podcast = world.podcast(library).await;
    let episode = world.podcast_episode(podcast, 1).await;
    let another = world.podcast_episode(podcast, 2).await;
    let older = world.watch_status(&user, "podcast_episode_entity_id", episode, true, 100).await;
    let newer = world.watch_status(&user, "podcast_episode_entity_id", episode, false, 10).await;
    world.watch_status(&user, "podcast_episode_entity_id", another, true, 1).await;
    world.watch_status(&other, "podcast_episode_entity_id", episode, true, 1).await;

    let rows = history::history(world.pool(), &user, MediaType::PodcastEpisode, episode).await.unwrap();

    assert_eq!(ids(&rows), vec![newer, older]);
    world.close().await;
}

#[tokio::test]
async fn chapter_history_asks_for_that_chapter_of_the_caller() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let other = world.user().await;
    let library = world.library("BOOK").await;
    let (_, chapters) = world.book_with_chapters(library, 2).await;
    let row = world.watch_status(&user, "chapter_entity_id", chapters[0], false, 10).await;
    world.watch_status(&user, "chapter_entity_id", chapters[1], false, 1).await;
    world.watch_status(&other, "chapter_entity_id", chapters[0], false, 1).await;

    let rows = history::history(world.pool(), &user, MediaType::Chapter, chapters[0]).await.unwrap();

    assert_eq!(ids(&rows), vec![row]);
    world.close().await;
}

#[tokio::test]
async fn game_history_is_the_one_row_of_the_caller() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let other = world.user().await;
    let library = world.library("GAME").await;
    let game = game(&world, library).await;
    let row = world.watch_status(&user, "game_entity_id", game, false, 10).await;
    world.watch_status(&other, "game_entity_id", game, false, 1).await;

    let rows = history::history(world.pool(), &user, MediaType::Game, game).await.unwrap();

    assert_eq!(ids(&rows), vec![row]);
    world.close().await;
}

#[tokio::test]
async fn comic_history_is_read_like_a_book() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("COMIC").await;
    let comic = world.book(library).await;
    let row = world.watch_status(&user, "book_entity_id", comic, false, 1000).await;

    let rows = history::history(world.pool(), &user, MediaType::Comic, comic).await.unwrap();

    assert_eq!(ids(&rows), vec![row]);
    world.close().await;
}

#[tokio::test]
async fn an_unknown_item_throws_a_message_naming_its_type_and_id() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let media_id = Uuid::new_v4();
    for (media_type, name) in [
        (MediaType::Episode, "Episode"),
        (MediaType::Track, "Track"),
        (MediaType::PodcastEpisode, "PodcastEpisode"),
        (MediaType::Chapter, "Chapter"),
        (MediaType::Book, "Book"),
        (MediaType::Game, "Game"),
    ] {
        assert_eq!(
            not_found_message(history::history(world.pool(), &user, media_type, media_id).await),
            format!("{name} not found: {media_id}")
        );
    }
    world.close().await;
}

#[tokio::test]
async fn a_limit_below_one_is_raised_to_one() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("MUSIC").await;
    let (_, album, tracks) = world.album_with_tracks(library, 1).await;
    plays(&world, &user, tracks[0], 3).await;

    let rows = history::track_history(world.pool(), &user, TrackHistoryScope::Album, album, Some(0), None).await.unwrap();

    assert_eq!(rows.len(), 1);
    world.close().await;
}

#[tokio::test]
async fn an_explicit_limit_is_passed_on_to_the_artist_query() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("MUSIC").await;
    let (artist, _, tracks) = world.album_with_tracks(library, 1).await;

    let rows =
        history::track_history(world.pool(), &user, TrackHistoryScope::Artist, artist, Some(25), None).await.unwrap();
    assert!(rows.is_empty());

    plays(&world, &user, tracks[0], 30).await;
    let rows =
        history::track_history(world.pool(), &user, TrackHistoryScope::Artist, artist, Some(25), None).await.unwrap();
    assert_eq!(rows.len(), 25);
    assert!(rows.windows(2).all(|pair| pair[0].date_updated >= pair[1].date_updated));
    world.close().await;
}

// --- mark_played of the other media types ---

#[tokio::test]
async fn mark_played_episode_creates_a_fresh_watched_row() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("SHOW").await;
    let (_, episodes) = world.show_with_episodes(library, 1).await;

    let result = history::mark_played(world.pool(), &world.seams(), &user, MediaType::Episode, episodes[0]).await.unwrap();

    assert!(result.watched);
    assert_eq!(result.episode_entity_id, Some(episodes[0]));
    assert_ne!(result.play_queue_item_id, episodes[0]);
    let stored = world.watch_statuses().await;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].id, result.id);
    assert!(stored[0].watched);
    assert_eq!(world.continue_watching.changed(), vec![result]);
    world.close().await;
}

#[tokio::test]
async fn mark_played_podcast_episode_creates_a_fresh_watched_row() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("PODCAST").await;
    let podcast = world.podcast(library).await;
    let episode = world.podcast_episode(podcast, 1).await;

    let result =
        history::mark_played(world.pool(), &world.seams(), &user, MediaType::PodcastEpisode, episode).await.unwrap();

    assert!(result.watched);
    // Only a book has reading progress to finish.
    assert_eq!(result.reading_progress, None);
    let stored = world.watch_statuses().await;
    assert_eq!(stored.len(), 1);
    assert!(stored[0].watched);
    assert_eq!(stored[0].podcast_episode_entity_id, Some(episode));
    assert_eq!(stored[0].reading_progress, None);
    assert_eq!(world.continue_watching.changed(), vec![result]);
    world.close().await;
}

#[tokio::test]
async fn mark_played_comic_marks_the_single_row_finished() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("COMIC").await;
    let comic = world.book(library).await;

    let result = history::mark_played(world.pool(), &world.seams(), &user, MediaType::Comic, comic).await.unwrap();

    assert!(result.watched);
    assert_eq!(result.reading_progress, Some(1.0));
    // A second mark finds the same row again.
    let again = history::mark_played(world.pool(), &world.seams(), &user, MediaType::Comic, comic).await.unwrap();
    assert_eq!(again.id, result.id);
    assert_eq!(world.watch_statuses().await.len(), 1);
    world.close().await;
}

#[tokio::test]
async fn a_game_cannot_be_marked_played() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let library = world.library("GAME").await;
    let game = game(&world, library).await;

    for id in [game, Uuid::new_v4()] {
        let result = history::mark_played(world.pool(), &world.seams(), &user, MediaType::Game, id).await;
        assert!(matches!(result, Err(Error::InvalidArgument(_))), "{result:?}");
    }

    assert!(world.watch_statuses().await.is_empty());
    assert!(world.continue_watching.changed().is_empty());
    world.close().await;
}

#[tokio::test]
async fn mark_played_of_an_unknown_item_writes_nothing() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    let result = history::mark_played(world.pool(), &world.seams(), &user, MediaType::Track, Uuid::new_v4()).await;

    assert!(matches!(result, Err(Error::NotFound(_))), "{result:?}");
    assert!(world.watch_statuses().await.is_empty());
    assert!(world.continue_watching.changed().is_empty());
    world.close().await;
}

// --- library_of / library_of_album ---

async fn library_id_of(world: &World, media_type: MediaType, id: Uuid) -> Option<Uuid> {
    history::library_of(world.pool(), media_type, id).await.unwrap().map(|library| library.id)
}

#[tokio::test]
async fn library_of_a_movie_is_its_own_library() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MOVIE").await;
    world.library("MOVIE").await;
    let movie = world.movie(library).await;

    assert_eq!(library_id_of(&world, MediaType::Movie, movie).await, Some(library));
    world.close().await;
}

#[tokio::test]
async fn library_of_an_episode_is_its_shows_library() {
    let Some(world) = World::create().await else { return };
    let library = world.library("SHOW").await;
    world.library("SHOW").await;
    let (_, episodes) = world.show_with_episodes(library, 1).await;

    assert_eq!(library_id_of(&world, MediaType::Episode, episodes[0]).await, Some(library));
    world.close().await;
}

#[tokio::test]
async fn library_of_a_track_is_its_albums_library() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MUSIC").await;
    world.library("MUSIC").await;
    let (_, _, tracks) = world.album_with_tracks(library, 1).await;

    assert_eq!(library_id_of(&world, MediaType::Track, tracks[0]).await, Some(library));
    world.close().await;
}

#[tokio::test]
async fn library_of_a_chapter_is_its_books_library() {
    let Some(world) = World::create().await else { return };
    let library = world.library("BOOK").await;
    world.library("BOOK").await;
    let (_, chapters) = world.book_with_chapters(library, 1).await;

    assert_eq!(library_id_of(&world, MediaType::Chapter, chapters[0]).await, Some(library));
    world.close().await;
}

#[tokio::test]
async fn library_of_a_book_or_comic_is_its_own_library() {
    let Some(world) = World::create().await else { return };
    let library = world.library("BOOK").await;
    world.library("BOOK").await;
    let book = world.book(library).await;

    assert_eq!(library_id_of(&world, MediaType::Book, book).await, Some(library));
    assert_eq!(library_id_of(&world, MediaType::Comic, book).await, Some(library));
    world.close().await;
}

#[tokio::test]
async fn library_of_a_game_is_its_own_library() {
    let Some(world) = World::create().await else { return };
    let library = world.library("GAME").await;
    world.library("GAME").await;
    let game = game(&world, library).await;

    assert_eq!(library_id_of(&world, MediaType::Game, game).await, Some(library));
    world.close().await;
}

#[tokio::test]
async fn library_of_a_podcast_episode_is_its_podcasts_library() {
    let Some(world) = World::create().await else { return };
    let library = world.library("PODCAST").await;
    world.library("PODCAST").await;
    let podcast = world.podcast(library).await;
    let episode = world.podcast_episode(podcast, 1).await;

    assert_eq!(library_id_of(&world, MediaType::PodcastEpisode, episode).await, Some(library));
    world.close().await;
}

#[tokio::test]
async fn library_of_an_unknown_item_is_empty_instead_of_throwing() {
    let Some(world) = World::create().await else { return };
    world.library("MOVIE").await;

    assert_eq!(library_id_of(&world, MediaType::Movie, Uuid::new_v4()).await, None);
    assert_eq!(library_id_of(&world, MediaType::Episode, Uuid::new_v4()).await, None);
    world.close().await;
}

#[tokio::test]
async fn library_of_album_is_the_albums_library_or_empty_when_it_does_not_exist() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MUSIC").await;
    world.library("MUSIC").await;
    let (_, album, _) = world.album_with_tracks(library, 1).await;

    let found = history::library_of_album(world.pool(), album).await.unwrap();
    assert_eq!(found.map(|library| library.id), Some(library));
    assert!(history::library_of_album(world.pool(), Uuid::new_v4()).await.unwrap().is_none());
    world.close().await;
}
