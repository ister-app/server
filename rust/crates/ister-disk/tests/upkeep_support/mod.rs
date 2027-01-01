//! Rows and files the upkeep tests start from.

#![allow(dead_code)]

use std::path::Path;

use chrono::{DateTime, Utc};
use ister_db::rows::{Directory, MaintenanceRun};
use ister_disk::store::{self, NewImage, NewMediaFile};
use sqlx::PgPool;
use uuid::Uuid;

use crate::common::world::{BUCKET, S3_CONNECTION, World};

/// Writes a file (and its folders) last modified at `modified`; returns its path as a row stores it.
pub fn file_at(path: &Path, content: &[u8], modified: DateTime<Utc>) -> String {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
    std::fs::File::options().write(true).open(path).unwrap().set_modified(modified.into()).unwrap();
    path.to_str().unwrap().to_string()
}

pub async fn image(pool: &PgPool, directory_id: Uuid, path: &str) -> Uuid {
    let mut conn = pool.acquire().await.unwrap();
    store::insert_image(&mut conn, &NewImage { directory_id, path, ..NewImage::default() }).await.unwrap().id
}

pub async fn media_file(pool: &PgPool, directory_id: Uuid, path: &str, podcast_episode_id: Option<Uuid>) -> Uuid {
    let mut conn = pool.acquire().await.unwrap();
    let file = NewMediaFile { directory_id, path, size: 10, podcast_episode_id, ..NewMediaFile::default() };
    store::insert_media_file(&mut conn, &file).await.unwrap().id
}

/// An extracted subtitle of a media file, stored at `path`.
pub async fn stream(pool: &PgPool, media_file_id: Uuid, path: &str) {
    sqlx::query(
        "insert into media_file_stream_entity
           (id, date_created, date_updated, media_file_entity_id, stream_index, codec_name, codec_type, width, height, path)
         values ($1, now(), now(), $2, 0, 'subrip', 'subtitle', 0, 0, $3)",
    )
    .bind(Uuid::new_v4())
    .bind(media_file_id)
    .bind(path)
    .execute(pool)
    .await
    .unwrap();
}

pub async fn other_path_file(pool: &PgPool, directory_id: Uuid, path: &str) {
    sqlx::query(
        "insert into other_path_file_entity (id, date_created, date_updated, directory_entity_id, path, path_file_type)
         values ($1, now(), now(), $2, $3, 'SUBTITLE')",
    )
    .bind(Uuid::new_v4())
    .bind(directory_id)
    .bind(path)
    .execute(pool)
    .await
    .unwrap();
}

pub async fn user(pool: &PgPool) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into user_entity (id, date_created, date_updated, external_id, admin) values ($1, now(), now(), $2, false)",
    )
    .bind(id)
    .bind(id.to_string())
    .execute(pool)
    .await
    .unwrap();
    id
}

/// An episode of a podcast of its own in `library_id`, with this enclosure.
pub async fn podcast_episode(pool: &PgPool, library_id: Uuid, enclosure_url: &str) -> Uuid {
    let podcast = Uuid::new_v4();
    sqlx::query(
        "insert into podcast_entity (id, date_created, date_updated, library_entity_id, feed_url, title, active)
         values ($1, now(), now(), $2, $3, 't', true)",
    )
    .bind(podcast)
    .bind(library_id)
    .bind(format!("https://feeds.example/{podcast}"))
    .execute(pool)
    .await
    .unwrap();
    let episode = Uuid::new_v4();
    sqlx::query(
        "insert into podcast_episode_entity
           (id, date_created, date_updated, podcast_entity_id, guid, enclosure_url, enclosure_type,
            duration_hint_in_milliseconds)
         values ($1, now(), now(), $2, 'guid-1', $3, 'audio/mpeg', 0)",
    )
    .bind(episode)
    .bind(podcast)
    .bind(enclosure_url)
    .execute(pool)
    .await
    .unwrap();
    episode
}

/// The cluster-shared cache `s3://media/cache`, with this node attached.
pub async fn shared_cache_directory(world: &World, name: &str) -> Directory {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into directory_entity
           (id, date_created, date_updated, name, path, directory_type, storage_kind, s3_connection, s3_bucket, s3_prefix)
         values ($1, now(), now(), $2, $3, 'CACHE', 'S3', $4, $5, 'cache')",
    )
    .bind(id)
    .bind(name)
    .bind(format!("s3://{BUCKET}/cache"))
    .bind(S3_CONNECTION)
    .bind(BUCKET)
    .execute(world.pool())
    .await
    .unwrap();
    sqlx::query("insert into directory_node (directory_entity_id, node_entity_id) values ($1, $2)")
        .bind(id)
        .bind(world.node_id)
        .execute(world.pool())
        .await
        .unwrap();
    store::find_directory(world.pool(), id).await.unwrap().unwrap()
}

pub async fn maintenance_runs(pool: &PgPool) -> Vec<MaintenanceRun> {
    ister_domain::maintenance::runs(pool).await.unwrap()
}
