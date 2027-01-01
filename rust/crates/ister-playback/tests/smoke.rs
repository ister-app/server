mod common;

use common::World;
use ister_playback::enums::PlayQueueSourceType;
use ister_playback::play_queue::{self, CreateRequest};

#[tokio::test]
async fn fixtures_work() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (show, episodes) = world.show_with_episodes(shows, 3).await;
    world.media_file("episode_entity_id", episodes[0], 1_800_000).await;
    world.image("episode_entity_id", episodes[0], "COVER").await;
    let music = world.library("MUSIC").await;
    let (person, _album, tracks) = world.album_with_tracks(music, 2).await;
    world.track_credit(tracks[0], person).await;
    world.rating(&user, tracks[0], 8).await;
    world.watch_status(&user, "track_entity_id", tracks[0], true, 10).await;
    let books = world.library("BOOK").await;
    let (_book, chapters) = world.book_with_chapters(books, 2).await;
    world.watch_status(&user, "chapter_entity_id", chapters[0], false, 5).await;
    let podcasts = world.library("PODCAST").await;
    let podcast = world.podcast(podcasts).await;
    world.podcast_episode(podcast, 1).await;
    world.podcast_order(&user, podcast, "ASCENDING").await;
    world.saved_view(&user, None, "TRACK", "{}", None, None).await;
    let movies = world.library("MOVIE").await;
    let movie = world.movie(movies).await;
    let queue = world.queue(&user).await;
    world.queue_item(queue, "MOVIE", movie, "1000").await;

    let created = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Show, show, None, false, None),
    )
    .await
    .unwrap();
    assert_eq!(created.items.len(), 3);
    world.close().await;
}
