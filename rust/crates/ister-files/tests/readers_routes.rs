//! What the readers load: the entries of an epub, and the volumes of a comic.

mod download_support;

use std::path::Path;

use axum::http::StatusCode;
use download_support::{World, dimensions, get, get_with, picture, zip_bytes};
use ister_files::readers::routes;
use uuid::Uuid;

const IMMUTABLE: &str = "private, max-age=31536000, immutable";
const CHAPTER: &[u8] = b"<html><body>Once.</body></html>";
const AUDIO: &[u8] = b"0123456789abcdef";

/// An epub with a packed chapter and audio that lies in it as it is.
async fn epub(world: &World) -> Uuid {
    let entries: [(&str, &[u8]); 6] = [
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", b"<container/>"),
        ("OEBPS/ch1.xhtml", CHAPTER),
        ("OEBPS/audio/ch1.mp3", AUDIO),
        ("OEBPS/packed.mp3", AUDIO),
        ("OEBPS/thing.bin", b"?"),
    ];
    let path = world.write("Author/Book.epub", &zip_bytes(&entries, &["mimetype", "OEBPS/audio/ch1.mp3"]));
    world.book_file(&path, "").await
}

#[tokio::test]
async fn an_entry_of_an_epub_is_served_with_what_it_is_and_how_long_it_keeps() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let id = epub(&world).await;

    let chapter = get(&app, &format!("/epub/{id}/resource/OEBPS/ch1.xhtml")).await;
    assert_eq!((chapter.status, chapter.body.as_slice()), (StatusCode::OK, CHAPTER));
    assert_eq!(chapter.header("content-type"), Some("application/xhtml+xml"));
    assert_eq!(chapter.header("accept-ranges"), Some("bytes"));
    assert_eq!(chapter.header("cache-control"), Some(IMMUTABLE));
    assert_eq!(chapter.header("content-length"), Some(CHAPTER.len().to_string().as_str()));
    let etag = chapter.header("etag").unwrap().to_string();
    assert!(etag.ends_with(&format!("-{}\"", CHAPTER.len())), "{etag}");

    let again = get_with(&app, &format!("/epub/{id}/resource/OEBPS/ch1.xhtml"), &[("If-None-Match", &etag)]).await;
    assert_eq!((again.status, again.body.len()), (StatusCode::NOT_MODIFIED, 0));
    assert_eq!(again.header("etag"), Some(etag.as_str()));

    let mimetype = get(&app, &format!("/epub/{id}/resource/mimetype")).await;
    assert_eq!(mimetype.header("content-type"), Some("text/plain"));
    assert_eq!(mimetype.body, b"application/epub+zip");
    let unknown = get(&app, &format!("/epub/{id}/resource/OEBPS/thing.bin")).await;
    assert_eq!((unknown.status, unknown.header("content-type")), (StatusCode::OK, Some("application/octet-stream")));
    assert_eq!(get(&app, &format!("/epub/{id}/resource/META-INF/container.xml")).await.status, StatusCode::OK);
    world.close().await;
}

#[tokio::test]
async fn a_range_of_an_entry_is_served_packed_or_not() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let id = epub(&world).await;

    for entry in ["OEBPS/audio/ch1.mp3", "OEBPS/packed.mp3"] {
        let uri = format!("/epub/{id}/resource/{entry}");
        let whole = get(&app, &uri).await;
        assert_eq!((whole.status, whole.body.as_slice()), (StatusCode::OK, AUDIO));
        assert_eq!(whole.header("content-type"), Some("audio/mpeg"));

        let part = get_with(&app, &uri, &[("Range", "bytes=4-7")]).await;
        assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"4567".as_slice()), "{entry}");
        assert_eq!(part.header("content-range"), Some("bytes 4-7/16"));
        assert_eq!(part.header("content-length"), Some("4"));
        assert_eq!(part.header("etag"), whole.header("etag"));

        let open_ended = get_with(&app, &uri, &[("Range", "bytes=10-")]).await;
        assert_eq!((open_ended.status, open_ended.body.as_slice()), (StatusCode::PARTIAL_CONTENT, &AUDIO[10..]));
        let suffix = get_with(&app, &uri, &[("Range", "bytes=-4")]).await;
        assert_eq!((suffix.status, suffix.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"cdef".as_slice()));

        // a range that cannot be served is answered with the whole entry
        for unusable in ["bytes=99-", "bytes=5-2", "bytes=0-1,4-5", "items=0-5", "bytes=abc"] {
            let answer = get_with(&app, &uri, &[("Range", unusable)]).await;
            assert_eq!((answer.status, answer.body.as_slice()), (StatusCode::OK, AUDIO), "{entry} {unusable}");
        }
    }
    world.close().await;
}

