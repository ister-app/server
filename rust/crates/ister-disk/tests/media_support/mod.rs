//! Fixtures of the media tests: tiny files made by ffmpeg, and the rows around a media file.

#![allow(dead_code)]

use std::path::Path;
use std::process::{Command, Stdio};

use ister_db::rows::{Episode, MediaFile, MediaFileStream};
use ister_disk::Events;
use ister_disk::store::{self, DirectoryContext, NewMediaFile};
use sqlx::PgPool;
use uuid::Uuid;

use crate::common::world::{World, which};

/// Runs ffmpeg with these arguments; panics with what it said when it fails.
pub fn ffmpeg(arguments: &[&str]) {
    let output = Command::new(which("ffmpeg").unwrap())
        .args(["-y", "-v", "error"])
        .args(arguments)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "ffmpeg {arguments:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// A 64x64 H.264 video of this many seconds.
pub fn video(path: &str, seconds: &str) {
    std::fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
    ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc=size=64x64:rate=25", "-t", seconds, "-c:v", "libx264", "-preset", "ultrafast",
        "-pix_fmt", "yuv420p", path,
    ]);
}

/// A video with a Dutch text subtitle stream in it.
pub fn video_with_subtitle(path: &str, seconds: &str) {
    let parent = Path::new(path).parent().unwrap();
    std::fs::create_dir_all(parent).unwrap();
    let srt = parent.join(format!("{}.fixture", Uuid::new_v4()));
    std::fs::write(&srt, "1\n00:00:00,100 --> 00:00:00,900\nHallo\n\n").unwrap();
    ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc=size=64x64:rate=25", "-f", "srt", "-i", srt.to_str().unwrap(), "-t", seconds,
        "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:s", "srt", "-metadata:s:s:0",
        "language=dut", path,
    ]);
    std::fs::remove_file(srt).unwrap();
}

/// A video with a chapter starting at each of these milliseconds.
pub fn video_with_chapters(path: &str, seconds: &str, chapter_starts: &[i64], end: i64) {
    let parent = Path::new(path).parent().unwrap();
    std::fs::create_dir_all(parent).unwrap();
    let mut metadata = String::from(";FFMETADATA1\n");
    for (index, start) in chapter_starts.iter().enumerate() {
        let stop = chapter_starts.get(index + 1).copied().unwrap_or(end);
        metadata.push_str(&format!("[CHAPTER]\nTIMEBASE=1/1000\nSTART={start}\nEND={stop}\ntitle=Part {index}\n"));
    }
    let file = parent.join(format!("{}.fixture", Uuid::new_v4()));
    std::fs::write(&file, metadata).unwrap();
    ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc=size=64x64:rate=25", "-f", "ffmetadata", "-i", file.to_str().unwrap(),
        "-map_chapters", "1", "-t", seconds, "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", path,
    ]);
    std::fs::remove_file(file).unwrap();
}

/// Sound only: nothing a still can be taken of.
pub fn audio_only(path: &str, seconds: &str) {
    std::fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
    ffmpeg(&["-f", "lavfi", "-i", "sine=frequency=440", "-t", seconds, "-c:a", "aac", path]);
}

pub async fn episode(world: &World, ctx: &DirectoryContext, show: &str, season: i32, number: i32) -> Episode {
    let mut events = Events::new();
    let mut conn = world.pool().acquire().await.unwrap();
    ister_domain::scanner::get_or_create_episode(
        &mut conn,
        events.domain(),
        ctx.library.as_ref().unwrap().id,
        show,
        2024,
        season,
        number,
    )
    .await
    .unwrap()
}

pub async fn movie(world: &World, ctx: &DirectoryContext, name: &str) -> Uuid {
    let mut events = Events::new();
    let mut conn = world.pool().acquire().await.unwrap();
    ister_domain::scanner::get_or_create_movie(&mut conn, events.domain(), ctx.library.as_ref().unwrap().id, name, 2024)
        .await
        .unwrap()
        .id
}

pub async fn media_file(
    world: &World,
    ctx: &DirectoryContext,
    path: &str,
    episode: Option<Uuid>,
    movie: Option<Uuid>,
) -> MediaFile {
    let mut conn = world.pool().acquire().await.unwrap();
    let file = NewMediaFile {
        directory_id: ctx.directory.id,
        path,
        size: 1,
        episode_id: episode,
        movie_id: movie,
        ..Default::default()
    };
    store::insert_media_file(&mut conn, &file).await.unwrap()
}

/// An image row of an episode or movie (`column` says which).
pub async fn image(world: &World, column: &str, owner: Uuid) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "insert into image_entity (id, date_created, date_updated, directory_entity_id, path, type, selected, {column})
         values ($1, now(), now(), $2, $3, 'COVER', false, $4)"
    )))
    .bind(Uuid::new_v4())
    .bind(world.cache.id)
    .bind(format!("{}/{}.jpg", world.cache.path, Uuid::new_v4()))
    .bind(owner)
    .execute(world.pool())
    .await
    .unwrap();
}

/// A stream row as an earlier analysis left it.
pub async fn stream(pool: &PgPool, file: &MediaFile, index: i32, codec_type: &str, codec_name: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into media_file_stream_entity
           (id, date_created, date_updated, media_file_entity_id, stream_index, codec_name, codec_type, width, height, path)
         values ($1, now(), now(), $2, $3, $4, $5, 0, 0, $6)",
    )
    .bind(id)
    .bind(file.id)
    .bind(index)
    .bind(codec_name)
    .bind(codec_type)
    .bind(&file.path)
    .execute(pool)
    .await
    .unwrap();
    id
}

pub async fn streams(pool: &PgPool, media_file_id: Uuid) -> Vec<MediaFileStream> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select {} from media_file_stream_entity where media_file_entity_id = $1 order by stream_index, path",
        MediaFileStream::COLUMNS
    )))
    .bind(media_file_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// A sidecar subtitle as the scan registers it; returns the id of its row.
pub async fn sidecar(world: &World, ctx: &DirectoryContext, path: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into other_path_file_entity (id, date_created, date_updated, directory_entity_id, path, path_file_type)
         values ($1, now(), now(), $2, $3, 'SUBTITLE')",
    )
    .bind(id)
    .bind(ctx.directory.id)
    .bind(path)
    .execute(world.pool())
    .await
    .unwrap();
    id
}

/// The stream a sidecar row points at.
pub async fn stream_of_sidecar(world: &World, sidecar: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("select media_file_stream_entity_id from other_path_file_entity where id = $1")
        .bind(sidecar)
        .fetch_one(world.pool())
        .await
        .unwrap()
}

/// Links an episode to a file that holds several.
pub async fn part(world: &World, file: &MediaFile, episode: Uuid, part_number: i32) {
    sqlx::query(
        "insert into media_file_episode_entity
           (id, date_created, date_updated, media_file_entity_id, episode_entity_id, part_number,
            start_in_milliseconds, duration_in_milliseconds)
         values ($1, now(), now(), $2, $3, $4, 0, 0)",
    )
    .bind(Uuid::new_v4())
    .bind(file.id)
    .bind(episode)
    .bind(part_number)
    .execute(world.pool())
    .await
    .unwrap();
}
