//! One embedded subtitle stream as an SRT in the cache directory of the node that serves the
//! file.
//!
//! Three stages, on purpose not one transaction: short reads that make up the job, the
//! extraction (FFmpeg reads the whole container, no database connection held), and one short
//! write. A helper node does the same for a file of another node: it reads the source through
//! the owner's download URL, writes the SRT in its own tmp directory, hands it to the owner's
//! cache directory and records the path as it is on the owner, so that the owner, and any other
//! node, finds it exactly as if the owner had extracted it.

use std::path::{Path, PathBuf};

use chrono::Utc;
use ister_core::HandlerError;
use ister_db::rows::{Directory, MediaFile, MediaFileStream};
use ister_storage::directories;
use sqlx::PgConnection;
use uuid::Uuid;

use super::extractor::{
    CODEC_TYPE_EXTERNAL_SUBTITLE, CODEC_TYPE_SUBTITLE, EXTRACTED_CODEC_NAME, ExtractedSubtitle, Extraction,
    SubtitleExtractor,
};
use crate::activity::{self, Subject};
use crate::deps::DiskDeps;
use crate::{path_strings, store};

/// Everything the extraction needs, read before it starts.
struct ExtractionJob {
    input: String,
    /// The base URL of the node that has the file, when that is another node: where the SRT is
    /// handed over.
    owner_url: Option<String>,
    /// The cache directory the SRT has to end up in, and whose path the row records.
    owner_cache: Directory,
    stream: MediaFileStream,
    sub_idx: usize,
    subject: Subject,
}

pub struct SubtitleExtractionProcessor {
    deps: DiskDeps,
    extractor: SubtitleExtractor,
    tmp_dir: PathBuf,
}

impl SubtitleExtractionProcessor {
    /// Extracts with the background FFmpeg: extraction has to give way to playback.
    pub fn new(deps: DiskDeps) -> Self {
        let extractor = SubtitleExtractor::new(&crate::segments::background_ffmpeg_dir(&deps));
        Self::with_extractor(deps, extractor)
    }

    pub fn with_extractor(deps: DiskDeps, extractor: SubtitleExtractor) -> Self {
        let default = ister_config::default_tmp_dir();
        let tmp_dir = deps.config.string_or("app.ister.server.tmp-dir", &default).unwrap_or_else(|error| {
            tracing::warn!("{error}; extracting subtitles in {default}");
            default.clone()
        });
        Self { deps, extractor, tmp_dir: PathBuf::from(tmp_dir) }
    }

    pub async fn process(&self, media_file_id: Uuid, subtitle_stream_id: Uuid) -> Result<(), HandlerError> {
        let Some(job) = self.load_job(media_file_id, subtitle_stream_id).await? else {
            return Ok(());
        };
        job.subject.report();
        // A directory per stream, not per file: the streams of a file are extracted side by
        // side and each cleans up after itself, so a shared directory would be deleted from
        // under a sibling that is still running FFmpeg or waiting to hand its file over.
        // Always a scratch directory: the cache may be a bucket, and FFmpeg needs a local file
        // anyway. The result then goes to the owner, or into the cache store, under its name.
        let srt_dir = self.tmp_dir.join("subtitles").join(media_file_id.to_string()).join(subtitle_stream_id.to_string());
        let extraction = self.extract_and_deliver(&job, media_file_id, &srt_dir).await;
        delete_quietly(&srt_dir).await;
        // Trouble with the network or the disk is not a failure of the tool: the row stays
        // unflagged, so that the retry, and later the scan, has another go.
        let extraction = extraction.map_err(|error| {
            error.context(format!("Subtitle extraction of {media_file_id} stream {subtitle_stream_id} failed"))
        })?;

        let mut tx = self.deps.pool.begin().await?;
        let stored = store_result(&mut tx, &job, &extraction).await?;
        tx.commit().await?;
        if let Some((recorded_path, media_file_path)) = stored {
            let uploaded = job.owner_url.as_ref().map(|url| format!(" (uploaded to {url})")).unwrap_or_default();
            let name = path_strings::file_name(&recorded_path);
            tracing::info!("Stored extracted subtitle {name} for {media_file_path}{uploaded}");
        }
        Ok(())
    }

    async fn extract_and_deliver(
        &self,
        job: &ExtractionJob,
        media_file_id: Uuid,
        srt_dir: &Path,
    ) -> anyhow::Result<Extraction> {
        tokio::fs::create_dir_all(srt_dir).await?;
        ister_core::activity::step("subtitles");
        let extraction = self.extractor.extract_one(&job.input, media_file_id, &job.stream, job.sub_idx, srt_dir).await;
        if let Extraction::Extracted(extracted) = &extraction {
            match &job.owner_url {
                Some(owner_url) => {
                    ister_core::activity::step("upload");
                    self.deps.remote.upload_to_cache(owner_url, &extracted.srt_file).await?;
                }
                None => {
                    let store = self.deps.cache.store_for(job.owner_cache.clone())?;
                    store.write_file(&file_name_of(extracted), &extracted.srt_file, Some("text/plain")).await?;
                }
            }
        }
        Ok(extraction)
    }

