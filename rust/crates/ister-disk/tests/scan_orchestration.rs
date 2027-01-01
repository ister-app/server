//! The scan of a directory as a whole: the walk on disk and in a bucket, what it remembers, the
//! sweep of rows whose file is gone, and what every scan ends with.

mod common;

use std::time::Duration;

use common::world::World;
use ister_core::HandlerError;
use ister_disk::scan::handlers::SCAN_LOCK_NAMESPACE;
use ister_disk::scan::{ScannedCache, album_folder_names, library, unfinished};
use ister_disk::store::DirectoryContext;
use ister_disk::{Events, LibraryType};
use ister_wire::EventType;
use ister_wire::messages::{
    AudioFileFoundData, FileScanRequestedData, MediaFileFoundData, NfoFileFoundData, SubtitleFileFoundData,
};
use uuid::Uuid;

async fn row(world: &World, table: &str, ctx: &DirectoryContext, path: &str, more: &str) -> Uuid {
    let id = Uuid::new_v4();
    let (columns, values) = match table {
        "image_entity" => (", type, selected", ", 'COVER', false"),
        "media_file_entity" => (", size, game_entry_file", ", 1, true"),
        "other_path_file_entity" => (", path_file_type", ", 'NFO'"),
        _ => ("", ""),
    };
    world
        .execute(&format!(
            "insert into {table} (id, date_created, date_updated, directory_entity_id, path{columns})
             values ('{id}', now() - interval '2 hours', now(), '{}', '{path}'{values})",
            ctx.directory.id
        ))
        .await;
    if !more.is_empty() {
        world.execute(&format!("update {table} set {more} where id = '{id}'")).await;
    }
    id
}

async fn scan_requests(world: &World) -> Vec<FileScanRequestedData> {
    world.sent_of(EventType::FileScanRequested)
}

#[tokio::test]
async fn rows_of_paths_that_were_not_seen_are_removed() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    row(&world, "image_entity", &ctx, "/path", "").await;
    let gone = row(&world, "media_file_entity", &ctx, "/path2", "").await;
    world.stream(gone, "VIDEO", 1920, "").await;
    row(&world, "other_path_file_entity", &ctx, "/path3", "").await;

    let mut conn = world.pool().acquire().await.unwrap();
    let mut cache = ScannedCache::load(&mut conn, ctx.directory.id).await.unwrap();
    assert!(cache.found_path("/path"));
    assert!(cache.found_path("/path3"));
    assert!(!cache.found_path("/never-seen-before"));
    assert_eq!(cache.not_scanned(), 1);
    cache.remove_not_scanned(&mut conn).await.unwrap();
    drop(conn);
    assert_eq!(world.count("image_entity").await, 1);
    assert_eq!(world.count("other_path_file_entity").await, 1);
    assert_eq!(world.count("media_file_entity").await, 0);
    assert_eq!(world.count("media_file_stream_entity").await, 0, "the streams go with their file");
    world.close().await;
}

#[tokio::test]
async fn a_photo_is_known_only_once_it_was_fully_read() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("PHOTO", "photos").await;
    let mut paths = Vec::new();
    for name in ["read.jpg", "unread.jpg", "clip.mov", "gone.jpg"] {
        let path = world.write(&ctx, &format!("p/{name}"), b"x");
        ister_disk::scan::register_photo(&world.deps, &ctx, &path, 1, None).await.unwrap().unwrap();
        paths.push(path);
    }
    world.execute("update photo_asset_entity set processed = true where file_name <> 'unread.jpg'").await;
    let new = format!("{}/p/new.jpg", ctx.directory.path);

    let mut conn = world.pool().acquire().await.unwrap();
    let mut cache = ScannedCache::load(&mut conn, ctx.directory.id).await.unwrap();
    assert!(cache.found_photo_path(&paths[0]), "nothing left to do");
    assert!(!cache.found_photo_path(&paths[1]), "offered to the scanner again");
    assert!(!cache.found_photo_path(&new), "never seen before");
    // A video is a photo asset and a media file row: both are struck off, neither is swept.
    assert!(cache.found_photo_path(&paths[2]));
    cache.remove_not_scanned(&mut conn).await.unwrap();
    drop(conn);
    assert_eq!(world.count("media_file_entity").await, 1);
    let left: Vec<String> = sqlx::query_scalar("select file_name from photo_asset_entity order by file_name")
        .fetch_all(world.pool())
        .await
        .unwrap();
    assert_eq!(left, ["clip.mov", "read.jpg", "unread.jpg"]);
    world.close().await;
}

