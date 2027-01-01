//! Changing a play queue (moving, removing and adding items), queues of books, podcasts,
//! filters and playlists, and what a heartbeat stores besides the progress.

mod common;

use common::{World, decimal, refused};
use ister_db::rows::{PlayQueueItem, WatchStatus};
use ister_playback::Caller;
use ister_playback::enums::{FilterKind, PlayQueueSourceType, SortingEnum};
use ister_playback::filter::{self, MediaFilter};
use ister_playback::play_queue::{self, CreateRequest, QueueWithItems, StreamSettings};
use ister_wire::enums::{MediaType, SubtitleFormat};
use uuid::Uuid;

fn ids(items: &[PlayQueueItem]) -> Vec<Uuid> {
    items.iter().map(|item| item.id).collect()
}

fn position_of(items: &[PlayQueueItem], id: Uuid) -> sqlx::types::BigDecimal {
    items.iter().find(|item| item.id == id).unwrap().position.clone()
}

fn current_item(queue: &QueueWithItems) -> &PlayQueueItem {
    queue.items.iter().find(|item| Some(item.id) == queue.queue.current_item).unwrap()
}

fn empty_filter() -> MediaFilter {
    MediaFilter { match_: Some("ALL".into()), conditions: Some(Vec::new()), groups: Some(Vec::new()), limit: None }
}

fn filter_request(start_id: Option<Uuid>, shuffle: bool, kind: FilterKind) -> CreateRequest {
    CreateRequest {
        source_type: PlayQueueSourceType::Filter,
        source_id: None,
        start_id,
        shuffle,
        rank_kind: None,
        filter: Some(empty_filter()),
        filter_kind: Some(kind),
        library_id: None,
        sorting: None,
        sorting_order: None,
    }
}

/// A queue of `owner` with one episode item per given position.
async fn episode_queue(world: &World, owner: &Caller, positions: &[&str]) -> (Uuid, Vec<Uuid>) {
    let library = world.library("SHOW").await;
    let (_, episodes) = world.show_with_episodes(library, positions.len() as i32).await;
    let queue = world.queue(owner).await;
    let mut items = Vec::new();
    for (episode, position) in episodes.iter().zip(positions) {
        items.push(world.queue_item(queue, "EPISODE", *episode, position).await);
    }
    (queue, items)
}

/// A queue of `owner` with one track item per given position.
async fn track_queue(world: &World, owner: &Caller, positions: &[&str]) -> (Uuid, Vec<Uuid>) {
    let library = world.library("MUSIC").await;
    let (_, _, tracks) = world.album_with_tracks(library, positions.len() as i32).await;
    let queue = world.queue(owner).await;
    let mut items = Vec::new();
    for (track, position) in tracks.iter().zip(positions) {
        items.push(world.queue_item(queue, "TRACK", *track, position).await);
    }
    (queue, items)
}

/// One track in a music library of its own.
async fn a_track(world: &World) -> Uuid {
    let library = world.library("MUSIC").await;
    world.album_with_tracks(library, 1).await.2[0]
}

async fn tracks(world: &World, count: i32) -> Vec<Uuid> {
    let library = world.library("MUSIC").await;
    world.album_with_tracks(library, count).await.2
}

async fn playlist_row(
    world: &World,
    owner: &Caller,
    library: Uuid,
    playlist_type: &str,
    filter_kind: Option<&str>,
    filter: Option<String>,
    sorting: Option<&str>,
) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into playlist_entity
           (id, date_created, date_updated, user_entity_id, library_entity_id, name, type, filter_kind, filter, sorting)
         values ($1, now(), now(), $2, $3, 'Mine', $4, $5, $6, $7)",
    )
    .bind(id)
    .bind(owner.user_id)
    .bind(library)
    .bind(playlist_type)
    .bind(filter_kind)
    .bind(filter)
    .bind(sorting)
    .execute(world.pool())
    .await
    .unwrap();
    id
}

/// The entries of a manual playlist, in the given order.
async fn playlist_items(world: &World, playlist: Uuid, media_type: &str, column: &str, media: &[Uuid]) {
    for (index, media_id) in media.iter().enumerate() {
        sqlx::query(ister_db::sql(format!(
            "insert into playlist_item_entity
               (id, date_created, date_updated, playlist_entity_id, position, type, {column})
             values ($1, now(), now(), $2, $3::numeric, $4, $5)"
        )))
        .bind(Uuid::new_v4())
        .bind(playlist)
        .bind(((index + 1) * 1000).to_string())
        .bind(media_type)
        .bind(media_id)
        .execute(world.pool())
        .await
        .unwrap();
    }
}

async fn status_of(world: &World, column: &str, id: Uuid) -> WatchStatus {
    let all = world.watch_statuses().await;
    all.into_iter()
        .find(|status| match column {
            "chapter" => status.chapter_entity_id == Some(id),
            "podcast_episode" => status.podcast_episode_entity_id == Some(id),
            _ => status.episode_entity_id == Some(id),
        })
        .expect("a watch status for the item")
}

// --- moving an item ---

#[tokio::test]
async fn move_play_queue_item_places_item_between_neighbours() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (queue, items) = episode_queue(&world, &user, &["1000", "2000", "3000"]).await;

    let result = play_queue::move_item(world.pool(), &world.seams(), &user, queue, items[2], Some(items[0]))
        .await
        .unwrap();

    assert_eq!(position_of(&result.items, items[2]), decimal("1500"));
    assert_eq!(ids(&result.items), vec![items[0], items[2], items[1]]);
    let stored = world.stored_queue_items(queue).await;
    assert_eq!(ids(&stored), vec![items[0], items[2], items[1]]);
    assert_eq!(position_of(&stored, items[2]), decimal("1500"));
    world.close().await;
}

