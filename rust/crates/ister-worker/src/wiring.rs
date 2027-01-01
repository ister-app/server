//! Puts the handlers on their queues and the schedules on their clocks.

use std::sync::Arc;

use ister_core::messaging::Listener;
use ister_core::schedule::Scheduler;
use ister_wire::EventType;

use crate::deps::WorkerDeps;
use crate::handlers::album_found::AlbumFoundHandler;
use crate::handlers::analyze_data::AnalyzeDataHandler;
use crate::handlers::book_found::BookFoundHandler;
use crate::handlers::comic_series_found::ComicSeriesFoundHandler;
use crate::handlers::continue_watching::{self, ContinueWatchingRebuildHandler};
use crate::handlers::episode_found::EpisodeFoundHandler;
use crate::handlers::game_found::GameFoundHandler;
use crate::handlers::metadata_backfill::MetadataBackfillHandler;
use crate::handlers::movie_found::MovieFoundHandler;
use crate::handlers::person_found::PersonFoundHandler;
use crate::handlers::photo_place_lookup::PhotoPlaceLookupHandler;
use crate::handlers::podcast_refresh::PodcastRefreshHandler;
use crate::handlers::schedules;
use crate::handlers::show_found::ShowFoundHandler;

/// Every fifteen minutes, five seconds past.
pub const PRE_TRANSCODE_CRON: &str = "5 */15 * * * *";

/// The queue every node shares for an event.
fn global(event: EventType) -> Vec<String> {
    event.queue_base().map(str::to_string).into_iter().collect()
}

/// The queues of `GAME_FOUND`: the one every worker shares, and those of the directories only
/// this node can read (a PS3 game's files are read where they are).
pub fn game_found_queues(deps: &WorkerDeps) -> Vec<String> {
    let mut queues = global(EventType::GameFound);
    if let Some(base) = EventType::GameFound.queue_base() {
        queues.extend(deps.queue_names.queues(base));
    }
    queues
}

/// Every handler of this crate on its queues, each with the node's listener concurrency.
pub fn listeners(deps: &Arc<WorkerDeps>) -> Vec<Listener> {
    let concurrency = deps.concurrency;
    vec![
        Listener::new(MovieFoundHandler::new(deps.clone()), global(EventType::MovieFound), concurrency),
        Listener::new(ShowFoundHandler::new(deps.clone()), global(EventType::ShowFound), concurrency),
        Listener::new(EpisodeFoundHandler::new(deps.clone()), global(EventType::EpisodeFound), concurrency),
        Listener::new(PersonFoundHandler::new(deps.clone()), global(EventType::PersonFound), concurrency),
        Listener::new(AlbumFoundHandler::new(deps.clone()), global(EventType::AlbumFound), concurrency),
        Listener::new(BookFoundHandler::new(deps.clone()), global(EventType::BookFound), concurrency),
        Listener::new(ComicSeriesFoundHandler::new(deps.clone()), global(EventType::ComicSeriesFound), concurrency),
        Listener::new(GameFoundHandler::new(deps.clone()), game_found_queues(deps), concurrency),
        Listener::new(PhotoPlaceLookupHandler::new(deps.clone()), global(EventType::PhotoPlaceLookup), concurrency),
        Listener::new(PodcastRefreshHandler::new(deps.clone()), global(EventType::PodcastRefreshRequested), concurrency),
        Listener::new(AnalyzeDataHandler::new(deps.clone()), global(EventType::AnalyzeData), concurrency),
        Listener::new(
            MetadataBackfillHandler::new(deps.clone()),
            global(EventType::MetadataBackfillRequested),
            concurrency,
        ),
        Listener::new(
            ContinueWatchingRebuildHandler::new(deps.clone()),
            global(EventType::ContinueWatchingRebuildRequested),
            concurrency,
        ),
    ]
}

