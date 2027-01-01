//! IMAGE_FOUND: the row of an image file, with the times of the file.
//!
//! The blur-hash is not computed here. Decoding an image is the expensive part, and a scan or a
//! metadata refresh queues tens of thousands of images: the row is written at once and the hash
//! of this one image is asked for on the queue of the blur-hash sweep, where it does not hold up
//! the images behind it.

use async_trait::async_trait;
use chrono::Utc;
use ister_core::messaging::Handler;
use ister_core::{HandlerError, activity};
use ister_db::rows::Image;
use ister_wire::EventType;
use ister_wire::messages::{ImageFoundData, UpdateImagesRequestedData};

use super::file_times;
use crate::deps::DiskDeps;
use crate::events::Events;
use crate::path_strings;
use crate::store::{self, NewImage, metadata_source_of};
use crate::types::ImageType;

pub struct ImageFoundHandler {
    deps: DiskDeps,
}

impl ImageFoundHandler {
    pub fn new(deps: DiskDeps) -> Self {
        Self { deps }
    }
}

fn image_type(wire: ister_wire::enums::ImageType) -> ImageType {
    match wire {
        ister_wire::enums::ImageType::Cover => ImageType::Cover,
        ister_wire::enums::ImageType::Background => ImageType::Background,
        ister_wire::enums::ImageType::Icon => ImageType::Icon,
        ister_wire::enums::ImageType::Unknown => ImageType::Unknown,
    }
}

/// Whether the message says anything the row does not already hold.
fn differs(row: &Image, message: &ImageFoundData, times: &super::FileTimes) -> bool {
    row.file_last_modified_time != times.last_modified
        || row.file_creation_time != times.created
        || row.show_entity_id != message.show_entity_id
        || row.movie_entity_id != message.movie_entity_id
        || row.episode_entity_id != message.episode_entity_id
        || row.season_entity_id != message.season_entity_id
        || row.person_entity_id != message.person_entity_id
        || row.album_entity_id != message.album_entity_id
        || row.book_entity_id != message.book_entity_id
        || row.series_entity_id != message.series_entity_id
        || row.podcast_entity_id != message.podcast_entity_id
        || row.game_entity_id != message.game_entity_id
}

#[async_trait]
impl Handler for ImageFoundHandler {
    type Message = ImageFoundData;

    fn handles(&self) -> EventType {
        EventType::ImageFound
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let path = message.path.as_deref().ok_or_else(|| HandlerError::permanent("an image without a path"))?;
        activity::subject(path_strings::file_name(path));
        let directory_id =
            message.directory_entity_id.ok_or_else(|| HandlerError::permanent("an image without a directory"))?;
        let directory = store::find_directory(&self.deps.pool, directory_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Directory {directory_id} does not exist"))?;
        let times = file_times(&self.deps.files, &directory, path)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to process image at {path}: {e}"))?
            .ok_or_else(|| anyhow::anyhow!("Failed to process image at {path}: the file is not there"))?;

        let mut events = Events::new();
        let mut tx = self.deps.pool.begin().await?;
        let row = match store::find_image(&mut tx, directory_id, path).await? {
            Some(row) => {
                if differs(&row, &message, &times) {
                    sqlx::query(
                        "update image_entity
                         set file_last_modified_time = $2, file_creation_time = $3, show_entity_id = $4,
                             movie_entity_id = $5, episode_entity_id = $6, season_entity_id = $7,
                             person_entity_id = $8, album_entity_id = $9, book_entity_id = $10,
                             series_entity_id = $11, podcast_entity_id = $12, game_entity_id = $13,
                             source = coalesce(source, $14), date_updated = $15
                         where id = $1",
                    )
                    .bind(row.id)
                    .bind(times.last_modified)
                    .bind(times.created)
                    .bind(message.show_entity_id)
                    .bind(message.movie_entity_id)
                    .bind(message.episode_entity_id)
                    .bind(message.season_entity_id)
                    .bind(message.person_entity_id)
                    .bind(message.album_entity_id)
                    .bind(message.book_entity_id)
                    .bind(message.series_entity_id)
                    .bind(message.podcast_entity_id)
                    .bind(message.game_entity_id)
                    .bind(row.source_uri.as_deref().and_then(metadata_source_of))
                    .bind(Utc::now())
                    .execute(&mut *tx)
                    .await?;
                }
                row
            }
            None => {
                let new = NewImage {
                    directory_id,
                    path,
                    image_type: message.image_type.map(image_type),
                    source_uri: message.source_uri.as_deref(),
                    file_creation_time: times.created,
                    file_last_modified_time: times.last_modified,
                    movie_id: message.movie_entity_id,
                    show_id: message.show_entity_id,
                    season_id: message.season_entity_id,
                    episode_id: message.episode_entity_id,
                    person_id: message.person_entity_id,
                    album_id: message.album_entity_id,
                    book_id: message.book_entity_id,
                    series_id: message.series_entity_id,
                    game_id: message.game_entity_id,
                    podcast_id: message.podcast_entity_id,
                    ..NewImage::default()
                };
                store::insert_image(&mut tx, &new).await?
            }
        };
        if row.blur_hash.is_none() {
            let request = UpdateImagesRequestedData {
                event_type: Some(EventType::UpdateImagesRequested),
                directory_entity_id: Some(directory.id),
                directory_name: Some(directory.name.clone()),
                image_id: Some(row.id),
                ..Default::default()
            };
            events.push_scoped(EventType::UpdateImagesRequested, &directory.name, &request);
        }
        tx.commit().await?;
        self.deps.publisher.publish(events).await?;
        Ok(())
    }
}