#[tokio::test]
async fn a_large_packed_entry_comes_through_whole() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let large: Vec<u8> = (0..1_000_000_u32).flat_map(|n| (n % 251).to_le_bytes()).collect();
    let path = world.write("Author/Large.epub", &zip_bytes(&[("audio.mp3", &large)], &[]));
    let id = world.book_file(&path, "").await;

    assert_eq!(get(&app, &format!("/epub/{id}/resource/audio.mp3")).await.body, large);
    let part = get_with(&app, &format!("/epub/{id}/resource/audio.mp3"), &[("Range", "bytes=3000000-3000099")]).await;
    assert_eq!(part.body, &large[3_000_000..3_000_100]);
    world.close().await;
}

#[tokio::test]
async fn what_is_not_an_entry_of_an_epub_of_a_book_is_refused() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let id = epub(&world).await;

    for wrong in ["..%2F..%2Fetc%2Fpasswd", "OEBPS/..%2F..%2Fx", "a%5Cb", ""] {
        let answer = get(&app, &format!("/epub/{id}/resource/{wrong}")).await;
        assert_eq!((answer.status, answer.body.len()), (StatusCode::BAD_REQUEST, 0), "{wrong}");
    }
    for absent in ["absent.xhtml", "OEBPS", "OEBPS/"] {
        let answer = get(&app, &format!("/epub/{id}/resource/{absent}")).await;
        assert_eq!((answer.status, answer.body.len()), (StatusCode::NOT_FOUND, 0), "{absent}");
    }
    let bytes = zip_bytes(&[("c.xhtml", CHAPTER)], &[]);
    // a media file without a book, one that is no epub, one whose file is gone, and none at all
    let no_book = world.media_file(&world.write("Author/Loose.epub", &bytes), "").await;
    let no_epub = world.book_file(&world.write("Author/Book.cbz", &bytes), "").await;
    let gone = world.book_file(&format!("{}/Author/Gone.epub", world.library.path), "").await;
    for id in [no_book, no_epub, gone, Uuid::new_v4()] {
        let answer = get(&app, &format!("/epub/{id}/resource/c.xhtml")).await;
        assert_eq!((answer.status, answer.body.len()), (StatusCode::NOT_FOUND, 0), "{id}");
    }
    // the extension of the row decides, in any case
    let upper = world.book_file(&world.write("Author/UPPER.EPUB", &bytes), "").await;
    assert_eq!(get(&app, &format!("/epub/{upper}/resource/c.xhtml")).await.status, StatusCode::OK);
    world.close().await;
}

#[tokio::test]
async fn an_epub_in_a_bucket_is_read_from_a_copy() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let id = world.book_file(&world.put("Author/Book.epub", &zip_bytes(&[("c.xhtml", CHAPTER)], &[])), "").await;

    assert_eq!(get(&app, &format!("/epub/{id}/resource/c.xhtml")).await.body, CHAPTER);
    let missing = world.book_file("s3://media/library/Author/Missing.epub", "").await;
    assert_eq!(get(&app, &format!("/epub/{missing}/resource/c.xhtml")).await.status, StatusCode::NOT_FOUND);
    world.close().await;
}