#[tokio::test]
async fn the_audio_of_a_music_library_is_known_only_with_its_track() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;
    let with_track = world.write(&ctx, "Artist/Album/01 - One.flac", b"a");
    world.file_scan(&ctx, &with_track, 1).await;
    row(&world, "media_file_entity", &ctx, "/music/Artist/Album/02 - Two.flac", "").await;
    let mut conn = world.pool().acquire().await.unwrap();
    let mut cache = ScannedCache::load(&mut conn, ctx.directory.id).await.unwrap();
    assert!(cache.found_music_audio_path(&with_track));
    assert!(!cache.found_music_audio_path("/music/Artist/Album/02 - Two.flac"), "one without a track is offered again");
    assert!(!cache.found_music_audio_path("/music/Artist/Album/03 - New.flac"));
    assert_eq!(cache.not_scanned(), 0);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn the_walk_of_a_show_directory_asks_for_every_file_a_scanner_wants() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("SHOW", "shows").await;
    let mut wanted = Vec::new();
    for relative in [
        "Show (2024)/background.jpg",
        "Show (2024)/cover.jpg",
        "Show (2024)/tvshow.nfo",
        "Show (2024)/Season 01/cover.jpg",
        "Show (2024)/Season 01/s01e01.mkv",
        "Show (2024)/Season 01/s01e01.en.srt",
        "Show (2024)/Season 01/s01e01.jpg",
        "Show (2024)/Season 01/s01e02.mkv",
    ] {
        wanted.push(world.write(&ctx, relative, b"x"));
    }
    world.write(&ctx, ".trash/Old (2000)/Season 01/s01e01.mkv", b"x");
    world.write(&ctx, "random-folder/s01e01.mkv", b"x");
    world.scan(&ctx).await.unwrap();

    let requests = scan_requests(&world).await;
    let mut asked: Vec<String> = requests.iter().filter_map(|request| request.path.clone()).collect();
    asked.sort();
    wanted.sort();
    assert_eq!(asked, wanted);
    for request in &requests {
        assert_eq!(request.regular_file, Some(true));
        assert_eq!(request.size, 1);
        assert!(request.last_modified.is_some());
        assert_eq!(request.directory_entity_uuid, Some(ctx.directory.id));
    }

    // Once their rows are there a rescan asks for the video again: that pass runs the backfills.
    for request in requests {
        world.file_scan(&ctx, request.path.as_deref().unwrap(), request.size).await;
    }
    world.sent();
    world.scan(&ctx).await.unwrap();
    let mut again: Vec<String> = scan_requests(&world).await.into_iter().filter_map(|request| request.path).collect();
    again.sort();
    // So is a picture no image type is read from: it got no row, so it is met as new every time.
    let mut expected: Vec<String> =
        wanted.iter().filter(|path| path.ends_with(".mkv") || path.ends_with("s01e01.jpg")).cloned().collect();
    expected.sort();
    assert_eq!(again, expected);
    assert_eq!(world.count("media_file_entity").await, 2, "nothing is swept while the files are there");
    assert_eq!(world.count("image_entity").await, 3);
    world.close().await;
}

#[tokio::test]
async fn a_scan_removes_the_rows_of_files_that_are_gone_and_what_they_leave_empty() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;
    let stays = world.write(&ctx, "Artist/Album (2024)/01 - Stays.flac", b"a");
    let goes = world.write(&ctx, "Artist/Album (2024)/02 - Goes.flac", b"a");
    let cover = world.write(&ctx, "Artist/Album (2024)/cover.jpg", b"j");
    for path in [&stays, &goes, &cover] {
        world.file_scan(&ctx, path, 1).await;
    }
    std::fs::remove_file(&goes).unwrap();
    std::fs::remove_file(&cover).unwrap();
    world.sent();
    world.scan(&ctx).await.unwrap();
    assert!(world.media_file(&ctx, &goes).await.is_none());
    assert!(world.media_file(&ctx, &stays).await.is_some());
    assert_eq!(world.count("image_entity").await, 0);
    assert_eq!(world.count("track_entity").await, 1, "a track without a file goes too");
    assert_eq!(world.count("album_entity").await, 1);
    world.close().await;
}

