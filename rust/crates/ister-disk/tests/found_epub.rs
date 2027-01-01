
mod common;
mod found_support;

use std::path::Path;

use common::world::World;
use found_support::{
    SEARCH_INDEX, book_by_id, book_image, book_metadata, book_with_file, date, media_file_by_id, metadata_rows,
    on_queue, the_metadata, volume_with_file,
};
use ister_core::messaging::Handler;
use ister_db::rows::{Book, MediaFile};
use ister_disk::found::EpubFileFoundHandler;
use ister_disk::store::DirectoryContext;
use ister_wire::EventType;
use ister_wire::enums::ImageType;
use ister_wire::messages::{BookFoundData, EpubFileFoundData, ImageFoundData};

const COVER: &[u8] = b"cover-bytes";
const IMAGE_FOUND: &str = "app.ister.server.ImageFound";
const BOOK_FOUND: &str = "app.ister.server.BookFound";

const CONTAINER: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>
"#;

/// An OPF package document with this metadata and this manifest.
fn opf(metadata: &str, manifest: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    {metadata}
  </metadata>
  <manifest>
    {manifest}
    <item id="chapter1" href="chapter_001.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="chapter1"/></spine>
</package>
"#
    )
}

/// "Book Title" by "Author", in Dutch, of 2020, with a description.
const BOOK_TITLE: &str = r#"<dc:title>Book Title</dc:title>
    <dc:creator>Author</dc:creator>
    <dc:language>nl</dc:language>
    <dc:description>A description</dc:description>
    <dc:date>2020-05-01</dc:date>"#;

/// "T" by "A", in Dutch, described as "D", without a date.
const MINIMAL: &str = r#"<dc:title>T</dc:title>
    <dc:creator>A</dc:creator>
    <dc:language>nl</dc:language>
    <dc:description>D</dc:description>"#;

const COVER_PNG: &str = r#"<item id="cover-image" href="cover.png" media-type="image/png" properties="cover-image"/>"#;
const COVER_JPG: &str = r#"<item id="cover-image" href="cover.jpg" media-type="image/jpeg" properties="cover-image"/>"#;

fn epub_bytes(opf_content: &str, cover: Option<&str>) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", opf_content.as_bytes()),
    ];
    if let Some(cover) = cover {
        entries.push((cover, COVER));
    }
    std::fs::read(common::write_zip(dir.path(), "book.epub", &entries)).unwrap()
}

struct Scene {
    world: World,
    ctx: DirectoryContext,
    book: Book,
    media_file: MediaFile,
    path: String,
}

impl Scene {
    /// A book library with `Author/Book.epub`, scanned but not read yet. Without an OPF the
    /// file is not there.
    async fn create(opf_content: Option<&str>, cover: Option<&str>) -> Option<Self> {
        let world = World::create().await?;
        let ctx = world.library_directory("BOOK", "books-dir").await;
        let path = match opf_content {
            Some(opf_content) => world.write(&ctx, "Author/Book.epub", &epub_bytes(opf_content, cover)),
            None => format!("{}/Author/Book.epub", ctx.directory.path),
        };
        let (book, media_file) = book_with_file(&world, &ctx, "Author", "Book", &path).await;
        world.sent();
        Some(Self { world, ctx, book, media_file, path })
    }

    fn event(&self) -> EpubFileFoundData {
        EpubFileFoundData {
            event_type: Some(EventType::EpubFileFound),
            directory_entity_uuid: Some(self.ctx.directory.id),
            media_file_entity_uuid: Some(self.media_file.id),
            book_entity_uuid: Some(self.book.id),
            path: Some(self.path.clone()),
            ..Default::default()
        }
    }

    async fn handle(&self) {
        EpubFileFoundHandler::new(self.world.deps.clone()).handle(self.event()).await.unwrap();
    }

    async fn media_file(&self) -> MediaFile {
        media_file_by_id(self.world.pool(), self.media_file.id).await
    }

