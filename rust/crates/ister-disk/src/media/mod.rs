//! Reading a video file, and the subtitles next to it.

use ister_core::messaging::Listener;
use ister_core::schedule::Scheduler;
use ister_wire::EventType;

use crate::deps::DiskDeps;
use crate::wiring::owner_queues;

pub mod analyze;
pub mod background;
pub mod boundaries;
pub mod crop;
pub mod duration;
pub mod found;
pub mod pre_transcode;
pub mod sidecar;
pub mod streams;
pub mod subtitle;
pub mod tools;

pub use analyze::AnalyzeDataHandler;
pub use found::{Analysis, MediaFileFoundHandler};
pub use pre_transcode::PreTranscodeRecentlyWatchedHandler;
pub use subtitle::SubtitleFileFoundHandler;

/// The consumers of this module, on the queues of this node.
pub fn listeners(deps: &DiskDeps) -> Vec<Listener> {
    let concurrency = deps.concurrency;
    let analyze = AnalyzeDataHandler::new(deps.clone()).unwrap_or_else(|error| {
        // The transcoder refuses to start on the same mistake; here it only means that a
        // re-analysis leaves the shared copy of the old transcode to the tmp cleanup.
        tracing::error!("No shared HLS tmp store for re-analysis: {error:#}");
        AnalyzeDataHandler::with_tmp_stores(deps.clone(), ister_storage::TmpStoreProvider::of(None))
    });
    vec![
        Listener::new(
            MediaFileFoundHandler::new(deps.clone()),
            owner_queues(deps, EventType::MediaFileFound),
            concurrency,
        ),
        Listener::new(
            SubtitleFileFoundHandler::new(deps.clone()),
            owner_queues(deps, EventType::SubtitleFileFound),
            concurrency,
        ),
        Listener::new(analyze, owner_queues(deps, EventType::AnalyzeData), concurrency),
        Listener::new(
            PreTranscodeRecentlyWatchedHandler::new(deps.clone()),
            owner_queues(deps, EventType::PreTranscodeRecentlyWatched),
            concurrency,
        ),
    ]
}

/// The jobs of this module that run on a clock.
pub fn schedule(_deps: &DiskDeps, _scheduler: &mut Scheduler) -> Result<(), String> {
    Ok(())
}
