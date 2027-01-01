//! ANALYZE_DATA, the part of it that is about files: an episode's or movie's files in one
//! directory are read again from scratch.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::Utc;
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_db::rows::MediaFile;
use ister_storage::{SharedStorageProperties, TmpStoreProvider};
use ister_wire::EventType;
use ister_wire::messages::{AnalyzeData, MediaFileFoundData, NfoFileFoundData};
use uuid::Uuid;

use crate::activity::Subject;
use crate::deps::DiskDeps;
use crate::events::Events;
use crate::store;

pub struct AnalyzeDataHandler {
    deps: DiskDeps,
    tmp_stores: TmpStoreProvider,
}

impl AnalyzeDataHandler {
    /// With the cluster-shared tmp store of the configuration (`app.ister.server.tmp-s3-connection`).
    pub fn new(deps: DiskDeps) -> anyhow::Result<Self> {
        let properties = SharedStorageProperties::from_config(&deps.config)?;
        let tmp_stores = TmpStoreProvider::new(&properties, &deps.registry)?;
        Ok(Self::with_tmp_stores(deps, tmp_stores))
    }

    pub fn with_tmp_stores(deps: DiskDeps, tmp_stores: TmpStoreProvider) -> Self {
        Self { deps, tmp_stores }
    }

    /// Throws away what was transcoded of the file, here and in the shared tmp store: its
    /// streams are read again, so the playlists and segments may no longer fit.
    async fn delete_hls_cache(&self, tmp_dir: &Path, media_file_id: Uuid) {
        let dir = tmp_dir.join(media_file_id.to_string());
        match tokio::fs::remove_dir_all(&dir).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => tracing::warn!("Could not delete HLS cache for {media_file_id}: {error}"),
        }
        if let Some(shared) = self.tmp_stores.shared()
            && let Err(error) = shared.delete_all(media_file_id).await
        {
            tracing::warn!("Could not delete shared HLS cache for {media_file_id}: {error}");
        }
    }
}

#[async_trait]
impl Handler for AnalyzeDataHandler {
    type Message = AnalyzeData;

    fn handles(&self) -> EventType {
        EventType::AnalyzeData
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let pool = &self.deps.pool;
        let ctx = store::directory_context(pool, message.directory_id).await?;
        Subject::of_directory_job(&ctx).report();
        let tmp_dir =
            PathBuf::from(self.deps.config.string("app.ister.server.tmp-dir").map_err(HandlerError::permanent)?);

        let (owner_column, owner_id, files) = if let Some(episode_id) = message.episode_id {
            require(pool, "episode_entity", episode_id).await?;
            // Not only the files that point at the episode: an episode that is not the first of
            // a file with several only reaches its file through the link table.
            let mut conn = pool.acquire().await?;
            let files = ister_domain::media_files::files_for_episode(&mut conn, episode_id).await?;
            ("episode_entity_id", episode_id, files)
        } else {
            let movie_id =
                message.movie_id.ok_or_else(|| HandlerError::permanent("nothing to analyze: no episode, no movie"))?;
            require(pool, "movie_entity", movie_id).await?;
            let files: Vec<MediaFile> = sqlx::query_as(ister_db::sql(format!(
                "select {} from media_file_entity where movie_entity_id = $1 order by id",
                MediaFile::COLUMNS
            )))
            .bind(movie_id)
            .fetch_all(pool)
            .await?;
            ("movie_entity_id", movie_id, files)
        };
        let local_files: Vec<MediaFile> =
            files.into_iter().filter(|file| file.directory_entity_id == ctx.directory.id).collect();
        for file in &local_files {
            self.delete_hls_cache(&tmp_dir, file.id).await;
        }

        let mut events = Events::new();
        let mut tx = pool.begin().await?;
        for file in &local_files {
            sqlx::query("delete from media_file_stream_entity where media_file_entity_id = $1")
                .bind(file.id)
                .execute(&mut *tx)
                .await?;
            // Intro and credits are looked for again by the analysis this asks for; an empty
            // version is what makes the detector take the file as still to do.
            sqlx::query("delete from media_file_segment_entity where media_file_entity_id = $1")
                .bind(file.id)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "update media_file_entity set segment_detector_version = null, date_updated = $2
                 where id = $1 and segment_detector_version is not null",
            )
            .bind(file.id)
            .bind(Utc::now())
            .execute(&mut *tx)
            .await?;
            let episodes: Vec<Uuid> = sqlx::query_scalar(
                "select episode_entity_id from media_file_episode_entity
                 where media_file_entity_id = $1 order by part_number",
            )
            .bind(file.id)
            .fetch_all(&mut *tx)
            .await?;
            let data = MediaFileFoundData {
                event_type: Some(EventType::MediaFileFound),
                directory_entity_uuid: Some(ctx.directory.id),
                path: Some(file.path.clone()),
                // The event carries the first episode of the file, which for a file with several
                // is not necessarily the one that is analyzed again.
                episode_entity_uuid: episodes.first().copied().or(message.episode_id),
                episode_entity_uui_ds: (!episodes.is_empty()).then_some(episodes),
                movie_entity_uuid: message.movie_id,
                ..Default::default()
            };
            events.push_scoped(EventType::MediaFileFound, &ctx.directory.name, &data);
        }
        // The nfo files the texts of the episode or movie came from are read again as well.
        // Sidecar subtitles need no event of their own: the analysis asked for above links
        // them again when it is stored.
        let nfo_paths: Vec<String> = sqlx::query_scalar(ister_db::sql(format!(
            "select f.path from metadata_entity m
             join lateral (select o.path from other_path_file_entity o
                           where o.metadata_entity_id = m.id order by o.id limit 1) f on true
             where m.{owner_column} = $1
             order by m.date_created, m.id"
        )))
        .bind(owner_id)
        .fetch_all(&mut *tx)
        .await?;
        for path in nfo_paths {
            let data = NfoFileFoundData {
                event_type: Some(EventType::NfoFileFound),
                directory_entity_uuid: Some(ctx.directory.id),
                path: Some(path),
                ..Default::default()
            };
            events.push_scoped(EventType::NfoFileFound, &ctx.directory.name, &data);
        }
        tx.commit().await?;
        self.deps.publisher.publish(events).await?;
        Ok(())
    }
}

/// Fails when the row a message names is not there.
async fn require(pool: &sqlx::PgPool, table: &'static str, id: Uuid) -> Result<(), HandlerError> {
    let found: bool = sqlx::query_scalar(ister_db::sql(format!("select exists (select 1 from {table} where id = $1)")))
        .bind(id)
        .fetch_one(pool)
        .await?;
    if found { Ok(()) } else { Err(anyhow::anyhow!("{table} {id} does not exist").into()) }
}
