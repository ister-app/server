
mod common;
mod found_support;

use std::path::{Path, PathBuf};

use common::world::{World, which};
use found_support::{
    SEARCH_INDEX, book_by_id, book_image, book_metadata, date, media_file_by_id, on_queue, the_metadata,
    volume_with_file,
};
use ister_core::messaging::Handler;
use ister_db::rows::{Book, MediaFile};
use ister_disk::found::{ComicFileFoundHandler, pdf};
use ister_disk::store::DirectoryContext;
use ister_wire::EventType;
use ister_wire::enums::ImageType;
use ister_wire::messages::{ComicFileFoundData, ImageFoundData};
use lopdf::{Document, Object, dictionary};

const IMAGE_FOUND: &str = "app.ister.server.ImageFound";

/// A PDF of empty letter-sized pages.
fn write_pdf(path: &Path, pages: usize) {
    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let kids: Vec<Object> = (0..pages)
        .map(|_| {
            document
                .add_object(dictionary! {
                    "Type" => "Page",
                    "Parent" => pages_id,
                    "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                })
                .into()
        })
        .collect();
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => pages as i64 }),
    );
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    document.trailer.set("Root", catalog);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    document.save(path).unwrap();
}

struct Scene {
    world: World,
    ctx: DirectoryContext,
    volume: Book,
    media_file: MediaFile,
    path: String,
}

