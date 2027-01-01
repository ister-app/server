//! What the tests of the audio handlers share: rows of a music or book library, and small real
//! audio files.

#![allow(dead_code)]

use std::path::Path;
use std::process::Command;

use ister_db::rows::{Album, Book, Chapter, MediaFile, Person, Track};
use ister_disk::audio::{Analysis, AudioTags};
use ister_disk::store::{self, DirectoryContext, NewMediaFile};
use ister_domain::events::Outbox;
use ister_domain::scanner;
use ister_wire::EventType;
use ister_wire::messages::AudioFileFoundData;
use uuid::Uuid;

use crate::common::world::World;

/// A library of this type with one local directory, attached to this node the way the startup
/// of a node attaches its directories.
pub async fn directory(world: &World, library_type: &str, name: &str) -> DirectoryContext {
    let ctx = world.library_directory(library_type, name).await;
    attach(world, &ctx).await;
    ctx
}

pub async fn attach(world: &World, ctx: &DirectoryContext) {
    sqlx::query("insert into directory_node (directory_entity_id, node_entity_id) values ($1, $2)")
        .bind(ctx.directory.id)
        .bind(world.node_id)
        .execute(world.pool())
        .await
        .unwrap();
}

pub fn library_id(ctx: &DirectoryContext) -> Uuid {
    ctx.library.as_ref().unwrap().id
}

pub async fn person(world: &World, library: Option<Uuid>, name: &str, birth_year: Option<i32>) -> Person {
    let mut conn = world.pool().acquire().await.unwrap();
    match library {
        Some(library) => {
            scanner::get_or_create_person(&mut conn, &mut Outbox::new(), library, name, birth_year.unwrap_or(0))
                .await
                .unwrap()
        }
        None => {
            let id = Uuid::new_v4();
            sqlx::query(
                "insert into person_entity (id, date_created, date_updated, name, birth_year)
                 values ($1, now(), now(), $2, $3)",
            )
            .bind(id)
            .bind(name)
            .bind(birth_year)
            .execute(&mut *conn)
            .await
            .unwrap();
            person_by_id(world, id).await
        }
    }
}

pub async fn person_by_id(world: &World, id: Uuid) -> Person {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("select {} from person_entity where id = $1", Person::COLUMNS)))
        .bind(id)
        .fetch_one(world.pool())
        .await
        .unwrap()
}

pub async fn person_named(world: &World, name: &str) -> Option<Person> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("select {} from person_entity where name = $1", Person::COLUMNS)))
        .bind(name)
        .fetch_optional(world.pool())
        .await
        .unwrap()
}

pub async fn album(world: &World, artist: &Person, name: &str, year: i32) -> Album {
    let mut conn = world.pool().acquire().await.unwrap();
    let library = artist.library_entity_id.unwrap();
    scanner::get_or_create_album(&mut conn, &mut Outbox::new(), library, artist.id, name, year).await.unwrap()
}

pub async fn track(world: &World, artist: &Person, album: &Album, number: i32, disc: i32) -> Track {
    let mut conn = world.pool().acquire().await.unwrap();
    scanner::get_or_create_track(&mut conn, &mut Outbox::new(), artist.id, album.id, number, disc).await.unwrap()
}

pub async fn track_by_id(world: &World, id: Uuid) -> Option<Track> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("select {} from track_entity where id = $1", Track::COLUMNS)))
        .bind(id)
        .fetch_optional(world.pool())
        .await
        .unwrap()
}

pub async fn book(world: &World, author: &Person, name: &str) -> Book {
    let mut conn = world.pool().acquire().await.unwrap();
    let library = author.library_entity_id.unwrap();
    scanner::get_or_create_book(&mut conn, &mut Outbox::new(), library, author.id, name, 0).await.unwrap()
}

pub async fn chapter(world: &World, author: &Person, book: &Book, number: i32) -> Chapter {
    let mut conn = world.pool().acquire().await.unwrap();
    scanner::get_or_create_chapter(&mut conn, author.id, book.id, number).await.unwrap()
}

/// The row of a file at `relative` below the directory; the file itself is not written.
pub async fn media_file(
    world: &World,
    ctx: &DirectoryContext,
    relative: &str,
    track: Option<Uuid>,
    chapter: Option<Uuid>,
) -> MediaFile {
    let path = format!("{}/{relative}", ctx.directory.path);
    let mut conn = world.pool().acquire().await.unwrap();
    let file = NewMediaFile {
        directory_id: ctx.directory.id,
        path: &path,
        size: 1000,
        track_id: track,
        chapter_id: chapter,
        ..Default::default()
    };
    store::insert_media_file(&mut conn, &file).await.unwrap()
}

