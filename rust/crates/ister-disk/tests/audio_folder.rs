//! The folder of an album or an artist is looked at again after its texts were thrown away.

mod audio_support;
mod common;

use audio_support as support;
use common::world::World;
use ister_core::messaging::Handler;
use ister_disk::Sent;
use ister_disk::audio::{AlbumFoundHandler, PersonFoundHandler};
use ister_disk::store::DirectoryContext;
use ister_wire::EventType;
use ister_wire::enums::{SearchEntityType, SearchIndexAction};
use ister_wire::messages::{
    AlbumFoundData, FileScanRequestedData, NfoFileFoundData, PersonFoundData, SearchIndexRequestedData,
};
use uuid::Uuid;

fn album_found(album: Uuid) -> AlbumFoundData {
    AlbumFoundData { event_type: Some(EventType::AlbumFound), album_id: Some(album), ..Default::default() }
}

fn person_found(person: Uuid) -> PersonFoundData {
    PersonFoundData { event_type: Some(EventType::PersonFound), person_id: Some(person), ..Default::default() }
}

fn nfo_requests(sent: &[Sent]) -> Vec<(String, NfoFileFoundData)> {
    sent.iter().filter_map(|m| m.as_message().map(|data| (m.queue.clone(), data))).collect()
}

fn scan_requests(sent: &[Sent]) -> Vec<(String, FileScanRequestedData)> {
    sent.iter().filter_map(|m| m.as_message().map(|data| (m.queue.clone(), data))).collect()
}

fn index_requests(sent: &[Sent]) -> Vec<SearchIndexRequestedData> {
    sent.iter().filter_map(|m| m.as_message()).collect()
}

/// "AlbumName" of this year by "ArtistName" in a music directory.
async fn an_album(world: &World, year: i32) -> (DirectoryContext, ister_db::rows::Album) {
    let ctx = support::directory(world, "MUSIC", "music-dir").await;
    let artist = support::person(world, Some(support::library_id(&ctx)), "ArtistName", None).await;
    let album = support::album(world, &artist, "AlbumName", year).await;
    (ctx, album)
}

#[tokio::test]
async fn the_album_handler_handles_album_found() {
    let Some(world) = World::create().await else { return };
    assert_eq!(AlbumFoundHandler::new(world.deps.clone()).handles(), EventType::AlbumFound);
    assert_eq!(PersonFoundHandler::new(world.deps.clone()).handles(), EventType::PersonFound);
    world.close().await;
}

#[tokio::test]
async fn the_consumers_are_on_the_queues_of_this_node() {
    let Some(world) = World::create().await else { return };
    let listeners = ister_disk::audio::listeners(&world.deps);
    let queues: Vec<(EventType, Vec<String>)> = listeners.iter().map(|l| (l.event(), l.queues().to_vec())).collect();
    assert_eq!(queues[0].0, EventType::AudioFileFound);
    assert_eq!(queues[1], (EventType::AlbumFound, vec!["app.ister.server.AlbumFound.test-node".to_string()]));
    assert_eq!(queues[2], (EventType::PersonFound, vec!["app.ister.server.PersonFound.test-node".to_string()]));
    assert_eq!(queues.len(), 3);
    world.close().await;
}

