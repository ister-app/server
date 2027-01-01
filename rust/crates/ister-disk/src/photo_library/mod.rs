//! The photos of a PHOTO library: reading a file, and deleting what was purged.

mod file_found;
mod maintenance;
pub mod process;
mod tools;

use std::sync::Arc;
use std::time::Duration;

use ister_core::messaging::Listener;
use ister_core::schedule::Scheduler;
use ister_wire::EventType;

pub use file_found::{LIVE_CLIP_MAX_MS, PhotoFileFoundHandler, ReadResult, sha256_of, sibling_pattern};
pub use maintenance::{PURGE_BATCH, PhotoMaintenance, PurgeOutcome};
pub use tools::{ChildProcessTools, ExifTool, PhotoPreviews, PhotoSettings, PhotoTools, ToolError, delete_quietly};

use crate::deps::DiskDeps;

/// The first maintenance run waits until the node has settled after its start.
const MAINTENANCE_INITIAL_DELAY: Duration = Duration::from_secs(2 * 60);

/// The consumers of this module, on the queues of this node.
pub fn listeners(deps: &DiskDeps) -> Vec<Listener> {
    // A setting that cannot be read is reported by `schedule`, which can fail the start.
    let settings = PhotoSettings::from_config(&deps.config).unwrap_or_else(|error| {
        tracing::error!("{error}; photos are read with the default settings");
        PhotoSettings::default()
    });
    vec![Listener::new(
        PhotoFileFoundHandler::new(deps.clone(), &settings),
        crate::wiring::owner_queues(deps, EventType::PhotoFileFound),
        deps.concurrency,
    )]
}

/// The jobs of this module that run on a clock.
pub fn schedule(deps: &DiskDeps, scheduler: &mut Scheduler) -> Result<(), String> {
    let settings = PhotoSettings::from_config(&deps.config).map_err(|error| error.to_string())?;
    let interval = settings.purge_interval;
    let maintenance = Arc::new(PhotoMaintenance::new(deps.clone(), settings));
    scheduler.fixed_delay("photo-maintenance", MAINTENANCE_INITIAL_DELAY, interval, move || {
        let maintenance = maintenance.clone();
        async move { maintenance.run().await }
    });
    Ok(())
}
