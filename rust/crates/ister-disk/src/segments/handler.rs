//! Intro and credits detection for a season, one chunk of episodes per message.
//!
//! Fingerprinting a whole season in one go can outlast the broker's consumer timeout (30
//! minutes by default), which closes the channel and has the message delivered again, for
//! ever. So a message detects at most `app.ister.server.segment-detect.chunk-size` episodes and
//! is followed by a successor for the same season while episodes are pending, and by one last
//! sweep, because an episode that was analyzed while the chain held the season had its own
//! message dropped. The successor leaves only after the chunk is stored.

use std::sync::Arc;

use async_trait::async_trait;
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_wire::EventType;
use ister_wire::messages::DetectSegmentsData;

use super::chunk::SegmentDetectionChunkProcessor;
use super::pcm::{AudioPcmReader, PcmSource};
use crate::deps::DiskDeps;

pub struct DetectSegmentsHandler {
    deps: DiskDeps,
    processor: SegmentDetectionChunkProcessor,
    chunk_size: usize,
}

impl DetectSegmentsHandler {
    /// Decodes with the background FFmpeg: a detection decodes some 14 minutes of audio per
    /// episode and has to give way to playback and uploads.
    pub fn new(deps: DiskDeps) -> Self {
        let source = Arc::new(AudioPcmReader::new(&super::background_ffmpeg_dir(&deps)));
        Self::with_source(deps, source)
    }

    pub fn with_source(deps: DiskDeps, source: Arc<dyn PcmSource>) -> Self {
        let chunk_size = super::setting(&deps, "app.ister.server.segment-detect.chunk-size", 4);
        Self { processor: SegmentDetectionChunkProcessor::new(deps.clone(), source), deps, chunk_size }
    }

    pub fn with_chunk_size(mut self, chunk_size: usize) -> Self {
        self.chunk_size = chunk_size;
        self
    }
}

#[async_trait]
impl Handler for DetectSegmentsHandler {
    type Message = DetectSegmentsData;

    fn handles(&self) -> EventType {
        EventType::DetectSegments
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let season_id =
            message.season_entity_uuid.ok_or_else(|| HandlerError::permanent("a detection request without a season"))?;
        let directory_id = message
            .directory_entity_uuid
            .ok_or_else(|| HandlerError::permanent("a detection request without a directory"))?;
        let chunk = self.processor.process(season_id, directory_id, self.chunk_size).await?;
        if chunk.remaining == 0 && chunk.processed == 0 {
            return Ok(());
        }
        let Some(directory_name) = chunk.directory_name else {
            tracing::warn!(
                "Directory {directory_id} of season {season_id} is gone, not continuing segment detection"
            );
            return Ok(());
        };
        // Nothing remaining here is the last sweep: an episode whose analysis finished while
        // this chain held the season had its own message dropped, so look once more.
        tracing::debug!(
            "Segment detection chunk of {} done for season {season_id}, {} episode(s) remaining",
            chunk.processed,
            chunk.remaining
        );
        let successor = DetectSegmentsData {
            event_type: Some(EventType::DetectSegments),
            season_entity_uuid: Some(season_id),
            directory_entity_uuid: Some(directory_id),
            ..Default::default()
        };
        self.deps.publisher.send_scoped(EventType::DetectSegments, &directory_name, &successor).await?;
        Ok(())
    }
}