#[tokio::test]
async fn an_album_that_is_gone_changes_nothing() {
    let Some(world) = World::create().await else { return };
    let (_ctx, album) = an_album(&world, 2024).await;
    support::insert_text(&world, "album_entity_id", album.id, "Kept", None).await;
    AlbumFoundHandler::new(world.deps.clone()).handle(album_found(Uuid::new_v4())).await.unwrap();
    assert_eq!(world.count("metadata_entity").await, 1);
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn the_texts_of_the_album_go_and_its_nfo_is_read_again() {
    let Some(world) = World::create().await else { return };
    let (ctx, album) = an_album(&world, 2024).await;
    support::insert_text(&world, "album_entity_id", album.id, "Old title", None).await;
    let nfo = format!("{}/ArtistName/AlbumName (2024)/album.nfo", ctx.directory.path);
    support::register_nfo(&world, &ctx, &nfo).await;

    AlbumFoundHandler::new(world.deps.clone()).handle(album_found(album.id)).await.unwrap();

    assert_eq!(world.count("metadata_entity").await, 0);
    let sent = world.sent();
    let requests = nfo_requests(&sent);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].0, "app.ister.server.NfoFileFound.music-dir");
    assert_eq!(requests[0].1.event_type, Some(EventType::NfoFileFound));
    assert_eq!(requests[0].1.directory_entity_uuid, Some(ctx.directory.id));
    assert_eq!(requests[0].1.path.as_deref(), Some(nfo.as_str()));
    // The search index follows the texts that went.
    let indexed = index_requests(&sent);
    assert_eq!(indexed.len(), 1);
    assert_eq!(
        (indexed[0].entity_type, indexed[0].entity_id, indexed[0].action),
        (Some(SearchEntityType::Album), Some(album.id), Some(SearchIndexAction::Upsert))
    );
    assert!(scan_requests(&sent).is_empty());
    world.close().await;
}

#[tokio::test]
async fn an_album_without_a_year_lives_in_a_folder_of_its_name_only() {
    let Some(world) = World::create().await else { return };
    let (ctx, album) = an_album(&world, 0).await;
    // An NFO in a folder with a year is that of another album.
    support::register_nfo(&world, &ctx, &format!("{}/ArtistName/AlbumName (2024)/album.nfo", ctx.directory.path)).await;
    let handler = AlbumFoundHandler::new(world.deps.clone());
    handler.handle(album_found(album.id)).await.unwrap();
    assert!(nfo_requests(&world.sent()).is_empty());

    let nfo = format!("{}/ArtistName/AlbumName/album.nfo", ctx.directory.path);
    support::register_nfo(&world, &ctx, &nfo).await;
    handler.handle(album_found(album.id)).await.unwrap();
    let requests = nfo_requests(&world.sent());
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].1.path.as_deref(), Some(nfo.as_str()));
    world.close().await;
}

#[tokio::test]
async fn the_artwork_in_the_album_folder_is_scanned_again() {
    let Some(world) = World::create().await else { return };
    let (ctx, album) = an_album(&world, 2024).await;
    let cover = world.write(&ctx, "ArtistName/AlbumName (2024)/cover.jpg", &[1, 2, 3]);
    world.write(&ctx, "ArtistName/AlbumName (2024)/01 - Track.mp3", b"not an image");
    world.write(&ctx, "ArtistName/AlbumName (2024)/album.nfo", b"<album/>");

    AlbumFoundHandler::new(world.deps.clone()).handle(album_found(album.id)).await.unwrap();

    let sent = world.sent();
    let requests = scan_requests(&sent);
    assert_eq!(requests.len(), 1);
    let (queue, request) = &requests[0];
    assert_eq!(queue, "app.ister.server.FileScanRequested.music-dir");
    assert_eq!(request.event_type, Some(EventType::FileScanRequested));
    assert_eq!(request.path.as_deref(), Some(cover.as_str()));
    assert_eq!(request.regular_file, Some(true));
    assert_eq!(request.size, 3);
    assert!(request.last_modified.is_some());
    assert_eq!(request.directory_entity_uuid, Some(ctx.directory.id));
    // The NFO is on disk, but the scan never registered it: nothing to read again.
    assert!(nfo_requests(&sent).is_empty());
    world.close().await;
}

#[tokio::test]
async fn an_album_folder_without_artwork_asks_for_no_scan() {
    let Some(world) = World::create().await else { return };
    let (ctx, album) = an_album(&world, 2024).await;
    world.write(&ctx, "ArtistName/AlbumName (2024)/01 - Track.mp3", b"not an image");
    AlbumFoundHandler::new(world.deps.clone()).handle(album_found(album.id)).await.unwrap();
    assert!(scan_requests(&world.sent()).is_empty());
    world.close().await;
}