impl Scene {
    /// A comic library with the volume `Fairy Tail/fairytail_vol12.<extension>`, scanned but
    /// not read yet; `write` puts the file there.
    async fn create(extension: &str, write: impl FnOnce(&Path)) -> Option<Self> {
        let world = World::create().await?;
        let ctx = world.library_directory("COMIC", "comics-dir").await;
        let file = Path::new(&ctx.directory.path).join("Fairy Tail").join(format!("fairytail_vol12.{extension}"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        write(&file);
        let path = file.to_str().unwrap().to_string();
        let (volume, media_file) = volume_with_file(&world, &ctx, "Fairy Tail", "fairytail_vol12", &path).await;
        world.sent();
        Some(Self { world, ctx, volume, media_file, path })
    }

    async fn cbz(entries: &[(&str, &[u8])]) -> Option<Self> {
        Self::create("cbz", |file| {
            common::write_zip(file.parent().unwrap(), file.file_name().unwrap().to_str().unwrap(), entries);
        })
        .await
    }

    fn event(&self) -> ComicFileFoundData {
        ComicFileFoundData {
            event_type: Some(EventType::ComicFileFound),
            directory_entity_uuid: Some(self.ctx.directory.id),
            media_file_entity_uuid: Some(self.media_file.id),
            book_entity_uuid: Some(self.volume.id),
            path: Some(self.path.clone()),
            ..Default::default()
        }
    }

    async fn handle(&self) {
        ComicFileFoundHandler::new(self.world.deps.clone()).handle(self.event()).await.unwrap();
    }

    fn cover(&self, extension: &str) -> PathBuf {
        Path::new(&self.world.cache.path).join("book-covers").join(self.volume.id.to_string()).join(format!("cover.{extension}"))
    }

    async fn reading_direction(&self) -> (Option<String>, chrono::DateTime<chrono::Utc>) {
        sqlx::query_as("select default_reading_direction, date_updated from series_entity where id = $1")
            .bind(self.volume.series_entity_id.unwrap())
            .fetch_one(self.world.pool())
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn found_comic_handles_comic_file_found() {
    let Some(world) = World::create().await else { return };
    assert_eq!(ComicFileFoundHandler::new(world.deps.clone()).handles(), EventType::ComicFileFound);
    world.close().await;
}

#[tokio::test]
async fn found_comic_cbz_stores_page_count_comic_info_and_cover() {
    let comic_info = "<ComicInfo><Number>12</Number><Title>The Guild</Title>\n\
                      <Summary>A wizard guild.</Summary><Year>2008</Year></ComicInfo>";
    let Some(scene) =
        Scene::cbz(&[("page2.jpg", &[2]), ("page1.jpg", &[1]), ("ComicInfo.xml", comic_info.as_bytes())]).await
    else {
        return;
    };

    scene.handle().await;

    assert_eq!(media_file_by_id(scene.world.pool(), scene.media_file.id).await.page_count, Some(2));
    let saved = the_metadata(scene.world.pool()).await;
    assert_eq!(saved.title.as_deref(), Some("The Guild"));
    assert_eq!(saved.description.as_deref(), Some("A wizard guild."));
    assert_eq!(saved.released, date(2008, 1, 1));
    assert_eq!(saved.book_entity_id, Some(scene.volume.id));
    assert_eq!(saved.source_uri, Some(format!("file://{}", scene.path)));
    // ComicInfo corrects the position and the title the file name gave
    let volume = book_by_id(scene.world.pool(), scene.volume.id).await;
    assert_eq!(volume.series_index, Some(12.0));
    assert_eq!(volume.title.as_deref(), Some("The Guild"));
    assert_eq!(volume.release_year, 2008);

    // the first page, in natural order, is the cover
    assert_eq!(std::fs::read(scene.cover("jpg")).unwrap(), [1]);
    let sent = scene.world.sent();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].queue, format!("{IMAGE_FOUND}.test-node-cache-directory"));
    let image: ImageFoundData = sent[0].as_message().unwrap();
    assert_eq!(image.image_type, Some(ImageType::Cover));
    assert_eq!(image.book_entity_id, Some(scene.volume.id));
    assert_eq!(image.directory_entity_id, Some(scene.world.cache.id));
    assert_eq!(image.path.as_deref(), scene.cover("jpg").to_str());
    assert_eq!(image.source_uri, Some(format!("file://{}", scene.path)));
    assert_eq!(sent[1].queue, SEARCH_INDEX);
    assert_eq!(sent[1].body["entityType"], "BOOK");
    assert_eq!(sent[1].body["entityId"], scene.volume.id.to_string());

    // read again: nothing to write
    scene.handle().await;
    assert_eq!(book_by_id(scene.world.pool(), scene.volume.id).await, volume);
    assert_eq!(the_metadata(scene.world.pool()).await, saved);
    scene.world.close().await;
}

#[tokio::test]
async fn found_comic_cbz_without_comic_info_only_stores_pages_and_cover() {
    let Some(scene) = Scene::cbz(&[("page1.png", &[1])]).await else { return };

    scene.handle().await;

    assert_eq!(media_file_by_id(scene.world.pool(), scene.media_file.id).await.page_count, Some(1));
    assert_eq!(scene.world.count("metadata_entity").await, 0);
    assert!(scene.cover("png").exists());
    assert_eq!(book_by_id(scene.world.pool(), scene.volume.id).await, scene.volume);
    scene.world.close().await;
}

#[tokio::test]
async fn found_comic_an_existing_cover_is_not_overwritten() {
    let Some(scene) = Scene::cbz(&[("page1.jpg", &[1])]).await else { return };
    book_image(&scene.world, scene.volume.id).await;

    scene.handle().await;

    assert!(!scene.cover("jpg").exists());
    let sent = scene.world.sent();
    assert!(on_queue(&sent, IMAGE_FOUND).is_empty());
    assert_eq!(on_queue(&sent, SEARCH_INDEX).len(), 1);
    scene.world.close().await;
}

#[tokio::test]
async fn found_comic_read_again_updates_the_same_metadata_row() {
    let comic_info = "<ComicInfo><Title>New Title</Title></ComicInfo>";
    let Some(scene) = Scene::cbz(&[("page1.jpg", &[1]), ("ComicInfo.xml", comic_info.as_bytes())]).await else {
        return;
    };
    let own = book_metadata(scene.world.pool(), scene.volume.id, &format!("file://{}", scene.path), "Stale").await;

    scene.handle().await;

    let saved = the_metadata(scene.world.pool()).await;
    assert_eq!(saved.id, own);
    assert_eq!(saved.title.as_deref(), Some("New Title"));
    scene.world.close().await;
}

/// A Manga element lands on the series, and a rescan does not write it again.
#[tokio::test]
async fn found_comic_the_manga_tag_sets_the_reading_direction_of_the_series() {
    let comic_info = "<ComicInfo><Manga>YesAndRightToLeft</Manga></ComicInfo>";
    let Some(scene) = Scene::cbz(&[("page1.jpg", &[1]), ("ComicInfo.xml", comic_info.as_bytes())]).await else {
        return;
    };
    assert_eq!(scene.reading_direction().await.0, None);

    scene.handle().await;
    let (direction, written) = scene.reading_direction().await;
    assert_eq!(direction.as_deref(), Some("RTL"));

    // rescan: the direction is what it was, the series is not written
    scene.handle().await;
    assert_eq!(scene.reading_direction().await, (Some("RTL".to_string()), written));
    scene.world.close().await;
}

/// ComicInfo decides: a plain No overrules a right-to-left that was only detected.
#[tokio::test]
async fn found_comic_manga_no_overrules_a_detected_direction() {
    let comic_info = "<ComicInfo><Manga>No</Manga></ComicInfo>";
    let Some(scene) = Scene::cbz(&[("page1.jpg", &[1]), ("ComicInfo.xml", comic_info.as_bytes())]).await else {
        return;
    };
    sqlx::query("update series_entity set default_reading_direction = 'RTL' where id = $1")
        .bind(scene.volume.series_entity_id.unwrap())
        .execute(scene.world.pool())
        .await
        .unwrap();

    scene.handle().await;

    assert_eq!(scene.reading_direction().await.0.as_deref(), Some("LTR"));
    scene.world.close().await;
}

/// Without the element the direction stays empty, for the enrichment to fill.
#[tokio::test]
async fn found_comic_without_a_manga_tag_the_direction_is_left_alone() {
    let comic_info = "<ComicInfo><Title>The Guild</Title></ComicInfo>";
    let Some(scene) = Scene::cbz(&[("page1.jpg", &[1]), ("ComicInfo.xml", comic_info.as_bytes())]).await else {
        return;
    };
    let before = scene.reading_direction().await;

    scene.handle().await;

    assert_eq!(scene.reading_direction().await, before);
    assert_eq!(before.0, None);
    scene.world.close().await;
}

#[tokio::test]
async fn found_comic_pdf_stores_page_count_and_rendered_cover() {
    let Some(scene) = Scene::create("pdf", |file| write_pdf(file, 2)).await else { return };

    scene.handle().await;

    assert_eq!(media_file_by_id(scene.world.pool(), scene.media_file.id).await.page_count, Some(2));
    let sent = scene.world.sent();
    assert_eq!(on_queue(&sent, SEARCH_INDEX).len(), 1);
    assert_eq!(sent.last().unwrap().body["entityId"], scene.volume.id.to_string());
    if which("pdftoppm").is_none() {
        assert!(on_queue(&sent, IMAGE_FOUND).is_empty());
        scene.world.close().await;
        return;
    }
    let cover = std::fs::read(scene.cover("jpg")).unwrap();
    assert_eq!(image::load_from_memory(&cover).unwrap().width(), 850);
    assert_eq!(on_queue(&sent, IMAGE_FOUND).len(), 1);
    scene.world.close().await;
}

#[tokio::test]
async fn found_comic_without_its_media_file_or_volume_is_skipped() {
    let Some(scene) = Scene::cbz(&[("page1.jpg", &[1])]).await else { return };
    let mut event = scene.event();
    event.media_file_entity_uuid = Some(uuid::Uuid::new_v4());

    ComicFileFoundHandler::new(scene.world.deps.clone()).handle(event).await.unwrap();

    assert_eq!(scene.world.count("metadata_entity").await, 0);
    assert!(scene.world.sent().is_empty());
    scene.world.close().await;
}

/// A volume in another format is not this handler's to read.
#[tokio::test]
async fn found_comic_of_another_extension_is_left_alone() {
    let Some(scene) = Scene::create("cbr", |file| std::fs::write(file, b"rar").unwrap()).await else { return };

    scene.handle().await;

    assert_eq!(media_file_by_id(scene.world.pool(), scene.media_file.id).await, scene.media_file);
    assert!(scene.world.sent().is_empty());
    scene.world.close().await;
}

#[tokio::test]
async fn found_comic_in_a_bucket_is_read_through_a_local_copy() {
    let Some(world) = World::create().await else { return };
    let library = world.library("COMIC").await;
    let ctx = world.s3_directory("bucket-comics", &library, "comics").await;
    let dir = tempfile::tempdir().unwrap();
    let cbz = common::write_zip(dir.path(), "v.cbz", &[("page1.jpg", &[1]), ("page2.jpg", &[2]), ("page3.jpg", &[3])]);
    let path = world.put(&ctx, "Fairy Tail/fairytail_vol12.cbz", &std::fs::read(cbz).unwrap());
    let (volume, media_file) = volume_with_file(&world, &ctx, "Fairy Tail", "fairytail_vol12", &path).await;
    world.sent();

    ComicFileFoundHandler::new(world.deps.clone())
        .handle(ComicFileFoundData {
            event_type: Some(EventType::ComicFileFound),
            directory_entity_uuid: Some(ctx.directory.id),
            media_file_entity_uuid: Some(media_file.id),
            book_entity_uuid: Some(volume.id),
            path: Some(path.clone()),
            ..Default::default()
        })
        .await
        .unwrap();

    assert_eq!(media_file_by_id(world.pool(), media_file.id).await.page_count, Some(3));
    let sent = world.sent();
    let images = on_queue(&sent, IMAGE_FOUND);
    assert_eq!(images[0].as_message::<ImageFoundData>().unwrap().source_uri.as_deref(), Some(path.as_str()));
    world.close().await;
}

// ===== PDF =====

#[test]
fn found_pdf_counts_the_pages() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("three.pdf");
    write_pdf(&file, 3);
    assert_eq!(pdf::page_count(&file), 3);
}

#[test]
fn found_pdf_a_broken_pdf_has_zero_pages() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("broken.pdf");
    std::fs::write(&file, "not a pdf").unwrap();
    assert_eq!(pdf::page_count(&file), 0);
    assert_eq!(pdf::page_count(&dir.path().join("gone.pdf")), 0);
}

