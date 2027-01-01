mod common;

use chrono::{DateTime, Duration, Utc};
use common::{World, decimal, refused};
use ister_db::rows::{PlayQueueItem, WatchStatus};
use ister_playback::enums::{PlayQueueSourceType, RankKind};
use ister_playback::play_queue::{self, CreateRequest, QueueWithItems, StreamSettings};
use ister_playback::{Caller, Error, FileRef, playing_file};
use uuid::Uuid;

/// `count` episodes in one season of a new show, in play order, made in one statement.
async fn show_of(world: &World, library: Uuid, count: i32) -> (Uuid, Vec<Uuid>) {
    let show = world.show(library).await;
    let season = world.season(show, 1).await;
    let mut rows: Vec<(Uuid, i32)> = sqlx::query_as(
        "insert into episode_entity (id, date_created, date_updated, show_entity_id, season_entity_id, number)
         select gen_random_uuid(), now(), now(), $1, $2, n from generate_series(1, $3) n
         returning id, number",
    )
    .bind(show)
    .bind(season)
    .bind(count)
    .fetch_all(world.pool())
    .await
    .unwrap();
    rows.sort_by_key(|(_, number)| *number);
    (show, rows.into_iter().map(|(id, _)| id).collect())
}

/// A play of a track with its two stamps chosen.
async fn play_at(world: &World, user: &Caller, track: Uuid, created: DateTime<Utc>, updated: DateTime<Utc>) {
    sqlx::query(
        "insert into watch_status_entity
           (id, date_created, date_updated, play_queue_item_id, user_entity_id, track_entity_id, watched,
            progress_in_milliseconds, play_time_ms)
         values ($1, $2, $3, $4, $5, $6, true, 0, 0)",
    )
    .bind(Uuid::new_v4())
    .bind(created)
    .bind(updated)
    .bind(Uuid::new_v4())
    .bind(user.user_id)
    .bind(track)
    .execute(world.pool())
    .await
    .unwrap();
}

async fn track_added_at(world: &World, track: Uuid, seconds_ago: i32) {
    sqlx::query("update track_entity set date_created = now() - make_interval(secs => $2) where id = $1")
        .bind(track)
        .bind(f64::from(seconds_ago))
        .execute(world.pool())
        .await
        .unwrap();
}

async fn create(
    world: &World,
    user: &Caller,
    source_type: PlayQueueSourceType,
    source_id: Uuid,
    start_id: Option<Uuid>,
    shuffle: bool,
    rank_kind: Option<RankKind>,
) -> ister_playback::Result<QueueWithItems> {
    play_queue::create(
        world.pool(),
        &world.seams(),
        user,
        CreateRequest::of(source_type, source_id, start_id, shuffle, rank_kind),
    )
    .await
}

async fn heartbeat(
    world: &World,
    user: &Caller,
    queue: Uuid,
    progress: i64,
    item: Uuid,
    settings: Option<&StreamSettings>,
) -> ister_playback::Result<Option<QueueWithItems>> {
    play_queue::update(world.pool(), &world.seams(), user, queue, progress, item, settings, &[]).await
}

fn current_item(queue: &QueueWithItems) -> &PlayQueueItem {
    queue.items.iter().find(|item| Some(item.id) == queue.queue.current_item).unwrap()
}

fn track_ids(queue: &QueueWithItems) -> Vec<Uuid> {
    queue.items.iter().filter_map(|item| item.track_entity_id).collect()
}

/// A queue of the user that holds one item playing `media`, as one that was made in full.
async fn queue_of_one(world: &World, user: &Caller, media_type: &str, media: Uuid) -> (Uuid, Uuid) {
    let queue = world.queue(user).await;
    let item = world.queue_item(queue, media_type, media, "1000").await;
    (queue, item)
}

async fn one_track(world: &World, duration: i64) -> Uuid {
    let music = world.library("MUSIC").await;
    let (_, _, tracks) = world.album_with_tracks(music, 1).await;
    world.media_file("track_entity_id", tracks[0], duration).await;
    tracks[0]
}

async fn only_status(world: &World) -> WatchStatus {
    let mut statuses = world.watch_statuses().await;
    assert_eq!(statuses.len(), 1);
    statuses.remove(0)
}

// --- reading a queue ---

