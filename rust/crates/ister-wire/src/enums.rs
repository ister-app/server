//! The enums that travel in messages, by their Java constant names.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ActivityKind {
    Playback,
    Reading,
    Game,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DeviceCommandType {
    PlayMedia,
    TakeoverQueue,
    StartFollow,
    HandoffQueue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DevicePlatform {
    Android,
    AndroidTv,
    Ios,
    Linux,
    Macos,
    Windows,
    Web,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EventType {
    NewDirectoriesScanRequest,
    MetadataBackfillRequested,
    FileScanRequested,
    ShowFound,
    EpisodeFound,
    MediaFileFound,
    MovieFound,
    NfoFileFound,
    SubtitleFileFound,
    ImageFound,
    UpdateImagesRequested,
    AnalyzeData,
    TranscodeRequested,
    TranscodePassRequested,
    PreTranscodeRecentlyWatched,
    PersonFound,
    AlbumFound,
    TrackFound,
    AudioFileFound,
    BookFound,
    ChapterFound,
    EpubFileFound,
    ComicFileFound,
    ComicSeriesFound,
    PodcastFound,
    PodcastEpisodeFound,
    PodcastRefreshRequested,
    PodcastEpisodeDownloadRequested,
    ContinueWatchingRebuildRequested,
    DetectSegments,
    SubtitleExtractRequested,
    GameFound,
    PhotoFileFound,
    PhotoPlaceLookup,
    SearchIndexRequested,
    SearchReindexRequested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ImageType {
    Cover,
    Background,
    Icon,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MediaType {
    Movie,
    Episode,
    Track,
    Chapter,
    Book,
    PodcastEpisode,
    Comic,
    Game,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlayState {
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlaybackCommandType {
    Play,
    Pause,
    Next,
    Previous,
    Seek,
    SkipToItem,
    QueueChanged,
    StopFollow,
    SetRepeat,
    Stop,
    SetVolume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RemoteControlScope {
    Private,
    Everyone,
    Allowlist,
    SameAsNowPlaying,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RepeatMode {
    None,
    All,
    One,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SearchEntityType {
    Movie,
    Show,
    Episode,
    Person,
    Album,
    Track,
    Book,
    Podcast,
    Game,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SearchIndexAction {
    Upsert,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SubtitleFormat {
    Webvtt,
    Srt,
}
