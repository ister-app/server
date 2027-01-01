//! What this node has of one media file's HLS output: per rendition the segments that are there
//! against the ones its playlist promises, the markers that steer the passes, and the holes.
//!
//! It reads the node's own tmp directory and, when there is one, the shared tmp store; it
//! starts nothing and writes nothing.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use chrono::Utc;
use ister_core::status::ClusterStatus;
use ister_storage::tmp::{TmpStore, TmpStoreProvider};
use regex::Regex;
use serde::Serialize;
use uuid::Uuid;

use crate::settings::TranscoderSettings;
use crate::transcode_service::{HlsTranscodeService, LEGACY_TIMING_MARKER};

/// How many holes of a rendition are listed; a rendition in use by a seeking viewer rarely has more.
pub const MAX_MISSING_RANGES: usize = 20;

fn pattern(expression: &str) -> Regex {
    Regex::new(expression).expect("the expression is a constant of this file and compiles")
}

static SEGMENT: LazyLock<Regex> = LazyLock::new(|| pattern(r"^seg_((?:video|audio)_.+)_(\d+)\.ts$"));
static PLAYLIST: LazyLock<Regex> = LazyLock::new(|| pattern(r"^stream_((?:video|audio)_.+)\.m3u8$"));
static DONE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^done_seg_((?:video|audio)_.+)_$"));

/// A stretch of segments that is not there, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SegmentRange {
    pub from: i32,
    pub to: i32,
}

/// One rendition of a file on this node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenditionState {
    /// E.g. `video_720p` or `audio_1_192k`.
    pub rendition: String,
    /// The playlist carries the tag that lets a pass begin at any segment.
    pub seekable: bool,
    /// The done marker is there: every segment the playlist lists exists.
    pub done: bool,
    /// How many segments the playlist lists; `None` without a local playlist.
    pub segments_advertised: Option<i32>,
    /// How many are in this node's tmp directory.
    pub segments_present: i32,
    /// How many are in the shared tmp store; `None` without one.
    pub segments_shared: Option<i32>,
    /// The holes among the advertised segments on this node, the first [`MAX_MISSING_RANGES`].
    pub missing: Vec<SegmentRange>,
    /// The start segments of the passes that are queued or running here, ascending.
    pub active_starts: Vec<i32>,
}

/// One media file on this node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileState {
    pub media_file_id: String,
    /// The node whose tmp directory the counts come from.
    pub node_name: String,
    /// This node has a tmp directory for the file.
    pub local_files: bool,
    /// A shared tmp store is configured.
    pub shared_tmp: bool,
    /// The master playlist is on this node.
    pub master_playlist: bool,
    /// Why range passes were switched off for this file; `None` when they were not.
    pub legacy_timing: Option<String>,
    /// Playback sessions, on any node, that have the file open.
    pub viewers: i32,
    /// By name.
    pub renditions: Vec<RenditionState>,
}

/// Answers what this node has of a media file's HLS output.
pub struct TranscodeStateService {
    transcode_service: Arc<HlsTranscodeService>,
    tmp_store_provider: Arc<TmpStoreProvider>,
    status: Arc<ClusterStatus>,
    tmp_dir: PathBuf,
    node_name: String,
}

impl TranscodeStateService {
    pub fn new(
        transcode_service: Arc<HlsTranscodeService>,
        tmp_store_provider: Arc<TmpStoreProvider>,
        status: Arc<ClusterStatus>,
        settings: &TranscoderSettings,
    ) -> Self {
        Self {
            transcode_service,
            tmp_store_provider,
            status,
            tmp_dir: settings.tmp_dir.clone(),
            node_name: settings.node_name.clone(),
        }
    }

    /// The state of one media file; a file that was never asked for has nothing.
    pub async fn state_of(&self, media_file_id: Uuid) -> FileState {
        let cache_dir = self.tmp_dir.join(media_file_id.to_string());
        let local = cache_dir.is_dir();
        let local_names = if local { names(&cache_dir) } else { Vec::new() };
        let shared = self.tmp_store_provider.shared();
        let shared_names = match &shared {
            Some(store) => shared_names(store.as_ref(), media_file_id).await,
            None => Vec::new(),
        };

        let renditions: BTreeSet<&str> = local_names.iter().chain(&shared_names).filter_map(|name| rendition_of(name)).collect();
        let states = renditions
            .into_iter()
            .map(|rendition| self.rendition(media_file_id, &cache_dir, rendition, shared.is_some(), &shared_names))
            .collect();
        FileState {
            media_file_id: media_file_id.to_string(),
            node_name: self.node_name.clone(),
            local_files: local,
            shared_tmp: shared.is_some(),
            master_playlist: local_names.iter().any(|name| name.starts_with("master_") && name.ends_with(".m3u8")),
            legacy_timing: legacy_timing(&cache_dir),
            viewers: self.status.sessions.viewers_of(media_file_id, Utc::now()).len() as i32,
            renditions: states,
        }
    }

