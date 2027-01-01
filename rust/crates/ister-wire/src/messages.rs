//! Generated once from `app.ister.core.eventdata`; kept by hand since. The test
//! `golden.rs` holds every type against `contract/golden/wire/`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::enums::*;
use crate::WireMessage;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub album_id: Option<Uuid>,
}

impl WireMessage for AlbumFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.AlbumFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyzeData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub episode_id: Option<Uuid>,
    #[serde(default)]
    pub movie_id: Option<Uuid>,
    #[serde(default)]
    pub show_id: Option<Uuid>,
    #[serde(default)]
    pub library_id: Option<Uuid>,
    #[serde(default)]
    pub directory_id: Option<Uuid>,
    #[serde(default)]
    pub person_id: Option<Uuid>,
    #[serde(default)]
    pub album_id: Option<Uuid>,
    #[serde(default)]
    pub track_id: Option<Uuid>,
    #[serde(default)]
    pub book_id: Option<Uuid>,
    #[serde(default)]
    pub series_id: Option<Uuid>,
}

impl WireMessage for AnalyzeData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.AnalyzeData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioFileFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default, rename = "directoryEntityUUID")]
    pub directory_entity_uuid: Option<Uuid>,
    #[serde(default, rename = "trackEntityUUID")]
    pub track_entity_uuid: Option<Uuid>,
    #[serde(default, rename = "chapterEntityUUID")]
    pub chapter_entity_uuid: Option<Uuid>,
    #[serde(default)]
    pub path: Option<String>,
}

impl WireMessage for AudioFileFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.AudioFileFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub book_id: Option<Uuid>,
}

impl WireMessage for BookFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.BookFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capacity {
    #[serde(default)]
    pub file_slots: i32,
    #[serde(default)]
    pub file_slots_in_use: i32,
    #[serde(default)]
    pub pass_threads: i32,
    #[serde(default)]
    pub passes_waiting: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComicFileFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default, rename = "directoryEntityUUID")]
    pub directory_entity_uuid: Option<Uuid>,
    #[serde(default, rename = "bookEntityUUID")]
    pub book_entity_uuid: Option<Uuid>,
    #[serde(default, rename = "mediaFileEntityUUID")]
    pub media_file_entity_uuid: Option<Uuid>,
    #[serde(default)]
    pub path: Option<String>,
}

impl WireMessage for ComicFileFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.ComicFileFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComicSeriesFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub series_id: Option<Uuid>,
}

impl WireMessage for ComicSeriesFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.ComicSeriesFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinueWatchingRebuildRequestedData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub user_id: Option<Uuid>,
}

impl WireMessage for ContinueWatchingRebuildRequestedData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.ContinueWatchingRebuildRequestedData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbPoolFact {
    #[serde(default)]
    pub max: i32,
    #[serde(default)]
    pub active: i32,
    #[serde(default)]
    pub idle: i32,
    #[serde(default)]
    pub waiting: i32,
    #[serde(default)]
    pub peak_active: i32,
    #[serde(default)]
    pub peak_waiting: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectSegmentsData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default, rename = "seasonEntityUUID")]
    pub season_entity_uuid: Option<Uuid>,
    #[serde(default, rename = "directoryEntityUUID")]
    pub directory_entity_uuid: Option<Uuid>,
}

impl WireMessage for DetectSegmentsData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.DetectSegmentsData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCommandData {
    #[serde(default)]
    pub owner_user_id: Option<Uuid>,
    #[serde(default)]
    pub device_id: Option<Uuid>,
    #[serde(default)]
    pub command: Option<DeviceCommandType>,
    #[serde(default)]
    pub media_type: Option<MediaType>,
    #[serde(default)]
    pub media_id: Option<Uuid>,
    #[serde(default)]
    pub start_id: Option<Uuid>,
    #[serde(default)]
    pub play_queue_id: Option<Uuid>,
    #[serde(default)]
    pub position_in_milliseconds: Option<i64>,
    #[serde(default)]
    pub target_device_id: Option<Uuid>,
    #[serde(default)]
    pub timestamp: Option<DateTime<Utc>>,
}