    fn cover_path(&self, extension: &str) -> String {
        format!("{}/book-covers/{}/cover.{extension}", self.world.cache.path, self.book.id)
    }
}

#[tokio::test]
async fn found_epub_handles_epub_file_found() {
    let Some(world) = World::create().await else { return };
    assert_eq!(EpubFileFoundHandler::new(world.deps.clone()).handles(), EventType::EpubFileFound);
    world.close().await;
}

#[tokio::test]
async fn found_epub_without_its_media_file_is_skipped() {
    let Some(scene) = Scene::create(Some(&opf(BOOK_TITLE, "")), None).await else { return };
    sqlx::query("delete from media_file_entity where id = $1")
        .bind(scene.media_file.id)
        .execute(scene.world.pool())
        .await
        .unwrap();

    scene.handle().await;

    assert_eq!(scene.world.count("metadata_entity").await, 0);
    assert!(scene.world.sent().is_empty());
    scene.world.close().await;
}

#[tokio::test]
async fn found_epub_without_its_book_is_skipped() {
    let Some(scene) = Scene::create(Some(&opf(BOOK_TITLE, "")), None).await else { return };
    let mut event = scene.event();
    event.book_entity_uuid = Some(uuid::Uuid::new_v4());

    EpubFileFoundHandler::new(scene.world.deps.clone()).handle(event).await.unwrap();

    assert_eq!(scene.world.count("metadata_entity").await, 0);
    assert_eq!(scene.media_file().await, scene.media_file);
    assert!(scene.world.sent().is_empty());
    scene.world.close().await;
}

#[tokio::test]
async fn found_epub_that_cannot_be_parsed_is_skipped() {
    let Some(scene) = Scene::create(None, None).await else { return };

    scene.handle().await;

    assert_eq!(scene.media_file().await, scene.media_file);
    assert_eq!(scene.world.count("metadata_entity").await, 0);
    assert!(scene.world.sent().is_empty());

    // and so is a file that is there but is no epub
    scene.world.write(&scene.ctx, "Author/Book.epub", b"not a zip");
    scene.handle().await;
    assert_eq!(scene.media_file().await, scene.media_file);
    assert!(scene.world.sent().is_empty());
    scene.world.close().await;
}

#[tokio::test]
async fn found_epub_stores_media_overlays_duration_and_metadata() {
    let metadata = format!(r#"{BOOK_TITLE}<meta property="media:duration">01:00:00</meta>"#);
    let manifest = r#"<item id="smil1" href="smil/chapter_001.smil" media-type="application/smil+xml"/>"#;
    let Some(scene) = Scene::create(Some(&opf(&metadata, manifest)), None).await else { return };

    scene.handle().await;

    let media_file = scene.media_file().await;
    assert_eq!(media_file.media_overlays, Some(true));
    assert_eq!(media_file.duration_in_milliseconds, Some(3_600_000));
    assert_eq!(media_file.isbn, None);
    let saved = the_metadata(scene.world.pool()).await;
    assert_eq!(saved.title.as_deref(), Some("Book Title"));
    assert_eq!(saved.description.as_deref(), Some("A description"));
    // the epub's own language (nl), as ISO 639-3
    assert_eq!(saved.language.as_deref(), Some("nld"));
    assert_eq!(saved.source_uri, Some(format!("file://{}", scene.path)));
    assert_eq!(saved.source.as_deref(), Some("LOCAL_FILE"));
    assert_eq!(saved.book_entity_id, Some(scene.book.id));
    // the year of dc:date is kept, so that it can be the year the book is shown with
    assert_eq!(saved.released, date(2020, 1, 1));
    assert_eq!(book_by_id(scene.world.pool(), scene.book.id).await.release_year, 2020);
    let sent = scene.world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, SEARCH_INDEX);
    assert_eq!(sent[0].body["entityType"], "BOOK");
    assert_eq!(sent[0].body["entityId"], scene.book.id.to_string());
    scene.world.close().await;
}

