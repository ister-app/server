//! What the worker sends on a clock: the pre-transcode tick per directory and the sweep that
//! asks for a refresh of every podcast that is due.

use chrono::{DateTime, Utc};
use ister_domain::jobs;
use ister_wire::EventType;
use ister_wire::messages::{PodcastRefreshRequestedData, PreTranscodeRecentlyWatchedData};
use uuid::Uuid;

use crate::deps::WorkerDeps;
use crate::outbox::Events;
use crate::podcast::rss::refresh_due;

/// The name the podcast sweep is claimed under.
pub const PODCAST_REFRESH_JOB: &str = "podcast-refresh";

/// One pre-transcode request per directory of this node, on that directory's queue.
pub fn pre_transcode(deps: &WorkerDeps) -> Events {
    let mut events = Events::new();
    if !deps.config.pretranscode.enabled {
        tracing::debug!("Pre-transcode scheduling is disabled, skipping");
        return events;
    }
    for disk_name in &deps.config.directory_names {
        tracing::debug!("Sending PRE_TRANSCODE_RECENTLY_WATCHED for disk: {disk_name}");
        let data = PreTranscodeRecentlyWatchedData {
            event_type: Some(EventType::PreTranscodeRecentlyWatched),
            disk_name: Some(disk_name.clone()),
            ..Default::default()
        };
        events.outbox.push_scoped(EventType::PreTranscodeRecentlyWatched, disk_name, &data);
    }
    events
}

/// A refresh request for every active podcast that is due, on the one node that claims the
/// turn. Only a node that serves libraries takes part: a helper node has no directories and
/// leaves the sweep to the others. A feed that any node fetched within the minimum interval
/// is left alone, also by the node that won the claim.
pub async fn podcast_refreshes(deps: &WorkerDeps) -> anyhow::Result<Events> {
    let mut events = Events::new();
    if deps.own_directories().is_empty() {
        tracing::debug!("No own directories on this node, leaving podcast refreshes to the nodes that serve libraries");
        return Ok(events);
    }
    let min_interval = deps.config.podcast.refresh_min_interval;
    if !jobs::claim(&deps.pool, PODCAST_REFRESH_JOB, min_interval).await? {
        return Ok(events);
    }
    let now = Utc::now();
    let podcasts: Vec<(Uuid, String, Option<DateTime<Utc>>)> = sqlx::query_as(
        "select id, title, last_refreshed_at from podcast_entity where active order by date_created, id",
    )
    .fetch_all(&deps.pool)
    .await?;
    for (podcast_id, title, last_refreshed_at) in podcasts {
        if !refresh_due(last_refreshed_at, now, min_interval) {
            continue;
        }
        tracing::debug!("Queueing podcast refresh for {title}");
        let data = PodcastRefreshRequestedData {
            event_type: Some(EventType::PodcastRefreshRequested),
            podcast_id: Some(podcast_id),
            ..Default::default()
        };
        events.outbox.push(EventType::PodcastRefreshRequested, &data);
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{V, World};
    use std::time::Duration;

    const DISK1: (&str, &str) = ("app.ister.disk.directories[0].name", "disk1");

    async fn podcast(world: &World, active: bool, last_refreshed_at: Option<DateTime<Utc>>) -> Uuid {
        let library = world.library("PODCAST").await;
        let id = world
            .insert(
                "podcast_entity",
                &[
                    ("library_entity_id", V::from(library)),
                    ("feed_url", V::from(format!("https://example.org/feed/{}", Uuid::new_v4()))),
                    ("title", V::from("t")),
                    ("active", V::from(active)),
                ],
            )
            .await;
        if let Some(at) = last_refreshed_at {
            world.update("podcast_entity", id, &[("last_refreshed_at", V::from(at))]).await;
        }
        id
    }

    #[tokio::test]
    async fn pre_transcode_sends_one_message_per_directory() {
        let Some(world) = World::with(&[DISK1, ("app.ister.disk.directories[1].name", "disk2")]).await else { return };

        let events = pre_transcode(&world.deps);

        let sent = events.sent::<PreTranscodeRecentlyWatchedData>();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].1.event_type, Some(EventType::PreTranscodeRecentlyWatched));
        assert_eq!(sent[0].1.disk_name.as_deref(), Some("disk1"));
        assert_eq!(sent[0].0, "app.ister.server.PreTranscodeRecentlyWatched.disk1");
        assert_eq!(sent[1].1.disk_name.as_deref(), Some("disk2"));
        assert_eq!(sent[1].0, "app.ister.server.PreTranscodeRecentlyWatched.disk2");
        world.close().await;
    }

    #[tokio::test]
    async fn pre_transcode_does_nothing_without_directories_or_when_disabled() {
        let Some(world) = World::create().await else { return };
        assert!(pre_transcode(&world.deps).is_empty());
        world.close().await;

        let Some(world) = World::with(&[DISK1, ("app.ister.worker.pretranscode.enabled", "false")]).await else {
            return;
        };
        assert!(pre_transcode(&world.deps).is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn a_node_with_directories_queues_a_refresh_for_every_active_podcast_that_is_due() {
        let Some(world) = World::with(&[DISK1]).await else { return };
        let never = podcast(&world, true, None).await;
        let long_ago = podcast(&world, true, Some(Utc::now() - chrono::Duration::minutes(31))).await;
        // A feed another node fetched inside the window is left alone even by the claim winner.
        podcast(&world, true, Some(Utc::now() - chrono::Duration::minutes(5))).await;
        podcast(&world, false, None).await;

        let events = podcast_refreshes(&world.deps).await.unwrap();

        let sent = events.sent::<PodcastRefreshRequestedData>();
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|(queue, data)| {
            queue == "app.ister.server.PodcastRefreshRequested"
                && data.event_type == Some(EventType::PodcastRefreshRequested)
        }));
        let ids: Vec<_> = sent.iter().filter_map(|(_, data)| data.podcast_id).collect();
        assert!(ids.contains(&never) && ids.contains(&long_ago));
        world.close().await;
    }

    /// Another node that serves libraries already queued this sweep.
    #[tokio::test]
    async fn a_node_that_loses_the_claim_does_not_schedule() {
        let Some(world) = World::with(&[DISK1]).await else { return };
        podcast(&world, true, None).await;
        assert!(jobs::claim(world.pool(), PODCAST_REFRESH_JOB, Duration::from_secs(30 * 60)).await.unwrap());

        assert!(podcast_refreshes(&world.deps).await.unwrap().is_empty());
        world.close().await;
    }

    /// A helper node (no own directories) leaves scheduling to the nodes that serve libraries.
    #[tokio::test]
    async fn a_helper_node_does_not_schedule_and_claims_nothing() {
        let Some(world) = World::create().await else { return };
        podcast(&world, true, None).await;

        assert!(podcast_refreshes(&world.deps).await.unwrap().is_empty());
        assert_eq!(world.count("select count(*) from scheduled_job_run", None).await, 0);
        world.close().await;
    }
}