#[tokio::test]
async fn get_play_queue_returns_from_repository() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let queue = world.queue(&user).await;

    let result = play_queue::get(world.pool(), &world.seams(), &user, queue).await.unwrap();

    assert_eq!(result.unwrap().queue, world.stored_queue(queue).await.unwrap());
    world.close().await;
}

#[tokio::test]
async fn get_play_queue_returns_other_users_queue_when_controllable() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let owner = world.user().await;
    world.everyone_may_control(&owner).await;
    let queue = world.queue(&owner).await;

    let result = play_queue::get(world.pool(), &world.seams(), &user, queue).await.unwrap();

    assert!(result.is_some());
    world.close().await;
}

#[tokio::test]
async fn get_play_queue_hides_other_users_queue_when_not_controllable() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let owner = world.user().await;
    let queue = world.queue(&owner).await;

    // Someone who may not steer this session gets nothing, never the queue.
    assert!(play_queue::get(world.pool(), &world.seams(), &user, queue).await.unwrap().is_none());
    world.close().await;
}

#[tokio::test]
async fn editing_a_queue_you_may_not_control_is_rejected_as_not_found() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let owner = world.user().await;
    let queue = world.queue(&owner).await;

    let result = play_queue::remove_item(world.pool(), &world.seams(), &user, queue, Uuid::new_v4()).await;

    assert_eq!(refused(result), "Play queue not found");
    world.close().await;
}

#[tokio::test]
async fn get_play_queue_extends_queue_nearing_its_end() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (show, episodes) = show_of(&world, shows, 51).await;
    let queue = world.queue_with(&user, Some("SHOW"), Some(show), 50, false).await;
    let item = world.queue_item(queue, "EPISODE", episodes[0], "1000").await;
    world.set_queue(queue, "current_item = $2", Some(item)).await;

    let result = play_queue::get(world.pool(), &world.seams(), &user, queue).await.unwrap().unwrap();

    assert_eq!(result.items.len(), 2);
    assert_eq!(result.items[1].episode_entity_id, Some(episodes[50]));
    assert_eq!(result.queue.source_offset, 51);
    assert!(result.queue.source_exhausted);
    let stored = world.stored_queue(queue).await.unwrap();
    assert_eq!(stored.source_offset, 51);
    assert!(stored.source_exhausted);
    assert_eq!(world.stored_queue_items(queue).await.len(), 2);
    world.close().await;
}

// --- making a queue ---

#[tokio::test]
async fn create_play_queue_for_show_materializes_only_first_chunk() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (show, episodes) = show_of(&world, shows, 50).await;

    let result = create(&world, &user, PlayQueueSourceType::Show, show, None, false, None).await.unwrap();

    assert_eq!(result.items.len(), 50);
    assert_eq!(result.items[0].episode_entity_id, Some(episodes[0]));
    assert_eq!(result.items[0].position, decimal("1000"));
    assert_eq!(result.items[49].position, decimal("50000"));
    assert_eq!(result.queue.source_offset, 50);
    assert!(!result.queue.source_exhausted);
    assert_eq!(result.queue.current_item, Some(result.items[0].id));
    assert_eq!(world.stored_queue(result.queue.id).await.unwrap(), result.queue);
    assert_eq!(world.stored_queue_items(result.queue.id).await, result.items);
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_podcast_follows_the_users_episode_order() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let podcasts = world.library("PODCAST").await;
    let podcast = world.podcast(podcasts).await;
    let newest = world.podcast_episode(podcast, 1).await;
    let middle = world.podcast_episode(podcast, 2).await;
    let oldest = world.podcast_episode(podcast, 3).await;
    world.podcast_order(&user, podcast, "ASCENDING").await;

    let result = create(&world, &user, PlayQueueSourceType::Podcast, podcast, None, false, None).await.unwrap();

    assert!(result.queue.source_ascending);
    let played: Vec<_> = result.items.iter().map(|item| item.podcast_episode_entity_id.unwrap()).collect();
    assert_eq!(played, vec![oldest, middle, newest]);
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_podcast_defaults_to_newest_first() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let podcasts = world.library("PODCAST").await;
    let podcast = world.podcast(podcasts).await;
    let newest = world.podcast_episode(podcast, 1).await;
    world.podcast_episode(podcast, 2).await;

    let result = create(&world, &user, PlayQueueSourceType::Podcast, podcast, None, false, None).await.unwrap();

    assert!(!result.queue.source_ascending);
    assert_eq!(result.items[0].podcast_episode_entity_id, Some(newest));
    world.close().await;
}