/// An epub that is not a read-aloud edition says so, and keeps the duration it had.
#[tokio::test]
async fn found_epub_without_overlays_is_marked_as_such() {
    let Some(scene) = Scene::create(Some(&opf(BOOK_TITLE, "")), None).await else { return };
    assert_eq!(scene.media_file.media_overlays, None);

    scene.handle().await;

    let media_file = scene.media_file().await;
    assert_eq!(media_file.media_overlays, Some(false));
    assert_eq!(media_file.duration_in_milliseconds, scene.media_file.duration_in_milliseconds);

    // nothing changed: nothing is written
    scene.handle().await;
    assert_eq!(scene.media_file().await, media_file);
    scene.world.close().await;
}

/// The row of another source (the nfo) never stands in the way of the epub's row: they live
/// next to each other, each found by its source uri.
#[tokio::test]
async fn found_epub_adds_its_row_next_to_the_row_of_an_nfo() {
    let Some(scene) = Scene::create(Some(&opf(BOOK_TITLE, "")), None).await else { return };
    let nfo_row =
        book_metadata(scene.world.pool(), scene.book.id, "file:///books/Author/Book/album.nfo", "Existing").await;

    scene.handle().await;

    let rows = metadata_rows(scene.world.pool()).await;
    assert_eq!(rows.len(), 2);
    let nfo = rows.iter().find(|row| row.id == nfo_row).unwrap();
    assert_eq!(nfo.title.as_deref(), Some("Existing"));
    let own = rows.iter().find(|row| row.id != nfo_row).unwrap();
    assert_eq!(own.source_uri, Some(format!("file://{}", scene.path)));
    assert_eq!(own.title.as_deref(), Some("Book Title"));
    scene.world.close().await;
}

/// Reading the same epub again updates its row instead of adding one.
#[tokio::test]
async fn found_epub_read_again_updates_its_own_row() {
    let Some(scene) = Scene::create(Some(&opf(BOOK_TITLE, "")), None).await else { return };
    let own =
        book_metadata(scene.world.pool(), scene.book.id, &format!("file://{}", scene.path), "Stale title").await;

    scene.handle().await;

    let saved = the_metadata(scene.world.pool()).await;
    assert_eq!(saved.id, own);
    assert_eq!(saved.title.as_deref(), Some("Book Title"));
    assert_eq!(saved.released, date(2020, 1, 1));
    assert_eq!(saved.source.as_deref(), Some("LOCAL_FILE"));
    scene.world.close().await;
}

#[tokio::test]
async fn found_epub_stores_the_isbn_and_has_the_book_looked_up_when_it_is_new() {
    let metadata = format!("{MINIMAL}<dc:identifier>urn:isbn:9789025747855</dc:identifier>");
    let Some(scene) = Scene::create(Some(&opf(&metadata, "")), None).await else { return };

    scene.handle().await;

    assert_eq!(scene.media_file().await.isbn.as_deref(), Some("9789025747855"));
    let sent = scene.world.sent();
    let book_found = on_queue(&sent, BOOK_FOUND);
    assert_eq!(book_found.len(), 1);
    assert_eq!(book_found[0].as_message::<BookFoundData>().unwrap().book_id, Some(scene.book.id));

    // the same ISBN the second time is not news
    scene.handle().await;
    assert!(on_queue(&scene.world.sent(), BOOK_FOUND).is_empty());
    scene.world.close().await;
}

#[tokio::test]
async fn found_epub_does_not_have_the_book_looked_up_when_the_isbn_is_unchanged() {
    let metadata = format!("{MINIMAL}<dc:identifier>urn:isbn:9789025747855</dc:identifier>");
    let Some(scene) = Scene::create(Some(&opf(&metadata, "")), None).await else { return };
    sqlx::query("update media_file_entity set isbn = '9789025747855' where id = $1")
        .bind(scene.media_file.id)
        .execute(scene.world.pool())
        .await
        .unwrap();

    scene.handle().await;

    assert!(on_queue(&scene.world.sent(), BOOK_FOUND).is_empty());
    scene.world.close().await;
}