#[tokio::test]
async fn move_play_queue_item_to_front_halves_first_position() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (queue, items) = episode_queue(&world, &user, &["1000", "2000"]).await;

    let result = play_queue::move_item(world.pool(), &world.seams(), &user, queue, items[1], None).await.unwrap();

    assert_eq!(position_of(&result.items, items[1]), decimal("500"));
    assert_eq!(ids(&result.items), vec![items[1], items[0]]);
    assert_eq!(ids(&world.stored_queue_items(queue).await), vec![items[1], items[0]]);
    world.close().await;
}

#[tokio::test]
async fn move_play_queue_item_to_end_adds_gap() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (queue, items) = episode_queue(&world, &user, &["1000", "2000"]).await;

    let result = play_queue::move_item(world.pool(), &world.seams(), &user, queue, items[0], Some(items[1]))
        .await
        .unwrap();

    assert_eq!(position_of(&result.items, items[0]), decimal("3000"));
    assert_eq!(ids(&result.items), vec![items[1], items[0]]);
    assert_eq!(ids(&world.stored_queue_items(queue).await), vec![items[1], items[0]]);
    world.close().await;
}

#[tokio::test]
async fn move_play_queue_item_rebalances_when_gap_is_exhausted() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (queue, items) = episode_queue(&world, &user, &["1000.0000000000", "1000.0000000001", "3000"]).await;

    let result = play_queue::move_item(world.pool(), &world.seams(), &user, queue, items[2], Some(items[0]))
        .await
        .unwrap();

    // Renumbered to 1000/2000/3000 first, then the midpoint was taken.
    for found in [&result.items, &world.stored_queue_items(queue).await] {
        assert_eq!(position_of(found, items[0]), decimal("1000"));
        assert_eq!(position_of(found, items[1]), decimal("2000"));
        assert_eq!(position_of(found, items[2]), decimal("1500"));
        assert_eq!(ids(found), vec![items[0], items[2], items[1]]);
    }
    world.close().await;
}

#[tokio::test]
async fn move_play_queue_item_after_itself_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (queue, items) = episode_queue(&world, &user, &["1000"]).await;

    let result = play_queue::move_item(world.pool(), &world.seams(), &user, queue, items[0], Some(items[0])).await;

    assert_eq!(refused(result), "Cannot move an item after itself");
    world.close().await;
}

#[tokio::test]
async fn move_play_queue_item_allowed_on_other_users_queue_for_party_mode() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let owner = world.user().await;
    world.everyone_may_control(&owner).await;
    let (queue, items) = track_queue(&world, &owner, &["1000", "2000"]).await;

    let result = play_queue::move_item(world.pool(), &world.seams(), &user, queue, items[1], None).await.unwrap();

    assert_eq!(ids(&result.items), vec![items[1], items[0]]);
    world.close().await;
}

// --- removing an item ---

#[tokio::test]
async fn remove_play_queue_item_removes_item() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (queue, items) = episode_queue(&world, &user, &["1000", "2000"]).await;
    world.set_queue(queue, "current_item = $2", Some(items[0])).await;

    let result = play_queue::remove_item(world.pool(), &world.seams(), &user, queue, items[1]).await.unwrap();

    assert_eq!(ids(&result.items), vec![items[0]]);
    assert_eq!(result.queue.current_item, Some(items[0]));
    assert_eq!(ids(&world.stored_queue_items(queue).await), vec![items[0]]);
    assert_eq!(world.stored_queue(queue).await.unwrap().current_item, Some(items[0]));
    world.close().await;
}

#[tokio::test]
async fn remove_current_item_advances_to_next_item() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (queue, items) = episode_queue(&world, &user, &["1000", "2000"]).await;
    sqlx::query("update play_queue_entity set current_item = $2, progress_in_milliseconds = 120000 where id = $1")
        .bind(queue)
        .bind(items[0])
        .execute(world.pool())
        .await
        .unwrap();

    let result = play_queue::remove_item(world.pool(), &world.seams(), &user, queue, items[0]).await.unwrap();

    assert_eq!(ids(&result.items), vec![items[1]]);
    assert_eq!(result.queue.current_item, Some(items[1]));
    assert_eq!(result.queue.progress_in_milliseconds, Some(0));
    let stored = world.stored_queue(queue).await.unwrap();
    assert_eq!(stored.current_item, Some(items[1]));
    assert_eq!(stored.progress_in_milliseconds, Some(0));
    assert_eq!(ids(&world.stored_queue_items(queue).await), vec![items[1]]);
    world.close().await;
}

#[tokio::test]
async fn remove_current_item_at_end_falls_back_to_previous_item() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (queue, items) = episode_queue(&world, &user, &["1000", "2000"]).await;
    world.set_queue(queue, "current_item = $2", Some(items[1])).await;

    let result = play_queue::remove_item(world.pool(), &world.seams(), &user, queue, items[1]).await.unwrap();

    assert_eq!(result.queue.current_item, Some(items[0]));
    assert_eq!(world.stored_queue(queue).await.unwrap().current_item, Some(items[0]));
    world.close().await;
}

#[tokio::test]
async fn remove_unknown_item_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (queue, items) = episode_queue(&world, &user, &["1000"]).await;

    let result = play_queue::remove_item(world.pool(), &world.seams(), &user, queue, Uuid::new_v4()).await;

    assert_eq!(refused(result), "Item not in queue");
    assert_eq!(ids(&world.stored_queue_items(queue).await), items);
    world.close().await;
}

// --- adding an item ---

#[tokio::test]
async fn add_play_queue_item_appends_at_end() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let track = a_track(&world).await;
    let (queue, _) = episode_queue(&world, &user, &["1000"]).await;

    let result =
        play_queue::add_item(world.pool(), &world.seams(), &user, queue, MediaType::Track, track, None).await.unwrap();

    assert_eq!(result.items.len(), 2);
    let added = result.items.last().unwrap();
    assert_eq!(added.track_entity_id, Some(track));
    assert_eq!(added.position, decimal("2000"));
    let stored = world.stored_queue_items(queue).await;
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[1].track_entity_id, Some(track));
    assert_eq!(stored[1].position, decimal("2000"));
    world.close().await;
}

