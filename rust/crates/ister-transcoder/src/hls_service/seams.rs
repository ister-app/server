//! What the HLS service needs from outside the transcoder: the rows of a media file, a queue to
//! put transcode events on, and a broker to ask whether anybody declared that queue.

use async_trait::async_trait;
use ister_core::messaging::MessageSender;
use ister_db::rows::{Directory, MediaFile, MediaFileStream};
use ister_wire::enums::EventType;
use ister_wire::messages::{TranscodePassRequestedData, TranscodeRequestedData};
use sqlx::PgPool;
use uuid::Uuid;

use crate::Stream;

/// A media file with what every request about it needs: its directory and its streams.
#[derive(Debug, Clone)]
pub struct MediaFileView {
    pub media_file: MediaFile,
    pub directory: Directory,
    /// In the order of their index in the file.
    pub streams: Vec<Stream>,
}

/// Reads media files. Every call is a few short statements; nothing is held between calls.
#[async_trait]
pub trait MediaFileLookup: Send + Sync {
    /// The media file, or `None` when there is no such row.
    async fn find(&self, media_file_id: Uuid) -> Result<Option<MediaFileView>, sqlx::Error>;
}

/// The media files of the database.
#[derive(Debug, Clone)]
pub struct PgMediaFiles {
    pool: PgPool,
}

impl PgMediaFiles {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl MediaFileLookup for PgMediaFiles {
    async fn find(&self, media_file_id: Uuid) -> Result<Option<MediaFileView>, sqlx::Error> {
        let query = format!("select {} from {} where id = $1", MediaFile::COLUMNS, MediaFile::TABLE);
        let media_file: Option<MediaFile> =
            sqlx::query_as(ister_db::sql(query)).bind(media_file_id).fetch_optional(&self.pool).await?;
        let Some(media_file) = media_file else { return Ok(None) };
        let query = format!("select {} from {} where id = $1", Directory::COLUMNS, Directory::TABLE);
        let directory: Option<Directory> =
            sqlx::query_as(ister_db::sql(query)).bind(media_file.directory_entity_id).fetch_optional(&self.pool).await?;
        // A media file cannot outlive its directory; one that went between the two statements
        // is as gone as its file.
        let Some(directory) = directory else { return Ok(None) };
        let query = format!(
            "select {} from {} where media_file_entity_id = $1 order by stream_index, id",
            MediaFileStream::COLUMNS,
            MediaFileStream::TABLE
        );
        let rows: Vec<MediaFileStream> =
            sqlx::query_as(ister_db::sql(query)).bind(media_file_id).fetch_all(&self.pool).await?;
        Ok(Some(MediaFileView { media_file, directory, streams: rows.iter().map(Stream::from).collect() }))
    }
}

/// Where the transcode events go: the queue of the directory a media file is in, which the node
/// that can transcode it consumes.
#[async_trait]
pub trait TranscodeEvents: Send + Sync {
    /// Asks for the playlists of a media file (`TRANSCODE_REQUESTED`).
    async fn send_transcode_requested(&self, data: TranscodeRequestedData, directory_name: &str) -> anyhow::Result<()>;

    /// Asks for one FFmpeg pass (`TRANSCODE_PASS_REQUESTED`).
    async fn send_transcode_pass_requested(
        &self,
        data: TranscodePassRequestedData,
        directory_name: &str,
    ) -> anyhow::Result<()>;
}

#[async_trait]
impl TranscodeEvents for MessageSender {
    async fn send_transcode_requested(&self, data: TranscodeRequestedData, directory_name: &str) -> anyhow::Result<()> {
        self.send_scoped(EventType::TranscodeRequested, directory_name, &data).await
    }

    async fn send_transcode_pass_requested(
        &self,
        data: TranscodePassRequestedData,
        directory_name: &str,
    ) -> anyhow::Result<()> {
        self.send_scoped(EventType::TranscodePassRequested, directory_name, &data).await
    }
}

/// Asks the broker about queues.
#[async_trait]
pub trait QueueInspector: Send + Sync {
    /// Whether a queue with this name is declared on the broker. A broker that cannot be asked
    /// is an error: nothing is known about the queue then.
    async fn queue_exists(&self, queue: &str) -> anyhow::Result<bool>;
}
