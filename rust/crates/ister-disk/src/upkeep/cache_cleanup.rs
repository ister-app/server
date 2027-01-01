//! The daily sweep of the cache directory: files no row names any more, and podcast downloads
//! past their retention.
//!
//! A derived file is written before the row that names it (an image is downloaded before its
//! `IMAGE_FOUND` event is handled), so a file without a row is only a zombie once it is older
//! than `min-age`.

use std::collections::HashSet;
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use ister_config::{Config, ConfigError};
use ister_db::rows::Directory;
use ister_domain::maintenance::{self, Outcome};
use ister_storage::directories::{self, TYPE_CACHE, is_s3};
use ister_storage::{CacheStore, path_strings};
use sqlx::PgPool;
use uuid::Uuid;

use crate::deps::DiskDeps;

/// "CACH": the namespace of the advisory lock that lets one node per run sweep the shared cache.
pub const SHARED_CACHE_CLEANUP_LOCK_NAMESPACE: i32 = 0x4341_4348;

/// How many zombies a run names: in the log at INFO (the rest goes to DEBUG; a dry run over a
/// full cache would otherwise write thousands of lines a night) and as examples of the run.
pub const EXAMPLES: usize = 20;

/// The save-location manifest the game handler keeps in the cache; no row names it.
const LUDUSAVI_MANIFEST: &str = "ludusavi/manifest.yaml";

/// `app.ister.server.cache-cleanup.*`.
#[derive(Debug, Clone, PartialEq)]
pub struct CacheCleanupSettings {
    pub enabled: bool,
    /// Only say what would go. On until an administrator has read the log of a first run.
    pub dry_run: bool,
    /// A file younger than this may still be waiting for its row.
    pub min_age: Duration,
    /// A downloaded podcast episode older than this goes; it can be downloaded again.
    pub podcast_retention_days: u64,
}

impl Default for CacheCleanupSettings {
    fn default() -> Self {
        Self { enabled: true, dry_run: true, min_age: Duration::from_secs(24 * 60 * 60), podcast_retention_days: 30 }
    }
}

impl CacheCleanupSettings {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let defaults = Self::default();
        Ok(Self {
            enabled: config.bool_or("app.ister.server.cache-cleanup.enabled", defaults.enabled)?,
            dry_run: config.bool_or("app.ister.server.cache-cleanup.dry-run", defaults.dry_run)?,
            min_age: config.duration_or(
                "app.ister.server.cache-cleanup.min-age",
                Duration::from_millis(1),
                defaults.min_age,
            )?,
            podcast_retention_days: config.parse_or(
                "app.ister.server.cache-cleanup.podcast-retention-days",
                "number",
                defaults.podcast_retention_days,
            )?,
        })
    }
}

/// What one sweep of one cache found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CleanupResult {
    /// Zombies removed, or in a dry run the ones that would be.
    pub files_deleted: i64,
    pub bytes_freed: i64,
    pub files_kept: i64,
    /// The first [`EXAMPLES`] zombies, as stored paths.
    pub examples: Vec<String>,
}

/// Removes every file of a cache that `referenced` does not name and that was last written at or
/// before `cutoff`. Files come one at a time from the listing; only the counts are kept.
pub async fn sweep(
    store: &dyn CacheStore,
    referenced: &HashSet<String>,
    cutoff: DateTime<Utc>,
    dry_run: bool,
    result: &mut CleanupResult,
) -> anyhow::Result<()> {
    let mut files = store.list();
    while let Some(file) = files.try_next().await? {
        let zombie = !referenced.contains(&file.key) && file.last_modified.is_some_and(|modified| modified <= cutoff);
        if !zombie {
            result.files_kept += 1;
            continue;
        }
        if !dry_run {
            store.delete(&file.key).await?;
            tracing::debug!("Cache cleanup deleted zombie {} ({} bytes)", file.key, file.size);
        } else if result.files_deleted < EXAMPLES as i64 {
            tracing::info!("Cache cleanup [dry-run] would delete zombie {} ({} bytes)", file.key, file.size);
        } else {
            tracing::debug!("Cache cleanup [dry-run] would delete zombie {} ({} bytes)", file.key, file.size);
        }
        if result.examples.len() < EXAMPLES {
            result.examples.push(file.key);
        }
        result.files_deleted += 1;
        result.bytes_freed += file.size as i64;
    }
    Ok(())
}

/// The sweep of this node's cache directories, and of the shared cache when it is this node's turn.
pub struct CacheCleanup {
    deps: DiskDeps,
    settings: CacheCleanupSettings,
}

impl CacheCleanup {
    pub fn new(deps: DiskDeps, settings: CacheCleanupSettings) -> Self {
        Self { deps, settings }
    }

    pub async fn run(&self) -> anyhow::Result<()> {
        self.run_at(Utc::now()).await
    }

    /// The run as it would be at `now`.
    pub async fn run_at(&self, now: DateTime<Utc>) -> anyhow::Result<()> {
        if !self.settings.enabled {
            tracing::debug!("Cache cleanup disabled, skipping");
            return Ok(());
        }
        let pool = &self.deps.pool;
        let node = self.deps.node.get_or_create(pool).await?;
        let own = directories::find_by_type_and_node(pool, TYPE_CACHE, node.id).await?;
        if own.is_empty() {
            tracing::warn!("Cache cleanup: no cache directory for node {}", node.name);
            return Ok(());
        }
        for directory in own {
            self.clean(directory, now).await?;
        }
        // The shared cache is attached to every node configured with it; one of them sweeps it
        // per run. The lock lives as long as this transaction, which does nothing else: what the
        // sweep writes is committed row by row beside it.
        if let Some(shared) = self.deps.cache.for_this_node_if_any().await?.filter(is_s3) {
            let mut lock = pool.begin().await?;
            let locked: bool = sqlx::query_scalar("select pg_try_advisory_xact_lock($1, hashtext(cast($2 as text)))")
                .bind(SHARED_CACHE_CLEANUP_LOCK_NAMESPACE)
                .bind(shared.id)
                .fetch_one(&mut *lock)
                .await?;
            if !locked {
                tracing::info!("Shared cache {} is being cleaned by another node, skipping", shared.name);
                return Ok(());
            }
            let cleaned = self.clean(shared, now).await;
            lock.rollback().await?;
            cleaned?;
        }
        Ok(())
    }