impl WireMessage for DeviceCommandData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.DeviceCommandData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePresenceData {
    #[serde(default)]
    pub owner_user_id: Option<Uuid>,
    #[serde(default)]
    pub device_id: Option<Uuid>,
    #[serde(default)]
    pub timestamp: Option<DateTime<Utc>>,
}

impl WireMessage for DevicePresenceData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.DevicePresenceData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryFact {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub r#type: Option<String>,
    #[serde(default)]
    pub library: Option<String>,
    #[serde(default)]
    pub total_bytes: Option<i64>,
    #[serde(default)]
    pub free_bytes: Option<i64>,
    #[serde(default)]
    pub writable: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndedPass {
    #[serde(default)]
    pub media_file_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub quality: Option<String>,
    #[serde(default)]
    pub background: bool,
    #[serde(default)]
    pub start_segment: Option<i32>,
    #[serde(default)]
    pub first_segment: Option<i32>,
    #[serde(default)]
    pub last_segment: Option<i32>,
    #[serde(default)]
    pub segments: Option<i32>,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub ended_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub outcome: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub episode_id: Option<Uuid>,
}

impl WireMessage for EpisodeFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.EpisodeFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpubFileFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default, rename = "directoryEntityUUID")]
    pub directory_entity_uuid: Option<Uuid>,
    #[serde(default, rename = "bookEntityUUID")]
    pub book_entity_uuid: Option<Uuid>,
    #[serde(default, rename = "mediaFileEntityUUID")]
    pub media_file_entity_uuid: Option<Uuid>,
    #[serde(default)]
    pub path: Option<String>,
}

impl WireMessage for EpubFileFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.EpubFileFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventFailureStatusData {
    #[serde(default)]
    pub node_name: Option<String>,
    #[serde(default)]
    pub timestamp: Option<DateTime<Utc>>,
    #[serde(default)]
    pub queue: Option<String>,
    #[serde(default)]
    pub event_type: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
}

impl WireMessage for EventFailureStatusData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.EventFailureStatusData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileScanRequestedData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub regular_file: Option<bool>,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub last_modified: Option<DateTime<Utc>>,
    #[serde(default, rename = "directoryEntityUUID")]
    pub directory_entity_uuid: Option<Uuid>,
}

impl WireMessage for FileScanRequestedData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.FileScanRequestedData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowerStatusData {
    #[serde(default)]
    pub play_queue_id: Option<Uuid>,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub user_id: Option<Uuid>,
    #[serde(default)]
    pub user_name: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub platform: Option<DevicePlatform>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub forced: bool,
    #[serde(default)]
    pub timestamp: Option<DateTime<Utc>>,
}

impl WireMessage for FollowerStatusData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.FollowerStatusData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub game_id: Option<Uuid>,
}

impl WireMessage for GameFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.GameFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperDiskFact {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub jobs: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub directory_entity_id: Option<Uuid>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub image_type: Option<ImageType>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub source_uri: Option<String>,
    #[serde(default)]
    pub movie_entity_id: Option<Uuid>,
    #[serde(default)]
    pub show_entity_id: Option<Uuid>,
    #[serde(default)]
    pub episode_entity_id: Option<Uuid>,
    #[serde(default)]
    pub season_entity_id: Option<Uuid>,
    #[serde(default)]
    pub person_entity_id: Option<Uuid>,
    #[serde(default)]
    pub album_entity_id: Option<Uuid>,
    #[serde(default)]
    pub book_entity_id: Option<Uuid>,
    #[serde(default)]
    pub series_entity_id: Option<Uuid>,
    #[serde(default)]
    pub podcast_entity_id: Option<Uuid>,
    #[serde(default)]
    pub game_entity_id: Option<Uuid>,
}