#[tokio::test]
async fn the_walk_of_a_bucket_prunes_like_the_walk_of_a_disk() {
    let Some(world) = World::create().await else { return };
    let library = world.library("SHOW").await;
    let ctx = world.s3_directory("shows-s3", &library, "library/shows").await;
    let video = world.put(&ctx, "Show (2024)/Season 01/s01e01.mkv", b"video");
    let subtitle = world.put(&ctx, "Show (2024)/Season 01/s01e01.en.srt", b"sub");
    let nfo = world.put(&ctx, "Show (2024)/tvshow.nfo", b"<tvshow/>");
    world.put(&ctx, ".trash/Old (2000)/Season 01/s01e01.mkv", b"x");
    world.put(&ctx, "random-folder/s01e01.mkv", b"x");
    world.s3.insert("library/movies/Movie (2020)/Movie (2020).mkv", b"not in this directory".to_vec());
    world.scan(&ctx).await.unwrap();

    let sent = world.sent();
    assert!(sent.iter().all(|message| message.queue == "app.ister.server.FileScanRequested.shows-s3"));
    let requests: Vec<FileScanRequestedData> = sent.iter().filter_map(|message| message.as_message()).collect();
    let mut asked: Vec<String> = requests.iter().filter_map(|request| request.path.clone()).collect();
    asked.sort();
    let mut wanted = vec![video.clone(), subtitle, nfo];
    wanted.sort();
    assert_eq!(asked, wanted);
    assert_eq!(video, "s3://media/library/shows/Show (2024)/Season 01/s01e01.mkv");
    for request in &requests {
        assert_eq!(request.regular_file, Some(true));
        assert!(request.size > 0);
        assert_eq!(request.directory_entity_uuid, Some(ctx.directory.id));
    }

    // The rows keep the uri, and the sweep of a later scan leaves what was seen.
    for request in requests {
        world.file_scan(&ctx, request.path.as_deref().unwrap(), request.size).await;
    }
    assert!(world.media_file(&ctx, &video).await.is_some());
    world.scan(&ctx).await.unwrap();
    assert!(world.media_file(&ctx, &video).await.is_some());
    assert_eq!(world.count("other_path_file_entity").await, 2);
    world.close().await;
}

#[tokio::test]
async fn a_directory_without_a_prefix_is_walked_from_the_root_of_the_bucket() {
    let Some(world) = World::create().await else { return };
    let library = world.library("SHOW").await;
    let ctx = world.s3_directory("shows-s3", &library, "").await;
    world.execute("update directory_entity set path = 's3://media' where name = 'shows-s3'").await;
    let ctx = ister_disk::store::directory_context(world.pool(), Some(ctx.directory.id)).await.unwrap();
    world.s3.insert("Show (2024)/Season 01/s01e01.mkv", b"video".to_vec());
    world.scan(&ctx).await.unwrap();
    let requests = scan_requests(&world).await;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path.as_deref(), Some("s3://media/Show (2024)/Season 01/s01e01.mkv"));
    world.close().await;
}

#[tokio::test]
async fn a_directory_whose_uri_is_on_another_bucket_is_refused() {
    let Some(world) = World::create().await else { return };
    let library = world.library("SHOW").await;
    let ctx = world.s3_directory("shows-s3", &library, "library").await;
    world.execute("update directory_entity set path = 's3://other-bucket/library' where name = 'shows-s3'").await;
    let error = world.scan(&ctx).await.unwrap_err();
    assert!(matches!(error, HandlerError::Permanent(_)), "{error:?}");
    world.close().await;
}

#[tokio::test]
async fn a_directory_that_is_being_scanned_elsewhere_is_left_to_that_scan() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    world.write(&ctx, "Heat (1995).mkv", b"video");
    let mut elsewhere = world.pool().begin().await.unwrap();
    let locked: bool = sqlx::query_scalar("select pg_try_advisory_xact_lock($1, hashtext(cast($2 as text)))")
        .bind(SCAN_LOCK_NAMESPACE)
        .bind(ctx.directory.id)
        .fetch_one(&mut *elsewhere)
        .await
        .unwrap();
    assert!(locked);
    world.scan(&ctx).await.unwrap();
    assert!(world.sent().is_empty(), "the request is dropped");
    elsewhere.rollback().await.unwrap();
    world.scan(&ctx).await.unwrap();
    assert_eq!(world.sent().len(), 1);
    world.close().await;
}

