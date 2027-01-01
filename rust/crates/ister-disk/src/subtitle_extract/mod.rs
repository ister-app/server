//! Taking the text subtitles out of a video file.

pub mod extractor;
pub mod processor;

use async_trait::async_trait;
use ister_core::HandlerError;
use ister_core::messaging::{Handler, Listener};
use ister_core::queues::HelperJob;
use ister_core::schedule::Scheduler;
use ister_wire::EventType;
use ister_wire::messages::SubtitleExtractRequestedData;

pub use extractor::{ExtractedSubtitle, Extraction, SubtitleExtractor};
pub use processor::SubtitleExtractionProcessor;

use crate::deps::DiskDeps;

/// One embedded subtitle stream to one SRT in the cache directory of the node that serves the
/// file. The queue is that of the directory, and a node that lists the directory as one it
/// helps with consumes it too and does the extraction for the owner. The extraction runs for
/// minutes and holds no database connection meanwhile.
pub struct SubtitleExtractRequestedHandler {
    processor: SubtitleExtractionProcessor,
}

impl SubtitleExtractRequestedHandler {
    pub fn new(deps: DiskDeps) -> Self {
        Self { processor: SubtitleExtractionProcessor::new(deps) }
    }

    pub fn with_processor(processor: SubtitleExtractionProcessor) -> Self {
        Self { processor }
    }
}

#[async_trait]
impl Handler for SubtitleExtractRequestedHandler {
    type Message = SubtitleExtractRequestedData;

    fn handles(&self) -> EventType {
        EventType::SubtitleExtractRequested
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let media_file_id = message
            .media_file_entity_uuid
            .ok_or_else(|| HandlerError::permanent("a subtitle extraction request without a media file"))?;
        let stream_id = message
            .subtitle_stream_entity_uuid
            .ok_or_else(|| HandlerError::permanent("a subtitle extraction request without a stream"))?;
        self.processor.process(media_file_id, stream_id).await
    }
}

/// The consumers of this module, on the queues of this node: its own directories, and those of
/// the nodes it helps with subtitles.
pub fn listeners(deps: &DiskDeps) -> Vec<Listener> {
    let queues = EventType::SubtitleExtractRequested
        .queue_base()
        .map(|base| deps.queue_names.queues_for(base, HelperJob::Subtitles))
        .unwrap_or_default();
    let concurrency = crate::segments::setting(deps, "app.ister.helper.concurrency", deps.concurrency);
    vec![Listener::new(SubtitleExtractRequestedHandler::new(deps.clone()), queues, concurrency)]
}

/// The jobs of this module that run on a clock: none.
pub fn schedule(_deps: &DiskDeps, _scheduler: &mut Scheduler) -> Result<(), String> {
    Ok(())
}