impl WireMessage for ImageFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.ImageFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaFileFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default, rename = "directoryEntityUUID")]
    pub directory_entity_uuid: Option<Uuid>,
    #[serde(default, rename = "episodeEntityUUID")]
    pub episode_entity_uuid: Option<Uuid>,
    #[serde(default, rename = "movieEntityUUID")]
    pub movie_entity_uuid: Option<Uuid>,
    #[serde(default, rename = "episodeEntityUUIDs")]
    pub episode_entity_uui_ds: Option<Vec<Uuid>>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub video_format_only: bool,
}

impl WireMessage for MediaFileFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.MediaFileFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
}

impl WireMessage for MessageData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.MessageData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetadataBackfillRequestedData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub library_id: Option<Uuid>,
}

impl WireMessage for MetadataBackfillRequestedData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.MetadataBackfillRequestedData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MovieFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub movie_id: Option<Uuid>,
}

impl WireMessage for MovieFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.MovieFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewDirectoriesScanRequestedData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default, rename = "directoryEntityUUID")]
    pub directory_entity_uuid: Option<Uuid>,
}

impl WireMessage for NewDirectoriesScanRequestedData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.NewDirectoriesScanRequestedData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NfoFileFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default, rename = "directoryEntityUUID")]
    pub directory_entity_uuid: Option<Uuid>,
    #[serde(default)]
    pub path: Option<String>,
}

impl WireMessage for NfoFileFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.NfoFileFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeActivityStatusData {
    #[serde(default)]
    pub node_name: Option<String>,
    #[serde(default)]
    pub timestamp: Option<DateTime<Utc>>,
    #[serde(default)]
    pub processing: Option<Vec<ProcessingItem>>,
    #[serde(default)]
    pub processed_count: i64,
    #[serde(default)]
    pub failed_count: i64,
    #[serde(default)]
    pub facts: Option<NodeFacts>,
}

impl WireMessage for NodeActivityStatusData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.NodeActivityStatusData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeFacts {
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub java_version: Option<String>,
    #[serde(default)]
    pub available_processors: i32,
    #[serde(default)]
    pub max_memory_bytes: i64,
    #[serde(default)]
    pub directories: Option<Vec<DirectoryFact>>,
    #[serde(default)]
    pub helper_disks: Option<Vec<HelperDiskFact>>,
    #[serde(default)]
    pub offload_jobs: Option<Vec<String>>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub ffmpeg_major_version: Option<i32>,
    #[serde(default)]
    pub db_pool: Option<DbPoolFact>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub person_id: Option<Uuid>,
}

impl WireMessage for PersonFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.PersonFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhotoFileFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default, rename = "directoryEntityUUID")]
    pub directory_entity_uuid: Option<Uuid>,
    #[serde(default, rename = "photoAssetEntityUUID")]
    pub photo_asset_entity_uuid: Option<Uuid>,
    #[serde(default)]
    pub path: Option<String>,
}

impl WireMessage for PhotoFileFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.PhotoFileFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhotoPlaceLookupData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default, rename = "photoAssetEntityUUID")]
    pub photo_asset_entity_uuid: Option<Uuid>,
}

impl WireMessage for PhotoPlaceLookupData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.PhotoPlaceLookupData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackCommandData {
    #[serde(default)]
    pub play_queue_id: Option<Uuid>,
    #[serde(default)]
    pub command: Option<PlaybackCommandType>,
    #[serde(default)]
    pub position_in_milliseconds: Option<i64>,
    #[serde(default)]
    pub play_queue_item_id: Option<Uuid>,
    #[serde(default)]
    pub target_device_id: Option<String>,
    #[serde(default)]
    pub repeat_mode: Option<RepeatMode>,
    #[serde(default)]
    pub volume: Option<i32>,
    #[serde(default)]
    pub timestamp: Option<DateTime<Utc>>,
}

