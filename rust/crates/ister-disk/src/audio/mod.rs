//! Reading an audio file (its streams, its tags, its cover, its track), and the folder of an
//! album or artist whose texts were thrown away.

pub mod file_found;
pub mod folder;
pub mod probe;
pub mod tags;
mod track;

use ister_core::messaging::Listener;
use ister_core::schedule::Scheduler;
use ister_wire::EventType;

pub use file_found::AudioFileFoundHandler;
pub use folder::{AlbumFoundHandler, PersonFoundHandler};
pub use probe::{Analysis, AudioTags, StreamInfo};

use crate::deps::DiskDeps;
use crate::wiring::owner_queues;

/// The consumers of this module, on the queues of this node. The album and person events come
/// in on a queue of the node itself: it looks in the folders it can read.
pub fn listeners(deps: &DiskDeps) -> Vec<Listener> {
    let node_queue = |event: EventType| event.scoped_queue(deps.queue_names.node_name()).into_iter().collect();
    vec![
        Listener::new(
            AudioFileFoundHandler::new(deps.clone()),
            owner_queues(deps, EventType::AudioFileFound),
            file_found::CONCURRENCY,
        ),
        Listener::new(AlbumFoundHandler::new(deps.clone()), node_queue(EventType::AlbumFound), deps.concurrency),
        Listener::new(PersonFoundHandler::new(deps.clone()), node_queue(EventType::PersonFound), deps.concurrency),
    ]
}

/// The jobs of this module that run on a clock: none.
pub fn schedule(_deps: &DiskDeps, _scheduler: &mut Scheduler) -> Result<(), String> {
    Ok(())
}