#[tokio::test]
async fn found_pdf_renders_page_one_as_jpeg_bytes() {
    if which("pdftoppm").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("one.pdf");
    write_pdf(&file, 1);

    let cover = pdf::render_cover_jpeg(&file).await.unwrap();

    assert!(!cover.is_empty());
    assert_eq!(image::guess_format(&cover).unwrap(), image::ImageFormat::Jpeg);
}

#[tokio::test]
async fn found_pdf_the_render_of_a_broken_pdf_is_empty_not_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("broken2.pdf");
    std::fs::write(&file, "not a pdf").unwrap();

    assert!(pdf::render_cover_jpeg(&file).await.is_none());
}

#[tokio::test]
async fn found_pdf_renders_any_page_at_the_target_width() {
    if which("pdftoppm").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("three.pdf");
    write_pdf(&file, 3);

    let page = pdf::render_page_jpeg(&file, 2, 480).await.unwrap();

    assert_eq!(image::load_from_memory(&page).unwrap().width(), 480);
}

#[tokio::test]
async fn found_pdf_a_page_out_of_range_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("two.pdf");
    write_pdf(&file, 2);

    assert!(pdf::render_page_jpeg(&file, 2, 480).await.is_none());
    assert!(pdf::render_page_jpeg(&file, -1, 480).await.is_none());
}