#[tokio::test]
async fn the_album_requests_leave_when_the_texts_are_gone() {
    let Some(world) = World::create().await else { return };
    let (ctx, album) = an_album(&world, 2024).await;
    support::insert_text(&world, "album_entity_id", album.id, "Old title", None).await;
    world.write(&ctx, "ArtistName/AlbumName (2024)/cover.jpg", &[1]);
    support::register_nfo(&world, &ctx, &format!("{}/ArtistName/AlbumName (2024)/album.nfo", ctx.directory.path)).await;

    AlbumFoundHandler::new(world.deps.clone()).handle(album_found(album.id)).await.unwrap();

    // What reads the NFO writes texts of its own: by the time it is asked to, the delete is done.
    assert_eq!(world.count("metadata_entity").await, 0);
    let queues = world.sent_queues();
    assert_eq!(queues, ["app.ister.server.NfoFileFound.music-dir", "app.ister.server.FileScanRequested.music-dir"]);
    world.close().await;
}

#[tokio::test]
async fn directories_of_other_libraries_and_other_nodes_are_not_looked_in() {
    let Some(world) = World::create().await else { return };
    let (ctx, album) = an_album(&world, 2024).await;
    // The same folder in a directory of another library, with an NFO and a cover.
    let movies = support::directory(&world, "MOVIE", "movies-dir").await;
    world.write(&movies, "ArtistName/AlbumName (2024)/cover.jpg", &[1]);
    support::register_nfo(&world, &movies, &format!("{}/ArtistName/AlbumName (2024)/album.nfo", movies.directory.path))
        .await;
    // And in a directory of the album's own library that this node is not attached to.
    let elsewhere = world.local_directory("music-elsewhere", ctx.library.as_ref().unwrap()).await;
    world.write(&elsewhere, "ArtistName/AlbumName (2024)/cover.jpg", &[1]);

    AlbumFoundHandler::new(world.deps.clone()).handle(album_found(album.id)).await.unwrap();
    assert_eq!(world.sent_queues(), Vec::<String>::new());
    world.close().await;
}

#[tokio::test]
async fn the_artwork_of_an_album_in_s3_is_scanned_again() {
    let Some(world) = World::create().await else { return };
    let library = world.library("MUSIC").await;
    let ctx = world.s3_directory("music-s3", &library, "music").await;
    let artist = support::person(&world, Some(library.id), "ArtistName", None).await;
    let album = support::album(&world, &artist, "AlbumName", 2024).await;
    let cover = world.put(&ctx, "ArtistName/AlbumName (2024)/folder.jpg", &[1, 2, 3, 4]);
    world.put(&ctx, "ArtistName/AlbumName (2024)/01 - Track.mp3", b"not an image");
    world.put(&ctx, "ArtistName/AlbumName (2024)/scans/booklet.jpg", &[1]);
    let nfo = format!("{}/ArtistName/AlbumName (2024)/album.nfo", ctx.directory.path);
    support::register_nfo(&world, &ctx, &nfo).await;

    AlbumFoundHandler::new(world.deps.clone()).handle(album_found(album.id)).await.unwrap();

    let sent = world.sent();
    let requests = scan_requests(&sent);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].0, "app.ister.server.FileScanRequested.music-s3");
    assert_eq!(requests[0].1.path.as_deref(), Some(cover.as_str()));
    assert_eq!(requests[0].1.size, 4);
    assert_eq!(nfo_requests(&sent)[0].1.path.as_deref(), Some(nfo.as_str()));
    world.close().await;
}