impl WireMessage for PlaybackCommandData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.PlaybackCommandData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackStatusData {
    #[serde(default)]
    pub play_queue_id: Option<Uuid>,
    #[serde(default)]
    pub play_queue_item_id: Option<Uuid>,
    #[serde(default)]
    pub user_id: Option<Uuid>,
    #[serde(default)]
    pub user_external_id: Option<String>,
    #[serde(default)]
    pub user_name: Option<String>,
    #[serde(default)]
    pub media_type: Option<MediaType>,
    #[serde(default)]
    pub media_id: Option<Uuid>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub duration_in_milliseconds: Option<i64>,
    #[serde(default)]
    pub artwork_image_id: Option<Uuid>,
    #[serde(default)]
    pub progress_in_milliseconds: i64,
    #[serde(default)]
    pub play_state: Option<PlayState>,
    #[serde(default)]
    pub node_name: Option<String>,
    #[serde(default)]
    pub timestamp: Option<DateTime<Utc>>,
    #[serde(default)]
    pub repeat_mode: Option<RepeatMode>,
    #[serde(default)]
    pub volume: Option<i32>,
    #[serde(default)]
    pub media_file_id: Option<Uuid>,
    #[serde(default)]
    pub control_scope_override: Option<RemoteControlScope>,
    #[serde(default)]
    pub control_allowed_user_ids: Option<Vec<Uuid>>,
    #[serde(default)]
    pub device_id: Option<Uuid>,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub anchor_position_ms: Option<i64>,
    #[serde(default)]
    pub anchor_server_time_ms: Option<i64>,
    #[serde(default)]
    pub activity_kind: Option<ActivityKind>,
    #[serde(default)]
    pub progress_fraction: Option<f64>,
    #[serde(default)]
    pub progress_label: Option<String>,
    #[serde(default)]
    pub ended: bool,
}

impl WireMessage for PlaybackStatusData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.PlaybackStatusData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PodcastEpisodeDownloadRequestedData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub podcast_episode_id: Option<Uuid>,
}

impl WireMessage for PodcastEpisodeDownloadRequestedData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.PodcastEpisodeDownloadRequestedData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PodcastRefreshRequestedData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub podcast_id: Option<Uuid>,
}

impl WireMessage for PodcastRefreshRequestedData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.PodcastRefreshRequestedData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreTranscodeRecentlyWatchedData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub disk_name: Option<String>,
}

impl WireMessage for PreTranscodeRecentlyWatchedData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.PreTranscodeRecentlyWatchedData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessingItem {
    #[serde(default)]
    pub queue: Option<String>,
    #[serde(default)]
    pub event_type: Option<String>,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub step: Option<String>,
    #[serde(default)]
    pub context: Option<String>,
    #[serde(default)]
    pub context_type: Option<String>,
    #[serde(default)]
    pub context_id: Option<String>,
    #[serde(default)]
    pub directory: Option<String>,
    #[serde(default)]
    pub library: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueStat {
    #[serde(default)]
    pub queue: Option<String>,
    #[serde(default)]
    pub depth: i32,
    #[serde(default)]
    pub consumers: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueStatsStatusData {
    #[serde(default)]
    pub node_name: Option<String>,
    #[serde(default)]
    pub timestamp: Option<DateTime<Utc>>,
    #[serde(default)]
    pub stats: Option<Vec<QueueStat>>,
}

impl WireMessage for QueueStatsStatusData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.QueueStatsStatusData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchIndexRequestedData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub entity_type: Option<SearchEntityType>,
    #[serde(default)]
    pub entity_id: Option<Uuid>,
    #[serde(default)]
    pub action: Option<SearchIndexAction>,
}

impl WireMessage for SearchIndexRequestedData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.SearchIndexRequestedData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchReindexRequestedData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
}

impl WireMessage for SearchReindexRequestedData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.SearchReindexRequestedData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub show_id: Option<Uuid>,
}

impl WireMessage for ShowFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.ShowFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleExtractRequestedData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default, rename = "mediaFileEntityUUID")]
    pub media_file_entity_uuid: Option<Uuid>,
    #[serde(default, rename = "directoryEntityUUID")]
    pub directory_entity_uuid: Option<Uuid>,
    #[serde(default, rename = "subtitleStreamEntityUUID")]
    pub subtitle_stream_entity_uuid: Option<Uuid>,
}