    fn rendition(
        &self,
        media_file_id: Uuid,
        cache_dir: &Path,
        rendition: &str,
        has_shared: bool,
        shared_names: &[String],
    ) -> RenditionState {
        let prefix = format!("seg_{rendition}_");
        let present = self.transcode_service.existing_segments(cache_dir, &prefix);
        let advertised = self.transcode_service.advertised_segments(cache_dir, &prefix).map(|count| count as i32);
        let shared_count = has_shared.then(|| {
            shared_names
                .iter()
                .filter(|name| SEGMENT.captures(name).is_some_and(|segment| &segment[1] == rendition))
                .count() as i32
        });
        let mut starts: Vec<i32> =
            self.transcode_service.active_starts(&format!("{media_file_id}_{rendition}")).into_iter().collect();
        starts.sort_unstable();
        RenditionState {
            rendition: rendition.to_string(),
            seekable: self.transcode_service.playlist_allows_seek(cache_dir, &prefix),
            done: self.transcode_service.has_done_marker(cache_dir, &prefix),
            segments_advertised: advertised,
            segments_present: present.len() as i32,
            segments_shared: shared_count,
            missing: advertised.map_or_else(Vec::new, |advertised| missing(&present, advertised)),
            active_starts: starts,
        }
    }
}

/// The holes in `0..advertised`, as ranges, the first [`MAX_MISSING_RANGES`].
pub fn missing(present: &HashSet<i32>, advertised: i32) -> Vec<SegmentRange> {
    let mut holes = Vec::new();
    let mut from: Option<i32> = None;
    for index in 0..advertised {
        if holes.len() >= MAX_MISSING_RANGES {
            break;
        }
        match (present.contains(&index), from) {
            (false, None) => from = Some(index),
            (true, Some(start)) => {
                holes.push(SegmentRange { from: start, to: index - 1 });
                from = None;
            }
            _ => {}
        }
    }
    if let Some(start) = from
        && holes.len() < MAX_MISSING_RANGES
    {
        holes.push(SegmentRange { from: start, to: advertised - 1 });
    }
    holes
}

/// The rendition a segment, a stream playlist or a done marker belongs to.
fn rendition_of(file_name: &str) -> Option<&str> {
    [&SEGMENT, &PLAYLIST, &DONE]
        .into_iter()
        .find_map(|pattern| pattern.captures(file_name))
        .and_then(|found| found.get(1))
        .map(|rendition| rendition.as_str())
}

fn names(cache_dir: &Path) -> Vec<String> {
    // cleaned up underneath us: the same as not being there
    let Ok(files) = std::fs::read_dir(cache_dir) else { return Vec::new() };
    files
        .flatten()
        .filter(|file| file.path().is_file())
        .map(|file| file.file_name().to_string_lossy().into_owned())
        .collect()
}

async fn shared_names(store: &dyn TmpStore, media_file_id: Uuid) -> Vec<String> {
    match store.list(media_file_id).await {
        Ok(files) => files.into_iter().map(|file| file.key).collect(),
        Err(error) => {
            // An unreachable store must not hide what this node itself has.
            tracing::warn!("Could not list the shared tmp store for {media_file_id}: {error}");
            Vec::new()
        }
    }
}