#[tokio::test]
async fn a_person_who_is_gone_changes_nothing() {
    let Some(world) = World::create().await else { return };
    let ctx = support::directory(&world, "MUSIC", "music-dir").await;
    let artist = support::person(&world, Some(support::library_id(&ctx)), "ArtistName", None).await;
    support::insert_text(&world, "person_entity_id", artist.id, "Kept", None).await;
    PersonFoundHandler::new(world.deps.clone()).handle(person_found(Uuid::new_v4())).await.unwrap();
    assert_eq!(world.count("metadata_entity").await, 1);
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn the_texts_of_the_artist_go_and_the_nfo_is_read_again() {
    let Some(world) = World::create().await else { return };
    let ctx = support::directory(&world, "MUSIC", "music-dir").await;
    let artist = support::person(&world, Some(support::library_id(&ctx)), "ArtistName", None).await;
    support::insert_text(&world, "person_entity_id", artist.id, "Old biography", None).await;
    let nfo = format!("{}/ArtistName/artist.nfo", ctx.directory.path);
    support::register_nfo(&world, &ctx, &nfo).await;

    PersonFoundHandler::new(world.deps.clone()).handle(person_found(artist.id)).await.unwrap();

    assert_eq!(world.count("metadata_entity").await, 0);
    let sent = world.sent();
    let requests = nfo_requests(&sent);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].0, "app.ister.server.NfoFileFound.music-dir");
    assert_eq!(requests[0].1.directory_entity_uuid, Some(ctx.directory.id));
    assert_eq!(requests[0].1.path.as_deref(), Some(nfo.as_str()));
    let indexed = index_requests(&sent);
    assert_eq!(indexed.len(), 1);
    assert_eq!(
        (indexed[0].entity_type, indexed[0].entity_id, indexed[0].action),
        (Some(SearchEntityType::Person), Some(artist.id), Some(SearchIndexAction::Upsert))
    );
    world.close().await;
}

#[tokio::test]
async fn an_artist_without_a_registered_nfo_asks_for_none() {
    let Some(world) = World::create().await else { return };
    let ctx = support::directory(&world, "MUSIC", "music-dir").await;
    let artist = support::person(&world, Some(support::library_id(&ctx)), "ArtistName", None).await;
    PersonFoundHandler::new(world.deps.clone()).handle(person_found(artist.id)).await.unwrap();
    assert_eq!(world.sent_queues(), Vec::<String>::new());
    world.close().await;
}

#[tokio::test]
async fn the_folders_of_other_libraries_are_not_the_artists() {
    let Some(world) = World::create().await else { return };
    let ctx = support::directory(&world, "MUSIC", "music-dir").await;
    let artist = support::person(&world, Some(support::library_id(&ctx)), "ArtistName", None).await;
    let movies = support::directory(&world, "MOVIE", "movies-dir").await;
    world.write(&movies, "ArtistName/artist.jpg", &[1]);
    support::register_nfo(&world, &movies, &format!("{}/ArtistName/artist.nfo", movies.directory.path)).await;
    // Somebody known from the cast of a film only has no folder at all.
    let actor = support::person(&world, None, "ArtistName", None).await;

    let handler = PersonFoundHandler::new(world.deps.clone());
    handler.handle(person_found(artist.id)).await.unwrap();
    handler.handle(person_found(actor.id)).await.unwrap();
    assert_eq!(world.sent_queues(), Vec::<String>::new());
    world.close().await;
}

