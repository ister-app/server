//! An audio file was found: a track, an audiobook chapter or a downloaded podcast episode. Its
//! streams and duration are stored, its tags are read, and an embedded cover becomes the cover
//! of an album or book that has none.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_db::rows::MediaFile;
use ister_storage::{SharedStorageProperties, TmpStore, TmpStoreProvider, source_uris};
use ister_wire::EventType;
use ister_wire::enums::{ImageType, SubtitleFormat};
use ister_wire::messages::{AudioFileFoundData, ImageFoundData, TranscodeRequestedData};
use sqlx::PgConnection;
use uuid::Uuid;

use super::probe::{self, Analysis, StreamInfo};
use super::track;
use crate::activity;
use crate::deps::DiskDeps;
use crate::events::Events;
use crate::scanner::MusicPathObject;
use crate::store::{self, DirectoryContext};
use crate::types::LibraryType;

/// How many files are read at the same time: a probe of an audio file is short and light.
pub const CONCURRENCY: usize = 10;

pub struct AudioFileFoundHandler {
    deps: DiskDeps,
    /// `app.ister.server.tmp-dir`: where the HLS output of a file lives, in a folder named after it.
    tmp_dir: Option<PathBuf>,
    /// The copy of that output every node shares, when there is one.
    shared_tmp: Option<Arc<dyn TmpStore>>,
}

/// Whose cover an embedded picture would be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CoverOwner {
    album_id: Option<Uuid>,
    book_id: Option<Uuid>,
}

impl AudioFileFoundHandler {
    pub fn new(deps: DiskDeps) -> Self {
        let tmp_dir = match deps.config.non_empty("app.ister.server.tmp-dir") {
            Ok(tmp_dir) => tmp_dir.map(PathBuf::from),
            Err(error) => {
                tracing::error!("app.ister.server.tmp-dir cannot be read, HLS output of re-read files stays: {error}");
                None
            }
        };
        let shared_tmp = SharedStorageProperties::from_config(&deps.config)
            .map_err(anyhow::Error::from)
            .and_then(|properties| Ok(TmpStoreProvider::new(&properties, &deps.registry)?.shared()))
            .unwrap_or_else(|error| {
                tracing::error!("The shared HLS store cannot be reached, its output of re-read files stays: {error}");
                None
            });
        Self { deps, tmp_dir, shared_tmp }
    }

    /// Everything but the look at the file itself: stores what `analysis` says about the file
    /// the message names.
    pub async fn handle_analyzed(&self, message: &AudioFileFoundData, analysis: &Analysis) -> Result<(), HandlerError> {
        match self.find(message).await? {
            Some((ctx, media_file, input)) => self.store(&ctx, message, &media_file, &input, analysis).await,
            None => Ok(()),
        }
    }

    /// The directory and row of the file, and what ffmpeg opens for it; `None` (and a warning)
    /// when the file has no row.
    async fn find(
        &self,
        message: &AudioFileFoundData,
    ) -> Result<Option<(DirectoryContext, MediaFile, String)>, HandlerError> {
        let ctx = store::directory_context(&self.deps.pool, message.directory_entity_uuid).await?;
        let path = path_of(message)?;
        let media_file = {
            let mut conn = self.deps.pool.acquire().await?;
            store::find_media_file(&mut conn, ctx.directory.id, path).await?
        };
        let Some(media_file) = media_file else {
            tracing::warn!(
                "AudioFileFound: media file entity not found for path={path} directoryId={} — skipping analysis",
                ctx.directory.id
            );
            return Ok(None);
        };
        let input = self
            .deps
            .inputs
            .resolve(&ctx.directory, media_file.id, &media_file.path)
            .await
            .map_err(anyhow::Error::from)?;
        activity::describe_media_file(&self.deps.pool, &ctx, &media_file).await?.report();
        Ok(Some((ctx, media_file, input)))
    }

    /// The short transaction, then everything that waits for its commit: the events, the cover
    /// and the stale HLS output.
    async fn store(
        &self,
        ctx: &DirectoryContext,
        message: &AudioFileFoundData,
        media_file: &MediaFile,
        input: &str,
        analysis: &Analysis,
    ) -> Result<(), HandlerError> {
        let mut events = Events::new();
        let mut tx = self.deps.pool.begin().await?;
        let cover_owner = persist(&mut tx, &mut events, ctx, message, analysis).await?;
        tx.commit().await?;
        self.deps.publisher.publish(events).await?;

        if let Some(owner) = cover_owner
            && analysis.attached_picture
        {
            self.extract_embedded_cover(owner, media_file, input).await?;
        }
        self.delete_hls_output(media_file.id).await;
        Ok(())
    }