#[tokio::test]
async fn a_scan_of_a_directory_that_is_not_there_fails() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let mut unknown = ctx.clone();
    unknown.directory.id = Uuid::new_v4();
    assert!(world.scan(&unknown).await.is_err());
    std::fs::remove_dir_all(&ctx.directory.path).unwrap();
    assert!(world.scan(&ctx).await.is_err(), "a root that cannot be walked is an error, not an empty library");
    world.close().await;
}

#[tokio::test]
async fn a_file_no_scanner_wants_writes_nothing() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = world.write(&ctx, "notes.txt", b"text");
    world.file_scan(&ctx, &path, 4).await;
    assert_eq!(world.count("media_file_entity").await + world.count("other_path_file_entity").await, 0);
    assert!(world.sent().is_empty());
    world.close().await;
}

async fn request_again(world: &World, ctx: &DirectoryContext) -> Vec<ister_disk::Sent> {
    let mut events = Events::new();
    let mut tx = world.pool().begin().await.unwrap();
    unfinished::request_again(&world.deps, &mut tx, ctx, &mut events).await.unwrap();
    tx.commit().await.unwrap();
    world.deps.publisher.publish(events).await.unwrap();
    world.sent()
}

#[tokio::test]
async fn a_file_that_was_never_analyzed_is_asked_for_once_per_run_of_the_server() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = world.write(&ctx, "Heat (1995).mkv", b"video");
    world.file_scan(&ctx, &path, 5).await;
    world.sent();

    // What was found in the last hour may simply still be waiting.
    assert!(request_again(&world, &ctx).await.is_empty());

    world.execute("update media_file_entity set date_created = now() - interval '61 minutes'").await;
    let sent = request_again(&world, &ctx).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, "app.ister.server.MediaFileFound.movies");
    let found: MediaFileFoundData = sent[0].as_message().unwrap();
    assert_eq!(found.path.as_deref(), Some(path.as_str()));
    assert_eq!(found.movie_entity_uuid, world.media_file(&ctx, &path).await.unwrap().movie_entity_id);
    assert!(request_again(&world, &ctx).await.is_empty(), "once per run");
    world.close().await;
}

#[tokio::test]
async fn an_analyzed_file_and_one_without_an_analysis_of_its_own_are_left_alone() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = world.write(&ctx, "Heat (1995).mkv", b"video");
    world.file_scan(&ctx, &path, 5).await;
    let file = world.media_file(&ctx, &path).await.unwrap();
    world.stream(file.id, "VIDEO", 1920, "").await;
    // A game file has nothing to analyze.
    row(&world, "media_file_entity", &ctx, "/m/game.sfc", "").await;
    world.execute("update media_file_entity set date_created = now() - interval '2 hours'").await;
    world.sent();
    assert!(request_again(&world, &ctx).await.is_empty());

    // A sidecar subtitle is not a stream of the file's own.
    world.execute("update media_file_stream_entity set codec_type = 'EXTERNAL_SUBTITLE'").await;
    assert_eq!(request_again(&world, &ctx).await.len(), 1);
    world.close().await;
}

#[tokio::test]
async fn unread_audio_and_books_are_asked_for_again_with_their_own_events() {
    let Some(world) = World::create().await else { return };
    let music = world.library_directory("MUSIC", "music").await;
    let track = world.write(&music, "Artist/Album/01 - One.flac", b"a");
    world.file_scan(&music, &track, 1).await;
    let books = world.library_directory("BOOK", "books").await;
    let epub = world.write(&books, "Author/Book.epub", b"e");
    world.file_scan(&books, &epub, 1).await;
    world.execute("update media_file_entity set date_created = now() - interval '2 hours'").await;
    world.sent();

    let sent = request_again(&world, &music).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, "app.ister.server.AudioFileFound.music");
    let audio: AudioFileFoundData = sent[0].as_message().unwrap();
    assert_eq!(audio.track_entity_uuid, world.media_file(&music, &track).await.unwrap().track_entity_id);

    let sent = request_again(&world, &books).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, "app.ister.server.EpubFileFound.books");

    world.close().await;
}