#[tokio::test]
async fn add_play_queue_item_inserts_after_given_item() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let movies = world.library("MOVIE").await;
    let movie = world.movie(movies).await;
    let (queue, items) = episode_queue(&world, &user, &["1000", "2000"]).await;

    let result =
        play_queue::add_item(world.pool(), &world.seams(), &user, queue, MediaType::Movie, movie, Some(items[0]))
            .await
            .unwrap();

    assert_eq!(result.items.len(), 3);
    let added = &result.items[1];
    assert_eq!(added.movie_entity_id, Some(movie));
    assert_eq!(added.position, decimal("1500"));
    let stored = world.stored_queue_items(queue).await;
    assert_eq!(stored[1].movie_entity_id, Some(movie));
    assert_eq!(stored[1].position, decimal("1500"));
    world.close().await;
}

#[tokio::test]
async fn add_unknown_media_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let queue = world.queue(&user).await;

    let result =
        play_queue::add_item(world.pool(), &world.seams(), &user, queue, MediaType::Episode, Uuid::new_v4(), None)
            .await;

    assert_eq!(refused(result), "Media item not found");
    world.close().await;
}

#[tokio::test]
async fn add_chapter_item_looks_up_the_chapter_repository() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let books = world.library("BOOK").await;
    let (_, chapters) = world.book_with_chapters(books, 1).await;
    let queue = world.queue(&user).await;

    let result =
        play_queue::add_item(world.pool(), &world.seams(), &user, queue, MediaType::Chapter, chapters[0], None)
            .await
            .unwrap();

    assert_eq!(result.items[0].chapter_entity_id, Some(chapters[0]));
    assert_eq!(result.items[0].position, decimal("1000"));
    assert_eq!(world.stored_queue_items(queue).await[0].chapter_entity_id, Some(chapters[0]));
    world.close().await;
}

#[tokio::test]
async fn add_podcast_episode_item_looks_up_the_podcast_episode_repository() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let podcasts = world.library("PODCAST").await;
    let podcast = world.podcast(podcasts).await;
    let episode = world.podcast_episode(podcast, 1).await;
    let queue = world.queue(&user).await;

    let result =
        play_queue::add_item(world.pool(), &world.seams(), &user, queue, MediaType::PodcastEpisode, episode, None)
            .await
            .unwrap();

    assert_eq!(result.items[0].podcast_episode_entity_id, Some(episode));
    assert_eq!(world.stored_queue_items(queue).await[0].podcast_episode_entity_id, Some(episode));
    world.close().await;
}

#[tokio::test]
async fn add_book_item_throws_because_only_chapters_are_playable() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let books = world.library("BOOK").await;
    let book = world.book(books).await;
    let queue = world.queue(&user).await;

    let result = play_queue::add_item(world.pool(), &world.seams(), &user, queue, MediaType::Book, book, None).await;

    assert_eq!(refused(result), "Books cannot be added to a play queue; add their chapters instead");
    world.close().await;
}

#[tokio::test]
async fn add_play_queue_item_rebalances_when_gap_is_exhausted() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let track = a_track(&world).await;
    let (queue, items) = track_queue(&world, &user, &["1000.0000000000", "1000.0000000001"]).await;

    let result =
        play_queue::add_item(world.pool(), &world.seams(), &user, queue, MediaType::Track, track, Some(items[0]))
            .await
            .unwrap();

    // Renumbered to 1000/2000 first, then the new item took the midpoint.
    for found in [&result.items, &world.stored_queue_items(queue).await] {
        assert_eq!(position_of(found, items[0]), decimal("1000"));
        assert_eq!(position_of(found, items[1]), decimal("2000"));
        assert_eq!(found[1].position, decimal("1500"));
        assert_eq!(found[1].track_entity_id, Some(track));
    }
    world.close().await;
}

#[tokio::test]
async fn add_play_queue_item_after_an_unknown_item_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let track = a_track(&world).await;
    let (queue, _) = track_queue(&world, &user, &["1000"]).await;

    let result = play_queue::add_item(
        world.pool(),
        &world.seams(),
        &user,
        queue,
        MediaType::Track,
        track,
        Some(Uuid::new_v4()),
    )
    .await;

    assert_eq!(refused(result), "After-item not in queue");
    assert_eq!(world.stored_queue_items(queue).await.len(), 1);
    world.close().await;
}

// --- adding an album ---

#[tokio::test]
async fn add_play_queue_album_appends_all_tracks_in_order_at_the_end() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let (_, album, album_tracks) = world.album_with_tracks(music, 2).await;
    let (queue, _) = track_queue(&world, &user, &["1000"]).await;

    let result = play_queue::add_album(world.pool(), &world.seams(), &user, queue, album).await.unwrap();

    for found in [&result.items, &world.stored_queue_items(queue).await] {
        assert_eq!(found.len(), 3);
        assert_eq!(found[1].track_entity_id, Some(album_tracks[0]));
        assert_eq!(found[2].track_entity_id, Some(album_tracks[1]));
        assert_eq!(found[1].position, decimal("2000"));
        assert_eq!(found[2].position, decimal("3000"));
    }
    world.close().await;
}

#[tokio::test]
async fn add_play_queue_album_without_tracks_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let person = world.person().await;
    let album = world.album(music, person).await;
    let queue = world.queue(&user).await;

    let result = play_queue::add_album(world.pool(), &world.seams(), &user, queue, album).await;

    assert_eq!(refused(result), "Album not found");
    world.close().await;
}

