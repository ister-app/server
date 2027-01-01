//! What a scan writes for the files of music, book and comic libraries.

mod common;

use std::process::Command;

use common::world::{World, has_ffmpeg};
use ister_wire::EventType;
use ister_wire::messages::{AudioFileFoundData, ComicFileFoundData, EpubFileFoundData, ImageFoundData};
use uuid::Uuid;

/// A second of sound with these tags.
fn song(path: &str, tags: &[(&str, &str)]) {
    let mut command = Command::new("ffmpeg");
    command.args(["-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=330:duration=1"]);
    for (name, value) in tags {
        command.args(["-metadata", &format!("{name}={value}")]);
    }
    assert!(command.arg(path).status().unwrap().success());
}

#[tokio::test]
async fn a_track_gets_its_artist_album_and_track_from_the_path() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;
    let path = world.write(&ctx, "Artist/Album (2024)/01 - Track.flac", b"audio");
    world.file_scan(&ctx, &path, 5000).await;

    let artist: Uuid = world.value("select id from person_entity where name = 'Artist'").await;
    let album: Uuid = world.value("select id from album_entity where name = 'Album' and release_year = 2024").await;
    let track: Uuid = world.value("select id from track_entity where number = 1 and disc_number = 1").await;
    assert_eq!(world.value::<Uuid>("select person_entity_id from album_entity").await, artist);
    assert_eq!(world.value::<Uuid>("select album_entity_id from track_entity").await, album);
    let file = world.media_file(&ctx, &path).await.unwrap();
    assert_eq!(file.track_entity_id, Some(track));
    assert_eq!(file.size, 5000);
    let found: Vec<AudioFileFoundData> = world.sent_of(EventType::AudioFileFound);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].track_entity_uuid, Some(track));
    assert_eq!(found[0].chapter_entity_uuid, None);
    assert_eq!(found[0].directory_entity_uuid, Some(ctx.directory.id));
    assert_eq!(found[0].path.as_deref(), Some(path.as_str()));

    // The file is known with the right track: nothing is written, nothing is sent.
    world.file_scan(&ctx, &path, 5000).await;
    assert!(world.sent().is_empty());
    assert_eq!(world.count("media_file_entity").await, 1);
    world.close().await;
}

#[tokio::test]
async fn a_known_file_on_the_wrong_track_or_on_none_is_put_on_the_right_one() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;
    let path = world.write(&ctx, "Artist/Album (2024)/01 - Track.flac", b"audio");
    let other = world.write(&ctx, "Artist/Album (2024)/02 - Other.flac", b"audio");
    world.file_scan(&ctx, &path, 5000).await;
    world.file_scan(&ctx, &other, 5000).await;
    let right: Uuid = world.value("select id from track_entity where number = 1").await;
    let wrong: Uuid = world.value("select id from track_entity where number = 2").await;
    world.sent();

    world.execute(&format!("update media_file_entity set track_entity_id = '{wrong}' where path = '{path}'")).await;
    world.file_scan(&ctx, &path, 5000).await;
    assert_eq!(world.media_file(&ctx, &path).await.unwrap().track_entity_id, Some(right));
    let found: Vec<AudioFileFoundData> = world.sent_of(EventType::AudioFileFound);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].track_entity_uuid, Some(right));

    world.execute(&format!("update media_file_entity set track_entity_id = null where path = '{path}'")).await;
    world.file_scan(&ctx, &path, 5000).await;
    assert_eq!(world.media_file(&ctx, &path).await.unwrap().track_entity_id, Some(right));
    assert_eq!(world.sent_of::<AudioFileFoundData>(EventType::AudioFileFound).len(), 1);
    world.close().await;
}

#[tokio::test]
async fn an_album_without_an_artist_folder_goes_by_the_album_artist_tag() {
    let Some(world) = World::create().await else { return };
    if !has_ffmpeg() {
        return;
    }
    let ctx = world.library_directory("MUSIC", "music").await;
    let path = world.write(&ctx, "Album (2024)/01 - Track.mp3", b"");
    song(&path, &[("album_artist", "Tag Artist feat. Guest"), ("artist", "Somebody Else")]);
    world.file_scan(&ctx, &path, 5000).await;
    assert_eq!(world.value::<String>("select name from person_entity").await, "Tag Artist");
    assert_eq!(world.count("album_entity where name = 'Album' and release_year = 2024").await, 1);

    // The cover next to it goes to the album its sibling track is on.
    world.sent();
    let cover = world.write(&ctx, "Album (2024)/cover.jpg", b"jpg");
    world.file_scan(&ctx, &cover, 3).await;
    let album: Uuid = world.value("select id from album_entity").await;
    assert_eq!(world.value::<Option<Uuid>>("select album_entity_id from image_entity").await, Some(album));
    assert_eq!(world.count("album_entity").await, 1);
    assert_eq!(world.count("person_entity").await, 1);
    world.close().await;
}