    async fn load_job(&self, media_file_id: Uuid, subtitle_stream_id: Uuid) -> Result<Option<ExtractionJob>, HandlerError> {
        let pool = &self.deps.pool;
        let mut conn = pool.acquire().await?;
        let Some(stream) = find_stream(&mut conn, subtitle_stream_id).await?.filter(|s| s.codec_type == CODEC_TYPE_SUBTITLE)
        else {
            tracing::debug!("Subtitle stream {subtitle_stream_id} is gone or not a subtitle, nothing to extract");
            return Ok(None);
        };
        if stream.extraction_failed == Some(true) {
            tracing::debug!("Subtitle stream {subtitle_stream_id} already failed extraction, skipping");
            return Ok(None);
        }
        let Some(media_file) = store::find_media_file_by_id(&mut conn, media_file_id).await? else {
            return Ok(None);
        };
        let streams: Vec<MediaFileStream> = sqlx::query_as(ister_db::sql(format!(
            "select {} from media_file_stream_entity where media_file_entity_id = $1 order by stream_index",
            MediaFileStream::COLUMNS
        )))
        .bind(media_file_id)
        .fetch_all(&mut *conn)
        .await?;
        drop(conn);
        let stream_index = stream.stream_index.unwrap_or(0);
        let already_extracted = streams
            .iter()
            .any(|s| s.codec_type == CODEC_TYPE_EXTERNAL_SUBTITLE && s.stream_index.unwrap_or(0) == stream_index);
        if already_extracted {
            tracing::debug!("Subtitle stream {subtitle_stream_id} of {media_file_id} already has an extracted SRT row");
            return Ok(None);
        }
        // FFmpeg addresses a subtitle stream by its rank among the subtitle streams (0:s:N).
        let sub_idx = streams
            .iter()
            .filter(|s| s.codec_type == CODEC_TYPE_SUBTITLE && s.stream_index.unwrap_or(0) < stream_index)
            .count();

        let directory = store::find_directory(pool, media_file.directory_entity_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Directory {} does not exist", media_file.directory_entity_id))?;
        // The SRT lands in the cache directory of the node that serves the file: the owner of
        // a local directory (handed over when this node is a helper), or this node for a
        // bucket it is attached to, which any attached node can then serve it from.
        let remote = self.deps.inputs.remote_node(&directory).await.map_err(anyhow::Error::from)?;
        let owner_cache = match &remote {
            Some(node) => directories::find_by_type_and_node(pool, directories::TYPE_CACHE, node.id)
                .await
                .map_err(anyhow::Error::from)?
                .into_iter()
                .next()
                .ok_or_else(|| anyhow::anyhow!("Node {} has no cache directory", node.name))?,
            None => self.deps.cache.for_this_node().await.map_err(anyhow::Error::from)?,
        };
        let input = self
            .deps
            .inputs
            .resolve(&directory, media_file.id, &media_file.path)
            .await
            .map_err(anyhow::Error::from)?;
        let subject = describe(&self.deps, directory, &media_file).await?;
        Ok(Some(ExtractionJob { input, owner_url: remote.map(|node| node.url), owner_cache, stream, sub_idx, subject }))
    }
}

async fn describe(deps: &DiskDeps, directory: Directory, media_file: &MediaFile) -> Result<Subject, HandlerError> {
    let ctx = store::context_of(&deps.pool, directory).await?;
    Ok(activity::describe_media_file(&deps.pool, &ctx, media_file).await?)
}

async fn find_stream(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<MediaFileStream>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from media_file_stream_entity where id = $1",
        MediaFileStream::COLUMNS
    )))
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// Records the outcome; gives the recorded path and the path of the media file when a row for
/// the SRT was added.
async fn store_result(
    conn: &mut PgConnection,
    job: &ExtractionJob,
    extraction: &Extraction,
) -> sqlx::Result<Option<(String, String)>> {
    // A re-analysis in the meantime wrote the stream rows anew: then this result belongs to
    // rows that are no longer there, and the new rows get messages of their own.
    let Some(source) = find_stream(conn, job.stream.id).await? else {
        tracing::debug!("Subtitle stream {} was rewritten during extraction, dropping the result", job.stream.id);
        return Ok(None);
    };
    let extracted = match extraction {
        Extraction::Extracted(extracted) => extracted,
        Extraction::Unsupported => return Ok(None),
        Extraction::Failed => {
            sqlx::query("update media_file_stream_entity set extraction_failed = true, date_updated = $2 where id = $1")
                .bind(source.id)
                .bind(Utc::now())
                .execute(conn)
                .await?;
            return Ok(None);
        }
    };
    let recorded_path = path_strings::join(&job.owner_cache.path, &file_name_of(extracted));
    let exists: bool = sqlx::query_scalar(
        "select exists (select 1 from media_file_stream_entity
                        where media_file_entity_id = $1 and stream_index = $2 and path = $3)",
    )
    .bind(source.media_file_entity_id)
    .bind(source.stream_index.unwrap_or(0))
    .bind(&recorded_path)
    .fetch_one(&mut *conn)
    .await?;
    if exists {
        return Ok(None);
    }
    let now = Utc::now();
    sqlx::query(
        "insert into media_file_stream_entity
           (id, date_created, date_updated, media_file_entity_id, stream_index, codec_name, codec_type,
            width, height, path, language, title)
         values ($1, $2, $2, $3, $4, $5, $6, 0, 0, $7, $8, $9)",
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(source.media_file_entity_id)
    .bind(source.stream_index.unwrap_or(0))
    .bind(EXTRACTED_CODEC_NAME)
    .bind(CODEC_TYPE_EXTERNAL_SUBTITLE)
    .bind(&recorded_path)
    .bind(&extracted.language)
    .bind(&source.title)
    .execute(&mut *conn)
    .await?;
    let media_file_path: Option<String> = sqlx::query_scalar("select path from media_file_entity where id = $1")
        .bind(source.media_file_entity_id)
        .fetch_optional(conn)
        .await?;
    Ok(Some((recorded_path, media_file_path.unwrap_or_default())))
}

fn file_name_of(extracted: &ExtractedSubtitle) -> String {
    extracted.srt_file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

async fn delete_quietly(dir: &Path) {
    if let Err(error) = tokio::fs::remove_dir_all(dir).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("Could not clean up {}: {error}", dir.display());
    }
}