#[tokio::test]
async fn add_play_queue_album_from_an_inaccessible_library_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.private_library("MUSIC").await;
    let (_, album, _) = world.album_with_tracks(music, 2).await;
    let queue = world.queue(&user).await;

    let result = play_queue::add_album(world.pool(), &world.seams(), &user, queue, album).await;

    assert_eq!(refused(result), "Album not found");
    assert!(world.stored_queue_items(queue).await.is_empty());
    world.close().await;
}

// --- finding the queue ---

#[tokio::test]
async fn get_play_queue_returns_empty_when_not_found() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    assert!(play_queue::get(world.pool(), &world.seams(), &user, Uuid::new_v4()).await.unwrap().is_none());
    world.close().await;
}

#[tokio::test]
async fn editing_an_unknown_queue_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    let result =
        play_queue::remove_item(world.pool(), &world.seams(), &user, Uuid::new_v4(), Uuid::new_v4()).await;

    assert_eq!(refused(result), "Play queue not found");
    world.close().await;
}

#[tokio::test]
async fn move_play_queue_item_not_in_the_queue_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (queue, items) = track_queue(&world, &user, &["1000"]).await;

    let result =
        play_queue::move_item(world.pool(), &world.seams(), &user, queue, Uuid::new_v4(), Some(items[0])).await;

    assert_eq!(refused(result), "Item not in queue");
    world.close().await;
}

#[tokio::test]
async fn removing_the_only_item_clears_the_current_item() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (queue, items) = track_queue(&world, &user, &["1000"]).await;
    world.set_queue(queue, "current_item = $2", Some(items[0])).await;

    let result = play_queue::remove_item(world.pool(), &world.seams(), &user, queue, items[0]).await.unwrap();

    assert!(result.items.is_empty());
    assert_eq!(result.queue.current_item, None);
    assert!(world.stored_queue_items(queue).await.is_empty());
    assert_eq!(world.stored_queue(queue).await.unwrap().current_item, None);
    world.close().await;
}

// --- books and podcasts as a source ---

#[tokio::test]
async fn create_play_queue_for_book_uses_chapter_order() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let books = world.library("BOOK").await;
    let (book, chapters) = world.book_with_chapters(books, 2).await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Book, book, None, false, None),
    )
    .await
    .unwrap();

    assert_eq!(result.items[0].r#type, "CHAPTER");
    assert_eq!(result.items[0].chapter_entity_id, Some(chapters[0]));
    assert!(result.queue.source_exhausted);
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_book_with_start_chapter_starts_there() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let books = world.library("BOOK").await;
    let (book, chapters) = world.book_with_chapters(books, 3).await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Book, book, Some(chapters[2]), false, None),
    )
    .await
    .unwrap();

    assert_eq!(current_item(&result).chapter_entity_id, Some(chapters[2]));
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_book_cannot_be_shuffled() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Book, Uuid::new_v4(), None, true, None),
    )
    .await;

    assert_eq!(refused(result), "Book play queues cannot be shuffled; chapters only make sense in order");
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_podcast_cannot_be_shuffled() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Podcast, Uuid::new_v4(), None, true, None),
    )
    .await;

    assert_eq!(
        refused(result),
        "Podcast play queues cannot be shuffled; episodes play in the user's chosen order"
    );
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_podcast_with_start_episode_starts_there() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let podcasts = world.library("PODCAST").await;
    let podcast = world.podcast(podcasts).await;
    let mut newest_first = Vec::new();
    for days_ago in 1..=3 {
        newest_first.push(world.podcast_episode(podcast, days_ago).await);
    }

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Podcast, podcast, Some(newest_first[1]), false, None),
    )
    .await
    .unwrap();

    assert!(!result.queue.source_ascending);
    assert_eq!(current_item(&result).podcast_episode_entity_id, Some(newest_first[1]));
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_an_ascending_podcast_locates_the_start_episode_in_the_same_order() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let podcasts = world.library("PODCAST").await;
    let podcast = world.podcast(podcasts).await;
    world.podcast_order(&user, podcast, "ASCENDING").await;
    let mut oldest_first = Vec::new();
    for days_ago in [3, 2, 1] {
        oldest_first.push(world.podcast_episode(podcast, days_ago).await);
    }

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Podcast, podcast, Some(oldest_first[2]), false, None),
    )
    .await
    .unwrap();

    assert!(result.queue.source_ascending);
    let played: Vec<Option<Uuid>> = result.items.iter().map(|item| item.podcast_episode_entity_id).collect();
    assert_eq!(played, oldest_first.iter().map(|id| Some(*id)).collect::<Vec<_>>());
    assert_eq!(current_item(&result).podcast_episode_entity_id, Some(oldest_first[2]));
    world.close().await;
}

#[tokio::test]
async fn add_play_queue_item_after_an_item_in_an_empty_queue_starts_at_the_first_position() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let track = a_track(&world).await;
    let queue = world.queue(&user).await;

    let result = play_queue::add_item(
        world.pool(),
        &world.seams(),
        &user,
        queue,
        MediaType::Track,
        track,
        Some(Uuid::new_v4()),
    )
    .await
    .unwrap();

    assert_eq!(result.items.len(), 1);
    assert_eq!(result.items[0].position, decimal("1000"));
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_album_with_start_track_starts_there() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let (_, album, album_tracks) = world.album_with_tracks(music, 3).await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Album, album, Some(album_tracks[1]), false, None),
    )
    .await
    .unwrap();

    assert_eq!(current_item(&result).track_entity_id, Some(album_tracks[1]));
    world.close().await;
}

