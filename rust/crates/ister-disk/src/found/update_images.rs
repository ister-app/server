//! UPDATE_IMAGES_REQUESTED: the blur-hashes that are missing, for the one image a message names
//! (what IMAGE_FOUND asks for each image) or else for a whole directory, one chunk per message.
//!
//! A chunk that came back full has a successor, a message with a cursor behind the last image of
//! the chunk; an empty or short chunk ends the chain. The successor is only published once the
//! chunk is committed: a successor that is out while the commit fails would move the cursor past
//! images that were never saved.

use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use ister_config::{Config, ConfigError};
use ister_core::messaging::Handler;
use ister_core::{HandlerError, activity};
use ister_db::rows::Directory;
use ister_wire::EventType;
use ister_wire::messages::UpdateImagesRequestedData;
use uuid::Uuid;

use super::{FileTimes, file_times};
use crate::blurhash;
use crate::deps::DiskDeps;
use crate::store;

/// A blur-hash describes a few gradients; hashing a poster at full size is wasted work.
pub const ENCODE_MAX_SIDE: u32 = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlurHashSettings {
    /// `app.ister.server.blur-hash.chunk-size`: images per message of a sweep.
    pub chunk_size: i64,
    /// `app.ister.server.blur-hash.chunk-seconds`: how long one chunk may take. RabbitMQ closes
    /// the channel of a delivery that takes longer than its consumer timeout (30 minutes by
    /// default), after which the chunk is delivered again and starts over: a slow chunk would
    /// loop for ever. A chunk that runs out of time is saved as far as it got.
    pub chunk_budget: Duration,
}

impl Default for BlurHashSettings {
    fn default() -> Self {
        Self { chunk_size: 500, chunk_budget: Duration::from_secs(120) }
    }
}

impl BlurHashSettings {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let defaults = Self::default();
        let seconds: u64 = config.parse_or(
            "app.ister.server.blur-hash.chunk-seconds",
            "number",
            defaults.chunk_budget.as_secs(),
        )?;
        Ok(Self {
            chunk_size: config.parse_or("app.ister.server.blur-hash.chunk-size", "number", defaults.chunk_size)?,
            chunk_budget: Duration::from_secs(seconds),
        })
    }
}

/// A processed chunk. `last_id` is the id of its last image in the order of the sweep and is the
/// next cursor, also when that image could not be hashed: that is what makes a sweep end.
/// `exhausted` says the directory has no images left behind this chunk; a chunk that was cut
/// short by the time budget never is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunk {
    pub size: usize,
    pub last_id: Option<Uuid>,
    pub exhausted: bool,
}

impl Chunk {
    pub fn is_empty(&self) -> bool {
        self.size == 0
    }
}

/// An image whose hash was computed, with the times of its file.
struct Hashed {
    id: Uuid,
    blur_hash: String,
    times: FileTimes,
}

/// Computes the blur-hashes of images and saves them.
#[derive(Clone)]
pub struct BlurHashChunks {
    deps: DiskDeps,
    chunk_budget: Duration,
}

impl BlurHashChunks {
    pub fn new(deps: DiskDeps, chunk_budget: Duration) -> Self {
        Self { deps, chunk_budget }
    }