/// The order is frozen on the queue when it is made: a queue that is playing must not turn
/// around when the user changes the setting.
#[tokio::test]
async fn extending_a_podcast_queue_keeps_the_order_it_was_built_with() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let podcasts = world.library("PODCAST").await;
    let podcast = world.podcast(podcasts).await;
    let mut oldest_first = Vec::new();
    for days_ago in (1..=51).rev() {
        oldest_first.push(world.podcast_episode(podcast, days_ago).await);
    }
    world.podcast_order(&user, podcast, "DESCENDING").await;
    let queue = world.queue_with(&user, Some("PODCAST"), Some(podcast), 50, false).await;
    let item = world.queue_item(queue, "PODCAST_EPISODE", oldest_first[0], "1000").await;
    world.set_queue(queue, "source_ascending = true, current_item = $2", Some(item)).await;

    let result = play_queue::get(world.pool(), &world.seams(), &user, queue).await.unwrap().unwrap();

    assert_eq!(result.items.len(), 2);
    // The fifty-first of the oldest-first order; newest first it would be the oldest one.
    assert_eq!(result.items[1].podcast_episode_entity_id, Some(oldest_first[50]));
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_show_marks_source_exhausted_on_short_chunk() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (show, _) = show_of(&world, shows, 2).await;

    let result = create(&world, &user, PlayQueueSourceType::Show, show, None, false, None).await.unwrap();

    assert_eq!(result.items.len(), 2);
    assert!(result.queue.source_exhausted);
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_show_with_start_id_starts_window_before_start_item() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (show, episodes) = show_of(&world, shows, 200).await;
    let start = episodes[40];

    let result = create(&world, &user, PlayQueueSourceType::Show, show, Some(start), false, None).await.unwrap();

    assert_eq!(result.items.len(), 50);
    assert_eq!(result.queue.source_offset, 60);
    let played: Vec<_> = result.items.iter().map(|item| item.episode_entity_id.unwrap()).collect();
    assert_eq!(played, episodes[10..60]);
    assert_eq!(current_item(&result).episode_entity_id, Some(start));
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_show_with_unknown_start_id_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let show = world.show(shows).await;

    let result = create(&world, &user, PlayQueueSourceType::Show, show, Some(Uuid::new_v4()), false, None).await;

    assert_eq!(refused(result), "Start item not part of the source");
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_movie_creates_single_exhausted_queue() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let movies = world.library("MOVIE").await;
    let movie = world.movie(movies).await;

    let result = create(&world, &user, PlayQueueSourceType::Movie, movie, None, false, None).await.unwrap();

    assert_eq!(result.items.len(), 1);
    assert_eq!(result.items[0].movie_entity_id, Some(movie));
    assert!(result.queue.source_exhausted);
    assert_eq!(result.queue.current_item, Some(result.items[0].id));
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_album_uses_track_order() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let (_, album, tracks) = world.album_with_tracks(music, 2).await;

    let result = create(&world, &user, PlayQueueSourceType::Album, album, None, false, None).await.unwrap();

    assert_eq!(result.items.len(), 2);
    assert_eq!(result.items[0].r#type, "TRACK");
    assert_eq!(result.items[0].track_entity_id, Some(tracks[0]));
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_library_requires_shuffle() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;

    let result = create(&world, &user, PlayQueueSourceType::Library, music, None, false, None).await;

    assert_eq!(refused(result), "Library play queues require shuffle");
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_show_library_shuffled_creates_episode_items() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    show_of(&world, shows, 2).await;

    let result = create(&world, &user, PlayQueueSourceType::Library, shows, None, true, None).await.unwrap();

    assert_eq!(result.items.len(), 2);
    assert_eq!(result.items[0].r#type, "EPISODE");
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_music_library_shuffled_creates_track_items() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let (_, _, mut tracks) = world.album_with_tracks(music, 2).await;

    let result = create(&world, &user, PlayQueueSourceType::Library, music, None, true, None).await.unwrap();

    assert!(result.queue.shuffle);
    assert!(result.queue.shuffle_seed.is_some());
    assert_eq!(result.items.len(), 2);
    assert_eq!(result.items[0].r#type, "TRACK");
    let mut played = track_ids(&result);
    played.sort();
    tracks.sort();
    assert_eq!(played, tracks);
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_movie_library_shuffled_creates_movie_items() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let movies = world.library("MOVIE").await;
    let movie = world.movie(movies).await;

    let result = create(&world, &user, PlayQueueSourceType::Library, movies, None, true, None).await.unwrap();

    assert_eq!(result.items[0].r#type, "MOVIE");
    assert_eq!(result.items[0].movie_entity_id, Some(movie));
    world.close().await;
}

#[tokio::test]
async fn create_shuffled_play_queue_with_start_id_materializes_start_item_first_and_excludes_it() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (show, episodes) = show_of(&world, shows, 3).await;
    let start = episodes[1];

    let result = create(&world, &user, PlayQueueSourceType::Show, show, Some(start), true, None).await.unwrap();

    assert_eq!(result.items.len(), 3);
    assert_eq!(result.items[0].episode_entity_id, Some(start));
    assert_eq!(result.items[0].position, decimal("1000"));
    assert!(result.items[1..].iter().all(|item| item.episode_entity_id != Some(start)));
    // The start item that was made up front does not count for where the source is read on.
    assert_eq!(result.queue.source_offset, 2);
    assert_eq!(result.queue.source_start_id, Some(start));
    assert_eq!(current_item(&result).episode_entity_id, Some(start));
    world.close().await;
}

// --- queues of an artist's ranked list ---

#[tokio::test]
async fn create_play_queue_for_artist_uses_ranked_order_frozen_at_creation() {
    let Some(world) = World::create().await else { return };
    let user = world.admin().await;
    let music = world.library("MUSIC").await;
    let (person, _, tracks) = world.album_with_tracks(music, 3).await;
    world.watch_status(&user, "track_entity_id", tracks[1], true, 100).await;
    world.watch_status(&user, "track_entity_id", tracks[1], true, 50).await;
    world.watch_status(&user, "track_entity_id", tracks[0], true, 30).await;
    // Made after the queue: the ranking stops at the queue's own creation time.
    world.watch_status(&user, "track_entity_id", tracks[2], true, -3600).await;

    let result =
        create(&world, &user, PlayQueueSourceType::Artist, person, None, false, Some(RankKind::MostPlayed))
            .await
            .unwrap();

    assert_eq!(result.items.len(), 2);
    assert_eq!(result.items[0].r#type, "TRACK");
    assert_eq!(track_ids(&result), vec![tracks[1], tracks[0]]);
    assert_eq!(result.queue.rank_kind.as_deref(), Some("MOST_PLAYED"));
    assert!(result.queue.source_exhausted);
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_artist_starts_at_start_id_with_back_window() {
    let Some(world) = World::create().await else { return };
    let user = world.admin().await;
    let music = world.library("MUSIC").await;
    let (person, _, ranked) = world.album_with_tracks(music, 30).await;
    for (index, track) in ranked.iter().enumerate() {
        world.watch_status(&user, "track_entity_id", *track, true, 100 + index as i32).await;
    }
    let start = ranked[20];

    let result = create(
        &world,
        &user,
        PlayQueueSourceType::Artist,
        person,
        Some(start),
        false,
        Some(RankKind::RecentlyPlayed),
    )
    .await
    .unwrap();

    // The window starts thirty items before the start item, or at the start of the source
    // when the start item is closer to it than that.
    assert_eq!(result.items.len(), 30);
    assert_eq!(track_ids(&result), ranked);
    assert!(result.queue.source_exhausted);
    assert_eq!(current_item(&result).track_entity_id, Some(start));
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_artist_filters_to_allowed_libraries() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let allowed = world.private_library("MUSIC").await;
    let hidden = world.private_library("MUSIC").await;
    world.grant_library(&user, allowed).await;
    let person = world.person().await;
    let allowed_album = world.album(allowed, person).await;
    let hidden_album = world.album(hidden, person).await;
    let track = world.track(allowed_album, person, 1, 1).await;
    let hidden_track = world.track(hidden_album, person, 1, 1).await;
    world.rating(&user, track, 6).await;
    world.rating(&user, hidden_track, 10).await;

    let result =
        create(&world, &user, PlayQueueSourceType::Artist, person, None, false, Some(RankKind::HighestRated))
            .await
            .unwrap();

    assert_eq!(track_ids(&result), vec![track]);
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_artist_recently_added_is_frozen_at_creation() {
    let Some(world) = World::create().await else { return };
    let user = world.admin().await;
    let music = world.library("MUSIC").await;
    let (person, _, tracks) = world.album_with_tracks(music, 3).await;
    track_added_at(&world, tracks[0], 200).await;
    track_added_at(&world, tracks[1], 100).await;
    // Not a ranking per user, but one that stops at the queue's creation time all the same.
    track_added_at(&world, tracks[2], -3600).await;

    let result =
        create(&world, &user, PlayQueueSourceType::Artist, person, None, false, Some(RankKind::RecentlyAdded))
            .await
            .unwrap();

    assert_eq!(track_ids(&result), vec![tracks[1], tracks[0]]);
    assert_eq!(result.queue.rank_kind.as_deref(), Some("RECENTLY_ADDED"));
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_artist_without_any_allowed_library_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.private_library("MUSIC").await;
    let (person, _, tracks) = world.album_with_tracks(music, 1).await;
    world.watch_status(&user, "track_entity_id", tracks[0], true, 100).await;

    let result =
        create(&world, &user, PlayQueueSourceType::Artist, person, None, false, Some(RankKind::MostPlayed)).await;

    assert_eq!(refused(result), "Source contains no items");
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_artist_rejects_a_rank_kind_together_with_shuffle() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    let result =
        create(&world, &user, PlayQueueSourceType::Artist, Uuid::new_v4(), None, true, Some(RankKind::MostPlayed))
            .await;

    assert_eq!(refused(result), "Shuffled artist play queues take no rankKind; the shuffle is the order");
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_artist_shuffled_plays_the_whole_catalogue_frozen_at_creation() {
    let Some(world) = World::create().await else { return };
    let user = world.admin().await;
    let music = world.library("MUSIC").await;
    let (person, _, tracks) = world.album_with_tracks(music, 3).await;
    track_added_at(&world, tracks[2], -3600).await;

    let result = create(&world, &user, PlayQueueSourceType::Artist, person, None, true, None).await.unwrap();

    let seed = result.queue.shuffle_seed.clone().expect("a shuffled queue has a seed");
    let seeded: Vec<Uuid> = sqlx::query_scalar(
        "select id from track_entity where id = any($1) order by md5(id::text || $2), id",
    )
    .bind(&tracks[..2])
    .bind(&seed)
    .fetch_all(world.pool())
    .await
    .unwrap();
    assert_eq!(track_ids(&result), seeded);
    assert_eq!(result.queue.rank_kind, None, "a shuffled artist queue plays no ranking");
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_for_artist_requires_rank_kind() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    let result = create(&world, &user, PlayQueueSourceType::Artist, Uuid::new_v4(), None, false, None).await;

    assert_eq!(refused(result), "Artist play queues require a rankKind");
    world.close().await;
}

#[tokio::test]
async fn create_play_queue_rejects_rank_kind_for_other_sources() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    let result =
        create(&world, &user, PlayQueueSourceType::Album, Uuid::new_v4(), None, false, Some(RankKind::MostPlayed))
            .await;

    assert_eq!(refused(result), "rankKind only applies to artist play queues");
    world.close().await;
}

#[tokio::test]
async fn get_play_queue_extends_artist_queue_with_the_creation_time_ranking() {
    let Some(world) = World::create().await else { return };
    let user = world.admin().await;
    let music = world.library("MUSIC").await;
    let (person, _, tracks) = world.album_with_tracks(music, 52).await;
    let as_of: DateTime<Utc> = "2026-01-01T00:00:00Z".parse().unwrap();
    // One play each before the queue was made, the first track played last.
    for (index, track) in tracks[..51].iter().enumerate() {
        let played = as_of - Duration::days(1) - Duration::minutes(index as i64);
        play_at(&world, &user, *track, played, played).await;
    }
    // Plays since: counted, they would put the fifty-first track on top and add a track.
    let later = as_of + Duration::days(1);
    play_at(&world, &user, tracks[50], later, later).await;
    play_at(&world, &user, tracks[50], later, later).await;
    play_at(&world, &user, tracks[51], later, later).await;
    let queue = world.queue_with(&user, Some("ARTIST"), Some(person), 50, false).await;
    let item = world.queue_item(queue, "TRACK", tracks[0], "1000").await;
    world.set_queue(queue, "current_item = $2", Some(item)).await;
    sqlx::query("update play_queue_entity set rank_kind = 'MOST_PLAYED', date_created = $2 where id = $1")
        .bind(queue)
        .bind(as_of)
        .execute(world.pool())
        .await
        .unwrap();

    let result = play_queue::get(world.pool(), &world.seams(), &user, queue).await.unwrap().unwrap();

    assert_eq!(result.items.len(), 2);
    assert_eq!(result.items[1].track_entity_id, Some(tracks[50]));
    assert_eq!(result.queue.source_offset, 51);
    assert!(result.queue.source_exhausted);
    let stored = world.stored_queue(queue).await.unwrap();
    assert_eq!(stored.source_offset, 51);
    assert!(stored.source_exhausted);
    world.close().await;
}

// --- progress ---

#[tokio::test]
async fn update_play_queue_returns_empty_when_queue_not_found() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    let result = heartbeat(&world, &user, Uuid::new_v4(), 5000, Uuid::new_v4(), None).await.unwrap();

    assert!(result.is_none());
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_throws_for_other_users_queue() {
    let Some(world) = World::create().await else { return };
    // Progress stays the owner's: it writes the caller's watch status and is what the session
    // is, unlike reading and changing a queue someone lets you steer.
    let user = world.user().await;
    let owner = world.user().await;
    world.everyone_may_control(&owner).await;
    let track = one_track(&world, 180_000).await;
    let (queue, item) = queue_of_one(&world, &owner, "TRACK", track).await;

    let result = heartbeat(&world, &user, queue, 5000, item, None).await;

    assert!(matches!(result, Err(Error::AccessDenied(_))), "{result:?}");
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_updates_progress_and_saves() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (_, episodes) = show_of(&world, shows, 1).await;
    world.media_file("episode_entity_id", episodes[0], 3_600_000).await;
    let (queue, item) = queue_of_one(&world, &user, "EPISODE", episodes[0]).await;

    let result = heartbeat(&world, &user, queue, 5000, item, None).await.unwrap().unwrap();

    assert_eq!(result.queue.progress_in_milliseconds, Some(5000));
    assert_eq!(result.queue.current_item, Some(item));
    let stored = world.stored_queue(queue).await.unwrap();
    assert_eq!(stored.progress_in_milliseconds, Some(5000));
    assert_eq!(stored.current_item, Some(item));
    assert!(world.watch_statuses().await.is_empty());
    assert!(world.continue_watching.changed().is_empty());
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_extends_queue_nearing_its_end() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (show, episodes) = show_of(&world, shows, 100).await;
    let queue = world.queue_with(&user, Some("SHOW"), Some(show), 50, false).await;
    let item = world.queue_item(queue, "EPISODE", episodes[0], "1000").await;

    let result = heartbeat(&world, &user, queue, 5000, item, None).await.unwrap().unwrap();

    assert_eq!(result.items.len(), 51);
    assert_eq!(result.queue.source_offset, 100);
    assert!(!result.queue.source_exhausted);
    // What is appended goes on after the highest position there is.
    assert_eq!(result.items[1].position, decimal("2000"));
    assert_eq!(result.items[1].episode_entity_id, Some(episodes[50]));
    assert_eq!(world.stored_queue_items(queue).await.len(), 51);
    world.close().await;
}

#[tokio::test]
async fn track_heartbeat_below_threshold_records_no_play() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let track = one_track(&world, 180_000).await;
    let (queue, item) = queue_of_one(&world, &user, "TRACK", track).await;

    heartbeat(&world, &user, queue, 5000, item, None).await.unwrap();

    assert!(world.watch_statuses().await.is_empty());
    world.close().await;
}

#[tokio::test]
async fn track_heartbeat_past_threshold_records_play() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let track = one_track(&world, 180_000).await;
    let (queue, item) = queue_of_one(&world, &user, "TRACK", track).await;

    heartbeat(&world, &user, queue, 35_000, item, None).await.unwrap();

    let status = only_status(&world).await;
    assert_eq!(status.track_entity_id, Some(track));
    assert_eq!(status.play_queue_item_id, item);
    assert_eq!(status.user_entity_id, user.user_id);
    assert_eq!(status.progress_in_milliseconds, Some(35_000));

    // The same item of the queue is the same row on every heartbeat, so a play is never
    // counted twice.
    heartbeat(&world, &user, queue, 40_000, item, None).await.unwrap();
    let again = only_status(&world).await;
    assert_eq!(again.id, status.id);
    assert_eq!(again.progress_in_milliseconds, Some(40_000));
    world.close().await;
}

#[tokio::test]
async fn short_track_counts_after_half_its_duration() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let track = one_track(&world, 40_000).await;
    let (queue, item) = queue_of_one(&world, &user, "TRACK", track).await;

    heartbeat(&world, &user, queue, 25_000, item, None).await.unwrap();

    let status = only_status(&world).await;
    assert_eq!(status.track_entity_id, Some(track));
    assert_eq!(status.play_queue_item_id, item);
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_does_not_extend_exhausted_queue() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (show, episodes) = show_of(&world, shows, 3).await;
    let queue = world.queue_with(&user, Some("SHOW"), Some(show), 0, true).await;
    let item = world.queue_item(queue, "EPISODE", episodes[0], "1000").await;

    let result = heartbeat(&world, &user, queue, 5000, item, None).await.unwrap().unwrap();

    assert_eq!(result.items.len(), 1);
    assert_eq!(world.stored_queue_items(queue).await.len(), 1);
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_does_not_extend_legacy_queue_without_source() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (_, episodes) = show_of(&world, shows, 3).await;
    let queue = world.queue_with(&user, None, None, 0, false).await;
    let item = world.queue_item(queue, "EPISODE", episodes[0], "1000").await;

    let result = heartbeat(&world, &user, queue, 5000, item, None).await.unwrap().unwrap();

    assert_eq!(result.items.len(), 1);
    assert_eq!(world.stored_queue_items(queue).await.len(), 1);
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_updates_episode_watch_status_when_progress_over60s() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (_, episodes) = show_of(&world, shows, 1).await;
    world.media_file("episode_entity_id", episodes[0], 3_600_000).await;
    let (queue, item) = queue_of_one(&world, &user, "EPISODE", episodes[0]).await;

    heartbeat(&world, &user, queue, 90_000, item, None).await.unwrap();

    let status = only_status(&world).await;
    assert_eq!(status.episode_entity_id, Some(episodes[0]));
    assert_eq!(status.play_queue_item_id, item);
    assert_eq!(status.progress_in_milliseconds, Some(90_000));
    assert!(!status.watched);
    assert_eq!(world.continue_watching.changed(), vec![status]);
    world.close().await;
}

/// An episode inside a multi-episode file (`s04e06-e07.mkv`) becomes watched where its own
/// part ends, not at the end of the file of double length.
#[tokio::test]
async fn update_play_queue_marks_a_multi_episode_slice_watched_at_its_own_boundary() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (_, episodes) = show_of(&world, shows, 2).await;
    let file = world.media_file("episode_entity_id", episodes[0], 5_400_000).await;
    world.media_file_episode(file, episodes[0], 0, 0, 2_700_000).await;
    world.media_file_episode(file, episodes[1], 1, 2_700_000, 2_700_000).await;
    let (queue, item) = queue_of_one(&world, &user, "EPISODE", episodes[0]).await;

    // Thirty seconds before the boundary at 45:00, far from the end of the file at 1:30:00.
    heartbeat(&world, &user, queue, 2_670_000, item, None).await.unwrap();

    assert!(only_status(&world).await.watched);
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_does_not_mark_a_multi_episode_slice_watched_mid_slice() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (_, episodes) = show_of(&world, shows, 2).await;
    let file = world.media_file("episode_entity_id", episodes[0], 5_400_000).await;
    world.media_file_episode(file, episodes[0], 0, 0, 2_700_000).await;
    world.media_file_episode(file, episodes[1], 1, 2_700_000, 2_700_000).await;
    let (queue, item) = queue_of_one(&world, &user, "EPISODE", episodes[1]).await;

    // Two minutes into the second part: nowhere near its end at 1:30:00.
    heartbeat(&world, &user, queue, 2_820_000, item, None).await.unwrap();

    let status = only_status(&world).await;
    assert_eq!(status.episode_entity_id, Some(episodes[1]));
    assert!(!status.watched);
    assert_eq!(status.progress_in_milliseconds, Some(2_820_000));
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_updates_movie_watch_status_when_progress_over60s() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let movies = world.library("MOVIE").await;
    let movie = world.movie(movies).await;
    world.media_file("movie_entity_id", movie, 7_200_000).await;
    let (queue, item) = queue_of_one(&world, &user, "MOVIE", movie).await;

    heartbeat(&world, &user, queue, 90_000, item, None).await.unwrap();

    let status = only_status(&world).await;
    assert_eq!(status.movie_entity_id, Some(movie));
    assert_eq!(status.play_queue_item_id, item);
    assert_eq!(status.progress_in_milliseconds, Some(90_000));
    assert_eq!(world.continue_watching.changed(), vec![status]);
    world.close().await;
}

// --- several media files (versions) of one item ---

/// A movie with a short and a long cut; the short one is its first file.
async fn movie_with_two_cuts(world: &World, short: i64, long: i64) -> (Uuid, Uuid, Uuid) {
    let movies = world.library("MOVIE").await;
    let movie = world.movie(movies).await;
    let short_cut = world.media_file_with_id(Uuid::from_u128(1), "movie_entity_id", movie, short).await;
    let long_cut = world.media_file_with_id(Uuid::from_u128(2), "movie_entity_id", movie, long).await;
    (movie, short_cut, long_cut)
}

fn playing(media_file_id: Uuid) -> StreamSettings {
    StreamSettings { direct: Some(true), transcode: Some(false), subtitle_format: None, media_file_id: Some(media_file_id) }
}

#[tokio::test]
async fn update_play_queue_records_the_reported_file_when_it_belongs_to_the_item() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (movie, _, long_cut) = movie_with_two_cuts(&world, 7_200_000, 10_800_000).await;
    let (queue, item) = queue_of_one(&world, &user, "MOVIE", movie).await;

    let result = heartbeat(&world, &user, queue, 1000, item, Some(&playing(long_cut))).await.unwrap().unwrap();

    assert_eq!(result.queue.current_media_file_id, Some(long_cut));
    assert_eq!(world.stored_queue(queue).await.unwrap().current_media_file_id, Some(long_cut));
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_rejects_a_file_of_another_item() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (movie, _, _) = movie_with_two_cuts(&world, 1000, 2000).await;
    let (queue, item) = queue_of_one(&world, &user, "MOVIE", movie).await;

    let result = heartbeat(&world, &user, queue, 1000, item, Some(&playing(Uuid::new_v4()))).await.unwrap().unwrap();

    assert_eq!(result.queue.current_media_file_id, None);
    assert_eq!(world.stored_queue(queue).await.unwrap().current_media_file_id, None);
    world.close().await;
}