/// A comic volume has no author, and no book database to be looked up in.
#[tokio::test]
async fn found_epub_of_a_comic_volume_is_not_looked_up_by_its_isbn() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("COMIC", "comics-dir").await;
    let metadata = format!("{MINIMAL}<dc:identifier>urn:isbn:9789025747855</dc:identifier>");
    let path = world.write(&ctx, "Fairy Tail/fairytail_vol12.epub", &epub_bytes(&opf(&metadata, ""), None));
    let (volume, media_file) = volume_with_file(&world, &ctx, "Fairy Tail", "fairytail_vol12", &path).await;
    world.sent();

    EpubFileFoundHandler::new(world.deps.clone())
        .handle(EpubFileFoundData {
            event_type: Some(EventType::EpubFileFound),
            directory_entity_uuid: Some(ctx.directory.id),
            media_file_entity_uuid: Some(media_file.id),
            book_entity_uuid: Some(volume.id),
            path: Some(path),
            ..Default::default()
        })
        .await
        .unwrap();

    assert_eq!(media_file_by_id(world.pool(), media_file.id).await.isbn.as_deref(), Some("9789025747855"));
    assert!(on_queue(&world.sent(), BOOK_FOUND).is_empty());
    world.close().await;
}

#[tokio::test]
async fn found_epub_puts_the_book_in_the_series_its_metadata_names() {
    let metadata = format!(
        r#"{MINIMAL}<meta name="calibre:series" content="De Grijze Jager"/>
    <meta name="calibre:series_index" content="1.0"/>"#
    );
    let Some(scene) = Scene::create(Some(&opf(&metadata, "")), None).await else { return };

    scene.handle().await;

    let book = book_by_id(scene.world.pool(), scene.book.id).await;
    assert_eq!(book.series_index, Some(1.0));
    let series: String = sqlx::query_scalar("select name from series_entity where id = $1")
        .bind(book.series_entity_id.unwrap())
        .fetch_one(scene.world.pool())
        .await
        .unwrap();
    assert_eq!(series, "De Grijze Jager");
    scene.world.close().await;
}

#[tokio::test]
async fn found_epub_without_a_title_or_a_description_gives_no_metadata() {
    let Some(scene) = Scene::create(Some(&opf("<dc:language>en</dc:language>", "")), None).await else { return };

    scene.handle().await;

    assert_eq!(scene.media_file().await.media_overlays, Some(false));
    assert_eq!(scene.world.count("metadata_entity").await, 0);
    assert!(scene.world.sent().is_empty());
    scene.world.close().await;
}

#[tokio::test]
async fn found_epub_cuts_out_the_cover_and_announces_it() {
    let Some(scene) = Scene::create(Some(&opf(BOOK_TITLE, COVER_PNG)), Some("OEBPS/cover.png")).await else { return };

    scene.handle().await;

    let expected = scene.cover_path("png");
    assert_eq!(std::fs::read(Path::new(&expected)).unwrap(), COVER);
    let sent = scene.world.sent();
    let images = on_queue(&sent, IMAGE_FOUND);
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].queue, format!("{IMAGE_FOUND}.test-node-cache-directory"));
    let data: ImageFoundData = images[0].as_message().unwrap();
    assert_eq!(data.event_type, Some(EventType::ImageFound));
    assert_eq!(data.path.as_deref(), Some(expected.as_str()));
    assert_eq!(data.image_type, Some(ImageType::Cover));
    assert_eq!(data.book_entity_id, Some(scene.book.id));
    assert_eq!(data.directory_entity_id, Some(scene.world.cache.id));
    assert_eq!(data.source_uri, Some(format!("file://{}", scene.path)));
    scene.world.close().await;
}