#[tokio::test]
async fn create_shuffled_album_play_queue_uses_the_shuffled_track_query() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let (_, album, _) = world.album_with_tracks(music, 1).await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Album, album, None, true, None),
    )
    .await
    .unwrap();

    assert!(result.queue.shuffle);
    assert!(result.queue.shuffle_seed.is_some());
    assert_eq!(result.items[0].r#type, "TRACK");
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_an_empty_source_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let show = world.show(shows).await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Show, show, None, false, None),
    )
    .await;

    assert_eq!(refused(result), "Source contains no items");
    let queues: i64 =
        sqlx::query_scalar("select count(*) from play_queue_entity").fetch_one(world.pool()).await.unwrap();
    assert_eq!(queues, 0);
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_an_unknown_library_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Library, Uuid::new_v4(), None, true, None),
    )
    .await;

    assert_eq!(refused(result), "Library not found");
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_book_library_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let books = world.library("BOOK").await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Library, books, None, true, None),
    )
    .await;

    assert_eq!(refused(result), "Book libraries cannot be shuffled; play a single book instead");
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_podcast_library_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let podcasts = world.library("PODCAST").await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Library, podcasts, None, true, None),
    )
    .await;

    assert_eq!(refused(result), "Podcast libraries cannot be shuffled; play a single podcast instead");
    world.close().await;
}

// --- stream settings and watch statuses ---

#[tokio::test]
async fn update_play_queue_stores_the_reported_stream_settings() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (queue, items) = episode_queue(&world, &user, &["1000"]).await;
    let settings = StreamSettings {
        direct: Some(true),
        transcode: Some(false),
        subtitle_format: Some(SubtitleFormat::Webvtt),
        media_file_id: None,
    };

    let result = play_queue::update(world.pool(), &world.seams(), &user, queue, 1000, items[0], Some(&settings), &[])
        .await
        .unwrap()
        .unwrap();

    for found in [&result.queue, &world.stored_queue(queue).await.unwrap()] {
        assert_eq!(found.stream_direct, Some(true));
        assert_eq!(found.stream_transcode, Some(false));
        assert_eq!(found.stream_subtitle_format.as_deref(), Some("WEBVTT"));
    }
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_leaves_stream_settings_untouched_for_null_fields() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (queue, items) = episode_queue(&world, &user, &["1000"]).await;
    sqlx::query("update play_queue_entity set stream_direct = true where id = $1")
        .bind(queue)
        .execute(world.pool())
        .await
        .unwrap();

    let result = play_queue::update(
        world.pool(),
        &world.seams(),
        &user,
        queue,
        1000,
        items[0],
        Some(&StreamSettings::default()),
        &[],
    )
    .await
    .unwrap()
    .unwrap();

    for found in [&result.queue, &world.stored_queue(queue).await.unwrap()] {
        assert_eq!(found.stream_direct, Some(true));
        assert_eq!(found.stream_transcode, None);
        assert_eq!(found.stream_subtitle_format, None);
    }
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_ignores_an_unknown_item() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (queue, _) = episode_queue(&world, &user, &["1000"]).await;
    let before = world.stored_queue(queue).await.unwrap();

    let result = play_queue::update(world.pool(), &world.seams(), &user, queue, 90000, Uuid::new_v4(), None, &[])
        .await
        .unwrap()
        .unwrap();

    assert_eq!(result.queue.current_item, None);
    // Nothing changed, so nothing was written: the row is as it was, stamp included.
    assert_eq!(world.stored_queue(queue).await.unwrap(), before);
    assert!(world.watch_statuses().await.is_empty());
    assert!(world.continue_watching.changed().is_empty());
    world.close().await;
}

/// A chapter records progress from five seconds on: the reader shares this position, so the
/// first minute of a chapter has to be there after a switch to the text.
#[tokio::test]
async fn update_play_queue_records_chapter_progress_from_five_seconds() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let books = world.library("BOOK").await;
    let (_, chapters) = world.book_with_chapters(books, 1).await;
    world.media_file("chapter_entity_id", chapters[0], 600_000).await;
    let queue = world.queue(&user).await;
    let item = world.queue_item(queue, "CHAPTER", chapters[0], "1000").await;

    play_queue::update(world.pool(), &world.seams(), &user, queue, 6000, item, None, &[]).await.unwrap().unwrap();

    let status = status_of(&world, "chapter", chapters[0]).await;
    assert_eq!(status.user_entity_id, user.user_id);
    assert_eq!(status.progress_in_milliseconds, Some(6000));
    assert!(!status.watched);
    let changed = world.continue_watching.changed();
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].id, status.id);
    assert_eq!(changed[0].progress_in_milliseconds, Some(6000));
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_does_not_record_chapter_progress_below_five_seconds() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let books = world.library("BOOK").await;
    let (_, chapters) = world.book_with_chapters(books, 1).await;
    world.media_file("chapter_entity_id", chapters[0], 600_000).await;
    let queue = world.queue(&user).await;
    let item = world.queue_item(queue, "CHAPTER", chapters[0], "1000").await;

    play_queue::update(world.pool(), &world.seams(), &user, queue, 4000, item, None, &[]).await.unwrap().unwrap();

    assert!(world.watch_statuses().await.is_empty());
    assert!(world.continue_watching.changed().is_empty());
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_updates_podcast_episode_watch_status() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let podcasts = world.library("PODCAST").await;
    let podcast = world.podcast(podcasts).await;
    let episode = world.podcast_episode(podcast, 1).await;
    world.media_file("podcast_episode_entity_id", episode, 120_000).await;
    let queue = world.queue(&user).await;
    let item = world.queue_item(queue, "PODCAST_EPISODE", episode, "1000").await;

    play_queue::update(world.pool(), &world.seams(), &user, queue, 90000, item, None, &[]).await.unwrap().unwrap();

    let status = status_of(&world, "podcast_episode", episode).await;
    assert_eq!(status.play_queue_item_id, item);
    // Less than a minute left of a two-minute episode: that counts as watched.
    assert!(status.watched);
    assert_eq!(world.continue_watching.changed().len(), 1);
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_leaves_watched_unchanged_without_a_media_file() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (_, episodes) = world.show_with_episodes(shows, 1).await;
    let queue = world.queue(&user).await;
    let item = world.queue_item(queue, "EPISODE", episodes[0], "1000").await;

    play_queue::update(world.pool(), &world.seams(), &user, queue, 90000, item, None, &[]).await.unwrap().unwrap();

    let status = status_of(&world, "episode", episodes[0]).await;
    assert!(!status.watched);
    assert_eq!(status.progress_in_milliseconds, Some(90000));
    assert_eq!(world.continue_watching.changed().len(), 1);
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_skips_watch_status_for_an_unknown_episode() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let queue = world.queue(&user).await;
    // An item whose episode is gone: only possible with the foreign keys out of the way.
    let item = Uuid::new_v4();
    let mut conn = world.pool().acquire().await.unwrap();
    sqlx::query("set session_replication_role = replica").execute(&mut *conn).await.unwrap();
    sqlx::query(
        "insert into play_queue_item_entity
           (id, date_created, date_updated, play_queue_entity_id, position, type, episode_entity_id)
         values ($1, now(), now(), $2, 1000, 'EPISODE', $3)",
    )
    .bind(item)
    .bind(queue)
    .bind(Uuid::new_v4())
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query("set session_replication_role = origin").execute(&mut *conn).await.unwrap();
    drop(conn);

    let result =
        play_queue::update(world.pool(), &world.seams(), &user, queue, 90000, item, None, &[]).await.unwrap().unwrap();

    assert_eq!(result.queue.current_item, Some(item));
    assert!(world.watch_statuses().await.is_empty());
    assert!(world.continue_watching.changed().is_empty());
    world.close().await;
}