    /// Makes the picture in the file the cover of its album or book, unless that has artwork
    /// already. A file the picture cannot be read from is left at that: the next scan of an
    /// album track tries again.
    async fn extract_embedded_cover(
        &self,
        owner: CoverOwner,
        media_file: &MediaFile,
        input: &str,
    ) -> Result<(), HandlerError> {
        let (owner_id, folder, column) = match owner {
            CoverOwner { album_id: Some(album_id), .. } => (album_id, "album-covers", "album_entity_id"),
            CoverOwner { book_id: Some(book_id), .. } => (book_id, "book-covers", "book_entity_id"),
            CoverOwner { album_id: None, book_id: None } => return Ok(()),
        };
        let has_artwork: bool = sqlx::query_scalar(ister_db::sql(format!(
            "select exists(select 1 from image_entity where {column} = $1)"
        )))
        .bind(owner_id)
        .fetch_one(&self.deps.pool)
        .await?;
        if has_artwork {
            return Ok(());
        }
        let Some(cache_directory) = self.deps.cache.for_this_node_if_any().await.map_err(anyhow::Error::from)? else {
            return Ok(());
        };
        let stored_path = match self.write_cover(&cache_directory, &format!("{folder}/{owner_id}/cover.jpg"), input).await {
            Ok(stored_path) => stored_path,
            Err(error) => {
                tracing::warn!("Failed to extract embedded cover art from {}: {error:#}", media_file.path);
                return Ok(());
            }
        };
        let data = ImageFoundData {
            event_type: Some(EventType::ImageFound),
            directory_entity_id: Some(cache_directory.id),
            path: Some(stored_path),
            image_type: Some(ImageType::Cover),
            source_uri: Some(source_uris::of(&media_file.path)),
            album_entity_id: owner.album_id,
            book_entity_id: owner.book_id,
            ..Default::default()
        };
        self.deps.publisher.send_scoped(EventType::ImageFound, &cache_directory.name, &data).await?;
        Ok(())
    }

    /// Has ffmpeg write the picture to a file of its own and hands that to the cache.
    async fn write_cover(
        &self,
        cache_directory: &ister_db::rows::Directory,
        key: &str,
        input: &str,
    ) -> anyhow::Result<String> {
        let cache = self.deps.cache.store_for(cache_directory.clone())?;
        let folder = self.tmp_dir.clone().unwrap_or_else(std::env::temp_dir);
        tokio::fs::create_dir_all(&folder).await?;
        let extracted = folder.join(format!("cover-{}.jpg", Uuid::new_v4()));
        let written = async {
            extract_cover(&self.deps.ffmpeg.ffmpeg_path(), input, &extracted).await?;
            Ok::<_, anyhow::Error>(cache.write_file(key, &extracted, Some("image/jpeg")).await?)
        }
        .await;
        if written.is_err() {
            // The cache takes the file when it accepts it; what is left after a failure is ours.
            let _ = tokio::fs::remove_file(&extracted).await;
        }
        written
    }

    /// The streams changed, so the playlists and segments made from the old ones are stale:
    /// those in this node's tmp directory, and the copy the nodes share.
    async fn delete_hls_output(&self, media_file_id: Uuid) {
        if let Some(tmp_dir) = &self.tmp_dir {
            let folder = tmp_dir.join(media_file_id.to_string());
            match tokio::fs::remove_dir_all(&folder).await {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => tracing::warn!("Could not delete HLS cache for {media_file_id}: {error}"),
            }
        }
        if let Some(shared) = &self.shared_tmp
            && let Err(error) = shared.delete_all(media_file_id).await
        {
            tracing::warn!("Could not delete shared HLS cache for {media_file_id}: {error}");
        }
    }
}

#[async_trait]
impl Handler for AudioFileFoundHandler {
    type Message = AudioFileFoundData;

    fn handles(&self) -> EventType {
        EventType::AudioFileFound
    }

    /// Everything that runs ffprobe or ffmpeg happens outside a transaction: with ten consumers
    /// each holding a connection for the length of a probe, the pool runs dry.
    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let Some((ctx, media_file, input)) = self.find(&message).await? else {
            return Ok(());
        };
        let mut analysis = probe::analyze(&self.deps.ffmpeg, &input).await?;
        if analysis.duration_ms <= 0 {
            analysis.duration_ms = probe::duration_by_decoding(&self.deps.ffmpeg, &input).await?;
        }
        self.store(&ctx, &message, &media_file, &input, &analysis).await
    }
}

fn path_of(message: &AudioFileFoundData) -> Result<&str, HandlerError> {
    message.path.as_deref().ok_or_else(|| HandlerError::permanent("an audio file without a path"))
}