    async fn clean(&self, directory: Directory, now: DateTime<Utc>) -> anyhow::Result<()> {
        self.expire_podcast_downloads(&directory, now).await?;
        let dry_run = self.settings.dry_run;
        let mode = if dry_run { "[dry-run]" } else { "[live]" };
        let referenced = referenced_paths(&self.deps.pool, &directory).await?;
        let shared = is_s3(&directory);
        let (name, path) = (directory.name.clone(), directory.path.clone());
        let mut result = CleanupResult::default();
        let swept = match self.deps.cache.store_for(directory) {
            Ok(store) => sweep(store.as_ref(), &referenced, now - self.settings.min_age, dry_run, &mut result).await,
            Err(error) => Err(error.into()),
        };
        let error = swept.err().map(|error| {
            tracing::error!("Cache cleanup failed for {path}: {error:#}");
            // A local sweep that broke off says nothing of what it had counted; a bucket's
            // sweep removes objects for good as it goes, so its counts stand.
            if !shared {
                result = CleanupResult::default();
            }
            format!("{error:#}")
        });
        if error.is_none() {
            tracing::info!(
                "Cache cleanup {mode} for {path}: {} zombie files ({} MB), {} referenced kept",
                result.files_deleted,
                result.bytes_freed / (1024 * 1024),
                result.files_kept
            );
        }
        let outcome = Outcome {
            dry_run,
            affected: result.files_deleted,
            bytes: result.bytes_freed,
            kept: result.files_kept,
            examples: &result.examples,
            error: error.as_deref(),
        };
        maintenance::record_run(&self.deps.pool, &self.deps.node.name, maintenance::CACHE_CLEANUP, &name, &outcome)
            .await;
        Ok(())
    }

    /// Downloads older than the retention go, row and file, unless somebody is halfway the
    /// episode: playback must not stall on a new download. The episode stays, so playing it
    /// later downloads it again.
    async fn expire_podcast_downloads(&self, directory: &Directory, now: DateTime<Utc>) -> anyhow::Result<()> {
        let cutoff = now - chrono::Duration::days(self.settings.podcast_retention_days as i64);
        let expired: Vec<(Uuid, String)> = sqlx::query_as(
            "select m.id, m.path from media_file_entity m
             where m.directory_entity_id = $1 and m.podcast_episode_entity_id is not null and m.date_created <= $2
               and not exists (select 1 from watch_status_entity w
                               where w.podcast_episode_entity_id = m.podcast_episode_entity_id
                                 and w.watched = false and w.progress_in_milliseconds > 0)
             order by m.date_created",
        )
        .bind(directory.id)
        .bind(cutoff)
        .fetch_all(&self.deps.pool)
        .await?;
        for (id, path) in expired {
            if self.settings.dry_run {
                tracing::info!("Cache cleanup [dry-run] would remove expired podcast download {path}");
                continue;
            }
            // The file first: a row without a file is found again by the next run, a file
            // without a row by the sweep.
            if let Err(error) = self.deps.files.delete(directory, &path).await {
                tracing::warn!("Could not remove expired podcast download {path}: {error}");
                continue;
            }
            let mut tx = self.deps.pool.begin().await?;
            sqlx::query("delete from media_file_stream_entity where media_file_entity_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("delete from media_file_entity where id = $1").bind(id).execute(&mut *tx).await?;
            tx.commit().await?;
            tracing::info!("Removed expired podcast download {path}");
        }
        Ok(())
    }
}

/// Every stored path a row names in this cache directory: artwork, downloaded podcast episodes,
/// game save snapshots, photo previews and extracted subtitles. One set, filled row by row.
pub async fn referenced_paths(pool: &PgPool, directory: &Directory) -> sqlx::Result<HashSet<String>> {
    let mut referenced = HashSet::new();
    let by_directory = [
        "select path from image_entity where directory_entity_id = $1 and path is not null",
        "select path from media_file_entity where directory_entity_id = $1",
        "select stored_path from game_save_entity where cache_directory_entity_id = $1",
        "select preview_path from photo_asset_entity where preview_directory_entity_id = $1 and preview_path is not null",
    ];
    for query in by_directory {
        let mut rows = sqlx::query_scalar::<_, String>(query).bind(directory.id).fetch(pool);
        while let Some(path) = rows.try_next().await? {
            referenced.insert(path);
        }
    }
    referenced.insert(path_strings::join(&directory.path, LUDUSAVI_MANIFEST));
    // A stream's path (an extracted subtitle) carries no directory: the ones below this
    // directory's path are its own.
    let mut rows = sqlx::query_scalar::<_, String>(
        "select path from media_file_stream_entity where path is not null and starts_with(path, $1)",
    )
    .bind(&directory.path)
    .fetch(pool);
    while let Some(path) = rows.try_next().await? {
        referenced.insert(path);
    }
    Ok(referenced)
}
