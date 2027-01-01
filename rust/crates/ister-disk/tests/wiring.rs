//! Every consumer and every job of the crate, on the queues and the clock the cluster knows.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::world::{NODE, World};
use ister_core::queues::{DirectoryQueueNames, HelperProperties};
use ister_core::schedule::Scheduler;
use ister_wire::EventType;

#[tokio::test]
async fn every_event_of_the_disk_is_consumed_on_its_queues() {
    let Some(mut world) = World::create().await else { return };
    world.deps.queue_names = Arc::new(DirectoryQueueNames::new(
        vec!["movies".to_string()],
        HelperProperties::default(),
        Vec::new(),
        false,
        NODE,
        "test-cluster",
    ));
    let listeners = ister_disk::listeners(&world.deps);
    let queues: BTreeMap<String, Vec<String>> =
        listeners.iter().map(|listener| (format!("{:?}", listener.event()), listener.queues().to_vec())).collect();
    assert_eq!(queues.len(), listeners.len(), "one consumer per event");
    let cache = format!("{NODE}-cache-directory");
    let scoped = |event: &str| vec![format!("app.ister.server.{event}.movies"), format!("app.ister.server.{event}.{cache}")];
    for event in [
        "NewDirectoriesScanRequested",
        "FileScanRequested",
        "MediaFileFound",
        "SubtitleFileFound",
        "AnalyzeData",
        "PreTranscodeRecentlyWatched",
        "AudioFileFound",
        "ImageFound",
        "UpdateImagesRequested",
        "NfoFileFound",
        "EpubFileFound",
        "ComicFileFound",
        "PhotoFileFound",
        "DetectSegments",
        "SubtitleExtractRequested",
    ] {
        let wanted = scoped(event);
        assert!(queues.values().any(|queues| *queues == wanted), "{event}: {queues:?}");
    }
    assert_eq!(queues["AlbumFound"], [format!("app.ister.server.AlbumFound.{NODE}")]);
    assert_eq!(queues["PersonFound"], [format!("app.ister.server.PersonFound.{NODE}")]);
    assert_eq!(
        queues["PodcastEpisodeDownloadRequested"],
        [format!("app.ister.server.PodcastEpisodeDownloadRequested.{cache}")]
    );
    assert_eq!(listeners.len(), 18);
    assert!(listeners.iter().any(|listener| listener.event() == EventType::FileScanRequested));

    let mut scheduler = Scheduler::new();
    ister_disk::schedule(&world.deps, &mut scheduler).unwrap();
    assert_eq!(scheduler.len(), 5, "cache cleanup, thumbnail cleanup, missing files, upload cleanup, photo maintenance");
    world.close().await;
}