#[tokio::test]
async fn the_artwork_in_the_artist_folder_is_scanned_again() {
    let Some(world) = World::create().await else { return };
    let ctx = support::directory(&world, "MUSIC", "music-dir").await;
    let artist = support::person(&world, Some(support::library_id(&ctx)), "ArtistName", None).await;
    let portrait = world.write(&ctx, "ArtistName/artist.png", &[1, 2, 3]);
    let background = world.write(&ctx, "ArtistName/background.png", &[1, 2, 3, 4]);
    world.write(&ctx, "ArtistName/artist.nfo", b"<artist/>");
    world.write(&ctx, "ArtistName/notes.txt", b"not an image");
    // An album's cover belongs to the album, not to the artist.
    world.write(&ctx, "ArtistName/AlbumName (2024)/cover.png", &[1]);

    PersonFoundHandler::new(world.deps.clone()).handle(person_found(artist.id)).await.unwrap();

    let requests = scan_requests(&world.sent());
    let mut paths: Vec<_> = requests.iter().map(|(_, request)| request.path.clone().unwrap()).collect();
    paths.sort();
    assert_eq!(paths, [portrait, background]);
    for (queue, request) in &requests {
        assert_eq!(queue, "app.ister.server.FileScanRequested.music-dir");
        assert_eq!(request.regular_file, Some(true));
        assert_eq!(request.directory_entity_uuid, Some(ctx.directory.id));
        assert_eq!(request.event_type, Some(EventType::FileScanRequested));
    }
    world.close().await;
}

#[tokio::test]
async fn an_artist_without_a_folder_asks_for_no_scan() {
    let Some(world) = World::create().await else { return };
    let ctx = support::directory(&world, "MUSIC", "music-dir").await;
    let artist = support::person(&world, Some(support::library_id(&ctx)), "ArtistName", None).await;
    PersonFoundHandler::new(world.deps.clone()).handle(person_found(artist.id)).await.unwrap();
    assert!(scan_requests(&world.sent()).is_empty());
    world.close().await;
}

#[tokio::test]
async fn the_folder_of_an_author_may_carry_the_birth_year() {
    let Some(world) = World::create().await else { return };
    let ctx = support::directory(&world, "BOOK", "books-dir").await;
    let author = support::person(&world, Some(support::library_id(&ctx)), "Owl", Some(1950)).await;
    std::fs::create_dir_all(format!("{}/Owl (1950)/Night Flight (2015)", ctx.directory.path)).unwrap();
    let portrait = world.write(&ctx, "Owl (1950)/artist.jpg", &[1]);
    world.write(&ctx, "Owl (1950)/Loose Book.epub", b"not an image");
    let nfo = format!("{}/Owl (1950)/artist.nfo", ctx.directory.path);
    support::register_nfo(&world, &ctx, &nfo).await;

    PersonFoundHandler::new(world.deps.clone()).handle(person_found(author.id)).await.unwrap();

    let sent = world.sent();
    let nfos = nfo_requests(&sent);
    assert_eq!(nfos.len(), 1);
    assert_eq!(nfos[0].0, "app.ister.server.NfoFileFound.books-dir");
    assert_eq!(nfos[0].1.path.as_deref(), Some(nfo.as_str()));
    let scans = scan_requests(&sent);
    assert_eq!(scans.len(), 1);
    assert_eq!(scans[0].0, "app.ister.server.FileScanRequested.books-dir");
    assert_eq!(scans[0].1.path.as_deref(), Some(portrait.as_str()));
    world.close().await;
}

#[tokio::test]
async fn the_artist_requests_leave_when_the_texts_are_gone() {
    let Some(world) = World::create().await else { return };
    let ctx = support::directory(&world, "MUSIC", "music-dir").await;
    let artist = support::person(&world, Some(support::library_id(&ctx)), "ArtistName", None).await;
    support::insert_text(&world, "person_entity_id", artist.id, "Old biography", None).await;
    world.write(&ctx, "ArtistName/artist.png", &[1]);
    support::register_nfo(&world, &ctx, &format!("{}/ArtistName/artist.nfo", ctx.directory.path)).await;

    PersonFoundHandler::new(world.deps.clone()).handle(person_found(artist.id)).await.unwrap();

    assert_eq!(world.count("metadata_entity").await, 0);
    let queues = world.sent_queues();
    assert_eq!(queues, ["app.ister.server.NfoFileFound.music-dir", "app.ister.server.FileScanRequested.music-dir"]);
    world.close().await;
}
