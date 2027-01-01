//! The repair of the continue-watching lists: a rebuild of one user's list from their watch
//! history, and the schedule that asks for one per user every night.
//!
//! The list is kept up to date by the playback heartbeat; the rebuild is for a watch status
//! that was written outside that path and for media that disappeared.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_domain::{continue_watching, jobs, users};
use ister_wire::EventType;
use ister_wire::messages::ContinueWatchingRebuildRequestedData;

use crate::deps::WorkerDeps;
use crate::outbox::Events;

/// The name the nightly run is claimed under; the backfill at startup takes the same claim, so
/// that nodes starting together fill the table once.
pub const JOB_NAME: &str = "continue-watching-rebuild";
/// Shorter than a day, so that a difference between the clocks of two nodes never leaves a
/// night unclaimed.
pub const CLAIM_INTERVAL: Duration = Duration::from_secs(20 * 3600);

pub struct ContinueWatchingRebuildHandler {
    deps: Arc<WorkerDeps>,
}

impl ContinueWatchingRebuildHandler {
    pub fn new(deps: Arc<WorkerDeps>) -> Self {
        Self { deps }
    }

    /// Does the work up to and including its commit; what it returns is published afterwards.
    pub async fn run(&self, message: &ContinueWatchingRebuildRequestedData) -> Result<Events, HandlerError> {
        let Some(user_id) = message.user_id else {
            return Err(HandlerError::permanent("a continue-watching rebuild without a user"));
        };
        let mut tx = self.deps.pool.begin().await?;
        if users::find(&mut tx, user_id).await?.is_none() {
            tracing::debug!("No user {user_id} to rebuild continue watching for");
            return Ok(Events::new());
        }
        continue_watching::rebuild_for_user(&mut tx, user_id, self.deps.continue_watching.history_days).await?;
        tx.commit().await?;
        Ok(Events::new())
    }
}

#[async_trait]
impl Handler for ContinueWatchingRebuildHandler {
    type Message = ContinueWatchingRebuildRequestedData;

    fn handles(&self) -> EventType {
        EventType::ContinueWatchingRebuildRequested
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let events = self.run(&message).await?;
        events.publish(&self.deps.sender).await?;
        Ok(())
    }
}

/// The nightly run: one rebuild request per user, on the one node that claims the night. A
/// rebuild can be repeated without harm; the claim is there to not do the work once per node.
pub async fn schedule_rebuilds(deps: &WorkerDeps) -> anyhow::Result<Events> {
    if !deps.continue_watching.rebuild_enabled {
        tracing::debug!("Continue watching rebuild is disabled, skipping");
        return Ok(Events::new());
    }
    if !jobs::claim(&deps.pool, JOB_NAME, CLAIM_INTERVAL).await? {
        return Ok(Events::new());
    }
    rebuild_for_every_user(deps, "nightly rebuild").await
}

/// At startup: fills the table once while it is still empty. Without it the lists stay empty
/// until every user has played something again.
pub async fn backfill_when_empty(deps: &WorkerDeps) -> anyhow::Result<Events> {
    if !deps.continue_watching.rebuild_enabled {
        return Ok(Events::new());
    }
    let rows: i64 = sqlx::query_scalar("select count(*) from continue_watching").fetch_one(&deps.pool).await?;
    if rows != 0 || !jobs::claim(&deps.pool, JOB_NAME, CLAIM_INTERVAL).await? {
        return Ok(Events::new());
    }
    rebuild_for_every_user(deps, "backfill of the empty continue_watching table").await
}