/// Locks the row of the file, replaces its streams, stores its duration and what its tags say.
/// `None` when the row went away since the message was read.
async fn persist(
    conn: &mut PgConnection,
    events: &mut Events,
    ctx: &DirectoryContext,
    message: &AudioFileFoundData,
    analysis: &Analysis,
) -> Result<Option<CoverOwner>, HandlerError> {
    let path = path_of(message)?;
    // Two messages for one file (a scan and an upload, a replay) wait for each other here.
    let locked: Option<MediaFile> = sqlx::query_as(ister_db::sql(format!(
        "select {} from media_file_entity where directory_entity_id = $1 and path = $2 for update",
        MediaFile::COLUMNS
    )))
    .bind(ctx.directory.id)
    .bind(path)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(mut media_file) = locked else {
        tracing::warn!("AudioFileFound: media file {path} disappeared before it could be saved");
        return Ok(None);
    };
    sqlx::query("delete from media_file_stream_entity where media_file_entity_id = $1")
        .bind(media_file.id)
        .execute(&mut *conn)
        .await?;
    if media_file.duration_in_milliseconds != Some(analysis.duration_ms) {
        sqlx::query("update media_file_entity set duration_in_milliseconds = $2, date_updated = $3 where id = $1")
            .bind(media_file.id)
            .bind(analysis.duration_ms)
            .bind(Utc::now())
            .execute(&mut *conn)
            .await?;
        media_file.duration_in_milliseconds = Some(analysis.duration_ms);
    }
    for stream in &analysis.streams {
        upsert_stream(conn, &media_file, stream).await?;
    }

    if let Some(tags) = &analysis.tags {
        if let Some(track_id) = message.track_entity_uuid {
            let flat_album = is_flat_album_structure(ctx, path);
            track::save_track(conn, events, track_id, &mut media_file, tags, flat_album).await?;
        }
        if let Some(chapter_id) = message.chapter_entity_uuid {
            track::save_chapter(conn, chapter_id, &media_file, tags).await?;
        }
    }
    // The playlists are written ahead, so that the first play finds them instead of waiting
    // for a round through the queue. No pass is started: writing playlists of an audio file
    // costs next to nothing.
    let playlists = TranscodeRequestedData {
        event_type: Some(EventType::TranscodeRequested),
        media_file_id: Some(media_file.id),
        direct: Some(true),
        transcode: Some(true),
        subtitle_format: Some(SubtitleFormat::Webvtt),
        ..Default::default()
    };
    events.domain().transcode_requested(playlists, &ctx.directory.name);

    let album_id: Option<Uuid> = match media_file.track_entity_id {
        Some(track_id) => {
            sqlx::query_scalar("select album_entity_id from track_entity where id = $1")
                .bind(track_id)
                .fetch_optional(&mut *conn)
                .await?
        }
        None => None,
    };
    let book_id: Option<Uuid> = match media_file.chapter_entity_id {
        Some(chapter_id) => {
            sqlx::query_scalar("select book_entity_id from chapter_entity where id = $1")
                .bind(chapter_id)
                .fetch_optional(&mut *conn)
                .await?
        }
        None => None,
    };
    Ok(Some(CoverOwner { album_id, book_id }))
}

/// One row per stream of the file, keyed by file, index and path.
async fn upsert_stream(conn: &mut PgConnection, media_file: &MediaFile, stream: &StreamInfo) -> sqlx::Result<()> {
    sqlx::query(
        "insert into media_file_stream_entity
           (id, codec_name, codec_type, date_created, date_updated, height, language, media_file_entity_id, path,
            stream_index, title, width)
         values (gen_random_uuid(), $1, $2, now(), now(), $3, $4, $5, $6, $7, $8, $9)
         on conflict (media_file_entity_id, stream_index, path) do update set
           codec_name = excluded.codec_name,
           codec_type = excluded.codec_type,
           date_updated = now()",
    )
    .bind(&stream.codec_name)
    .bind(stream.codec_type)
    .bind(stream.height)
    .bind(&stream.language)
    .bind(media_file.id)
    .bind(&media_file.path)
    .bind(stream.index)
    .bind(&stream.title)
    .bind(stream.width)
    .execute(conn)
    .await?;
    Ok(())
}

/// Whether the file sits one folder below the root of a music library (`Artist/01 - Title.mp3`
/// or `Album/01 - Title.mp3`). The path then names no album of its own, and every loose single
/// of an artist ends up on one container album named after the folder.
fn is_flat_album_structure(ctx: &DirectoryContext, path: &str) -> bool {
    ctx.library_type() == Some(LibraryType::Music)
        && MusicPathObject::parse(&ctx.directory.path, path, false).flat_album_structure
}

/// The first video stream of an audio file is its picture; one frame of it is the cover.
async fn extract_cover(ffmpeg: &Path, input: &str, output: &Path) -> anyhow::Result<()> {
    let result = tokio::process::Command::new(ffmpeg)
        .args(["-nostdin", "-loglevel", "error", "-y"])
        .args(ister_node::ffmpeg_input_arguments(input))
        .arg("-i")
        .arg(input)
        .args(["-map", "0:v:0", "-frames:v", "1"])
        .arg(output)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        anyhow::bail!("ffmpeg failed on {}: {}", ister_node::strip_token(input), stderr.trim());
    }
    Ok(())
}