/// A cbz of three pages that are not in reading order in the archive, and what is no page.
async fn cbz(world: &World) -> (Uuid, Vec<u8>, Vec<u8>) {
    let wide = picture("page.png", 800, 1200, false);
    let narrow = picture("page.png", 100, 150, false);
    let entries: [(&str, &[u8]); 5] = [
        ("page10.png", &narrow),
        ("page2.jpg", b"not a picture"),
        ("ComicInfo.xml", b"<ComicInfo/>"),
        ("page1.png", &wide),
        ("__MACOSX/page0.png", &narrow),
    ];
    let path = world.write("Series/Volume 1.cbz", &zip_bytes(&entries, &[]));
    (world.book_file(&path, "").await, wide, narrow)
}

#[tokio::test]
async fn the_manifest_of_a_cbz_lists_its_pages_in_reading_order() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let (id, wide, narrow) = cbz(&world).await;
    let book: Uuid = sqlx::query_scalar("select book_entity_id from media_file_entity where id = $1")
        .bind(id)
        .fetch_one(world.pool())
        .await
        .unwrap();

    let manifest = get(&app, &format!("/comic/{id}/manifest")).await;
    assert_eq!(manifest.status, StatusCode::OK);
    assert_eq!(manifest.header("content-type"), Some("application/json"));
    assert_eq!(
        manifest.json(),
        serde_json::json!({
            "mediaFileId": id,
            "bookId": book,
            "format": "CBZ",
            "pageCount": 3,
            "pages": [
                {"index": 0, "name": "page1.png", "size": wide.len()},
                {"index": 1, "name": "page2.jpg", "size": 13},
                {"index": 2, "name": "page10.png", "size": narrow.len()},
            ],
        })
    );

    // what the scan counted goes before what the archive holds
    world.execute(&format!("update media_file_entity set page_count = 7 where id = '{id}'")).await;
    assert_eq!(get(&app, &format!("/comic/{id}/manifest")).await.json()["pageCount"], 7);

    // a PDF has no list of pages, and no count before it was scanned; a file that is gone has neither
    let pdf = world.book_file(&world.write("Series/Volume 2.pdf", b"%PDF"), "").await;
    assert_eq!(
        get(&app, &format!("/comic/{pdf}/manifest")).await.json(),
        serde_json::json!({"mediaFileId": pdf, "bookId": manifest_book(&world, pdf).await, "format": "PDF",
            "pageCount": null, "pages": []})
    );
    let gone = world.book_file(&format!("{}/Series/Gone.cbz", world.library.path), "").await;
    let answer = get(&app, &format!("/comic/{gone}/manifest")).await;
    assert_eq!((answer.status, &answer.json()["pages"]), (StatusCode::OK, &serde_json::json!([])));

    let no_book = world.media_file(&world.write("Series/Loose.cbz", b"PK"), "").await;
    let no_volume = world.book_file(&world.write("Series/Track.mp3", b"ID3"), "").await;
    for id in [no_book, no_volume, Uuid::new_v4()] {
        for route in ["manifest", "page/0", "file"] {
            let answer = get(&app, &format!("/comic/{id}/{route}")).await;
            assert_eq!((answer.status, answer.body.len()), (StatusCode::NOT_FOUND, 0), "{id} {route}");
        }
    }
    world.close().await;
}