async fn rebuild_for_every_user(deps: &WorkerDeps, reason: &str) -> anyhow::Result<Events> {
    let mut events = Events::new();
    let mut conn = deps.pool.acquire().await?;
    for user in users::all(&mut conn).await? {
        tracing::debug!("Queueing continue watching rebuild for user {} ({reason})", user.id);
        let data = ContinueWatchingRebuildRequestedData {
            event_type: Some(EventType::ContinueWatchingRebuildRequested),
            user_id: Some(user.id),
            ..Default::default()
        };
        events.outbox.push(EventType::ContinueWatchingRebuildRequested, &data);
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{V, World};
    use uuid::Uuid;

    const QUEUE: &str = "app.ister.server.ContinueWatchingRebuildRequested";

    fn user_ids(events: &Events) -> Vec<Option<Uuid>> {
        events.sent::<ContinueWatchingRebuildRequestedData>().into_iter().map(|(_, data)| data.user_id).collect()
    }

    async fn claims(world: &World) -> i64 {
        world.count("select count(*) from scheduled_job_run where name = 'continue-watching-rebuild'", None).await
    }

    /// A movie the user is half-way through.
    async fn watching(world: &World, user: Uuid) -> Uuid {
        let library = world.library("MOVIE").await;
        let movie = world.movie(library, "Alien", 1979).await;
        let queue = world.insert("play_queue_entity", &[("user_entity_id", V::from(user))]).await;
        let item = world
            .insert(
                "play_queue_item_entity",
                &[
                    ("play_queue_entity_id", V::from(queue)),
                    ("position", V::from(1)),
                    ("type", V::from("MOVIE")),
                    ("movie_entity_id", V::from(movie)),
                ],
            )
            .await;
        world
            .insert(
                "watch_status_entity",
                &[
                    ("play_queue_item_id", V::from(item)),
                    ("user_entity_id", V::from(user)),
                    ("movie_entity_id", V::from(movie)),
                    ("watched", V::from(false)),
                    ("progress_in_milliseconds", V::from(60_000_i64)),
                ],
            )
            .await;
        movie
    }

    #[tokio::test]
    async fn the_nightly_run_queues_one_rebuild_per_user() {
        let Some(world) = World::create().await else { return };
        let (first, second) = (world.user("one").await, world.user("two").await);

        let events = schedule_rebuilds(&world.deps).await.unwrap();

        let sent = events.sent::<ContinueWatchingRebuildRequestedData>();
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|(queue, data)| {
            queue == QUEUE && data.event_type == Some(EventType::ContinueWatchingRebuildRequested)
        }));
        let ids = user_ids(&events);
        assert!(ids.contains(&Some(first)) && ids.contains(&Some(second)));
        world.close().await;
    }

    /// Another node already queued tonight's rebuilds.
    #[tokio::test]
    async fn the_nightly_run_does_nothing_when_another_node_claimed_it() {
        let Some(world) = World::create().await else { return };
        world.user("one").await;
        assert!(jobs::claim(world.pool(), JOB_NAME, CLAIM_INTERVAL).await.unwrap());

        assert!(schedule_rebuilds(&world.deps).await.unwrap().is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn startup_backfills_only_while_the_table_is_empty() {
        let Some(world) = World::create().await else { return };
        let user = world.user("one").await;

        let events = backfill_when_empty(&world.deps).await.unwrap();
        assert_eq!(user_ids(&events), [Some(user)]);
        assert_eq!(claims(&world).await, 1);
        world.close().await;
    }

    #[tokio::test]
    async fn startup_does_nothing_and_claims_nothing_when_the_table_has_rows() {
        let Some(world) = World::create().await else { return };
        let user = world.user("one").await;
        let movie = watching(&world, user).await;
        let rebuilt = ContinueWatchingRebuildHandler::new(world.deps.clone())
            .run(&ContinueWatchingRebuildRequestedData { user_id: Some(user), ..Default::default() })
            .await
            .unwrap();
        assert!(rebuilt.is_empty());
        let targets: Vec<Option<Uuid>> =
            sqlx::query_scalar("select movie_entity_id from continue_watching where user_entity_id = $1")
                .bind(user)
                .fetch_all(world.pool())
                .await
                .unwrap();
        assert_eq!(targets, [Some(movie)]);

        assert!(backfill_when_empty(&world.deps).await.unwrap().is_empty());
        assert_eq!(claims(&world).await, 0);
        world.close().await;
    }

    /// Several nodes starting against an empty table: only the one that wins the claim backfills.
    #[tokio::test]
    async fn startup_does_not_backfill_when_another_node_claimed_it() {
        let Some(world) = World::create().await else { return };
        world.user("one").await;
        assert!(jobs::claim(world.pool(), JOB_NAME, CLAIM_INTERVAL).await.unwrap());

        assert!(backfill_when_empty(&world.deps).await.unwrap().is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn disabled_skips_the_nightly_run_and_the_startup_backfill_without_a_claim() {
        let Some(world) = World::with(&[("app.ister.server.continue-watching.rebuild.enabled", "false")]).await else {
            return;
        };
        world.user("one").await;

        assert!(schedule_rebuilds(&world.deps).await.unwrap().is_empty());
        assert!(backfill_when_empty(&world.deps).await.unwrap().is_empty());
        assert_eq!(claims(&world).await, 0);
        world.close().await;
    }

    #[tokio::test]
    async fn a_rebuild_replaces_the_users_list_and_an_unknown_user_is_skipped() {
        let Some(world) = World::create().await else { return };
        let handler = ContinueWatchingRebuildHandler::new(world.deps.clone());
        assert_eq!(handler.handles(), EventType::ContinueWatchingRebuildRequested);
        let user = world.user("one").await;
        let movie = watching(&world, user).await;
        // A stale entry for something the user never touched.
        world
            .insert(
                "continue_watching",
                &[
                    ("user_entity_id", V::from(user)),
                    ("entry_type", V::from("MOVIE")),
                    ("group_id", V::from(Uuid::new_v4())),
                    ("last_watched", V::from(chrono::Utc::now())),
                ],
            )
            .await;
        let message = |user_id| ContinueWatchingRebuildRequestedData {
            event_type: Some(EventType::ContinueWatchingRebuildRequested),
            user_id,
            ..Default::default()
        };

        assert!(handler.run(&message(Some(user))).await.unwrap().is_empty());

        let rows: Vec<(String, Uuid, Option<Uuid>)> = sqlx::query_as(
            "select entry_type, group_id, movie_entity_id from continue_watching where user_entity_id = $1",
        )
        .bind(user)
        .fetch_all(world.pool())
        .await
        .unwrap();
        assert_eq!(rows, [("MOVIE".to_string(), movie, Some(movie))]);

        assert!(handler.run(&message(Some(Uuid::new_v4()))).await.unwrap().is_empty());
        assert_eq!(world.count("select count(*) from continue_watching", None).await, 1);
        assert!(matches!(handler.run(&message(None)).await, Err(HandlerError::Permanent(_))));
        world.close().await;
    }
}
