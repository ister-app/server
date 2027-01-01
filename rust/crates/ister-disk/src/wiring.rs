//! Which handler consumes which queues with how many consumers, and which jobs run on a clock.

use ister_core::messaging::Listener;
use ister_core::schedule::Scheduler;
use ister_wire::EventType;

use crate::deps::DiskDeps;
use crate::scan::{FileScanRequestedHandler, NewDirectoriesScanRequestedHandler};

/// The queues of an event that only the node that has the directory consumes: one per own
/// directory, plus the cache directory.
pub(crate) fn owner_queues(deps: &DiskDeps, event: EventType) -> Vec<String> {
    event.queue_base().map(|base| deps.queue_names.queues(base)).unwrap_or_default()
}

/// Every consumer of this crate, on the queues of this node.
pub fn listeners(deps: &DiskDeps) -> Vec<Listener> {
    let concurrency = deps.concurrency;
    let mut listeners = vec![
        Listener::new(
            NewDirectoriesScanRequestedHandler::new(deps.clone()),
            owner_queues(deps, EventType::NewDirectoriesScanRequest),
            concurrency,
        ),
        Listener::new(
            FileScanRequestedHandler::new(deps.clone()),
            owner_queues(deps, EventType::FileScanRequested),
            concurrency,
        ),
    ];
    listeners.extend(crate::media::listeners(deps));
    listeners.extend(crate::audio::listeners(deps));
    listeners.extend(crate::found::listeners(deps));
    listeners.extend(crate::photo_library::listeners(deps));
    listeners.extend(crate::segments::listeners(deps));
    listeners.extend(crate::subtitle_extract::listeners(deps));
    listeners.extend(crate::upkeep::listeners(deps));
    listeners
}

/// Every job of this crate that runs on a clock.
pub fn schedule(deps: &DiskDeps, scheduler: &mut Scheduler) -> Result<(), String> {
    crate::media::schedule(deps, scheduler)?;
    crate::audio::schedule(deps, scheduler)?;
    crate::found::schedule(deps, scheduler)?;
    crate::photo_library::schedule(deps, scheduler)?;
    crate::segments::schedule(deps, scheduler)?;
    crate::subtitle_extract::schedule(deps, scheduler)?;
    crate::upkeep::schedule(deps, scheduler)?;
    Ok(())
}
