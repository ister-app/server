//! Keeping the cache and the uploads clean, and reporting rows whose file is gone.

pub mod cache_cleanup;
pub mod missing_files;
pub mod podcast_download;
pub mod thumbnails;
pub mod uploads;

use std::sync::Arc;
use std::time::Duration;

use ister_core::messaging::Listener;
use ister_core::schedule::Scheduler;
use ister_wire::EventType;

use crate::deps::DiskDeps;

pub use cache_cleanup::{CacheCleanup, CacheCleanupSettings};
pub use missing_files::MissingFilesCheck;
pub use podcast_download::PodcastEpisodeDownloadRequestedHandler;
pub use thumbnails::{ThumbnailCleanup, ThumbnailCleanupSettings};
pub use uploads::UploadCleanup;

/// The upload cleanup waits this long after the start: a node that just came up has uploads
/// to take back in before it judges any of them idle.
const UPLOAD_CLEANUP_INITIAL_DELAY: Duration = Duration::from_secs(5 * 60);

/// The consumers of this module, on the queues of this node.
pub fn listeners(deps: &DiskDeps) -> Vec<Listener> {
    // Only the node that holds the cache directory can put a download in it.
    let queue = EventType::PodcastEpisodeDownloadRequested.scoped_queue(&deps.queue_names.cache_dir_name());
    match PodcastEpisodeDownloadRequestedHandler::new(deps.clone()) {
        Ok(handler) => vec![Listener::new(handler, queue.into_iter().collect(), deps.concurrency)],
        Err(error) => {
            tracing::error!("Podcast downloads are not consumed on this node: {error}");
            Vec::new()
        }
    }
}

/// The jobs of this module that run on a clock.
pub fn schedule(deps: &DiskDeps, scheduler: &mut Scheduler) -> Result<(), String> {
    let config = &deps.config;
    let text = |error: ister_config::ConfigError| error.to_string();

    // The cache sweep and the thumbnail sweep share their schedule and their switches.
    let cleanup_cron = config.string_or("app.ister.server.cache-cleanup.cron", "0 30 4 * * *").map_err(text)?;
    let cache = Arc::new(CacheCleanup::new(deps.clone(), CacheCleanupSettings::from_config(config).map_err(text)?));
    scheduler.cron("cache-cleanup", &cleanup_cron, move || {
        let cache = cache.clone();
        async move { cache.run().await }
    })?;
    let thumbnails =
        Arc::new(ThumbnailCleanup::new(deps.clone(), ThumbnailCleanupSettings::from_config(config).map_err(text)?));
    scheduler.cron("image-thumbnail-cleanup", &cleanup_cron, move || {
        let thumbnails = thumbnails.clone();
        async move { thumbnails.run().await }
    })?;

    let missing_cron =
        config.string_or("app.ister.server.missing-files-check.cron", "0 0 5 * * SUN").map_err(text)?;
    let missing = Arc::new(MissingFilesCheck::new(deps.clone()));
    scheduler.cron("missing-files-check", &missing_cron, move || {
        let missing = missing.clone();
        async move { missing.run_scheduled().await }
    })?;

    let interval = config
        .duration_or("app.ister.upload.cleanup-interval", Duration::from_millis(1), Duration::from_secs(60 * 60))
        .map_err(text)?;
    let uploads = Arc::new(UploadCleanup::from_config(deps.clone()).map_err(text)?);
    scheduler.fixed_delay("upload-cleanup", UPLOAD_CLEANUP_INITIAL_DELAY, interval, move || {
        let uploads = uploads.clone();
        async move { uploads.run().await }
    });
    Ok(())
}