// --- a filter as a source ---

#[tokio::test]
async fn create_filter_play_queue_materializes_a_chunk_and_pins_the_definition() {
    let Some(world) = World::create().await else { return };
    let user = world.admin().await;
    let track_ids = tracks(&world, 50).await;
    world.filters.chunk_at(0, track_ids.clone());

    let result =
        play_queue::create(world.pool(), &world.seams(), &user, filter_request(None, false, FilterKind::Track))
            .await
            .unwrap();

    assert_eq!(result.items.len(), 50);
    assert!(result.items.iter().all(|item| item.r#type == "TRACK"));
    assert_eq!(result.items.iter().map(|item| item.track_entity_id.unwrap()).collect::<Vec<_>>(), track_ids);
    assert!(!result.queue.source_exhausted, "a full chunk leaves the source open");
    assert_eq!(result.queue.source_offset, 50);
    let pinned = result.queue.source_filter.as_deref().expect("the definition is pinned onto the queue");
    assert_eq!(filter::read_pinned(pinned).unwrap().kind, FilterKind::Track);
    assert_eq!(world.filters.validated(), vec![(FilterKind::Track, empty_filter())]);
    let calls = world.filters.chunk_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].kind, FilterKind::Track);
    assert_eq!((calls[0].page.limit, calls[0].page.offset), (50, 0));
    assert_eq!(calls[0].page.shuffle_seed, None);
    assert_eq!(calls[0].page.as_of, Some(result.queue.date_created));
    assert_eq!(calls[0].scope.allowed_library_ids, None);
    assert_eq!(calls[0].scope.external_id, user.external_id);
    assert_eq!(world.stored_queue(result.queue.id).await.unwrap().source_filter, result.queue.source_filter);
    world.close().await;
}

#[tokio::test]
async fn create_filter_play_queue_marks_a_short_chunk_exhausted() {
    let Some(world) = World::create().await else { return };
    let user = world.admin().await;
    let movies = world.library("MOVIE").await;
    world.filters.chunk_at(0, vec![world.movie(movies).await, world.movie(movies).await]);

    let result =
        play_queue::create(world.pool(), &world.seams(), &user, filter_request(None, true, FilterKind::Movie))
            .await
            .unwrap();

    assert_eq!(result.items.len(), 2);
    assert!(result.queue.source_exhausted);
    assert!(result.queue.shuffle);
    assert!(result.queue.shuffle_seed.is_some(), "a shuffled filter queue gets its seed");
    assert_eq!(world.filters.chunk_calls()[0].page.shuffle_seed, result.queue.shuffle_seed);
    world.close().await;
}

#[tokio::test]
async fn create_filter_play_queue_with_start_id_starts_window_before_start_item() {
    let Some(world) = World::create().await else { return };
    let user = world.admin().await;
    let track_ids = tracks(&world, 50).await;
    let start_id = track_ids[30];
    // Place 40 in what the filter yields: the window opens thirty items before it.
    world.filters.index_is(Some(40));
    world.filters.chunk_at(10, track_ids);

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        filter_request(Some(start_id), false, FilterKind::Track),
    )
    .await
    .unwrap();

    assert_eq!(result.items.len(), 50);
    assert_eq!(result.queue.source_offset, 60, "reading goes on past the window that was made");
    assert_eq!(current_item(&result).track_entity_id, Some(start_id));
    let index_calls = world.filters.index_calls();
    assert_eq!(index_calls.len(), 1);
    assert_eq!(index_calls[0].kind, FilterKind::Track);
    assert_eq!(index_calls[0].item_id, start_id);
    assert_eq!((world.filters.chunk_calls()[0].page.limit, world.filters.chunk_calls()[0].page.offset), (50, 10));
    world.close().await;
}

#[tokio::test]
async fn create_filter_play_queue_rejects_a_start_item_outside_the_filter() {
    let Some(world) = World::create().await else { return };
    let user = world.admin().await;
    world.filters.index_is(None);

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        filter_request(Some(Uuid::new_v4()), false, FilterKind::Track),
    )
    .await;

    assert_eq!(refused(result), "Start item not part of the source");
    world.close().await;
}