#[tokio::test]
async fn nfo_files_nothing_was_read_from_and_subtitles_of_no_file_are_read_again() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    row(&world, "other_path_file_entity", &ctx, "/m/movie.nfo", "").await;
    row(&world, "other_path_file_entity", &ctx, "/m/film.en.srt", "path_file_type = 'SUBTITLE'").await;
    // A subtitle that is a stream of a media file is done.
    row(&world, "other_path_file_entity", &ctx, "/m/linked.en.srt", "path_file_type = 'SUBTITLE'").await;
    let file = row(&world, "media_file_entity", &ctx, "/m/linked.mkv", "").await;
    world.stream(file, "EXTERNAL_SUBTITLE", 0, "path = '/m/linked.en.srt'").await;
    world.stream(file, "VIDEO", 1920, "").await;
    // A recent one may still be waiting.
    row(&world, "other_path_file_entity", &ctx, "/m/new.nfo", "date_created = now()").await;

    let sent = request_again(&world, &ctx).await;
    let nfo: Vec<NfoFileFoundData> = sent.iter().filter_map(|message| message.as_message()).collect();
    let subtitles: Vec<SubtitleFileFoundData> = sent.iter().filter_map(|message| message.as_message()).collect();
    assert_eq!(sent.len(), 2);
    assert_eq!(nfo[0].path.as_deref(), Some("/m/movie.nfo"));
    assert_eq!(subtitles[0].path.as_deref(), Some("/m/film.en.srt"));
    assert_eq!(subtitles[0].directory_entity_uuid, Some(ctx.directory.id));
    assert!(sent.iter().all(|message| message.queue.ends_with(".movies")));
    assert!(request_again(&world, &ctx).await.is_empty());
    world.close().await;
}

#[tokio::test]
async fn every_scan_ends_with_the_files_that_were_never_analyzed() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    let path = world.write(&ctx, "Heat (1995).mkv", b"video");
    world.file_scan(&ctx, &path, 5).await;
    world.execute("update media_file_entity set date_created = now() - interval '2 hours'").await;
    world.sent();
    world.scan(&ctx).await.unwrap();
    let queues = world.sent_queues();
    assert_eq!(queues, ["app.ister.server.FileScanRequested.movies", "app.ister.server.MediaFileFound.movies"]);
    world.close().await;
}

async fn album(world: &World, ctx: &DirectoryContext, artist: Uuid, name: &str, year: i32) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into album_entity (id, date_created, date_updated, library_entity_id, person_entity_id, name, release_year)
         values ($1, now(), now(), $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(ctx.library_id().unwrap())
    .bind(artist)
    .bind(name)
    .bind(year)
    .execute(world.pool())
    .await
    .unwrap();
    id
}

async fn track(world: &World, ctx: &DirectoryContext, artist: Uuid, album: Uuid, number: i32, folder: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into track_entity (id, date_created, date_updated, person_entity_id, album_entity_id, number, disc_number)
         values ($1, now(), now(), $2, $3, $4, 1)",
    )
    .bind(id)
    .bind(artist)
    .bind(album)
    .bind(number)
    .execute(world.pool())
    .await
    .unwrap();
    let path = format!("{}/Wolves/{folder}/0{number} - Song.flac", ctx.directory.path);
    row(world, "media_file_entity", ctx, &path, &format!("track_entity_id = '{id}'")).await;
    id
}

async fn artist(world: &World, ctx: &DirectoryContext) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into person_entity (id, date_created, date_updated, library_entity_id, name, birth_year)
         values ($1, now(), now(), $2, 'Wolves', 0)",
    )
    .bind(id)
    .bind(ctx.library_id().unwrap())
    .execute(world.pool())
    .await
    .unwrap();
    id
}