fn legacy_timing(cache_dir: &Path) -> Option<String> {
    let marker = cache_dir.join(LEGACY_TIMING_MARKER);
    if !marker.exists() {
        return None;
    }
    Some(std::fs::read_to_string(marker).map_or_else(|_| "unknown".to_string(), |why| why.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use chrono::{DateTime, Utc};
    use ister_storage::{ObjectStat, StorageError};
    use ister_wire::messages::PlaybackStatusData;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tempfile::TempDir;

    use crate::pass_work_dir;
    use crate::playlist::SEEK_TAG;
    use crate::transcode_service::test_support::{FakeFfmpeg, FakeProbes};

    /// A shared tmp store that lists what it was told, or is down.
    #[derive(Default)]
    struct ListedStore {
        names: Mutex<Vec<&'static str>>,
        down: AtomicBool,
    }

    #[async_trait]
    impl TmpStore for ListedStore {
        async fn stat(&self, _: Uuid, _: &str) -> ister_storage::Result<Option<ObjectStat>> {
            unreachable!("the state is read from the listing")
        }

        async fn copy_to_local(&self, _: Uuid, _: &str, _: &Path) -> ister_storage::Result<bool> {
            unreachable!("the state copies nothing")
        }

        async fn put(&self, _: Uuid, _: &Path) -> ister_storage::Result<()> {
            unreachable!("the state writes nothing")
        }

        async fn list(&self, _: Uuid) -> ister_storage::Result<Vec<ObjectStat>> {
            if self.down.load(Ordering::SeqCst) {
                return Err(StorageError::State("s3 down".to_string()));
            }
            let mut listing = Vec::new();
            for name in self.names.lock().unwrap().iter() {
                let mut stat = stat_of_a_file_on_disk();
                stat.key = name.to_string();
                listing.push(stat);
            }
            Ok(listing)
        }

        async fn media_file_ids(&self) -> ister_storage::Result<Vec<Uuid>> {
            unreachable!("the state is asked per media file")
        }

        async fn last_activity(&self, _: Uuid) -> ister_storage::Result<Option<DateTime<Utc>>> {
            unreachable!("the state is read from the listing")
        }

        async fn delete_all(&self, _: Uuid) -> ister_storage::Result<()> {
            unreachable!("the state deletes nothing")
        }
    }

    /// A stat as the storage crate makes them; only its key matters here.
    fn stat_of_a_file_on_disk() -> ObjectStat {
        ObjectStat { key: String::new(), size: 1, last_modified: Some(Utc::now()), etag: None, content_type: None }
    }

    /// Against real files in a tmp directory, read by the transcode service's own file helpers.
    struct Fixture {
        tmp: TempDir,
        media_file_id: Uuid,
        transcode_service: Arc<HlsTranscodeService>,
        status: Arc<ClusterStatus>,
    }

    impl Fixture {
        fn new() -> Self {
            let tmp = TempDir::new().unwrap();
            let transcode_service = HlsTranscodeService::new(
                Arc::new(FakeFfmpeg::new()),
                Arc::new(FakeProbes::default()),
                TranscoderSettings::with_tmp_dir(tmp.path()),
            );
            Self { tmp, media_file_id: Uuid::new_v4(), transcode_service, status: Arc::default() }
        }

        fn service(&self, shared: Option<Arc<dyn TmpStore>>) -> TranscodeStateService {
            let mut settings = TranscoderSettings::with_tmp_dir(self.tmp.path());
            settings.node_name = "node-a".to_string();
            TranscodeStateService::new(
                self.transcode_service.clone(),
                Arc::new(TmpStoreProvider::of(shared)),
                self.status.clone(),
                &settings,
            )
        }

        fn cache_dir(&self) -> PathBuf {
            let dir = self.tmp.path().join(self.media_file_id.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }
    }

    fn playlist(dir: &Path, rendition: &str, segments: usize, seekable: bool) {
        let mut content = String::from("#EXTM3U\n");
        if seekable {
            content.push_str(SEEK_TAG);
            content.push('\n');
        }
        for index in 0..segments {
            content.push_str(&format!("#EXTINF:6.0,\nseg_{rendition}_{index}.ts\n"));
        }
        content.push_str("#EXT-X-ENDLIST\n");
        std::fs::write(dir.join(format!("stream_{rendition}.m3u8")), content).unwrap();
    }

    fn segments(dir: &Path, rendition: &str, indexes: &[i32]) {
        for index in indexes {
            std::fs::write(pass_work_dir::segment_path(dir, &format!("seg_{rendition}_"), *index), [1u8]).unwrap();
        }
    }

    fn rendition<'a>(state: &'a FileState, name: &str) -> &'a RenditionState {
        state.renditions.iter().find(|rendition| rendition.rendition == name).unwrap()
    }

    #[tokio::test]
    async fn a_file_that_was_never_requested_has_nothing() {
        let fixture = Fixture::new();

        let state = fixture.service(None).state_of(fixture.media_file_id).await;

        assert!(!state.local_files);
        assert!(!state.shared_tmp);
        assert!(!state.master_playlist);
        assert_eq!(None, state.legacy_timing);
        assert!(state.renditions.is_empty());
        assert_eq!("node-a", state.node_name);
    }

    #[tokio::test]
    async fn renditions_show_what_is_there_and_the_holes() {
        let fixture = Fixture::new();
        let dir = fixture.cache_dir();
        std::fs::write(dir.join("master_d1_t1_sWEBVTT.m3u8"), "#EXTM3U\n").unwrap();
        playlist(&dir, "video_720p", 10, true);
        segments(&dir, "video_720p", &[0, 1, 2, 6, 7]);
        playlist(&dir, "audio_1_192k", 3, false);
        segments(&dir, "audio_1_192k", &[0, 1, 2]);
        std::fs::write(dir.join("done_seg_audio_1_192k_"), "").unwrap();
        // A pass from segment 8 that is queued or running for as long as the test takes.
        fixture.transcode_service.ensure_pass_started(
            &format!("{}_video_720p@8", fixture.media_file_id),
            std::future::pending(),
            false,
        );

        let state = fixture.service(None).state_of(fixture.media_file_id).await;

        assert!(state.local_files);
        assert!(state.master_playlist);
        assert_eq!(2, state.renditions.len());
        let video = rendition(&state, "video_720p");
        assert!(video.seekable);
        assert!(!video.done);
        assert_eq!(Some(10), video.segments_advertised);
        assert_eq!(5, video.segments_present);
        assert_eq!(None, video.segments_shared);
        assert_eq!(vec![SegmentRange { from: 3, to: 5 }, SegmentRange { from: 8, to: 9 }], video.missing);
        assert_eq!(vec![8], video.active_starts);
        let audio = rendition(&state, "audio_1_192k");
        assert!(!audio.seekable);
        assert!(audio.done);
        assert!(audio.missing.is_empty());
        assert!(audio.active_starts.is_empty());

        fixture.transcode_service.shut_down(std::time::Duration::ZERO).await;
    }

    #[tokio::test]
    async fn the_legacy_timing_marker_tells_why_range_passes_are_off() {
        let fixture = Fixture::new();
        std::fs::write(fixture.cache_dir().join(LEGACY_TIMING_MARKER), "segment 40 starts at 241.2, expected 240.0\n").unwrap();

        assert_eq!(
            Some("segment 40 starts at 241.2, expected 240.0".to_string()),
            fixture.service(None).state_of(fixture.media_file_id).await.legacy_timing
        );
    }

    #[tokio::test]
    async fn the_shared_store_is_counted_next_to_the_local_directory_and_may_be_down() {
        let fixture = Fixture::new();
        let shared = Arc::new(ListedStore::default());
        *shared.names.lock().unwrap() =
            vec!["seg_video_720p_0.ts", "seg_video_720p_1.ts", "stream_video_720p.m3u8", "seg_video_1080p_0.ts"];
        let service = fixture.service(Some(shared.clone()));

        let state = service.state_of(fixture.media_file_id).await;

        assert!(state.shared_tmp);
        assert!(!state.local_files);
        assert_eq!(Some(2), rendition(&state, "video_720p").segments_shared);
        assert_eq!(0, rendition(&state, "video_720p").segments_present);
        assert_eq!(None, rendition(&state, "video_720p").segments_advertised, "no local playlist to count");
        assert_eq!(Some(1), rendition(&state, "video_1080p").segments_shared);

        shared.down.store(true, Ordering::SeqCst);
        let state = service.state_of(fixture.media_file_id).await;
        assert!(state.renditions.is_empty());
        assert!(state.shared_tmp);
    }

    #[test]
    fn missing_ranges_are_capped() {
        let every_other: HashSet<i32> = (0..200).filter(|index| index % 2 == 0).collect();

        let holes = missing(&every_other, 200);

        assert_eq!(MAX_MISSING_RANGES, holes.len());
        assert_eq!(SegmentRange { from: 1, to: 1 }, holes[0]);
        assert_eq!(vec![SegmentRange { from: 0, to: 3 }], missing(&HashSet::new(), 4));
        assert!(missing(&HashSet::from([0, 1]), 2).is_empty());
    }

    #[tokio::test]
    async fn the_viewers_of_the_file_are_counted_on_whichever_node_they_are() {
        let fixture = Fixture::new();
        for media_file in [fixture.media_file_id, fixture.media_file_id, Uuid::new_v4()] {
            let heartbeat = PlaybackStatusData {
                play_queue_id: Some(Uuid::new_v4()),
                media_file_id: Some(media_file),
                ..PlaybackStatusData::default()
            };
            fixture.status.sessions.update(heartbeat, Utc::now());
        }

        assert_eq!(2, fixture.service(None).state_of(fixture.media_file_id).await.viewers);
    }

    #[tokio::test]
    async fn the_state_has_the_field_names_of_the_admin_query() {
        let fixture = Fixture::new();
        let dir = fixture.cache_dir();
        playlist(&dir, "video_720p", 2, true);
        segments(&dir, "video_720p", &[1]);

        let state = serde_json::to_value(fixture.service(None).state_of(fixture.media_file_id).await).unwrap();

        assert_eq!(
            serde_json::json!({
                "mediaFileId": fixture.media_file_id.to_string(),
                "nodeName": "node-a",
                "localFiles": true,
                "sharedTmp": false,
                "masterPlaylist": false,
                "legacyTiming": null,
                "viewers": 0,
                "renditions": [{
                    "rendition": "video_720p",
                    "seekable": true,
                    "done": false,
                    "segmentsAdvertised": 2,
                    "segmentsPresent": 1,
                    "segmentsShared": null,
                    "missing": [{"from": 0, "to": 0}],
                    "activeStarts": [],
                }],
            }),
            state
        );
    }
}
