mod common;

use std::collections::HashSet;

use common::World;
use ister_wire::enums::RemoteControlScope;
use uuid::Uuid;

// --- owner always ---

#[tokio::test]
async fn owner_always_sees_and_controls_own_session_even_when_private() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    world.sharing_settings(&owner, "PRIVATE", "PRIVATE").await;
    let mut conn = world.pool().acquire().await.unwrap();
    let id = Some(owner.user_id);

    assert!(world.sharing.can_view(&mut conn, id, id).await.unwrap());
    assert!(world.sharing.can_control(&mut conn, id, id, None, Some(&HashSet::new())).await.unwrap());
    drop(conn);
    world.close().await;
}

// --- now-playing visibility ---

#[tokio::test]
async fn defaults_share_now_playing_with_everyone_and_keep_control_private() {
    let Some(world) = World::create().await else { return };
    let owner = Some(world.user().await.user_id);
    let viewer = Some(Uuid::new_v4());
    let mut conn = world.pool().acquire().await.unwrap();

    assert!(world.sharing.can_view(&mut conn, viewer, owner).await.unwrap());
    assert!(!world.sharing.can_control(&mut conn, viewer, owner, None, Some(&HashSet::new())).await.unwrap());
    // Without a viewer or an owner there is nothing to allow.
    assert!(!world.sharing.can_view(&mut conn, None, owner).await.unwrap());
    assert!(!world.sharing.can_view(&mut conn, viewer, None).await.unwrap());
    assert!(!world.sharing.can_control(&mut conn, None, owner, Some(RemoteControlScope::Everyone), None).await.unwrap());
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn private_now_playing_hides_from_others() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    world.sharing_settings(&owner, "PRIVATE", "PRIVATE").await;
    let mut conn = world.pool().acquire().await.unwrap();

    assert!(!world.sharing.can_view(&mut conn, Some(Uuid::new_v4()), Some(owner.user_id)).await.unwrap());
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn allowlist_now_playing_only_shows_to_grantees() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    let viewer = world.user().await;
    world.sharing_settings(&owner, "ALLOWLIST", "PRIVATE").await;
    world.sharing_grant(&owner, &viewer, "VIEW").await;
    let mut conn = world.pool().acquire().await.unwrap();

    assert!(world.sharing.can_view(&mut conn, Some(viewer.user_id), Some(owner.user_id)).await.unwrap());
    assert!(!world.sharing.can_view(&mut conn, Some(Uuid::new_v4()), Some(owner.user_id)).await.unwrap());
    drop(conn);
    world.close().await;
}

// --- remote control ---

#[tokio::test]
async fn everyone_control_scope_lets_anyone_control() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    world.sharing_settings(&owner, "PRIVATE", "EVERYONE").await;
    let mut conn = world.pool().acquire().await.unwrap();

    assert!(
        world
            .sharing
            .can_control(&mut conn, Some(Uuid::new_v4()), Some(owner.user_id), None, Some(&HashSet::new()))
            .await
            .unwrap()
    );
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn allowlist_control_scope_uses_account_control_grants() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    let viewer = world.user().await;
    let view_only = world.user().await;
    world.sharing_settings(&owner, "PRIVATE", "ALLOWLIST").await;
    world.sharing_grant(&owner, &viewer, "CONTROL").await;
    world.sharing_grant(&owner, &view_only, "VIEW").await;
    let mut conn = world.pool().acquire().await.unwrap();
    let none = HashSet::new();
    let owner = Some(owner.user_id);

    assert!(world.sharing.can_control(&mut conn, Some(viewer.user_id), owner, None, Some(&none)).await.unwrap());
    assert!(!world.sharing.can_control(&mut conn, Some(Uuid::new_v4()), owner, None, Some(&none)).await.unwrap());
    assert!(!world.sharing.can_control(&mut conn, Some(view_only.user_id), owner, None, Some(&none)).await.unwrap());
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn same_as_now_playing_control_scope_delegates_to_visibility() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    let viewer = world.user().await;
    world.sharing_settings(&owner, "ALLOWLIST", "SAME_AS_NOW_PLAYING").await;
    world.sharing_grant(&owner, &viewer, "VIEW").await;
    let mut conn = world.pool().acquire().await.unwrap();
    let none = HashSet::new();
    let owner = Some(owner.user_id);

    assert!(world.sharing.can_control(&mut conn, Some(viewer.user_id), owner, None, Some(&none)).await.unwrap());
    assert!(!world.sharing.can_control(&mut conn, Some(Uuid::new_v4()), owner, None, Some(&none)).await.unwrap());
    drop(conn);
    world.close().await;
}

// --- per-session override ---

#[tokio::test]
async fn per_session_override_beats_account_default() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    world.sharing_settings(&owner, "PRIVATE", "PRIVATE").await;
    let mut conn = world.pool().acquire().await.unwrap();

    assert!(
        world
            .sharing
            .can_control(
                &mut conn,
                Some(Uuid::new_v4()),
                Some(owner.user_id),
                Some(RemoteControlScope::Everyone),
                Some(&HashSet::new())
            )
            .await
            .unwrap()
    );
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn per_session_allowlist_override_uses_the_sessions_own_list() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    world.sharing_settings(&owner, "PRIVATE", "EVERYONE").await;
    let mut conn = world.pool().acquire().await.unwrap();
    let viewer = Uuid::new_v4();
    let owner = Some(owner.user_id);
    let allowlist = Some(RemoteControlScope::Allowlist);

    // The session's list decides, not the account's "everyone".
    assert!(
        world.sharing.can_control(&mut conn, Some(viewer), owner, allowlist, Some(&HashSet::from([viewer]))).await.unwrap()
    );
    assert!(!world.sharing.can_control(&mut conn, Some(viewer), owner, allowlist, Some(&HashSet::new())).await.unwrap());
    assert!(!world.sharing.can_control(&mut conn, Some(viewer), owner, allowlist, None).await.unwrap());
    drop(conn);
    world.close().await;
}

// --- caching ---

#[tokio::test]
async fn owner_config_is_cached_until_invalidated() {
    let Some(world) = World::create().await else { return };
    let owner = world.user().await;
    world.sharing_settings(&owner, "EVERYONE", "PRIVATE").await;
    let mut conn = world.pool().acquire().await.unwrap();
    let viewer = Some(Uuid::new_v4());
    let owner_id = Some(owner.user_id);

    assert!(world.sharing.can_view(&mut conn, viewer, owner_id).await.unwrap());
    // Changed behind the cache's back: the remembered settings still answer.
    sqlx::query("update user_sharing_settings set now_playing_scope = 'PRIVATE' where user_entity_id = $1")
        .bind(owner.user_id)
        .execute(world.pool())
        .await
        .unwrap();
    assert!(world.sharing.can_view(&mut conn, viewer, owner_id).await.unwrap());

    world.sharing.invalidate_cache();
    assert!(!world.sharing.can_view(&mut conn, viewer, owner_id).await.unwrap());
    drop(conn);
    world.close().await;
}
