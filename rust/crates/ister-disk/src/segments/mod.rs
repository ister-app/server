//! Finding the intro and the credits of the episodes of a season.

pub mod chunk;
pub mod fingerprint;
pub mod handler;
pub mod matcher;
pub mod pcm;

use std::path::PathBuf;

use ister_core::ffmpeg::BackgroundFfmpeg;
use ister_core::messaging::Listener;
use ister_core::queues::HelperJob;
use ister_core::schedule::Scheduler;
use ister_wire::EventType;

pub use handler::DetectSegmentsHandler;

use crate::deps::DiskDeps;

/// The consumers of this module, on the queues of this node: its own directories, and those of
/// the nodes it helps with detection.
pub fn listeners(deps: &DiskDeps) -> Vec<Listener> {
    let queues = EventType::DetectSegments
        .queue_base()
        .map(|base| deps.queue_names.queues_for(base, HelperJob::DetectSegments))
        .unwrap_or_default();
    // One consumer keeps FFmpeg and the fingerprinting to about one core.
    let concurrency = setting(deps, "app.ister.server.segment-detect.concurrency", 1);
    vec![Listener::new(DetectSegmentsHandler::new(deps.clone()), queues, concurrency)]
}

/// The directory background work takes its `ffmpeg` from: the one that starts it under `nice`,
/// or the plain one when that cannot be set up.
pub(crate) fn background_ffmpeg_dir(deps: &DiskDeps) -> PathBuf {
    match BackgroundFfmpeg::from_config(&deps.config) {
        Ok(background) => background.dir().to_path_buf(),
        Err(error) => {
            tracing::warn!("{error}; background ffmpeg runs at normal priority");
            deps.ffmpeg.dir().to_path_buf()
        }
    }
}

/// A number from the configuration; the default when it is not there or not a number.
pub(crate) fn setting(deps: &DiskDeps, key: &str, default: usize) -> usize {
    deps.config.parse_or(key, "number", default).unwrap_or_else(|error| {
        tracing::warn!("{error}; using {default}");
        default
    })
}

/// The jobs of this module that run on a clock: none.
pub fn schedule(_deps: &DiskDeps, _scheduler: &mut Scheduler) -> Result<(), String> {
    Ok(())
}