#[tokio::test]
async fn a_file_whose_tags_cannot_be_read_goes_by_the_name_of_its_folder() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;
    let path = world.write(&ctx, "Album (2024)/01 - Track.flac", b"not audio at all");
    world.file_scan(&ctx, &path, 5000).await;
    assert_eq!(world.value::<String>("select name from person_entity").await, "Album");
    assert_eq!(world.count("media_file_entity").await, 1);
    world.close().await;
}

#[tokio::test]
async fn the_cover_of_a_flat_album_reads_the_album_artist_of_the_audio_next_to_it_before_the_tracks_are_scanned() {
    let Some(world) = World::create().await else { return };
    if !has_ffmpeg() {
        return;
    }
    let ctx = world.library_directory("MUSIC", "music").await;
    let audio = world.write(&ctx, "Album (2024)/01 - Track.mp3", b"");
    song(&audio, &[("album_artist", "Tag Artist")]);
    let cover = world.write(&ctx, "Album (2024)/cover.jpg", b"jpg");
    world.file_scan(&ctx, &cover, 3).await;
    assert_eq!(world.value::<String>("select name from person_entity").await, "Tag Artist");
    // The audio scan then arrives at the very same album.
    world.file_scan(&ctx, &audio, 100).await;
    assert_eq!(world.count("album_entity").await, 1);
    assert_eq!(world.count("person_entity").await, 1);
    world.close().await;
}

#[tokio::test]
async fn the_pictures_of_a_music_library_go_to_the_artist_and_the_album_and_make_no_show_or_film() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;
    let artist_picture = world.write(&ctx, "Artist/artist.jpg", b"jpg");
    world.file_scan(&ctx, &artist_picture, 3).await;
    let artist: Uuid = world.value("select id from person_entity where name = 'Artist'").await;
    let found: Vec<ImageFoundData> = world.sent_of(EventType::ImageFound);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].person_entity_id, Some(artist));

    let cover = world.write(&ctx, "Artist/Album (2024)/cover.jpg", b"jpg");
    world.file_scan(&ctx, &cover, 3).await;
    let album: Uuid = world.value("select id from album_entity where name = 'Album' and release_year = 2024").await;
    let found: Vec<ImageFoundData> = world.sent_of(EventType::ImageFound);
    assert_eq!(found[0].album_entity_id, Some(album));
    assert_eq!(world.count("show_entity").await + world.count("movie_entity").await, 0);
    assert_eq!(world.count("image_entity").await, 2);
    world.close().await;
}

#[tokio::test]
async fn the_cover_of_an_album_goes_to_the_album_of_the_tracks_next_to_it_whatever_the_folder_says() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;
    let audio = world.write(&ctx, "Artist/Album (2024)/01 - Track.flac", b"audio");
    world.file_scan(&ctx, &audio, 5).await;
    // An album from before its name came from the path: no scanner derives this name again.
    world.execute("update album_entity set name = 'Old Tag Name', release_year = 1999").await;
    let cover = world.write(&ctx, "Artist/Album (2024)/cover.jpg", b"jpg");
    world.file_scan(&ctx, &cover, 3).await;
    assert_eq!(world.count("album_entity").await, 1);
    let album: Uuid = world.value("select id from album_entity").await;
    assert_eq!(world.value::<Option<Uuid>>("select album_entity_id from image_entity").await, Some(album));
    world.close().await;
}