    /// The next `chunk_size` images of the directory without a hash, behind `after_id`.
    pub async fn process(
        &self,
        directory_id: Uuid,
        after_id: Option<Uuid>,
        chunk_size: i64,
    ) -> Result<Chunk, HandlerError> {
        let images: Vec<(Uuid, String)> = match after_id {
            Some(cursor) => {
                sqlx::query_as(
                    "select id, path from image_entity
                     where directory_entity_id = $1 and blur_hash is null and id > $2 order by id limit $3",
                )
                .bind(directory_id)
                .bind(cursor)
                .bind(chunk_size)
                .fetch_all(&self.deps.pool)
                .await?
            }
            None => {
                sqlx::query_as(
                    "select id, path from image_entity
                     where directory_entity_id = $1 and blur_hash is null order by id limit $2",
                )
                .bind(directory_id)
                .bind(chunk_size)
                .fetch_all(&self.deps.pool)
                .await?
            }
        };
        if images.is_empty() {
            return Ok(Chunk { size: 0, last_id: None, exhausted: true });
        }
        let directory = store::find_directory(&self.deps.pool, directory_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Directory {directory_id} does not exist"))?;

        // No transaction is open while the images are decoded: a chunk takes minutes.
        let deadline = Instant::now() + self.chunk_budget;
        let mut hashed = Vec::new();
        let mut processed = 0;
        for (id, path) in &images {
            if let Some(done) = self.hash(&directory, *id, path).await {
                hashed.push(done);
            }
            processed += 1;
            if processed < images.len() && Instant::now() >= deadline {
                tracing::info!(
                    "Blur-hash chunk time budget of {}s spent after {processed} of {} images; continuing in the next chunk",
                    self.chunk_budget.as_secs(),
                    images.len()
                );
                break;
            }
        }
        self.save(&hashed).await?;
        let exhausted = processed == images.len() && (images.len() as i64) < chunk_size;
        Ok(Chunk { size: processed, last_id: Some(images[processed - 1].0), exhausted })
    }

    /// Hashes one image. A row that is gone again, or that a sweep hashed in the meantime, is
    /// left alone.
    pub async fn process_one(&self, image_id: Uuid) -> Result<(), HandlerError> {
        let image: Option<(Uuid, String, Option<String>)> =
            sqlx::query_as("select directory_entity_id, path, blur_hash from image_entity where id = $1")
                .bind(image_id)
                .fetch_optional(&self.deps.pool)
                .await?;
        let Some((directory_id, path, None)) = image else { return Ok(()) };
        let Some(directory) = store::find_directory(&self.deps.pool, directory_id).await? else { return Ok(()) };
        if let Some(done) = self.hash(&directory, image_id, &path).await {
            self.save(&[done]).await?;
        }
        Ok(())
    }

    /// The hash of one image, or nothing: a corrupt file, a colour space the decoder refuses or
    /// a file that is gone must not fail the images around it. Such an image keeps its empty
    /// hash and the cursor moves past it.
    async fn hash(&self, directory: &Directory, id: Uuid, path: &str) -> Option<Hashed> {
        let outcome: anyhow::Result<Hashed> = async {
            let local = self.deps.local_copy.of(directory, path).await?;
            let file = local.path().to_path_buf();
            let blur_hash =
                tokio::task::spawn_blocking(move || blurhash::of_file(&file, Some(ENCODE_MAX_SIDE))).await??;
            drop(local);
            let times = file_times(&self.deps.files, directory, path)
                .await?
                .ok_or_else(|| anyhow::anyhow!("the file is not there"))?;
            Ok(Hashed { id, blur_hash, times })
        }
        .await;
        match outcome {
            Ok(done) => {
                tracing::debug!("Updated blur-hash for {path}");
                Some(done)
            }
            Err(e) => {
                tracing::error!("Unable to process image {path}: {e}");
                None
            }
        }
    }

    async fn save(&self, hashed: &[Hashed]) -> Result<(), HandlerError> {
        if hashed.is_empty() {
            return Ok(());
        }
        let mut tx = self.deps.pool.begin().await?;
        let now = Utc::now();
        for image in hashed {
            sqlx::query(
                "update image_entity
                 set blur_hash = $2, file_last_modified_time = $3, file_creation_time = $4, date_updated = $5
                 where id = $1",
            )
            .bind(image.id)
            .bind(&image.blur_hash)
            .bind(image.times.last_modified)
            .bind(image.times.created)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

pub struct UpdateImagesRequestedHandler {
    deps: DiskDeps,
    chunks: BlurHashChunks,
    chunk_size: i64,
}

impl UpdateImagesRequestedHandler {
    pub fn new(deps: DiskDeps, settings: BlurHashSettings) -> Self {
        let chunks = BlurHashChunks::new(deps.clone(), settings.chunk_budget);
        Self { deps, chunks, chunk_size: settings.chunk_size }
    }
}

#[async_trait]
impl Handler for UpdateImagesRequestedHandler {
    type Message = UpdateImagesRequestedData;

    fn handles(&self) -> EventType {
        EventType::UpdateImagesRequested
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        if let Some(name) = &message.directory_name {
            activity::subject(name.clone());
            activity::directory(Some(name), None);
        }
        if let Some(image_id) = message.image_id {
            return self.chunks.process_one(image_id).await;
        }
        let directory_id = message
            .directory_entity_id
            .ok_or_else(|| HandlerError::permanent("a blur-hash sweep without a directory"))?;
        let directory_name = message
            .directory_name
            .as_deref()
            .ok_or_else(|| HandlerError::permanent("a blur-hash sweep without the name of its directory"))?;
        let chunk = self.chunks.process(directory_id, message.after_id, self.chunk_size).await?;
        if chunk.exhausted {
            tracing::info!("Blur-hash sweep finished for directory {directory_name}");
            return Ok(());
        }
        tracing::debug!(
            "Blur-hash chunk of {} done for directory {directory_name}, continuing after {:?}",
            chunk.size,
            chunk.last_id
        );
        let successor = UpdateImagesRequestedData {
            event_type: Some(EventType::UpdateImagesRequested),
            directory_entity_id: Some(directory_id),
            directory_name: Some(directory_name.to_string()),
            after_id: chunk.last_id,
            ..Default::default()
        };
        self.deps.publisher.send_scoped(EventType::UpdateImagesRequested, directory_name, &successor).await?;
        Ok(())
    }
}
