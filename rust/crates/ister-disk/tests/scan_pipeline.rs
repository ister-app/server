//! The scan against a real database: from a tree on disk to rows and events.

mod common;

use common::world::World;
use ister_core::messaging::Handler;
use ister_disk::scan::{FileScanRequestedHandler, NewDirectoriesScanRequestedHandler};
use ister_wire::EventType;
use ister_wire::messages::{FileScanRequestedData, MediaFileFoundData, NewDirectoriesScanRequestedData};

fn scan_request(directory: uuid::Uuid) -> NewDirectoriesScanRequestedData {
    NewDirectoriesScanRequestedData {
        event_type: Some(EventType::NewDirectoriesScanRequest),
        directory_entity_uuid: Some(directory),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_scan_asks_for_every_new_file_and_the_file_scan_writes_its_rows() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = world.write(&ctx, "Heat (1995)/Heat (1995).mkv", b"film");
    world.write(&ctx, "Heat (1995)/notes.txt", b"nothing");

    let scan = NewDirectoriesScanRequestedHandler::new(world.deps.clone());
    scan.handle(scan_request(ctx.directory.id)).await.unwrap();
    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, "app.ister.server.FileScanRequested.movies");
    let request: FileScanRequestedData = sent[0].as_message().unwrap();
    assert_eq!(request.path.as_deref(), Some(path.as_str()));
    assert_eq!(request.regular_file, Some(true));
    assert_eq!(request.size, 4);

    FileScanRequestedHandler::new(world.deps.clone()).handle(request).await.unwrap();
    let file = world.media_file(&ctx, &path).await.unwrap();
    assert!(file.movie_entity_id.is_some());
    assert_eq!(file.size, 4);
    assert_eq!(world.count("movie_entity").await, 1);
    let sent = world.sent();
    let queues: Vec<_> = sent.iter().map(|m| m.queue.as_str()).collect();
    assert_eq!(
        queues,
        ["app.ister.server.MovieFound", "app.ister.server.SearchIndexRequested", "app.ister.server.MediaFileFound.movies"]
    );
    let found: MediaFileFoundData = sent[2].as_message().unwrap();
    assert_eq!(found.movie_entity_uuid, file.movie_entity_id);
    assert_eq!(found.path.as_deref(), Some(path.as_str()));
    world.close().await;
}