/// The worker's schedules: the pre-transcode tick, the podcast refresh sweep and the nightly
/// rebuild of the continue-watching lists. An invalid cron expression is the error.
pub fn schedule(deps: &Arc<WorkerDeps>, scheduler: &mut Scheduler) -> Result<(), String> {
    let pre_transcode = deps.clone();
    scheduler.cron("pre-transcode", PRE_TRANSCODE_CRON, move || {
        let deps = pre_transcode.clone();
        async move { schedules::pre_transcode(&deps).publish(&deps.sender).await }
    })?;
    let podcasts = deps.clone();
    scheduler.cron("podcast-refresh", &deps.config.podcast.refresh_cron, move || {
        let deps = podcasts.clone();
        async move { schedules::podcast_refreshes(&deps).await?.publish(&deps.sender).await }
    })?;
    let rebuilds = deps.clone();
    scheduler.cron("continue-watching-rebuild", &deps.continue_watching.rebuild_cron, move || {
        let deps = rebuilds.clone();
        async move { continue_watching::schedule_rebuilds(&deps).await?.publish(&deps.sender).await }
    })?;
    Ok(())
}

/// What the worker does once when the node starts: the continue-watching table is filled when
/// it is still empty. Call it after the consumers are up.
pub async fn at_startup(deps: &WorkerDeps) -> anyhow::Result<()> {
    continue_watching::backfill_when_empty(deps).await?.publish(&deps.sender).await
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::World;

    #[tokio::test]
    async fn every_handler_listens_on_the_queue_of_its_event() {
        let Some(world) = World::with(&[("app.ister.disk.directories[0].name", "games-1")]).await else { return };
        let listeners = listeners(&world.deps);
        let queues = |event: EventType| -> Vec<String> {
            let found: Vec<_> = listeners.iter().filter(|listener| listener.event() == event).collect();
            assert_eq!(found.len(), 1, "one listener for {event:?}");
            found[0].queues().to_vec()
        };
        for (event, queue) in [
            (EventType::MovieFound, "app.ister.server.MovieFound"),
            (EventType::ShowFound, "app.ister.server.ShowFound"),
            (EventType::EpisodeFound, "app.ister.server.EpisodeFound"),
            (EventType::PersonFound, "app.ister.server.PersonFound"),
            (EventType::AlbumFound, "app.ister.server.AlbumFound"),
            (EventType::BookFound, "app.ister.server.BookFound"),
            (EventType::ComicSeriesFound, "app.ister.server.ComicSeriesFound"),
            (EventType::PhotoPlaceLookup, "app.ister.server.PhotoPlaceLookup"),
            (EventType::PodcastRefreshRequested, "app.ister.server.PodcastRefreshRequested"),
            (EventType::AnalyzeData, "app.ister.server.AnalyzeData"),
            (EventType::MetadataBackfillRequested, "app.ister.server.MetadataBackfillRequested"),
            (EventType::ContinueWatchingRebuildRequested, "app.ister.server.ContinueWatchingRebuildRequested"),
        ] {
            assert_eq!(queues(event), [queue]);
        }
        assert_eq!(
            queues(EventType::GameFound),
            [
                "app.ister.server.GameFound",
                "app.ister.server.GameFound.games-1",
                "app.ister.server.GameFound.node-a-cache-directory"
            ]
        );
        assert_eq!(listeners.len(), 13);
        world.close().await;
    }

    #[tokio::test]
    async fn three_schedules_and_a_cron_that_can_be_switched_off() {
        let Some(world) = World::create().await else { return };
        let mut scheduler = Scheduler::new();
        schedule(&world.deps, &mut scheduler).unwrap();
        assert_eq!(scheduler.len(), 3);
        world.close().await;

        let Some(world) = World::with(&[("app.ister.worker.podcast.refresh-cron", "-")]).await else { return };
        let mut scheduler = Scheduler::new();
        schedule(&world.deps, &mut scheduler).unwrap();
        assert_eq!(scheduler.len(), 2);
        world.close().await;

        let Some(world) = World::with(&[("app.ister.server.continue-watching.rebuild-cron", "every night")]).await
        else {
            return;
        };
        assert!(schedule(&world.deps, &mut Scheduler::new()).is_err());
        world.close().await;
    }
}