async fn manifest_book(world: &World, media_file: Uuid) -> Uuid {
    sqlx::query_scalar("select book_entity_id from media_file_entity where id = $1")
        .bind(media_file)
        .fetch_one(world.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_page_of_a_cbz_is_served_as_it_is_or_scaled_down() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let (id, wide, narrow) = cbz(&world).await;

    // without a width: the entry as it is
    let original = get(&app, &format!("/comic/{id}/page/0")).await;
    assert_eq!((original.status, &original.body), (StatusCode::OK, &wide));
    assert_eq!(original.header("content-type"), Some("image/png"));
    assert_eq!(original.header("cache-control"), Some(IMMUTABLE));
    assert_eq!(original.header("content-length"), Some(wide.len().to_string().as_str()));
    let etag = original.header("etag").unwrap().to_string();
    let cached = get_with(&app, &format!("/comic/{id}/page/0"), &[("If-None-Match", &etag)]).await;
    assert_eq!((cached.status, cached.header("etag")), (StatusCode::NOT_MODIFIED, Some(etag.as_str())));

    // with a width: a JPEG of one of the two widths, under an ETag of its own
    let scaled = get(&app, &format!("/comic/{id}/page/0?width=200")).await;
    assert_eq!((scaled.status, scaled.header("content-type")), (StatusCode::OK, Some("image/jpeg")));
    assert_eq!(dimensions(&scaled.body), (240, 360));
    let width_etag = scaled.header("etag").unwrap().to_string();
    assert_eq!(width_etag, format!("{}-w240\"", etag.trim_end_matches('"')));
    let cached = get_with(&app, &format!("/comic/{id}/page/0?width=240"), &[("If-None-Match", &width_etag)]).await;
    assert_eq!(cached.status, StatusCode::NOT_MODIFIED);
    assert_eq!(dimensions(&get(&app, &format!("/comic/{id}/page/0?width=4000")).await.body), (480, 720));

    // a page that is narrower, or no picture, is served as it is
    let small = get(&app, &format!("/comic/{id}/page/2?width=240")).await;
    assert_eq!((small.header("content-type"), &small.body), (Some("image/png"), &narrow));
    let broken = get(&app, &format!("/comic/{id}/page/1?width=240")).await;
    assert_eq!((broken.status, broken.header("content-type")), (StatusCode::OK, Some("image/jpeg")));
    assert_eq!(broken.body, b"not a picture");

    for none in ["3", "99", "-1"] {
        assert_eq!(get(&app, &format!("/comic/{id}/page/{none}")).await.status, StatusCode::NOT_FOUND, "{none}");
    }
    assert_eq!(get(&app, &format!("/comic/{id}/page/first")).await.status, StatusCode::BAD_REQUEST);
    // an epub volume has no pages here
    let epub = world.book_file(&world.write("Series/Volume 3.epub", &zip_bytes(&[("a.png", &narrow)], &[])), "").await;
    assert_eq!(get(&app, &format!("/comic/{epub}/page/0")).await.status, StatusCode::NOT_FOUND);
    world.close().await;
}

#[tokio::test]
async fn the_file_of_a_volume_is_served_whole_or_in_part() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let pdf = world.book_file(&world.write("Series/Volume 2.pdf", b"%PDF-0123456789"), "").await;
    let uri = format!("/comic/{pdf}/file");

    let whole = get(&app, &uri).await;
    assert_eq!((whole.status, whole.body.as_slice()), (StatusCode::OK, b"%PDF-0123456789".as_slice()));
    assert_eq!(whole.header("content-type"), Some("application/pdf"));
    assert_eq!(whole.header("accept-ranges"), Some("bytes"));
    assert_eq!(whole.header("cache-control"), Some(IMMUTABLE));
    assert_eq!(whole.header("content-length"), Some("15"));

    let part = get_with(&app, &uri, &[("Range", "bytes=5-8")]).await;
    assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"0123".as_slice()));
    assert_eq!((part.header("content-range"), part.header("content-length")), (Some("bytes 5-8/15"), Some("4")));
    // a range that cannot be served is answered with the whole file
    let past = get_with(&app, &uri, &[("Range", "bytes=15-")]).await;
    assert_eq!((past.status, past.body.len()), (StatusCode::OK, 15));

    let (cbz, ..) = cbz(&world).await;
    let cbz_file = get(&app, &format!("/comic/{cbz}/file")).await;
    assert_eq!(cbz_file.header("content-type"), Some("application/vnd.comicbook+zip"));
    let epub = world.book_file(&world.write("Series/Volume 3.epub", b"PK"), "").await;
    assert_eq!(get(&app, &format!("/comic/{epub}/file")).await.header("content-type"), Some("application/epub+zip"));
    let gone = world.book_file(&format!("{}/Series/Gone.pdf", world.library.path), "").await;
    assert_eq!(get(&app, &format!("/comic/{gone}/file")).await.status, StatusCode::NOT_FOUND);
    world.close().await;
}

