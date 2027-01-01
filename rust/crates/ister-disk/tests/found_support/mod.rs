//! What the tests of the image, nfo, epub and comic handlers share.

#![allow(dead_code)]

use std::path::Path;

use ister_db::rows::{Book, Image, MediaFile, Metadata};
use ister_disk::store::{self, DirectoryContext, NewImage, NewMediaFile};
use ister_disk::{Events, ImageType, Sent};
use ister_domain::scanner;
use sqlx::PgPool;
use uuid::Uuid;

use crate::common::world::World;

pub const SEARCH_INDEX: &str = "app.ister.server.SearchIndexRequested";

/// A ten by ten picture, black.
pub fn write_png(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image::RgbImage::new(10, 10).save(path).unwrap();
}

pub fn png_bytes() -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(10, 10).write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

/// An image row without a blur-hash; `id` gives it a known place in the order of a sweep.
pub async fn image_row(pool: &PgPool, ctx: &DirectoryContext, path: &str, id: Option<Uuid>) -> Image {
    let mut conn = pool.acquire().await.unwrap();
    let new = NewImage {
        directory_id: ctx.directory.id,
        path,
        image_type: Some(ImageType::Cover),
        ..NewImage::default()
    };
    let row = store::insert_image(&mut conn, &new).await.unwrap();
    if let Some(id) = id {
        sqlx::query("update image_entity set id = $1 where id = $2").bind(id).bind(row.id).execute(pool).await.unwrap();
        return image_by_id(pool, id).await.unwrap();
    }
    row
}

pub async fn image_by_id(pool: &PgPool, id: Uuid) -> Option<Image> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("select {} from image_entity where id = $1", Image::COLUMNS)))
        .bind(id)
        .fetch_optional(pool)
        .await
        .unwrap()
}

pub async fn set_blur_hash(pool: &PgPool, id: Uuid, blur_hash: &str) {
    sqlx::query("update image_entity set blur_hash = $1 where id = $2")
        .bind(blur_hash)
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

/// Every metadata row, oldest first.
pub async fn metadata_rows(pool: &PgPool) -> Vec<Metadata> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select {} from metadata_entity order by date_created, id",
        Metadata::COLUMNS
    )))
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The one metadata row there is.
pub async fn the_metadata(pool: &PgPool) -> Metadata {
    let mut rows = metadata_rows(pool).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    rows.remove(0)
}

pub async fn book_by_id(pool: &PgPool, id: Uuid) -> Book {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("select {} from book_entity where id = $1", Book::COLUMNS)))
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

pub async fn media_file_by_id(pool: &PgPool, id: Uuid) -> MediaFile {
    let mut conn = pool.acquire().await.unwrap();
    store::find_media_file_by_id(&mut conn, id).await.unwrap().unwrap()
}

/// A book of an author, as the scan of its file makes it, with the media file of that file.
pub async fn book_with_file(world: &World, ctx: &DirectoryContext, author: &str, name: &str, path: &str) -> (Book, MediaFile) {
    let mut conn = world.pool().acquire().await.unwrap();
    let mut events = Events::new();
    let library_id = ctx.library_id().unwrap();
    let person = scanner::get_or_create_person(&mut conn, events.domain(), library_id, author, 0).await.unwrap();
    let book = scanner::get_or_create_book(&mut conn, events.domain(), library_id, person.id, name, 0).await.unwrap();
    let media_file = media_file_of(world, ctx, &book, path).await;
    (book, media_file)
}

/// A volume of a comic series, with the media file of its file.
pub async fn volume_with_file(
    world: &World,
    ctx: &DirectoryContext,
    series: &str,
    name: &str,
    path: &str,
) -> (Book, MediaFile) {
    let mut conn = world.pool().acquire().await.unwrap();
    let mut events = Events::new();
    let library_id = ctx.library_id().unwrap();
    let series = scanner::get_or_create_comic_series(&mut conn, events.domain(), library_id, series, 0).await.unwrap();
    let volume =
        scanner::get_or_create_comic_volume(&mut conn, events.domain(), library_id, series.id, name, 0, None, None)
            .await
            .unwrap();
    let media_file = media_file_of(world, ctx, &volume, path).await;
    (volume, media_file)
}

async fn media_file_of(world: &World, ctx: &DirectoryContext, book: &Book, path: &str) -> MediaFile {
    let mut conn = world.pool().acquire().await.unwrap();
    let new = NewMediaFile { directory_id: ctx.directory.id, path, size: 1, book_id: Some(book.id), ..Default::default() };
    store::insert_media_file(&mut conn, &new).await.unwrap()
}

/// A metadata row of a book from some other source, or an older one of the same.
pub async fn book_metadata(pool: &PgPool, book_id: Uuid, source_uri: &str, title: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into metadata_entity (id, date_created, date_updated, book_entity_id, source_uri, title)
         values ($1, now(), now(), $2, $3, $4)",
    )
    .bind(id)
    .bind(book_id)
    .bind(source_uri)
    .bind(title)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// An image the book already has.
pub async fn book_image(world: &World, book_id: Uuid) {
    let mut conn = world.pool().acquire().await.unwrap();
    let new = NewImage {
        directory_id: world.cache.id,
        path: "/cache/cover.jpg",
        image_type: Some(ImageType::Cover),
        book_id: Some(book_id),
        ..NewImage::default()
    };
    store::insert_image(&mut conn, &new).await.unwrap();
}

/// The messages on the queues of this event, whatever their directory.
pub fn on_queue<'a>(sent: &'a [Sent], base: &str) -> Vec<&'a Sent> {
    sent.iter().filter(|message| message.queue == base || message.queue.starts_with(&format!("{base}."))).collect()
}

pub fn date(year: i32, month: u32, day: u32) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::from_ymd_opt(year, month, day)
}
