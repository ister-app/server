//! What the database already knows of a directory when a scan starts. Every path the walk finds
//! is struck off; what is left at the end is a row whose file is gone.
//!
//! Keyed by path: a photo library easily holds 100k files.

use std::collections::{HashMap, HashSet};

use sqlx::PgConnection;
use uuid::Uuid;

const DELETE_CHUNK: usize = 500;

#[derive(Debug, Default)]
pub struct ScannedCache {
    directory_id: Uuid,
    images: HashMap<String, Vec<Uuid>>,
    /// Per path the media file rows, each with whether it has a track.
    media_files: HashMap<String, Vec<(Uuid, bool)>>,
    other_path_files: HashMap<String, Vec<Uuid>>,
    /// Paths of photos not seen yet.
    photos: HashSet<String>,
    /// Photos whose reading never finished; a rescan offers them again.
    unprocessed_photos: HashSet<String>,
}

impl ScannedCache {
    pub async fn load(conn: &mut PgConnection, directory_id: Uuid) -> sqlx::Result<Self> {
        let mut cache = Self { directory_id, ..Self::default() };
        let images: Vec<(Uuid, String)> =
            sqlx::query_as("select id, path from image_entity where directory_entity_id = $1")
                .bind(directory_id)
                .fetch_all(&mut *conn)
                .await?;
        for (id, path) in images {
            cache.images.entry(path).or_default().push(id);
        }
        let media_files: Vec<(Uuid, String, bool)> = sqlx::query_as(
            "select id, path, track_entity_id is not null from media_file_entity where directory_entity_id = $1",
        )
        .bind(directory_id)
        .fetch_all(&mut *conn)
        .await?;
        for (id, path, has_track) in media_files {
            cache.media_files.entry(path).or_default().push((id, has_track));
        }
        let others: Vec<(Uuid, String)> =
            sqlx::query_as("select id, path from other_path_file_entity where directory_entity_id = $1")
                .bind(directory_id)
                .fetch_all(&mut *conn)
                .await?;
        for (id, path) in others {
            cache.other_path_files.entry(path).or_default().push(id);
        }
        let photos: Vec<(String, bool)> =
            sqlx::query_as("select path, processed from photo_asset_entity where directory_entity_id = $1")
                .bind(directory_id)
                .fetch_all(&mut *conn)
                .await?;
        for (path, processed) in photos {
            if !processed {
                cache.unprocessed_photos.insert(path.clone());
            }
            cache.photos.insert(path);
        }
        Ok(cache)
    }

    /// Strikes the path off; true when a row of it was known.
    pub fn found_path(&mut self, path: &str) -> bool {
        self.images.remove(path).is_some()
            || self.media_files.remove(path).is_some()
            || self.other_path_files.remove(path).is_some()
    }

    /// For the media file scanner: the path is seen (its row is not swept) but never "already
    /// scanned", so that a rescan still reaches the scanner. That pass is cheap for an
    /// up-to-date file and is what runs the backfills.
    pub fn found_media_file_path(&mut self, path: &str) -> bool {
        self.media_files.remove(path);
        false
    }

    /// For the audio of a music library: the path is seen, but only "already scanned" when its
    /// row has a track; one without is offered to the scanner again, which gives it its track.
    pub fn found_music_audio_path(&mut self, path: &str) -> bool {
        self.media_files.remove(path).is_some_and(|rows| rows.iter().any(|(_, has_track)| *has_track))
    }

    /// A file of a photo library: struck off both as a photo and as the media file row a video
    /// also has. True only when the photo is known and was fully read before.
    pub fn found_photo_path(&mut self, path: &str) -> bool {
        self.media_files.remove(path);
        self.photos.remove(path) && !self.unprocessed_photos.contains(path)
    }

    /// How many rows are left: the files that were not seen.
    pub fn not_scanned(&self) -> usize {
        let rows = |map: &HashMap<String, Vec<Uuid>>| map.values().map(Vec::len).sum::<usize>();
        rows(&self.images)
            + self.media_files.values().map(Vec::len).sum::<usize>()
            + rows(&self.other_path_files)
            + self.photos.len()
    }

    /// Deletes the rows of every path that was not struck off.
    pub async fn remove_not_scanned(&self, conn: &mut PgConnection) -> sqlx::Result<()> {
        let images: Vec<Uuid> = self.images.values().flatten().copied().collect();
        for chunk in images.chunks(DELETE_CHUNK) {
            sqlx::query("delete from image_entity where id = any($1)").bind(chunk).execute(&mut *conn).await?;
        }
        let media_files: Vec<Uuid> = self.media_files.values().flatten().map(|(id, _)| *id).collect();
        for chunk in media_files.chunks(DELETE_CHUNK) {
            sqlx::query("delete from media_file_stream_entity where media_file_entity_id = any($1)")
                .bind(chunk)
                .execute(&mut *conn)
                .await?;
            sqlx::query("delete from media_file_entity where id = any($1)").bind(chunk).execute(&mut *conn).await?;
        }
        let others: Vec<Uuid> = self.other_path_files.values().flatten().copied().collect();
        for chunk in others.chunks(DELETE_CHUNK) {
            sqlx::query("delete from other_path_file_entity where id = any($1)")
                .bind(chunk)
                .execute(&mut *conn)
                .await?;
        }
        let photos: Vec<&str> = self.photos.iter().map(String::as_str).collect();
        for chunk in photos.chunks(DELETE_CHUNK) {
            sqlx::query("delete from photo_asset_entity where directory_entity_id = $1 and path = any($2)")
                .bind(self.directory_id)
                .bind(chunk)
                .execute(&mut *conn)
                .await?;
        }
        Ok(())
    }
}
