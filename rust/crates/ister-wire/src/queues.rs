//! Queue base names (`MessageQueue` in the Java server). A directory- or node-scoped queue is
//! the base name plus `.<suffix>`.

use crate::enums::EventType;

impl EventType {
    /// `None` for the event types that are no longer published.
    pub fn queue_base(self) -> Option<&'static str> {
        Some(match self {
            EventType::NewDirectoriesScanRequest => "app.ister.server.NewDirectoriesScanRequested",
            EventType::MetadataBackfillRequested => "app.ister.server.MetadataBackfillRequested",
            EventType::FileScanRequested => "app.ister.server.FileScanRequested",
            EventType::ShowFound => "app.ister.server.ShowFound",
            EventType::EpisodeFound => "app.ister.server.EpisodeFound",
            EventType::MediaFileFound => "app.ister.server.MediaFileFound",
            EventType::MovieFound => "app.ister.server.MovieFound",
            EventType::NfoFileFound => "app.ister.server.NfoFileFound",
            EventType::SubtitleFileFound => "app.ister.server.SubtitleFileFound",
            EventType::ImageFound => "app.ister.server.ImageFound",
            EventType::UpdateImagesRequested => "app.ister.server.UpdateImagesRequested",
            EventType::AnalyzeData => "app.ister.server.AnalyzeData",
            EventType::TranscodeRequested => "app.ister.server.TranscodeRequested",
            EventType::TranscodePassRequested => "app.ister.server.TranscodePassRequested",
            EventType::PreTranscodeRecentlyWatched => "app.ister.server.PreTranscodeRecentlyWatched",
            EventType::PersonFound => "app.ister.server.PersonFound",
            EventType::AlbumFound => "app.ister.server.AlbumFound",
            EventType::AudioFileFound => "app.ister.server.AudioFileFound",
            EventType::BookFound => "app.ister.server.BookFound",
            EventType::EpubFileFound => "app.ister.server.EpubFileFound",
            EventType::ComicFileFound => "app.ister.server.ComicFileFound",
            EventType::ComicSeriesFound => "app.ister.server.ComicSeriesFound",
            EventType::PodcastRefreshRequested => "app.ister.server.PodcastRefreshRequested",
            EventType::PodcastEpisodeDownloadRequested => "app.ister.server.PodcastEpisodeDownloadRequested",
            EventType::ContinueWatchingRebuildRequested => "app.ister.server.ContinueWatchingRebuildRequested",
            EventType::DetectSegments => "app.ister.server.DetectSegments",
            EventType::SubtitleExtractRequested => "app.ister.server.SubtitleExtractRequested",
            EventType::GameFound => "app.ister.server.GameFound",
            EventType::PhotoFileFound => "app.ister.server.PhotoFileFound",
            EventType::PhotoPlaceLookup => "app.ister.server.PhotoPlaceLookup",
            EventType::SearchIndexRequested => "app.ister.server.SearchIndexRequested",
            EventType::SearchReindexRequested => "app.ister.server.SearchReindexRequested",
            _ => return None,
        })
    }

    /// The queue of this event for one directory or node.
    pub fn scoped_queue(self, suffix: &str) -> Option<String> {
        self.queue_base().map(|base| format!("{base}.{suffix}"))
    }
}