/// Anything that is not a png is stored as a jpg.
#[tokio::test]
async fn found_epub_stores_any_other_cover_as_jpg() {
    let Some(scene) = Scene::create(Some(&opf(BOOK_TITLE, COVER_JPG)), Some("OEBPS/cover.jpg")).await else { return };

    scene.handle().await;

    assert_eq!(std::fs::read(Path::new(&scene.cover_path("jpg"))).unwrap(), COVER);
    assert_eq!(on_queue(&scene.world.sent(), IMAGE_FOUND).len(), 1);
    scene.world.close().await;
}

#[tokio::test]
async fn found_epub_leaves_the_cover_when_the_book_has_an_image() {
    let Some(scene) = Scene::create(Some(&opf(BOOK_TITLE, COVER_JPG)), Some("OEBPS/cover.jpg")).await else { return };
    book_image(&scene.world, scene.book.id).await;

    scene.handle().await;

    assert!(!Path::new(&scene.cover_path("jpg")).exists());
    assert!(on_queue(&scene.world.sent(), IMAGE_FOUND).is_empty());
    scene.world.close().await;
}

#[tokio::test]
async fn found_epub_leaves_the_cover_when_there_is_no_cache_directory() {
    let Some(scene) = Scene::create(Some(&opf(BOOK_TITLE, COVER_JPG)), Some("OEBPS/cover.jpg")).await else { return };
    sqlx::query("delete from directory_entity where id = $1")
        .bind(scene.world.cache.id)
        .execute(scene.world.pool())
        .await
        .unwrap();

    scene.handle().await;

    assert!(on_queue(&scene.world.sent(), IMAGE_FOUND).is_empty());
    assert_eq!(scene.world.count("metadata_entity").await, 1);
    scene.world.close().await;
}

#[tokio::test]
async fn found_epub_leaves_the_cover_when_its_entry_cannot_be_read() {
    let Some(scene) = Scene::create(Some(&opf(BOOK_TITLE, COVER_JPG)), None).await else { return };

    scene.handle().await;

    assert!(on_queue(&scene.world.sent(), IMAGE_FOUND).is_empty());
    assert_eq!(scene.world.count("metadata_entity").await, 1);
    scene.world.close().await;
}

#[tokio::test]
async fn found_epub_a_language_that_cannot_be_read_becomes_no_language() {
    let metadata = r#"<dc:title>T</dc:title><dc:language>xx</dc:language><dc:description>D</dc:description>"#;
    let Some(scene) = Scene::create(Some(&opf(metadata, "")), None).await else { return };

    scene.handle().await;

    assert_eq!(the_metadata(scene.world.pool()).await.language, None);
    scene.world.close().await;
}

#[tokio::test]
async fn found_epub_in_a_bucket_is_read_through_a_local_copy() {
    let Some(world) = World::create().await else { return };
    let library = world.library("BOOK").await;
    let ctx = world.s3_directory("bucket-books", &library, "books").await;
    let path = world.put(&ctx, "Author/Book.epub", &epub_bytes(&opf(BOOK_TITLE, COVER_PNG), Some("OEBPS/cover.png")));
    let (book, media_file) = book_with_file(&world, &ctx, "Author", "Book", &path).await;
    world.sent();

    EpubFileFoundHandler::new(world.deps.clone())
        .handle(EpubFileFoundData {
            event_type: Some(EventType::EpubFileFound),
            directory_entity_uuid: Some(ctx.directory.id),
            media_file_entity_uuid: Some(media_file.id),
            book_entity_uuid: Some(book.id),
            path: Some(path.clone()),
            ..Default::default()
        })
        .await
        .unwrap();

    let saved = the_metadata(world.pool()).await;
    assert_eq!(saved.title.as_deref(), Some("Book Title"));
    // an object is its own source uri
    assert_eq!(saved.source_uri.as_deref(), Some(path.as_str()));
    let sent = world.sent();
    let images = on_queue(&sent, IMAGE_FOUND);
    assert_eq!(images[0].as_message::<ImageFoundData>().unwrap().source_uri.as_deref(), Some(path.as_str()));
    world.close().await;
}