#[tokio::test]
async fn a_chapter_of_an_audiobook_gets_its_author_book_and_chapter() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("BOOK", "books").await;
    let path = world.write(&ctx, "Author/Book/001_Chapter.mp3", b"audio");
    world.file_scan(&ctx, &path, 5000).await;
    let author: Uuid = world.value("select id from person_entity where name = 'Author'").await;
    let book: Uuid = world.value("select id from book_entity where name = 'Book'").await;
    let chapter: Uuid = world.value("select id from chapter_entity where number = 1").await;
    assert_eq!(world.value::<Option<Uuid>>("select person_entity_id from book_entity").await, Some(author));
    assert_eq!(world.value::<Uuid>("select book_entity_id from chapter_entity").await, book);
    assert_eq!(world.media_file(&ctx, &path).await.unwrap().chapter_entity_id, Some(chapter));
    let found: Vec<AudioFileFoundData> = world.sent_of(EventType::AudioFileFound);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].chapter_entity_uuid, Some(chapter));
    assert_eq!(found[0].track_entity_uuid, None);

    // Known with its chapter: left alone.
    world.file_scan(&ctx, &path, 5000).await;
    assert!(world.sent().is_empty());

    // On another chapter: put right and read again.
    let second = world.write(&ctx, "Author/Book/002_Next.mp3", b"audio");
    world.file_scan(&ctx, &second, 5000).await;
    let wrong: Uuid = world.value("select id from chapter_entity where number = 2").await;
    world.sent();
    world.execute(&format!("update media_file_entity set chapter_entity_id = '{wrong}' where path = '{path}'")).await;
    world.file_scan(&ctx, &path, 5000).await;
    assert_eq!(world.media_file(&ctx, &path).await.unwrap().chapter_entity_id, Some(chapter));
    assert_eq!(world.sent_of::<AudioFileFoundData>(EventType::AudioFileFound).len(), 1);
    world.close().await;
}

#[tokio::test]
async fn an_epub_is_attached_to_its_book() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("BOOK", "books").await;
    let path = world.write(&ctx, "Author/Book.epub", b"epub");
    world.file_scan(&ctx, &path, 4).await;
    let book: Uuid = world.value("select id from book_entity where name = 'Book'").await;
    let file = world.media_file(&ctx, &path).await.unwrap();
    assert_eq!(file.book_entity_id, Some(book));
    let found: Vec<EpubFileFoundData> = world.sent_of(EventType::EpubFileFound);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].book_entity_uuid, Some(book));
    assert_eq!(found[0].media_file_entity_uuid, Some(file.id));
    assert_eq!(found[0].path.as_deref(), Some(path.as_str()));

    world.file_scan(&ctx, &path, 4).await;
    assert!(world.sent().is_empty(), "an unchanged file is not read again");

    // Attached to another book, or to none: put right and read again.
    let other = world.write(&ctx, "Author/Other.epub", b"epub");
    world.file_scan(&ctx, &other, 4).await;
    let wrong: Uuid = world.value("select id from book_entity where name = 'Other'").await;
    world.sent();
    for value in [format!("'{wrong}'"), "null".to_string()] {
        world.execute(&format!("update media_file_entity set book_entity_id = {value} where path = '{path}'")).await;
        world.file_scan(&ctx, &path, 4).await;
        assert_eq!(world.media_file(&ctx, &path).await.unwrap().book_entity_id, Some(book));
        let found: Vec<EpubFileFoundData> = world.sent_of(EventType::EpubFileFound);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].media_file_entity_uuid, Some(file.id));
    }
    world.close().await;
}

#[tokio::test]
async fn the_formats_of_one_comic_volume_arrive_at_one_volume() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("COMIC", "comics").await;
    let cbz = world.write(&ctx, "Saga (2012)/Vol 2 - The Marsh.cbz", b"zip");
    let epub = world.write(&ctx, "Saga (2012)/Vol 2 - The Marsh.epub", b"zip");
    world.file_scan(&ctx, &cbz, 3).await;
    let series: Uuid = world.value("select id from series_entity where name = 'Saga'").await;
    let volume: Uuid = world.value("select id from book_entity").await;
    assert_eq!(world.value::<Option<Uuid>>("select series_entity_id from book_entity").await, Some(series));
    assert_eq!(world.value::<Option<f64>>("select series_index::float8 from book_entity").await, Some(2.0));
    let comic: Vec<ComicFileFoundData> = world.sent_of(EventType::ComicFileFound);
    assert_eq!(comic.len(), 1);
    assert_eq!(comic[0].book_entity_uuid, Some(volume));
    assert_eq!(comic[0].path.as_deref(), Some(cbz.as_str()));
    assert_eq!(comic[0].media_file_entity_uuid, world.media_file(&ctx, &cbz).await.map(|file| file.id));

    world.file_scan(&ctx, &epub, 3).await;
    assert_eq!(world.count("book_entity").await, 1);
    let found: Vec<EpubFileFoundData> = world.sent_of(EventType::EpubFileFound);
    assert_eq!(found.len(), 1, "an epub volume is read by the epub pipeline");
    assert_eq!(found[0].book_entity_uuid, Some(volume));

    world.file_scan(&ctx, &cbz, 3).await;
    assert!(world.sent().is_empty());

    let cover = world.write(&ctx, "Saga (2012)/cover.jpg", b"jpg");
    world.file_scan(&ctx, &cover, 3).await;
    assert_eq!(world.value::<Option<Uuid>>("select series_entity_id from image_entity").await, Some(series));
    world.close().await;
}
