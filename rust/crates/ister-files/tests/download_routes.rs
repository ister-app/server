//! What the nodes hand each other: media files and external subtitles to read, and uploads of
//! what a node made for a file of this one.

mod download_support;

use axum::http::StatusCode;
use download_support::{World, call, get, get_with};
use ister_files::download::routes;
use uuid::Uuid;

#[tokio::test]
async fn a_media_file_is_downloaded_whole_or_in_part() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let id = world.media_file(&world.write("Aurora (2024).mkv", b"0123456789"), "").await;
    let uri = format!("/mediaFile/{id}/download");

    let whole = get(&app, &uri).await;
    assert_eq!((whole.status, whole.body.as_slice()), (StatusCode::OK, b"0123456789".as_slice()));
    assert_eq!(whole.header("content-type"), Some("application/octet-stream"));
    assert_eq!(whole.header("accept-ranges"), Some("bytes"));
    assert_eq!(whole.header("content-length"), Some("10"));

    let part = get_with(&app, &uri, &[("Range", "bytes=2-5")]).await;
    assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"2345".as_slice()));
    assert_eq!(part.header("content-range"), Some("bytes 2-5/10"));
    assert_eq!(part.header("content-length"), Some("4"));
    let tail = get_with(&app, &uri, &[("Range", "bytes=7-")]).await;
    assert_eq!((tail.status, tail.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"789".as_slice()));
    let last = get_with(&app, &uri, &[("Range", "bytes=-2")]).await;
    assert_eq!((last.header("content-range"), last.body.as_slice()), (Some("bytes 8-9/10"), b"89".as_slice()));

    let past = get_with(&app, &uri, &[("Range", "bytes=10-")]).await;
    assert_eq!(past.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(past.header("content-range"), Some("bytes */10"));

    let head = call(&app, "HEAD", &uri, &[], Vec::new()).await;
    assert_eq!((head.status, head.header("content-length"), head.body.len()), (StatusCode::OK, Some("10"), 0));
    world.close().await;
}

#[tokio::test]
async fn a_media_file_that_is_gone_or_never_was_is_not_found() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let gone = world.media_file(&format!("{}/gone.mkv", world.library.path), "").await;

    // the row is there, its file is not: a bare 404
    let answer = get(&app, &format!("/mediaFile/{gone}/download")).await;
    assert_eq!((answer.status, answer.body.len()), (StatusCode::NOT_FOUND, 0));
    // a folder is no file either
    let folder = world.media_file(&world.library.path, "").await;
    assert_eq!(get(&app, &format!("/mediaFile/{folder}/download")).await.status, StatusCode::NOT_FOUND);
    // no row: the problem document
    let unknown = get(&app, &format!("/mediaFile/{}/download", Uuid::new_v4())).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown.header("content-type"), Some("application/problem+json"));
    assert_eq!(unknown.json()["detail"], "Not found");
    // no id at all
    assert_eq!(get(&app, "/mediaFile/not-an-id/download").await.status, StatusCode::BAD_REQUEST);
    world.close().await;
}

#[tokio::test]
async fn an_s3_media_file_is_passed_on_with_ranges() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let id = world.media_file(&world.put("Aurora (2024).mkv", b"0123456789"), "").await;
    let uri = format!("/mediaFile/{id}/download");

    let whole = get(&app, &uri).await;
    assert_eq!((whole.status, whole.body.as_slice()), (StatusCode::OK, b"0123456789".as_slice()));
    assert_eq!(whole.header("accept-ranges"), Some("bytes"));
    assert_eq!(whole.header("content-length"), Some("10"));
    assert_eq!(whole.header("content-type"), Some("application/octet-stream"));
    assert!(whole.header("etag").is_some_and(|etag| etag.starts_with('"') && etag.ends_with('"')));

    let part = get_with(&app, &uri, &[("Range", "bytes=2-5")]).await;
    assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"2345".as_slice()));
    assert_eq!(part.header("content-range"), Some("bytes 2-5/10"));
    assert_eq!(part.header("content-length"), Some("4"));
    let tail = get_with(&app, &uri, &[("Range", "bytes=-3")]).await;
    assert_eq!((tail.header("content-range"), tail.body.as_slice()), (Some("bytes 7-9/10"), b"789".as_slice()));

    let past = get_with(&app, &uri, &[("Range", "bytes=10-20")]).await;
    assert_eq!(past.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(past.header("content-range"), Some("bytes */10"));
    // more than one range is not served
    assert_eq!(get_with(&app, &uri, &[("Range", "bytes=0-1,4-5")]).await.status, StatusCode::RANGE_NOT_SATISFIABLE);

    let head = call(&app, "HEAD", &uri, &[], Vec::new()).await;
    assert_eq!((head.status, head.header("content-length"), head.body.len()), (StatusCode::OK, Some("10"), 0));

    let missing = world.media_file("s3://media/library/missing.mkv", "").await;
    let answer = get(&app, &format!("/mediaFile/{missing}/download")).await;
    assert_eq!((answer.status, answer.body.len()), (StatusCode::NOT_FOUND, 0));
    world.close().await;
}