#[tokio::test]
async fn create_filter_play_queue_rejects_a_start_item_with_shuffle() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        filter_request(Some(Uuid::new_v4()), true, FilterKind::Track),
    )
    .await;

    assert_eq!(refused(result), "A shuffled filter play queue cannot start at a specific item");
    world.close().await;
}

#[tokio::test]
async fn create_filter_play_queue_rejects_unplayable_kinds() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    let result =
        play_queue::create(world.pool(), &world.seams(), &user, filter_request(None, false, FilterKind::Album)).await;

    assert_eq!(
        refused(result),
        "A ALBUM filter cannot be played directly; filter on tracks, movies or episodes instead"
    );
    world.close().await;
}

#[tokio::test]
async fn create_filter_play_queue_rejects_a_view_id_combined_with_an_inline_filter() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let mut request = filter_request(None, false, FilterKind::Track);
    request.source_id = Some(Uuid::new_v4());

    let result = play_queue::create(world.pool(), &world.seams(), &user, request).await;

    assert_eq!(refused(result), "Give either a saved view id or an inline filter, not both");
    world.close().await;
}

#[tokio::test]
async fn create_filter_play_queue_rejects_someone_elses_or_missing_view() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let other = world.user().await;
    let stored = filter::write_filter(&empty_filter()).unwrap();
    let someone_elses = world.saved_view(&other, None, "TRACK", &stored, None, None).await;

    for view_id in [Uuid::new_v4(), someone_elses] {
        let mut request = filter_request(None, false, FilterKind::Track);
        request.source_id = Some(view_id);
        request.filter = None;
        request.filter_kind = None;

        let result = play_queue::create(world.pool(), &world.seams(), &user, request).await;

        assert_eq!(refused(result), "Saved view not found");
    }
    world.close().await;
}

#[tokio::test]
async fn create_filter_play_queue_from_a_saved_view_pins_the_views_definition() {
    let Some(world) = World::create().await else { return };
    let user = world.admin().await;
    let stored = filter::write_filter(&empty_filter()).unwrap();
    let view_id = world.saved_view(&user, None, "TRACK", &stored, Some("NAME"), Some("ASCENDING")).await;
    world.filters.chunk_at(0, tracks(&world, 1).await);
    let mut request = filter_request(None, false, FilterKind::Track);
    request.source_id = Some(view_id);
    request.filter = None;
    request.filter_kind = None;

    let result = play_queue::create(world.pool(), &world.seams(), &user, request).await.unwrap();

    assert_eq!(result.queue.source_id, Some(view_id));
    let pinned = filter::read_pinned(result.queue.source_filter.as_deref().unwrap()).unwrap();
    assert_eq!(pinned.kind, FilterKind::Track);
    assert_eq!(pinned.sorting, Some(SortingEnum::Name));
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_rejects_filter_arguments_on_other_sources() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let mut request = CreateRequest::of(PlayQueueSourceType::Show, Uuid::new_v4(), None, false, None);
    request.filter = Some(empty_filter());

    let result = play_queue::create(world.pool(), &world.seams(), &user, request).await;

    assert_eq!(refused(result), "filter, filterKind, libraryId and sorting only apply to FILTER play queues");
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_rejects_a_missing_source_id_on_non_filter_sources() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let mut request = CreateRequest::of(PlayQueueSourceType::Show, Uuid::new_v4(), None, false, None);
    request.source_id = None;

    let result = play_queue::create(world.pool(), &world.seams(), &user, request).await;

    assert_eq!(refused(result), "sourceId is required for SHOW play queues");
    world.close().await;
}

// --- a playlist as a source ---

#[tokio::test]
async fn create_manual_playlist_queue_materializes_an_ordered_chunk() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let (_, _, track_ids) = world.album_with_tracks(music, 50).await;
    let playlist = playlist_row(&world, &user, music, "MANUAL", None, None, None).await;
    // Not the order of the album, so that the order can only come from the playlist.
    let entries: Vec<Uuid> = track_ids.iter().rev().copied().collect();
    playlist_items(&world, playlist, "TRACK", "track_entity_id", &entries).await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Playlist, playlist, None, false, None),
    )
    .await
    .unwrap();

    assert_eq!(result.items.len(), 50);
    assert!(result.items.iter().all(|item| item.r#type == "TRACK"));
    assert_eq!(result.items.iter().map(|item| item.track_entity_id.unwrap()).collect::<Vec<_>>(), entries);
    assert_eq!(result.queue.source_offset, 50);
    assert!(!result.queue.source_exhausted, "a full chunk leaves the source open");
    assert_eq!(result.queue.source_filter, None, "a manual playlist pins no filter");
    world.close().await;
}

#[tokio::test]
async fn create_manual_playlist_queue_shuffles() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let (_, _, track_ids) = world.album_with_tracks(music, 2).await;
    let playlist = playlist_row(&world, &user, music, "MANUAL", None, None, None).await;
    playlist_items(&world, playlist, "TRACK", "track_entity_id", &track_ids).await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Playlist, playlist, None, true, None),
    )
    .await
    .unwrap();

    assert_eq!(result.items.len(), 2);
    assert!(result.queue.shuffle);
    assert!(result.queue.shuffle_seed.is_some());
    assert!(result.queue.source_exhausted);
    world.close().await;
}

