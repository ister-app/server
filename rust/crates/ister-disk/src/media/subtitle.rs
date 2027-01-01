//! SUBTITLE_FILE_FOUND: a subtitle file next to an episode.

use async_trait::async_trait;
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_db::rows::MediaFile;
use ister_wire::EventType;
use ister_wire::messages::SubtitleFileFoundData;

use super::sidecar;
use crate::activity::Subject;
use crate::deps::DiskDeps;
use crate::events::Events;
use crate::scanner::PathObject;
use crate::types::DirType;
use crate::{path_strings, store, subtitle_path};

pub struct SubtitleFileFoundHandler {
    deps: DiskDeps,
}

impl SubtitleFileFoundHandler {
    pub fn new(deps: DiskDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl Handler for SubtitleFileFoundHandler {
    type Message = SubtitleFileFoundData;

    fn handles(&self) -> EventType {
        EventType::SubtitleFileFound
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let ctx = store::directory_context(&self.deps.pool, message.directory_entity_uuid).await?;
        let path = message.path.as_deref().ok_or_else(|| HandlerError::permanent("a subtitle without a path"))?;
        Subject::of_directory(&ctx).with_title(path_strings::file_name(path)).report();
        let parsed = PathObject::parse(path);
        if parsed.dir_type != DirType::Episode {
            return Ok(());
        }
        let mut events = Events::new();
        let mut tx = self.deps.pool.begin().await?;
        let episode = ister_domain::scanner::get_or_create_episode(
            &mut tx,
            events.domain(),
            ctx.library_id()?,
            parsed.name.as_deref().unwrap_or_default(),
            parsed.year,
            parsed.season,
            parsed.episode,
        )
        .await?;
        // Only the media files that are already there: one that is scanned later links this
        // subtitle itself when its analysis is stored.
        let media_files: Vec<MediaFile> = sqlx::query_as(ister_db::sql(format!(
            "select {} from media_file_entity where episode_entity_id = $1 and directory_entity_id = $2 order by id",
            MediaFile::COLUMNS
        )))
        .bind(episode.id)
        .bind(ctx.directory.id)
        .fetch_all(&mut *tx)
        .await?;
        for media_file in &media_files {
            if subtitle_path::media_file_and_subtitle_file_belong_together(&media_file.path, path) {
                sidecar::link(&mut tx, ctx.directory.id, media_file, path).await?;
            }
        }
        tx.commit().await?;
        self.deps.publisher.publish(events).await?;
        Ok(())
    }
}