/// A PDF of three pages, made by ImageMagick; `None` when it, or `pdftoppm`, is not on this machine.
fn three_page_pdf(target: &Path) -> Option<Vec<u8>> {
    let on_path = |program: &str| {
        std::env::var_os("PATH")
            .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
    };
    if !on_path("pdftoppm") || !on_path("magick") {
        return None;
    }
    let made = std::process::Command::new("magick")
        .args(["-size", "200x300", "xc:red", "xc:green", "xc:blue"])
        .arg(target)
        .status();
    made.is_ok_and(|status| status.success()).then(|| std::fs::read(target).unwrap())
}

#[tokio::test]
async fn a_page_of_a_pdf_is_drawn_once_and_kept() {
    let Some(world) = World::create().await else { return };
    let Some(bytes) = three_page_pdf(&world.tmp.path().join("made.pdf")) else { return world.close().await };
    let app = world.app(routes);
    let id = world.book_file(&world.write("Series/Volume 2.pdf", &bytes), "page_count = 3").await;

    let page = get(&app, &format!("/comic/{id}/page/1?width=200")).await;
    assert_eq!((page.status, page.header("content-type")), (StatusCode::OK, Some("image/jpeg")));
    assert_eq!(page.header("cache-control"), Some(IMMUTABLE));
    assert_eq!(page.header("content-length"), Some(page.body.len().to_string().as_str()));
    assert_eq!(dimensions(&page.body), (240, 360));
    let pixel = image::load_from_memory(&page.body).unwrap().to_rgb8().get_pixel(120, 180).0;
    assert!(pixel[1] > pixel[0] && pixel[1] > pixel[2], "the second page is the green one: {pixel:?}");
    let etag = page.header("etag").unwrap().to_string();
    assert!(etag.starts_with(&format!("\"pdf-{}-", bytes.len())) && etag.ends_with("-p1-w240\""), "{etag}");

    // kept in the working directory of the media file, and served from there
    let kept = world.tmp_dir().join(id.to_string()).join("comic-page-1-w240.jpg");
    assert_eq!(std::fs::read(&kept).unwrap(), page.body);
    std::fs::write(&kept, b"from the cache").unwrap();
    assert_eq!(get(&app, &format!("/comic/{id}/page/1?width=240")).await.body, b"from the cache");

    // without a width: the size to read at
    let full = get(&app, &format!("/comic/{id}/page/0")).await;
    assert_eq!(dimensions(&full.body).0, 1600);
    assert!(full.header("etag").unwrap().ends_with("-p0-w1600\""));

    // a client that has the page costs no drawing
    let etag = full.header("etag").unwrap().replace("-p0-w1600", "-p2-w480");
    let cached = get_with(&app, &format!("/comic/{id}/page/2?width=480"), &[("If-None-Match", &etag)]).await;
    assert_eq!(cached.status, StatusCode::NOT_MODIFIED);
    assert!(!world.tmp_dir().join(id.to_string()).join("comic-page-2-w480.jpg").exists());

    for none in ["3", "-1"] {
        assert_eq!(get(&app, &format!("/comic/{id}/page/{none}")).await.status, StatusCode::NOT_FOUND, "{none}");
    }
    world.close().await;
}

#[tokio::test]
async fn a_pdf_that_was_not_counted_has_no_pages_and_one_that_cannot_be_drawn_is_an_error() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let uncounted = world.book_file(&world.write("Series/Uncounted.pdf", b"%PDF"), "").await;
    assert_eq!(get(&app, &format!("/comic/{uncounted}/page/0")).await.status, StatusCode::NOT_FOUND);

    let broken = world.book_file(&world.write("Series/Broken.pdf", b"no pdf at all"), "page_count = 2").await;
    let answer = get(&app, &format!("/comic/{broken}/page/0")).await;
    assert_eq!((answer.status, answer.body.len()), (StatusCode::INTERNAL_SERVER_ERROR, 0));
    world.close().await;
}