pub async fn media_file_by_id(world: &World, id: Uuid) -> MediaFile {
    let mut conn = world.pool().acquire().await.unwrap();
    store::find_media_file_by_id(&mut conn, id).await.unwrap().unwrap()
}

pub fn message(ctx: &DirectoryContext, file: &MediaFile, track: Option<Uuid>, chapter: Option<Uuid>) -> AudioFileFoundData {
    AudioFileFoundData {
        event_type: Some(EventType::AudioFileFound),
        directory_entity_uuid: Some(ctx.directory.id),
        track_entity_uuid: track,
        chapter_entity_uuid: chapter,
        path: Some(file.path.clone()),
        ..Default::default()
    }
}

/// What a probe of a three-minute file with these tags and no streams worth a row would say.
pub fn tagged(tags: &[(&str, &str)]) -> Analysis {
    Analysis { duration_ms: 180_000, tags: Some(AudioTags::new(tags.iter().copied())), ..Analysis::default() }
}

/// One second of a sine wave with these tags, in the format the extension names.
pub fn write_audio(path: &str, tags: &[(&str, &str)]) {
    std::fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
    let mut command = Command::new("ffmpeg");
    command.args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=d=1"]);
    for (name, value) in tags {
        command.arg("-metadata").arg(format!("{name}={value}"));
    }
    assert!(command.arg(path).status().unwrap().success(), "ffmpeg could not write {path}");
}

/// One second of a sine wave as an MP3 with a picture attached, the way a tagger embeds a cover.
pub fn write_audio_with_cover(path: &str) {
    std::fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=d=1", "-f", "lavfi", "-i", "testsrc=s=64x64:d=1"])
        .args(["-map", "0:a", "-map", "1:v", "-frames:v", "1", "-c:v", "mjpeg", "-disposition:v", "attached_pic"])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg could not write {path}");
}

/// title, description, released, genre, source uri and source of every text row of one owner.
pub type Text = (Option<String>, Option<String>, Option<chrono::NaiveDate>, Option<String>, Option<String>, Option<String>);

pub async fn texts(world: &World, column: &str, id: Uuid) -> Vec<Text> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select title, description, released, genre, source_uri, source from metadata_entity where {column} = $1
         order by date_created"
    )))
    .bind(id)
    .fetch_all(world.pool())
    .await
    .unwrap()
}

pub async fn insert_text(world: &World, column: &str, id: Uuid, title: &str, source_uri: Option<&str>) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "insert into metadata_entity (id, date_created, date_updated, {column}, title, source_uri)
         values ($1, now(), now(), $2, $3, $4)"
    )))
    .bind(Uuid::new_v4())
    .bind(id)
    .bind(title)
    .bind(source_uri)
    .execute(world.pool())
    .await
    .unwrap();
}

/// person id, credit type and position of every credit of a track, in order.
pub async fn credits(world: &World, track: Uuid) -> Vec<(Uuid, String, i32)> {
    sqlx::query_as(
        "select person_entity_id, credit_type, position from track_credit_entity where track_entity_id = $1
         order by position",
    )
    .bind(track)
    .fetch_all(world.pool())
    .await
    .unwrap()
}

pub async fn insert_credit(world: &World, track: Uuid, person: Uuid, credit_type: &str, position: i32) {
    sqlx::query(
        "insert into track_credit_entity
           (id, date_created, date_updated, track_entity_id, person_entity_id, credit_type, position)
         values ($1, now(), now(), $2, $3, $4, $5)",
    )
    .bind(Uuid::new_v4())
    .bind(track)
    .bind(person)
    .bind(credit_type)
    .bind(position)
    .execute(world.pool())
    .await
    .unwrap();
}

/// The row the scan makes for an NFO it saw.
pub async fn register_nfo(world: &World, ctx: &DirectoryContext, path: &str) {
    sqlx::query(
        "insert into other_path_file_entity (id, date_created, date_updated, directory_entity_id, path, path_file_type)
         values ($1, now(), now(), $2, $3, 'NFO')",
    )
    .bind(Uuid::new_v4())
    .bind(ctx.directory.id)
    .bind(path)
    .execute(world.pool())
    .await
    .unwrap();
}
