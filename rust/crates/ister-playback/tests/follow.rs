mod common;

use common::World;
use ister_playback::enums::FollowResult;
use ister_playback::{Caller, play_queue};
use uuid::Uuid;

/// A queue of one album track that lasts `duration`, with the source used up: the queue and
/// its one item.
async fn track_queue(world: &World, owner: &Caller, duration: Option<i64>) -> (Uuid, Uuid, Uuid) {
    let library = world.library("MUSIC").await;
    let (_, album, tracks) = world.album_with_tracks(library, 1).await;
    if let Some(duration) = duration {
        world.media_file("track_entity_id", tracks[0], duration).await;
    }
    let queue = world.queue_with(owner, Some("ALBUM"), Some(album), 1, true).await;
    let item = world.queue_item(queue, "TRACK", tracks[0], "1000").await;
    (queue, item, tracks[0])
}

// --- check_follow_access ---

#[tokio::test]
async fn check_follow_access_missing_queue_is_not_found() {
    let Some(world) = World::create().await else { return };
    let caller = world.user().await;

    let result = play_queue::check_follow_access(world.pool(), &world.seams(), &caller, Uuid::new_v4()).await.unwrap();

    assert_eq!(result, FollowResult::NotFound);
    world.close().await;
}

#[tokio::test]
async fn check_follow_access_without_control_permission_is_not_found_and_never_reveals_library_access() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    let caller = world.user().await;
    // A library the caller may not see either: the answer must still be that of a missing queue.
    let library = world.private_library("MUSIC").await;
    let (_, album, _) = world.album_with_tracks(library, 1).await;
    let queue = world.queue_with(&owner, Some("ALBUM"), Some(album), 0, true).await;

    let result = play_queue::check_follow_access(world.pool(), &world.seams(), &caller, queue).await.unwrap();

    assert_eq!(result, FollowResult::NotFound);
    world.close().await;
}

#[tokio::test]
async fn check_follow_access_with_control_but_no_library_access_is_distinguished() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    let caller = world.user().await;
    world.everyone_may_control(&owner).await;
    let library = world.private_library("MUSIC").await;
    let (_, album, _) = world.album_with_tracks(library, 1).await;
    let queue = world.queue_with(&owner, Some("ALBUM"), Some(album), 0, true).await;

    let result = play_queue::check_follow_access(world.pool(), &world.seams(), &caller, queue).await.unwrap();

    assert_eq!(result, FollowResult::NoLibraryAccess);
    world.close().await;
}

#[tokio::test]
async fn check_follow_access_owner_is_ok() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    let library = world.library("MUSIC").await;
    let (_, album, _) = world.album_with_tracks(library, 1).await;
    let queue = world.queue_with(&owner, Some("ALBUM"), Some(album), 0, true).await;

    let result = play_queue::check_follow_access(world.pool(), &world.seams(), &owner, queue).await.unwrap();

    assert_eq!(result, FollowResult::Ok);
    world.close().await;
}

#[tokio::test]
async fn check_follow_access_deleted_source_stays_followable() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    let queue = world.queue_with(&owner, Some("ALBUM"), Some(Uuid::new_v4()), 0, true).await;

    let result = play_queue::check_follow_access(world.pool(), &world.seams(), &owner, queue).await.unwrap();

    assert_eq!(result, FollowResult::Ok);
    world.close().await;
}

// --- follower watch status ---

#[tokio::test]
async fn update_play_queue_writes_watch_status_for_owner_and_each_following_user_once() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    let follower = world.user().await;
    let (queue, item, track) = track_queue(&world, &owner, Some(200_000)).await;

    // The owner's id is among the followers too (their own second device): still one write.
    let followers = [owner.user_id, follower.user_id, follower.user_id];
    play_queue::update(world.pool(), &world.seams(), &owner, queue, 45_000, item, None, &followers).await.unwrap();

    let stored = world.watch_statuses().await;
    assert_eq!(stored.len(), 2);
    for user in [&owner, &follower] {
        let row = stored.iter().find(|row| row.user_entity_id == user.user_id).unwrap();
        assert_eq!(row.play_queue_item_id, item);
        assert_eq!(row.track_entity_id, Some(track));
        assert_eq!(row.progress_in_milliseconds, Some(45_000));
    }
    let changed: Vec<Uuid> = world.continue_watching.changed().iter().map(|row| row.user_entity_id).collect();
    assert_eq!(changed, vec![owner.user_id, follower.user_id]);
    world.close().await;
}

#[tokio::test]
async fn update_play_queue_skips_unknown_follower_ids() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    let (queue, item, track) = track_queue(&world, &owner, Some(200_000)).await;

    play_queue::update(world.pool(), &world.seams(), &owner, queue, 45_000, item, None, &[Uuid::new_v4()])
        .await
        .unwrap();

    // Only the owner's write happened; the follower that is gone got none.
    let stored = world.watch_statuses().await;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].user_entity_id, owner.user_id);
    assert_eq!(stored[0].play_queue_item_id, item);
    assert_eq!(stored[0].track_entity_id, Some(track));
    assert_eq!(world.continue_watching.changed().len(), 1);
    world.close().await;
}

// --- the watch statuses of a heartbeat ---

#[tokio::test]
async fn below_the_track_threshold_nothing_is_written() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    let (queue, item, _) = track_queue(&world, &owner, Some(180_000)).await;

    play_queue::update(world.pool(), &world.seams(), &owner, queue, 5_000, item, None, &[]).await.unwrap();

    assert!(world.watch_statuses().await.is_empty());
    assert!(world.continue_watching.changed().is_empty());
    world.close().await;
}

/// Every listener gets a row, and each write tells the continue-watching list in the same
/// transaction.
#[tokio::test]
async fn a_play_is_recorded_for_the_owner_and_every_follower() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    let follower = world.user().await;
    let (queue, item, _) = track_queue(&world, &owner, Some(180_000)).await;

    play_queue::update(world.pool(), &world.seams(), &owner, queue, 179_500, item, None, &[follower.user_id])
        .await
        .unwrap();

    let stored = world.watch_statuses().await;
    assert_eq!(stored.len(), 2);
    let owner_status = stored.iter().find(|row| row.user_entity_id == owner.user_id).unwrap();
    let follower_status = stored.iter().find(|row| row.user_entity_id == follower.user_id).unwrap();
    assert_eq!(follower_status.progress_in_milliseconds, Some(179_500));
    assert!(owner_status.watched, "within a minute of the end counts as watched");
    // What the list was told is what was stored.
    let changed = world.continue_watching.changed();
    assert_eq!(changed.len(), 2);
    assert_eq!(&changed[0], owner_status);
    assert_eq!(&changed[1], follower_status);
    world.close().await;
}

#[tokio::test]
async fn progress_without_a_known_end_leaves_watched_untouched() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    let (queue, item, _) = track_queue(&world, &owner, None).await;

    play_queue::update(world.pool(), &world.seams(), &owner, queue, 45_000, item, None, &[]).await.unwrap();

    let stored = world.watch_statuses().await;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].progress_in_milliseconds, Some(45_000));
    assert!(!stored[0].watched);
    world.close().await;
}