impl WireMessage for SubtitleExtractRequestedData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.SubtitleExtractRequestedData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleFileFoundData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default, rename = "directoryEntityUUID")]
    pub directory_entity_uuid: Option<Uuid>,
    #[serde(default)]
    pub path: Option<String>,
}

impl WireMessage for SubtitleFileFoundData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.SubtitleFileFoundData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscodeActivityStatusData {
    #[serde(default)]
    pub node_name: Option<String>,
    #[serde(default)]
    pub timestamp: Option<DateTime<Utc>>,
    #[serde(default)]
    pub passes: Option<Vec<TranscodePass>>,
    #[serde(default)]
    pub capacity: Option<Capacity>,
    #[serde(default)]
    pub ended: Option<Vec<EndedPass>>,
}

impl WireMessage for TranscodeActivityStatusData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.TranscodeActivityStatusData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscodePass {
    #[serde(default)]
    pub media_file_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub quality: Option<String>,
    #[serde(default)]
    pub background: bool,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub context: Option<String>,
    #[serde(default)]
    pub context_type: Option<String>,
    #[serde(default)]
    pub context_id: Option<String>,
    #[serde(default)]
    pub start_segment: Option<i32>,
    #[serde(default)]
    pub last_segment: Option<i32>,
    #[serde(default)]
    pub segments: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscodePassRequestedData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub media_file_id: Option<Uuid>,
    #[serde(default)]
    pub requesting_node_url: Option<String>,
    #[serde(default)]
    pub pass_key: Option<String>,
    #[serde(default)]
    pub media_file_path: Option<String>,
    #[serde(default)]
    pub pass_category: Option<String>,
    #[serde(default)]
    pub quality_label: Option<String>,
    #[serde(default)]
    pub audio_stream_index: Option<i32>,
    #[serde(default)]
    pub background: Option<bool>,
    #[serde(default)]
    pub start_segment: Option<i32>,
    #[serde(default)]
    pub end_segment: Option<i32>,
}

impl WireMessage for TranscodePassRequestedData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.TranscodePassRequestedData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscodeRequestedData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub media_file_id: Option<Uuid>,
    #[serde(default)]
    pub requesting_node_url: Option<String>,
    #[serde(default)]
    pub direct: Option<bool>,
    #[serde(default)]
    pub transcode: Option<bool>,
    #[serde(default)]
    pub subtitle_format: Option<SubtitleFormat>,
    #[serde(default)]
    pub copy_audio: Option<bool>,
    #[serde(default)]
    pub convert_audio: Option<bool>,
    #[serde(default)]
    pub convert_audio_to: Option<String>,
    #[serde(default)]
    pub fmp4: Option<bool>,
    #[serde(default)]
    pub fmp4_audio: Option<bool>,
    #[serde(default)]
    pub max_height: Option<i32>,
    #[serde(default)]
    pub default_audio_stream_id: Option<Uuid>,
    #[serde(default)]
    pub burn_subtitle_stream_id: Option<Uuid>,
    #[serde(default)]
    pub pre_transcode: Option<bool>,
    #[serde(default)]
    pub keep_until_epoch_millis: Option<i64>,
    #[serde(default)]
    pub audio_languages: Option<Vec<String>>,
    #[serde(default)]
    pub max_video_height: Option<i32>,
    #[serde(default)]
    pub resume_milliseconds: Option<i64>,
}

impl WireMessage for TranscodeRequestedData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.TranscodeRequestedData";
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateImagesRequestedData {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub event_type: Option<EventType>,
    #[serde(default)]
    pub directory_entity_id: Option<Uuid>,
    #[serde(default)]
    pub directory_name: Option<String>,
    #[serde(default)]
    pub after_id: Option<Uuid>,
    #[serde(default)]
    pub image_id: Option<Uuid>,
}

impl WireMessage for UpdateImagesRequestedData {
    const TYPE_ID: &'static str = "app.ister.core.eventdata.UpdateImagesRequestedData";
}