#[tokio::test]
async fn a_heartbeat_without_a_file_keeps_the_choice_for_the_same_item_and_drops_it_for_another() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let (_, episodes) = show_of(&world, shows, 2).await;
    let queue = world.queue(&user).await;
    let first = world.queue_item(queue, "EPISODE", episodes[0], "1000").await;
    let second = world.queue_item(queue, "EPISODE", episodes[1], "2000").await;
    let chosen = Uuid::new_v4();
    world.set_queue(queue, "current_item = $2", Some(first)).await;
    world.set_queue(queue, "current_media_file_id = $2", Some(chosen)).await;

    heartbeat(&world, &user, queue, 1000, first, None).await.unwrap();
    assert_eq!(world.stored_queue(queue).await.unwrap().current_media_file_id, Some(chosen));

    heartbeat(&world, &user, queue, 1000, second, None).await.unwrap();
    assert_eq!(world.stored_queue(queue).await.unwrap().current_media_file_id, None);
    world.close().await;
}

#[tokio::test]
async fn the_watched_boundary_follows_the_playing_file_not_the_first_one() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let (movie, _, long_cut) = movie_with_two_cuts(&world, 7_200_000, 10_800_000).await;
    let (queue, item) = queue_of_one(&world, &user, "MOVIE", movie).await;

    // The end of the short cut, an hour before the end of the long one that is playing.
    heartbeat(&world, &user, queue, 7_190_000, item, Some(&playing(long_cut))).await.unwrap();
    assert!(!only_status(&world).await.watched);

    heartbeat(&world, &user, queue, 10_790_000, item, Some(&playing(long_cut))).await.unwrap();
    assert!(only_status(&world).await.watched);
    world.close().await;
}

#[test]
fn playing_file_falls_back_to_the_first_file() {
    let first = FileRef { id: Uuid::new_v4(), duration_in_milliseconds: 1000 };
    let second = FileRef { id: Uuid::new_v4(), duration_in_milliseconds: 2000 };
    let files = [first, second];

    assert_eq!(playing_file(&files, None), Some(&first));
    assert_eq!(playing_file(&files, Some(Uuid::new_v4())), Some(&first));
    assert_eq!(playing_file(&files, Some(second.id)), Some(&second));
    assert_eq!(playing_file(&[], Some(second.id)), None);
}