#[tokio::test]
async fn an_album_named_after_its_folder_with_the_year_gets_the_name_and_the_year_apart() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;
    assert_eq!(ctx.library_type(), Some(LibraryType::Music));
    let wolves = artist(&world, &ctx).await;
    let howling = album(&world, &ctx, wolves, "Howling (2015)", 0).await;
    track(&world, &ctx, wolves, howling, 1, "Howling (2015) [FLAC]").await;
    // A year that is part of the name stays.
    let live = album(&world, &ctx, wolves, "Live (2015)", 0).await;
    track(&world, &ctx, wolves, live, 1, "Live (2015) [Deluxe]").await;
    // An album with such a name but no file in this directory is not looked at.
    album(&world, &ctx, wolves, "Elsewhere (2001)", 0).await;

    album_folder_names::correct(&world.deps, &ctx).await.unwrap();
    let pool = world.pool().clone();
    let named = |id: Uuid| {
        let pool = pool.clone();
        async move {
        sqlx::query_as::<_, (String, i32)>("select name, release_year from album_entity where id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(named(howling).await, ("Howling".to_string(), 2015));
    assert_eq!(named(live).await, ("Live (2015)".to_string(), 0));
    assert_eq!(world.count("album_entity where name = 'Elsewhere (2001)'").await, 1);
    world.close().await;
}

#[tokio::test]
async fn such_an_album_is_merged_into_the_one_that_already_has_that_name() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MUSIC", "music").await;
    let wolves = artist(&world, &ctx).await;
    let old = album(&world, &ctx, wolves, "Howling (2015)", 0).await;
    let both = track(&world, &ctx, wolves, old, 1, "Howling (2015) [FLAC]").await;
    let only_old = track(&world, &ctx, wolves, old, 2, "Howling (2015) [FLAC]").await;
    let right = album(&world, &ctx, wolves, "Howling", 2015).await;
    let kept = track(&world, &ctx, wolves, right, 1, "Howling (2015)").await;

    album_folder_names::correct(&world.deps, &ctx).await.unwrap();
    assert_eq!(world.count(&format!("album_entity where id = '{old}'")).await, 0);
    assert_eq!(world.count(&format!("track_entity where id = '{both}'")).await, 0);
    let tracks: Vec<Uuid> = sqlx::query_scalar("select id from track_entity where album_entity_id = $1 order by number")
        .bind(right)
        .fetch_all(world.pool())
        .await
        .unwrap();
    assert_eq!(tracks, [kept, only_old]);
    world.close().await;
}

#[tokio::test]
async fn one_folder_of_a_library_is_listed_on_disk_and_in_a_bucket_alike() {
    let Some(world) = World::create().await else { return };
    let local = world.library_directory("MUSIC", "music").await;
    world.write(&local, "Artist/Album/01 - One.flac", b"abc");
    world.write(&local, "Artist/Album/cover.jpg", b"j");
    world.write(&local, "Artist/Album/Disc 2/01 - Two.flac", b"a");
    let folder = format!("{}/Artist/Album", local.directory.path);
    let mut entries = library::list_shallow(&world.deps, &local, &folder).await;
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let listed: Vec<(String, bool, i64)> =
        entries.iter().map(|entry| (entry.path.replace(&folder, ""), entry.regular_file, entry.size)).collect();
    assert_eq!(listed[0], ("/01 - One.flac".to_string(), true, 3));
    assert_eq!(listed[1].0, "/Disc 2");
    assert!(!listed[1].1, "a folder is listed, as not a regular file");
    assert_eq!(listed[2], ("/cover.jpg".to_string(), true, 1));
    assert!(library::list_shallow(&world.deps, &local, &format!("{folder}/missing")).await.is_empty());

    let library = world.library("MUSIC").await;
    let bucket = world.s3_directory("music-s3", &library, "music").await;
    world.put(&bucket, "Artist/Album/01 - One.flac", b"abc");
    world.put(&bucket, "Artist/Album/Disc 2/01 - Two.flac", b"a");
    let entries = library::list_shallow(&world.deps, &bucket, "s3://media/music/Artist/Album").await;
    let listed: Vec<(&str, bool, i64)> =
        entries.iter().map(|entry| (entry.path.as_str(), entry.regular_file, entry.size)).collect();
    assert_eq!(listed, [("s3://media/music/Artist/Album/01 - One.flac", true, 3)], "only objects");
    world.close().await;
}

#[tokio::test]
async fn a_scan_takes_no_longer_than_its_walk() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("MOVIE", "movies").await;
    for number in 0..300 {
        world.write(&ctx, &format!("Film {number} (2000).mkv"), b"v");
    }
    tokio::time::timeout(Duration::from_secs(30), world.scan(&ctx)).await.unwrap().unwrap();
    assert_eq!(world.sent().len(), 300);
    world.close().await;
}
