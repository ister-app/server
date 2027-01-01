//! Every message against `contract/golden/wire/`, which the Java server's own
//! `EventWireFormatTest` keeps true: what this crate reads and writes is what a Java node
//! writes and reads.

use std::collections::BTreeSet;
use std::path::PathBuf;

use ister_wire::messages::*;
use ister_wire::{CONTENT_ENCODING, CONTENT_TYPE, TYPE_ID_HEADER, WireMessage};
use serde_json::Value;

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../contract/golden/wire")
}

fn check<T: WireMessage + Default + PartialEq + std::fmt::Debug>(name: &str, seen: &mut BTreeSet<String>) {
    let text = std::fs::read_to_string(golden_dir().join(format!("{name}.json")))
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    let golden: Value = serde_json::from_str(&text).unwrap();
    seen.insert(format!("{name}.json"));

    let properties = &golden["properties"];
    assert_eq!(properties["contentType"], CONTENT_TYPE, "{name}");
    assert_eq!(properties["contentEncoding"], CONTENT_ENCODING, "{name}");
    assert_eq!(properties["headers"][TYPE_ID_HEADER], T::TYPE_ID, "{name}");

    for case in ["filled", "empty"] {
        let body = serde_json::to_vec(&golden[case]).unwrap();
        let message = T::from_body(&body).unwrap_or_else(|e| panic!("{name} {case}: {e}"));
        let written: Value = serde_json::from_slice(&message.to_body()).unwrap();
        assert_eq!(written, golden[case], "{name} {case}: written differently than read");
    }
    let empty = T::from_body(&serde_json::to_vec(&golden["empty"]).unwrap()).unwrap();
    assert_eq!(empty, T::default(), "{name}: the default is the empty message");

    // A later version may add a field; an older reader must not mind.
    let mut later = golden["filled"].clone();
    later["aFieldOfALaterVersion"] = Value::from(1);
    T::from_body(&serde_json::to_vec(&later).unwrap()).unwrap_or_else(|e| panic!("{name} unknown field: {e}"));
    // And a field that an older writer does not know yet is simply absent.
    T::from_body(b"{}").unwrap_or_else(|e| panic!("{name} absent fields: {e}"));
}

#[test]
fn every_message_is_read_and_written_as_the_golden_file_says() {
    let mut seen = BTreeSet::new();
    check::<AlbumFoundData>("AlbumFoundData", &mut seen);
    check::<AnalyzeData>("AnalyzeData", &mut seen);
    check::<AudioFileFoundData>("AudioFileFoundData", &mut seen);
    check::<BookFoundData>("BookFoundData", &mut seen);
    check::<ComicFileFoundData>("ComicFileFoundData", &mut seen);
    check::<ComicSeriesFoundData>("ComicSeriesFoundData", &mut seen);
    check::<ContinueWatchingRebuildRequestedData>("ContinueWatchingRebuildRequestedData", &mut seen);
    check::<DetectSegmentsData>("DetectSegmentsData", &mut seen);
    check::<DeviceCommandData>("DeviceCommandData", &mut seen);
    check::<DevicePresenceData>("DevicePresenceData", &mut seen);
    check::<EpisodeFoundData>("EpisodeFoundData", &mut seen);
    check::<EpubFileFoundData>("EpubFileFoundData", &mut seen);
    check::<EventFailureStatusData>("EventFailureStatusData", &mut seen);
    check::<FileScanRequestedData>("FileScanRequestedData", &mut seen);
    check::<FollowerStatusData>("FollowerStatusData", &mut seen);
    check::<GameFoundData>("GameFoundData", &mut seen);
    check::<ImageFoundData>("ImageFoundData", &mut seen);
    check::<MediaFileFoundData>("MediaFileFoundData", &mut seen);
    check::<MessageData>("MessageData", &mut seen);
    check::<MetadataBackfillRequestedData>("MetadataBackfillRequestedData", &mut seen);
    check::<MovieFoundData>("MovieFoundData", &mut seen);
    check::<NewDirectoriesScanRequestedData>("NewDirectoriesScanRequestedData", &mut seen);
    check::<NfoFileFoundData>("NfoFileFoundData", &mut seen);
    check::<NodeActivityStatusData>("NodeActivityStatusData", &mut seen);
    check::<PersonFoundData>("PersonFoundData", &mut seen);
    check::<PhotoFileFoundData>("PhotoFileFoundData", &mut seen);
    check::<PhotoPlaceLookupData>("PhotoPlaceLookupData", &mut seen);
    check::<PlaybackCommandData>("PlaybackCommandData", &mut seen);
    check::<PlaybackStatusData>("PlaybackStatusData", &mut seen);
    check::<PodcastEpisodeDownloadRequestedData>("PodcastEpisodeDownloadRequestedData", &mut seen);
    check::<PodcastRefreshRequestedData>("PodcastRefreshRequestedData", &mut seen);
    check::<PreTranscodeRecentlyWatchedData>("PreTranscodeRecentlyWatchedData", &mut seen);
    check::<QueueStatsStatusData>("QueueStatsStatusData", &mut seen);
    check::<SearchIndexRequestedData>("SearchIndexRequestedData", &mut seen);
    check::<SearchReindexRequestedData>("SearchReindexRequestedData", &mut seen);
    check::<ShowFoundData>("ShowFoundData", &mut seen);
    check::<SubtitleExtractRequestedData>("SubtitleExtractRequestedData", &mut seen);
    check::<SubtitleFileFoundData>("SubtitleFileFoundData", &mut seen);
    check::<TranscodeActivityStatusData>("TranscodeActivityStatusData", &mut seen);
    check::<TranscodePassRequestedData>("TranscodePassRequestedData", &mut seen);
    check::<TranscodeRequestedData>("TranscodeRequestedData", &mut seen);
    check::<UpdateImagesRequestedData>("UpdateImagesRequestedData", &mut seen);

    let files: BTreeSet<String> = std::fs::read_dir(golden_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(seen, files, "a golden file without a type here, or the other way round");
}

#[test]
fn queue_names_follow_the_event() {
    use ister_wire::EventType;
    assert_eq!(EventType::MovieFound.queue_base(), Some("app.ister.server.MovieFound"));
    assert_eq!(
        EventType::NewDirectoriesScanRequest.queue_base(),
        Some("app.ister.server.NewDirectoriesScanRequested")
    );
    assert_eq!(
        EventType::TranscodeRequested.scoped_queue("disk1").as_deref(),
        Some("app.ister.server.TranscodeRequested.disk1")
    );
    assert_eq!(EventType::TrackFound.queue_base(), None);
}
