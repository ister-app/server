//! What the handlers and schedulers of this crate work with.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ister_config::{Config, ConfigError};
use ister_core::ffmpeg::Ffmpeg;
use ister_core::messaging::MessageSender;
use ister_core::queues::DirectoryQueueNames;
use ister_node::{MediaFileInputResolver, NodeTokenManager, RemoteNodeClient};
use ister_storage::{
    CacheDirectoryResolver, FileAccess, LibraryWriteStoreResolver, LocalCopy, ObjectStoreRegistry, S3Properties,
    ThisNode,
};
use sqlx::PgPool;
use uuid::Uuid;

use crate::events::Publisher;

/// Everything a handler of this crate may need. Cheap to clone: every part is shared.
#[derive(Clone)]
pub struct DiskDeps {
    /// For the settings a handler family reads for itself.
    pub config: Arc<Config>,
    pub pool: PgPool,
    pub publisher: Publisher,
    pub node: ThisNode,
    pub queue_names: Arc<DirectoryQueueNames>,
    pub registry: Arc<ObjectStoreRegistry>,
    pub files: FileAccess,
    pub local_copy: Arc<LocalCopy>,
    pub cache: Arc<CacheDirectoryResolver>,
    pub write_stores: Arc<LibraryWriteStoreResolver>,
    pub inputs: Arc<MediaFileInputResolver>,
    pub remote: RemoteNodeClient,
    pub ffmpeg: Arc<Ffmpeg>,
    pub scan: Arc<ScanSettings>,
    pub scan_state: Arc<ScanState>,
    /// `spring.rabbitmq.listener.simple.concurrency`: consumers per listener unless it names its own.
    pub concurrency: usize,
}

impl DiskDeps {
    pub fn from_config(
        config: Arc<Config>,
        pool: PgPool,
        sender: MessageSender,
        registry: Arc<ObjectStoreRegistry>,
        tokens: Arc<NodeTokenManager>,
    ) -> Result<Self, ConfigError> {
        let node = ThisNode::from_config(&config)?;
        Ok(Self {
            pool: pool.clone(),
            publisher: Publisher::Broker(sender),
            queue_names: Arc::new(DirectoryQueueNames::from_config(&config)?),
            files: FileAccess::new(registry.clone()),
            local_copy: Arc::new(LocalCopy::from_config(&config, registry.clone())?),
            cache: Arc::new(CacheDirectoryResolver::from_config(&config, pool.clone(), registry.clone())?),
            write_stores: Arc::new(LibraryWriteStoreResolver::new(pool.clone(), node.clone(), registry.clone())),
            inputs: Arc::new(MediaFileInputResolver::from_config(
                &config,
                pool,
                tokens.clone(),
                registry.clone(),
                S3Properties::from_config(&config)?,
            )?),
            remote: RemoteNodeClient::new(tokens),
            ffmpeg: Arc::new(Ffmpeg::from_config(&config)?),
            scan: Arc::new(ScanSettings::from_config(&config)?),
            scan_state: Arc::default(),
            concurrency: config.parse_or("spring.rabbitmq.listener.simple.concurrency", "number", 1)?,
            node,
            registry,
            config,
        })
    }
}

/// The switches of the scan.
#[derive(Debug, Clone, PartialEq)]
pub struct ScanSettings {
    /// `app.ister.server.crop-detect-backfill`: re-analyze files from before crop detection. The
    /// heavy one; a very large library may want to defer it.
    pub crop_detect_backfill: bool,
    /// `app.ister.server.video-format-backfill`: one ffprobe of the header of every such file.
    pub video_format_backfill: bool,
    /// `app.ister.server.segment-detect-backfill`: fingerprint the seasons from before intro detection.
    pub segment_detect_backfill: bool,
    /// `app.ister.server.unfinished-analysis-age`: a younger row's event may still be waiting.
    pub unfinished_analysis_age: Duration,
}

impl Default for ScanSettings {
    fn default() -> Self {
        Self {
            crop_detect_backfill: true,
            video_format_backfill: true,
            segment_detect_backfill: true,
            unfinished_analysis_age: Duration::from_secs(60 * 60),
        }
    }
}

impl ScanSettings {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let defaults = Self::default();
        Ok(Self {
            crop_detect_backfill: config.bool_or("app.ister.server.crop-detect-backfill", true)?,
            video_format_backfill: config.bool_or("app.ister.server.video-format-backfill", true)?,
            segment_detect_backfill: config.bool_or("app.ister.server.segment-detect-backfill", true)?,
            unfinished_analysis_age: config.duration_or(
                "app.ister.server.unfinished-analysis-age",
                Duration::from_millis(1),
                defaults.unfinished_analysis_age,
            )?,
        })
    }
}

/// What the scan remembers for as long as the server runs: each backfill and each "analyze it
/// again" is asked once per file, because a file that cannot be read would otherwise be asked
/// for at every rescan.
#[derive(Debug, Default)]
pub struct ScanState {
    /// The directories a missing-files check runs for: one set for the weekly run and the
    /// run an administrator starts, so the two never check one directory at the same time.
    pub missing_files_running: Mutex<HashSet<Uuid>>,
    crop_detect: Once,
    video_format: Once,
    segment_detect: Once,
    unfinished: Once,
}

impl ScanState {
    pub(crate) fn crop_detect(&self) -> &Once {
        &self.crop_detect
    }

    pub(crate) fn video_format(&self) -> &Once {
        &self.video_format
    }

    pub(crate) fn segment_detect(&self) -> &Once {
        &self.segment_detect
    }

    pub(crate) fn unfinished(&self) -> &Once {
        &self.unfinished
    }
}

/// A set of ids something was already done for.
#[derive(Debug, Default)]
pub struct Once(Mutex<HashSet<Uuid>>);

impl Once {
    pub fn contains(&self, id: Uuid) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).contains(&id)
    }

    /// True the first time an id is given.
    pub fn first(&self, id: Uuid) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(id)
    }
}