#[tokio::test]
async fn create_smart_playlist_queue_pins_the_embedded_filter() {
    let Some(world) = World::create().await else { return };
    let user = world.admin().await;
    let music = world.library("MUSIC").await;
    let (_, _, track_ids) = world.album_with_tracks(music, 1).await;
    let stored = filter::write_filter(&empty_filter()).unwrap();
    let playlist = playlist_row(&world, &user, music, "SMART", Some("TRACK"), Some(stored), Some("NAME")).await;
    world.filters.chunk_at(0, track_ids);

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Playlist, playlist, None, false, None),
    )
    .await
    .unwrap();

    assert_eq!(result.items.len(), 1);
    assert_eq!(result.items[0].r#type, "TRACK");
    let pinned = result.queue.source_filter.as_deref().expect("the smart playlist's definition is pinned");
    let pinned = filter::read_pinned(pinned).unwrap();
    assert_eq!(pinned.kind, FilterKind::Track);
    assert_eq!(pinned.library_id, Some(music));
    assert_eq!(world.filters.validated(), vec![(FilterKind::Track, empty_filter())]);
    let calls = world.filters.chunk_calls();
    assert_eq!(calls[0].kind, FilterKind::Track);
    assert_eq!(calls[0].scope.library_id, Some(music));
    world.close().await;
}

#[tokio::test]
async fn create_smart_playlist_queue_starts_at_the_requested_track() {
    let Some(world) = World::create().await else { return };
    let user = world.admin().await;
    let music = world.library("MUSIC").await;
    let (_, _, track_ids) = world.album_with_tracks(music, 50).await;
    let start_id = track_ids[30];
    let stored = filter::write_filter(&empty_filter()).unwrap();
    let playlist = playlist_row(&world, &user, music, "SMART", Some("TRACK"), Some(stored), None).await;
    world.filters.index_is(Some(500));
    world.filters.chunk_at(470, track_ids);

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Playlist, playlist, Some(start_id), false, None),
    )
    .await
    .unwrap();

    assert_eq!(
        current_item(&result).track_entity_id,
        Some(start_id),
        "a track deep in a large smart playlist is reached without making the ones before it"
    );
    assert_eq!(world.filters.index_calls()[0].item_id, start_id);
    world.close().await;
}

#[tokio::test]
async fn create_smart_playlist_queue_rejects_a_start_item_with_shuffle() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let stored = filter::write_filter(&empty_filter()).unwrap();
    let playlist = playlist_row(&world, &user, music, "SMART", Some("TRACK"), Some(stored), None).await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Playlist, playlist, Some(Uuid::new_v4()), true, None),
    )
    .await;

    assert_eq!(refused(result), "A shuffled smart playlist cannot start at a specific item");
    world.close().await;
}

#[tokio::test]
async fn create_playlist_queue_rejects_someone_elses_or_missing_playlist() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let other = world.user().await;
    let music = world.library("MUSIC").await;
    let someone_elses = playlist_row(&world, &other, music, "MANUAL", None, None, None).await;

    for playlist in [Uuid::new_v4(), someone_elses] {
        let result = play_queue::create(
            world.pool(),
            &world.seams(),
            &user,
            CreateRequest::of(PlayQueueSourceType::Playlist, playlist, None, false, None),
        )
        .await;

        assert_eq!(refused(result), "Playlist not found");
    }
    world.close().await;
}

#[tokio::test]
async fn create_book_playlist_queue_expands_books_to_chapters_and_counts_books() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let books = world.library("BOOK").await;
    let (book1, chapters1) = world.book_with_chapters(books, 2).await;
    let (book2, chapters2) = world.book_with_chapters(books, 3).await;
    let playlist = playlist_row(&world, &user, books, "MANUAL", None, None, None).await;
    playlist_items(&world, playlist, "BOOK", "book_entity_id", &[book1, book2]).await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Playlist, playlist, None, false, None),
    )
    .await
    .unwrap();

    assert_eq!(result.items.len(), 5);
    assert!(result.items.iter().all(|item| item.r#type == "CHAPTER"));
    let expected: Vec<Uuid> = chapters1.into_iter().chain(chapters2).collect();
    assert_eq!(result.items.iter().map(|item| item.chapter_entity_id.unwrap()).collect::<Vec<_>>(), expected);
    assert_eq!(result.queue.source_offset, 2, "reading moves on by books, not by the chapters appended");
    assert!(result.queue.source_exhausted);
    world.close().await;
}

#[tokio::test]
async fn create_book_playlist_queue_rejects_shuffle() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let books = world.library("BOOK").await;
    let playlist = playlist_row(&world, &user, books, "MANUAL", None, None, None).await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Playlist, playlist, None, true, None),
    )
    .await;

    assert_eq!(refused(result), "Book playlists cannot be shuffled; chapters only make sense in order");
    world.close().await;
}

#[tokio::test]
async fn create_book_playlist_queue_starts_a_book_at_its_first_chapter() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let books = world.library("BOOK").await;
    let (book1, chapters) = world.book_with_chapters(books, 1).await;
    let playlist = playlist_row(&world, &user, books, "MANUAL", None, None, None).await;
    playlist_items(&world, playlist, "BOOK", "book_entity_id", &[book1]).await;

    let result = play_queue::create(
        world.pool(),
        &world.seams(),
        &user,
        CreateRequest::of(PlayQueueSourceType::Playlist, playlist, Some(book1), false, None),
    )
    .await
    .unwrap();

    assert!(
        result.items.iter().any(|item| item.chapter_entity_id == Some(chapters[0])),
        "the first chapter of the start book is there to start at"
    );
    assert_eq!(current_item(&result).chapter_entity_id, Some(chapters[0]));
    world.close().await;
}

#[tokio::test]
async fn get_play_queue_stops_extending_when_the_manual_playlist_was_deleted() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let track = a_track(&world).await;
    let queue = world.queue_with(&user, Some("PLAYLIST"), Some(Uuid::new_v4()), 1, false).await;
    let item = world.queue_item(queue, "TRACK", track, "1000").await;
    world.set_queue(queue, "current_item = $2", Some(item)).await;

    let result = play_queue::get(world.pool(), &world.seams(), &user, queue).await.unwrap();

    let result = result.expect("the queue keeps playing the items it has");
    assert_eq!(result.items.len(), 1);
    assert!(result.queue.source_exhausted);
    assert!(world.stored_queue(queue).await.unwrap().source_exhausted);
    world.close().await;
}