#[tokio::test]
async fn an_external_subtitle_is_downloaded_and_nothing_else_of_a_stream() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let film = world.media_file(&world.write("Aurora (2024).mkv", b"film"), "").await;
    let srt = world.write("Aurora (2024).en.srt", b"1\n00:00:00,000 --> 00:00:01,000\nLine 1\n");
    let external = world.stream(film, "EXTERNAL_SUBTITLE", &srt).await;
    let embedded = world.stream(film, "SUBTITLE", &world.write("embedded.srt", b"1\n")).await;
    let in_bucket = world.stream(film, "EXTERNAL_SUBTITLE", &world.put("sub_1.srt", b"from the bucket")).await;
    let elsewhere = world.stream(film, "EXTERNAL_SUBTITLE", "s3://another-bucket/sub_2.srt").await;
    let gone = world.stream(film, "EXTERNAL_SUBTITLE", "/nowhere/sub.srt").await;

    let answer = get(&app, &format!("/mediaFileStream/{external}/download")).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert!(answer.body.ends_with(b"Line 1\n"));
    assert_eq!(answer.header("content-type"), Some("application/octet-stream"));
    let part = get_with(&app, &format!("/mediaFileStream/{external}/download"), &[("Range", "bytes=0-0")]).await;
    assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"1".as_slice()));

    assert_eq!(get(&app, &format!("/mediaFileStream/{in_bucket}/download")).await.body, b"from the bucket");

    for none in [embedded, elsewhere, gone, Uuid::new_v4()] {
        let answer = get(&app, &format!("/mediaFileStream/{none}/download")).await;
        assert_eq!((answer.status, answer.body.len()), (StatusCode::NOT_FOUND, 0), "{none}");
    }
    world.close().await;
}

#[tokio::test]
async fn an_uploaded_cache_file_lands_in_the_cache_directory() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);

    let answer = call(&app, "POST", "/cache/upload/sub_42.srt", &[], b"1\nHi\n".to_vec()).await;
    assert_eq!((answer.status, answer.body.len()), (StatusCode::OK, 0));
    assert_eq!(std::fs::read(world.tmp.path().join("cache/sub_42.srt")).unwrap(), b"1\nHi\n");
    // nothing of the transfer is left in the tmp dir
    assert_eq!(std::fs::read_dir(world.tmp_dir()).unwrap().count(), 0);

    // again: the newer one replaces it
    call(&app, "POST", "/cache/upload/sub_42.srt", &[], b"2\nHo\n".to_vec()).await;
    assert_eq!(std::fs::read(world.tmp.path().join("cache/sub_42.srt")).unwrap(), b"2\nHo\n");

    for wrong in ["..%2Fescape.srt", "a%20b.srt", "..hidden"] {
        let answer = call(&app, "POST", &format!("/cache/upload/{wrong}"), &[], b"x".to_vec()).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{wrong}");
        assert!(answer.json()["detail"].as_str().unwrap().starts_with("Invalid filename: "), "{wrong}");
    }
    assert!(!world.tmp.path().join("escape.srt").exists());
    assert_eq!(std::fs::read_dir(world.tmp.path().join("cache")).unwrap().count(), 1);
    world.close().await;
}

#[tokio::test]
async fn an_uploaded_segment_appears_whole_in_the_working_directory_of_its_file() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let id = Uuid::new_v4();
    let dir = world.tmp_dir().join(id.to_string());
    assert!(!dir.exists());

    let uri = format!("/transcode/upload/{id}/seg_video_copy_00777.ts");
    let answer = call(&app, "POST", &uri, &[], b"made elsewhere".to_vec()).await;
    assert_eq!((answer.status, answer.body.len()), (StatusCode::OK, 0));
    assert_eq!(std::fs::read(dir.join("seg_video_copy_00777.ts")).unwrap(), b"made elsewhere");

    // a playlist that is sent again replaces the one that was there
    for content in [b"#EXTM3U 1".as_slice(), b"#EXTM3U 2"] {
        let uri = format!("/transcode/upload/{id}/stream_video_copy.m3u8");
        assert_eq!(call(&app, "POST", &uri, &[], content.to_vec()).await.status, StatusCode::OK);
        assert_eq!(std::fs::read(dir.join("stream_video_copy.m3u8")).unwrap(), content);
    }
    // a large one comes through whole
    let large = vec![7_u8; 3 * 1024 * 1024];
    let uri = format!("/transcode/upload/{id}/seg_video_copy_00778.ts");
    assert_eq!(call(&app, "POST", &uri, &[], large.clone()).await.status, StatusCode::OK);
    assert_eq!(std::fs::read(dir.join("seg_video_copy_00778.ts")).unwrap(), large);

    let mut names: Vec<String> =
        std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["seg_video_copy_00777.ts", "seg_video_copy_00778.ts", "stream_video_copy.m3u8"]);

    let escape = call(&app, "POST", &format!("/transcode/upload/{id}/..%2Fescape.ts"), &[], b"x".to_vec()).await;
    assert_eq!(escape.status, StatusCode::BAD_REQUEST);
    assert!(!world.tmp_dir().join("escape.ts").exists());
    let no_id = call(&app, "POST", "/transcode/upload/nothing/seg.ts", &[], b"x".to_vec()).await;
    assert_eq!(no_id.status, StatusCode::BAD_REQUEST);
    world.close().await;
}
