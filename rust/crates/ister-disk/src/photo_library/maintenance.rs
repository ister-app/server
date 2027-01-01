//! The background chores of photo libraries:
//!
//! - **Purge**: the only place a photo's file is ever deleted. A trashed photo is just a marked
//!   row; this run removes the file once the retention is over or the user emptied the trash.
//!   It runs on every node, each for the directories it can write (a LOCAL file can only be
//!   removed where it lives).
//! - **Upload cleanup**: uploads nobody is sending bytes to any more.
//! - **Rescan**, optional (`app.ister.photos.scan-interval`): picks up photos that were copied
//!   into the library from outside. Claimed once per cluster.
//! - **Place backfill**: photos with coordinates the geocoder never answered for. Once a day,
//!   claimed once per cluster.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ister_db::rows::{Directory, PhotoAsset, PhotoUpload};
use ister_domain::jobs;
use ister_storage::Staged;
use ister_storage::directories;
use ister_wire::EventType;
use ister_wire::messages::{NewDirectoriesScanRequestedData, PhotoPlaceLookupData};
use uuid::Uuid;

use super::tools::PhotoSettings;
use crate::deps::DiskDeps;
use crate::events::Events;
use crate::store;

pub const PURGE_BATCH: usize = 200;
/// A file that will not delete stays for the next run; this bounds how often one run goes round.
const MAX_PURGE_ROUNDS: usize = 50;
const PLACE_BACKFILL_LIMIT: i64 = 20_000;
const PLACE_BACKFILL_INTERVAL: Duration = Duration::from_secs(24 * 3600);
/// The rescan claim is a database write; asking once a minute at most is plenty for an interval of hours.
const SCAN_CHECK_INTERVAL: Duration = Duration::from_secs(60);

/// What one purge run did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PurgeOutcome {
    /// Photos whose file and rows are gone.
    pub purged: usize,
    /// How many batches were asked for.
    pub rounds: usize,
}

pub struct PhotoMaintenance {
    deps: DiskDeps,
    settings: PhotoSettings,
    last_scan_check: Mutex<Option<Instant>>,
}

impl PhotoMaintenance {
    pub fn new(deps: DiskDeps, settings: PhotoSettings) -> Self {
        Self { deps, settings, last_scan_check: Mutex::new(None) }
    }

    /// One turn of every chore. A failing purge or upload cleanup does not keep the others from running.
    pub async fn run(&self) -> anyhow::Result<()> {
        let directories = directories::find_library_directories_by_library_type(&self.deps.pool, "PHOTO").await?;
        if directories.is_empty() {
            return Ok(());
        }
        let mut writable = Vec::new();
        for directory in &directories {
            if self.deps.write_stores.can_write(directory).await? {
                writable.push(directory.clone());
            }
        }
        if let Err(error) = self.purge(&writable).await {
            tracing::warn!("Photo trash purge failed: {error:#}");
        }
        match self.expire_idle_uploads().await {
            Ok(0) => {}
            Ok(expired) => tracing::info!("Dropped {expired} idle photo upload(s)"),
            Err(error) => tracing::warn!("Photo upload cleanup failed: {error:#}"),
        }
        self.rescan_if_due(&directories).await?;
        self.backfill_places().await
    }

    /// Deletes what is due in the trash of the given directories, which this node must be able
    /// to write: emptied trash, and trash older than the retention.
    pub async fn purge(&self, writable: &[Directory]) -> anyhow::Result<PurgeOutcome> {
        let mut outcome = PurgeOutcome::default();
        if writable.is_empty() {
            return Ok(outcome);
        }
        let directory_ids: Vec<Uuid> = writable.iter().map(|directory| directory.id).collect();
        let cutoff = Utc::now() - self.settings.trash_retention;
        // Batches until nothing is due; a round that gets nowhere ends the run.
        while outcome.rounds < MAX_PURGE_ROUNDS {
            outcome.rounds += 1;
            let due = find_purgeable(&self.deps, &directory_ids, cutoff).await?;
            let before = outcome.purged;
            for asset in &due {
                let Some(directory) = writable.iter().find(|directory| directory.id == asset.directory_entity_id)
                else {
                    continue;
                };
                if self.purge_one(directory, asset).await? {
                    outcome.purged += 1;
                }
            }
            if due.len() < PURGE_BATCH || outcome.purged == before {
                break;
            }
        }
        if outcome.purged > 0 {
            tracing::info!("Purged {} photo(s) from the trash", outcome.purged);
        }
        Ok(outcome)
    }

    /// Deletes the file, its live-photo clip, the previews and the rows. False when a file would not go.
    async fn purge_one(&self, directory: &Directory, asset: &PhotoAsset) -> sqlx::Result<bool> {
        let clips: Vec<PhotoAsset> = sqlx::query_as(ister_db::sql(format!(
            "select {} from photo_asset_entity where live_parent_id = $1",
            PhotoAsset::COLUMNS
        )))
        .bind(asset.id)
        .fetch_all(&self.deps.pool)
        .await?;
        for photo in clips.iter().chain([asset]) {
            if let Err(error) = self.deps.files.delete(directory, &photo.path).await {
                tracing::warn!("Cannot delete trashed photo {}: {error}", asset.path);
                return Ok(false);
            }
            self.delete_preview(photo).await;
        }
        let mut tx = self.deps.pool.begin().await?;
        for photo in clips.iter().chain([asset]) {
            // The media file of a video goes with its photo, but its streams hang on the media
            // file without a cascade.
            sqlx::query(
                "delete from media_file_stream_entity where media_file_entity_id in
                   (select id from media_file_entity where photo_asset_entity_id = $1)",
            )
            .bind(photo.id)
            .execute(&mut *tx)
            .await?;
            sqlx::query("delete from media_file_entity where photo_asset_entity_id = $1")
                .bind(photo.id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("delete from photo_asset_entity where id = $1").bind(photo.id).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    /// A preview that cannot be removed does not keep the photo: the cache cleanup takes an
    /// unreferenced preview anyway.
    async fn delete_preview(&self, asset: &PhotoAsset) {
        let (Some(preview_path), Some(cache_id)) = (&asset.preview_path, asset.preview_directory_entity_id) else {
            return;
        };
        let deleted = async {
            let Some(cache) = store::find_directory(&self.deps.pool, cache_id).await? else { return Ok(()) };
            self.deps.cache.store_for(cache)?.delete(preview_path).await?;
            anyhow::Ok(())
        };
        if let Err(error) = deleted.await {
            tracing::debug!("Cannot delete preview {preview_path}: {error}");
        }
    }

    /// Drops the uploads that received nothing for the idle timeout, staged bytes included;
    /// returns how many. Uploads into a directory another node has to write are that node's to clean.
    pub async fn expire_idle_uploads(&self) -> anyhow::Result<usize> {
        let cutoff = Utc::now() - self.settings.upload_idle_timeout;
        let idle: Vec<PhotoUpload> = sqlx::query_as(ister_db::sql(format!(
            "select {} from photo_upload_entity where status = 'ACTIVE' and date_updated < $1",
            PhotoUpload::COLUMNS
        )))
        .bind(cutoff)
        .fetch_all(&self.deps.pool)
        .await?;
        let mut expired = 0;
        for upload in idle {
            let Some(directory) = store::find_directory(&self.deps.pool, upload.directory_entity_id).await? else {
                continue;
            };
            if !self.deps.write_stores.can_write(&directory).await? {
                continue;
            }
            // The upload is marked even when its staged bytes will not go.
            if let Err(error) = self.discard_staged(&directory, &upload).await {
                tracing::warn!("Cannot remove staged bytes of photo upload {}: {error}", upload.id);
            }
            sqlx::query("update photo_upload_entity set status = 'ABORTED', date_updated = $2 where id = $1")
                .bind(upload.id)
                .bind(Utc::now())
                .execute(&self.deps.pool)
                .await?;
            expired += 1;
        }
        Ok(expired)
    }

    async fn discard_staged(&self, directory: &Directory, upload: &PhotoUpload) -> ister_storage::Result<()> {
        let store = self.deps.write_stores.store_for(directory).await?;
        // An upload is a session of one file, both named by the upload's id.
        let staged = Staged {
            session_id: upload.id,
            file_id: upload.id,
            target_path: upload.target_path.clone(),
            upload_id: upload.s3_upload_id.clone(),
        };
        store.abort(&staged).await?;
        store.abort_session(upload.id).await
    }

    /// Queues a scan of every photo directory, also those another node owns (the event is routed
    /// to that node's queue), when the interval is over and no other node did so.
    async fn rescan_if_due(&self, directories: &[Directory]) -> anyhow::Result<()> {
        let interval = self.settings.scan_interval;
        if interval.is_zero() {
            return Ok(());
        }
        {
            let mut last_check = self.last_scan_check.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if last_check.is_some_and(|at| at.elapsed() < SCAN_CHECK_INTERVAL) {
                return Ok(());
            }
            *last_check = Some(Instant::now());
        }
        if !jobs::claim(&self.deps.pool, "photo-rescan", interval).await? {
            return Ok(());
        }
        let mut events = Events::new();
        for directory in directories {
            let request = NewDirectoriesScanRequestedData {
                event_type: Some(EventType::NewDirectoriesScanRequest),
                directory_entity_uuid: Some(directory.id),
                ..Default::default()
            };
            events.push_scoped(EventType::NewDirectoriesScanRequest, &directory.name, &request);
        }
        self.deps.publisher.publish(events).await?;
        tracing::info!("Queued the periodic rescan of {} photo director(y/ies)", directories.len());
        Ok(())
    }

    /// Photos with coordinates that were never looked up: the geocoder was configured after they
    /// were scanned, or it was down.
    async fn backfill_places(&self) -> anyhow::Result<()> {
        if !self.settings.geocoder_enabled
            || !jobs::claim(&self.deps.pool, "photo-place-backfill", PLACE_BACKFILL_INTERVAL).await?
        {
            return Ok(());
        }
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "select id from photo_asset_entity where latitude is not null and place_lookup_at is null
             order by id limit $1",
        )
        .bind(PLACE_BACKFILL_LIMIT)
        .fetch_all(&self.deps.pool)
        .await?;
        if ids.is_empty() {
            return Ok(());
        }
        let mut events = Events::new();
        for id in &ids {
            let lookup = PhotoPlaceLookupData {
                event_type: Some(EventType::PhotoPlaceLookup),
                photo_asset_entity_uuid: Some(*id),
                ..Default::default()
            };
            events.push(EventType::PhotoPlaceLookup, &lookup);
        }
        self.deps.publisher.publish(events).await?;
        tracing::info!("Queued {} photo(s) for a place lookup", ids.len());
        Ok(())
    }
}

/// What a node's purge run deletes, one batch of it.
async fn find_purgeable(deps: &DiskDeps, directory_ids: &[Uuid], cutoff: DateTime<Utc>) -> sqlx::Result<Vec<PhotoAsset>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from photo_asset_entity
         where directory_entity_id = any($1) and trashed_at is not null
           and (purge_requested = true or trashed_at < $2)
         limit {PURGE_BATCH}",
        PhotoAsset::COLUMNS
    )))
    .bind(directory_ids)
    .bind(cutoff)
    .fetch_all(&deps.pool)
    .await
}
