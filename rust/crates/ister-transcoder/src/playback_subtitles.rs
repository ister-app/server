//! The subtitles of a file that is being played, in each form a player can ask for: WebVTT
//! segments, one SRT, the sprite sheets of bitmap subtitles, and burned into the picture.
//!
//! The first half is what is decided by values alone: what the files are called, and whether a
//! subtitle can be drawn into the picture. [`PlaybackSubtitles`] is the service over it: it
//! finds the text wherever it is (inside the file, beside it, on another node or in a bucket)
//! and makes the files. What is played, and when, is decided by its caller.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use ister_db::rows::{Directory, MediaFile, MediaFileStream};
use ister_node::{MediaFileInputResolver, RemoteNodeClient, TransferError};
use ister_storage::tmp::TmpStoreProvider;
use ister_storage::{ObjectRef, ObjectStore, ObjectStoreRegistry, StorageError};
use sqlx::PgPool;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::bitmap_subtitle_service::{self, HlsBitmapSubtitleService, NotABitmapSubtitleFile};
use crate::burn_in::{self, Source};
use crate::settings::TranscoderSettings;
use crate::shared_tmp::SharedTmpReadThrough;
use crate::subtitle_service::{HlsSubtitleService, SubtitleError};
use crate::transcode_service::{BurnInRequest, HlsTranscodeService, PassError};
use crate::{Stream, StreamCodecType, StreamRole, playlist};

/// Generation number of the text subtitle artifacts. Bump it whenever the cue processing
/// changes (e.g. the duration sanitizing): cached files from an older generation are
/// regenerated on the next request instead of being served forever.
pub const SUBTITLE_GENERATION: i32 = 5;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SubtitleRequestError {
    #[error("Not a subtitle file name: {0}")]
    BadFileName(String),
    /// The stream asked for is no subtitle of the file: the request is wrong.
    #[error("Stream {stream} is not a subtitle of media file {media_file}")]
    NotASubtitle { stream: Uuid, media_file: Uuid },
    /// The request is right, but this node's FFmpeg was built without what it takes.
    #[error("This server's FFmpeg cannot burn in {0} subtitles")]
    BurnInUnavailable(&'static str),
}

/// Which subtitles this node's FFmpeg can burn in. There is no switch for it: it comes with the
/// re-encoded variants, as far as the FFmpeg build goes. Asked of FFmpeg at runtime.
pub trait BurnInSupport {
    /// Text subtitles: SRT, ASS/SSA, mov_text and whatever else libass is handed by FFmpeg
    /// (the `subtitles` filter).
    fn text(&self) -> bool;
    /// Bitmap subtitles: PGS, VobSub, DVB (the `overlay` filter every build has).
    fn bitmap(&self) -> bool;
}

/// The subtitle stream of a WebVTT segment, `seg_sub_{subtitleStreamId}_{%05d}.vtt`.
pub fn segment_subtitle_id(segment_filename: &str) -> Result<Uuid, SubtitleRequestError> {
    let bad = || SubtitleRequestError::BadFileName(segment_filename.to_string());
    let without_ext = segment_filename.replace(".vtt", "");
    let (name, _index) = without_ext.rsplit_once('_').ok_or_else(bad)?;
    Uuid::parse_str(name.strip_prefix("seg_sub_").ok_or_else(bad)?).map_err(|_| bad())
}

/// The subtitle stream of a whole-file SRT, `sub_{subtitleStreamId}.srt`.
pub fn srt_subtitle_id(filename: &str) -> Result<Uuid, SubtitleRequestError> {
    Uuid::parse_str(&filename.replace("sub_", "").replace(".srt", ""))
        .map_err(|_| SubtitleRequestError::BadFileName(filename.to_string()))
}

/// The cached SRT a player is given, with the offset applied. Generation-stamped: files from
/// before the cue sanitizing must not be served from cache forever.
pub fn offset_srt_name(subtitle_id: Uuid) -> String {
    format!("sub_{subtitle_id}_offset_g{SUBTITLE_GENERATION}.srt")
}

/// The name an external SRT that lies on another node or in a bucket is fetched under, in the
/// transcode cache dir of its media file; the tmp cleanup removes it together with the segments.
pub fn fetched_srt_name(stream_id: Uuid) -> String {
    format!("ext_{stream_id}.srt")
}

/// Refuses a burn-in request that cannot be served, while the caller can still be told why: a
/// stream that is no subtitle of this file, or a subtitle of a kind this node's FFmpeg cannot
/// draw. Without `support` the request is not checked against what FFmpeg can do.
pub fn require_burnable(
    media_file_id: Uuid,
    streams: &[Stream],
    burn_subtitle: Option<Uuid>,
    support: Option<&dyn BurnInSupport>,
) -> Result<(), SubtitleRequestError> {
    let Some(burn_subtitle) = burn_subtitle else { return Ok(()) };
    let stream = burn_in::resolve(streams, burn_subtitle)
        .ok_or(SubtitleRequestError::NotASubtitle { stream: burn_subtitle, media_file: media_file_id })?;
    let bitmap = playlist::is_image_subtitle(stream);
    if let Some(support) = support
        && !(if bitmap { support.bitmap() } else { support.text() })
    {
        return Err(SubtitleRequestError::BurnInUnavailable(if bitmap { "bitmap" } else { "text" }));
    }
    Ok(())
}

/// What a pass that draws `burn_subtitle` on the picture has to know about it, and the stream
/// its text or pictures come from; `None` when it is no subtitle of the file.
pub fn burn_in_source(streams: &[Stream], burn_subtitle: Uuid) -> Option<(Source, &Stream)> {
    let stream = burn_in::resolve(streams, burn_subtitle)?;
    let video_width = streams.iter().find(|s| playlist::is_real_video_stream(s)).map(|video| video.width);
    let source = Source {
        stream_id: burn_subtitle,
        bitmap: playlist::is_image_subtitle(stream),
        stream_index: stream.stream_index,
        video_width,
    };
    Some((source, stream))
}

/// Why a subtitle could not be served.
#[derive(Debug, thiserror::Error)]
pub enum PlaybackSubtitleError {
    /// The request is wrong, or asks for what this node's FFmpeg cannot do.
    #[error(transparent)]
    Request(#[from] SubtitleRequestError),
    #[error(transparent)]
    NotABitmapFile(#[from] NotABitmapSubtitleFile),
    /// A media file, a stream or a bitmap subtitle file that does not exist.
    #[error("{0}")]
    NotFound(String),
    #[error(transparent)]
    Subtitle(#[from] SubtitleError),
    /// The segment grid of the file could not be had.
    #[error(transparent)]
    Grid(#[from] PassError),
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Transfer(#[from] TransferError),
    #[error("Could not fetch subtitle {stream} of {media_file} for burning in: {source}")]
    BurnInFetch { stream: Uuid, media_file: Uuid, source: Box<PlaybackSubtitleError> },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// What is known of a subtitle stream once the database has been read: enough to find its text
/// without asking again.
#[derive(Clone)]
struct SubtitleContext {
    stream: Stream,
    /// The tokenized download URL of an external subtitle when the media file lives on another
    /// node; `None` when local or not external.
    external_srt_url: Option<String>,
    /// The store of a sidecar .srt in an S3 directory this node is attached to, else `None`.
    external_srt_store: Option<Arc<dyn ObjectStore>>,
}

/// Everything a burned-in pass needs of the database; made when the pass is planned, used when
/// it runs.
#[derive(Clone)]
pub struct BurnInPlan {
    media_file_id: Uuid,
    source: Source,
    subtitle: SubtitleContext,
}

impl BurnInPlan {
    /// What the pass draws.
    pub fn source(&self) -> &Source {
        &self.source
    }
}

/// Serves the subtitles of the files that are being played. Used behind an [`Arc`].
pub struct PlaybackSubtitles {
    subtitle_service: HlsSubtitleService,
    bitmap_subtitle_service: HlsBitmapSubtitleService,
    transcode_service: Arc<HlsTranscodeService>,
    pool: PgPool,
    remote_node_client: RemoteNodeClient,
    input_resolver: Arc<MediaFileInputResolver>,
    object_store_registry: Arc<ObjectStoreRegistry>,
    tmp_store_provider: Arc<TmpStoreProvider>,
    shared_tmp: Arc<SharedTmpReadThrough>,
    tmp_dir: PathBuf,
    /// One lock per subtitle, so that two requests never generate the same files at once.
    subtitle_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    burn_in_support: Option<Arc<dyn BurnInSupport + Send + Sync>>,
}

impl PlaybackSubtitles {
    #[allow(clippy::too_many_arguments)] // wiring, one collaborator per concern
    pub fn new(
        subtitle_service: HlsSubtitleService,
        bitmap_subtitle_service: HlsBitmapSubtitleService,
        transcode_service: Arc<HlsTranscodeService>,
        pool: PgPool,
        remote_node_client: RemoteNodeClient,
        input_resolver: Arc<MediaFileInputResolver>,
        object_store_registry: Arc<ObjectStoreRegistry>,
        tmp_store_provider: Arc<TmpStoreProvider>,
        shared_tmp: Arc<SharedTmpReadThrough>,
        settings: &TranscoderSettings,
    ) -> Self {
        Self {
            subtitle_service,
            bitmap_subtitle_service,
            transcode_service,
            pool,
            remote_node_client,
            input_resolver,
            object_store_registry,
            tmp_store_provider,
            shared_tmp,
            tmp_dir: settings.tmp_dir.clone(),
            subtitle_locks: Mutex::default(),
            burn_in_support: None,
        }
    }

    /// Optional: without it a burn-in request is not checked against what FFmpeg can do.
    pub fn with_burn_in_support(mut self, support: Arc<dyn BurnInSupport + Send + Sync>) -> Self {
        self.burn_in_support = Some(support);
        self
    }

    /// The (cached) content of a WebVTT subtitle segment,
    /// `seg_sub_{subtitleStreamId}_{%05d}.vtt`.
    pub async fn segment(&self, media_file_id: Uuid, segment_filename: &str) -> Result<String, PlaybackSubtitleError> {
        let subtitle_id = segment_subtitle_id(segment_filename)?;
        let cache_dir = self.cache_dir(media_file_id);
        let cache_file = cache_dir.join(segment_filename);
        // Serve the cache only when it was written by the current generation: older
        // generations lacked the cue-duration sanitizing and their segments make players pile
        // up eleven-minute cues.
        if cache_file.exists() && self.subtitle_service.is_generation_current(&cache_dir, subtitle_id) {
            touch(&cache_file)?;
            return Ok(std::fs::read_to_string(&cache_file)?);
        }
        std::fs::create_dir_all(&cache_dir)?;

        let stream = self.stream(subtitle_id).await?;
        let (media_file, directory) = self.media_file(media_file_id).await?;
        let media_file_path = self.resolve_input_path(&media_file, &directory).await?;
        let context = self.subtitle_context(stream, &directory).await?;
        let external_srt_path = self.external_srt_local(&context, media_file_id).await?;
        let lock = self.lock_for(format!("{media_file_id}_sub_{subtitle_id}"));
        let generating = lock.lock().await;
        if !cache_file.exists() || !self.subtitle_service.is_generation_current(&cache_dir, subtitle_id) {
            let grid = self.transcode_service.grid_for(&media_file_path, StreamRole::Subtitle).await?;
            self.subtitle_service
                .generate_subtitle_segments(
                    &context.stream,
                    &media_file_path,
                    external_srt_path.as_deref(),
                    media_file_id,
                    &cache_dir,
                    &grid,
                )
                .await?;
        }
        drop(generating);
        Ok(std::fs::read_to_string(&cache_file)?)
    }

    /// The path of the (cached) SRT of a subtitle, `sub_{subtitleStreamId}.srt`, with the offset
    /// applied. A stream inside the file is extracted first; an external one is read where it
    /// is, or fetched when that is not on this node.
    pub async fn srt(&self, media_file_id: Uuid, filename: &str) -> Result<PathBuf, PlaybackSubtitleError> {
        let subtitle_id = srt_subtitle_id(filename)?;
        let stream = self.stream(subtitle_id).await?;
        let (media_file, directory) = self.media_file(media_file_id).await?;
        let context = self.subtitle_context(stream, &directory).await?;
        let cache_dir = self.cache_dir(media_file_id);

        let source_srt_path = match self.external_srt_local(&context, media_file_id).await? {
            Some(external_srt) => external_srt,
            None => {
                let media_file_path = self.resolve_input_path(&media_file, &directory).await?;
                std::fs::create_dir_all(&cache_dir)?;
                self.subtitle_service.extract_embedded_subtitle_to_srt(&context.stream, &media_file_path, &cache_dir).await?
            }
        };

        // Generation-stamped name: files from before the cue sanitizing must not be served from
        // cache forever.
        let offset_path = cache_dir.join(offset_srt_name(subtitle_id));
        self.subtitle_service.write_srt_with_offset(&source_srt_path, &offset_path)?;
        Ok(offset_path)
    }

    /// A (cached) bitmap subtitle artifact: the cue index `bsub_{streamId}.json` or one of its
    /// sprite sheets `bsub_{streamId}_{NN}.png`. The first miss generates the artifacts of
    /// *every* bitmap stream of the file: reading the container once is the whole cost, so the
    /// next language is free.
    pub async fn bitmap_file(&self, media_file_id: Uuid, file_name: &str) -> Result<PathBuf, PlaybackSubtitleError> {
        let stream_id = bitmap_subtitle_service::stream_id_of(file_name)?;
        let file = self.cache_dir(media_file_id).join(file_name);
        if !self.bitmap_subtitle_ready(media_file_id, stream_id, &file).await {
            self.generate_bitmap_subtitles(media_file_id).await?;
        }
        if !file.exists() {
            return Err(PlaybackSubtitleError::NotFound(format!("No bitmap subtitle file {file_name}")));
        }
        touch(&file)?;
        Ok(file)
    }

    /// Local first, then the shared tmp store: another node may have generated them already.
    async fn bitmap_subtitle_ready(&self, media_file_id: Uuid, stream_id: Uuid, file: &Path) -> bool {
        let dir = self.cache_dir(media_file_id);
        self.shared_tmp.sync_from_shared(media_file_id, &bitmap_subtitle_service::generation_marker(&dir, stream_id)).await;
        self.bitmap_subtitle_service.is_generation_current(&dir, stream_id)
            && self.shared_tmp.sync_from_shared(media_file_id, file).await
    }

    async fn generate_bitmap_subtitles(&self, media_file_id: Uuid) -> Result<(), PlaybackSubtitleError> {
        let (media_file, directory) = self.media_file(media_file_id).await?;
        let streams: Vec<Stream> = self
            .streams_of(media_file_id)
            .await?
            .into_iter()
            .filter(bitmap_subtitle_service::is_supported)
            .collect();
        let media_file_path = self.resolve_input_path(&media_file, &directory).await?;
        if streams.is_empty() {
            return Ok(());
        }
        let dir = self.cache_dir(media_file_id);
        let lock = self.lock_for(format!("{media_file_id}_bsub"));
        let _generating = lock.lock().await;
        let mut missing = Vec::new();
        for stream in streams {
            self.shared_tmp.sync_from_shared(media_file_id, &bitmap_subtitle_service::generation_marker(&dir, stream.id)).await;
            if !self.bitmap_subtitle_service.is_generation_current(&dir, stream.id) {
                missing.push(stream);
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        let written = self.bitmap_subtitle_service.generate(&media_file_path, &missing, &dir).await?;
        if let Some(shared) = self.tmp_store_provider.shared() {
            // markers come after their files in the list, so a reader never sees a marker without them
            for file in &written {
                shared.put(media_file_id, file).await?;
            }
        }
        Ok(())
    }

    /// Starts the bitmap subtitle generation in the background while playback is being set up,
    /// so the index is usually there by the time a viewer picks the track. On a task of its own,
    /// not as a pass: it is I/O bound and must not cost a transcode slot. `None` for a file
    /// without bitmap subtitles that can be served.
    pub fn warm_bitmap(self: &Arc<Self>, media_file_id: Uuid, streams: &[Stream]) -> Option<JoinHandle<()>> {
        if !streams.iter().any(bitmap_subtitle_service::is_supported) {
            return None;
        }
        let subtitles = self.clone();
        Some(tokio::spawn(async move {
            if let Err(error) = subtitles.generate_bitmap_subtitles(media_file_id).await {
                tracing::warn!("Could not pre-generate bitmap subtitles for {media_file_id}: {error}");
            }
        }))
    }

    /// Refuses a burn-in request that cannot be served, while the caller can still be told why:
    /// a stream that is no subtitle of this file, or a text subtitle on a server whose FFmpeg
    /// was built without libass.
    pub fn require_burnable(
        &self,
        media_file_id: Uuid,
        streams: &[Stream],
        burn_subtitle: Option<Uuid>,
    ) -> Result<(), SubtitleRequestError> {
        let support = self.burn_in_support.as_deref().map(|support| support as &dyn BurnInSupport);
        require_burnable(media_file_id, streams, burn_subtitle, support)
    }

    /// The start of a pass that draws a subtitle on the picture: what it needs of the database.
    /// The subtitle file itself is fetched or copied out by [`burn_in_request`](Self::burn_in_request)
    /// when the pass runs, on its own task, because planning must not wait for a download or an
    /// FFmpeg run.
    ///
    /// `directory` is the directory of the media file, `streams` are its streams.
    pub async fn burn_in_plan(
        &self,
        media_file: &MediaFile,
        directory: &Directory,
        streams: &[Stream],
        burn_subtitle: Uuid,
    ) -> Result<BurnInPlan, PlaybackSubtitleError> {
        let (source, stream) = burn_in_source(streams, burn_subtitle)
            .ok_or(SubtitleRequestError::NotASubtitle { stream: burn_subtitle, media_file: media_file.id })?;
        // The pass reads the same input: it is made known as this file's here.
        self.resolve_input_path(media_file, directory).await?;
        let subtitle = self.subtitle_context(stream.clone(), directory).await?;
        Ok(BurnInPlan { media_file_id: media_file.id, source, subtitle })
    }

    /// What the pass of a plan is told: its subtitle, and for an external one the SRT, readable
    /// on this node (fetched now when it is not there yet).
    pub async fn burn_in_request(&self, plan: &BurnInPlan) -> Result<BurnInRequest, PlaybackSubtitleError> {
        let external_srt = self.external_srt_local(&plan.subtitle, plan.media_file_id).await.map_err(|error| {
            PlaybackSubtitleError::BurnInFetch {
                stream: plan.source.stream_id,
                media_file: plan.media_file_id,
                source: Box::new(error),
            }
        })?;
        Ok(BurnInRequest { source: plan.source.clone(), external_srt })
    }

    /// Where the text of a subtitle stream is to be had, as far as the database says.
    async fn subtitle_context(
        &self,
        stream: Stream,
        directory: &Directory,
    ) -> Result<SubtitleContext, PlaybackSubtitleError> {
        let (mut external_srt_url, mut external_srt_store) = (None, None);
        if stream.codec_type == StreamCodecType::ExternalSubtitle {
            if self.input_resolver.remote_node(directory).await?.is_some() {
                // Its path is local to the owning node: the owner's download endpoint has it.
                external_srt_url = Some(self.input_resolver.subtitle_download_url(directory, stream.id).await?);
            } else if ObjectRef::is_s3_uri(&stream.path) {
                external_srt_store = self.object_store_registry.for_uri(&stream.path);
            }
        }
        Ok(SubtitleContext { stream, external_srt_url, external_srt_store })
    }

    /// Where the SRT of an external subtitle stream can be read on this node; `None` for a
    /// stream inside the file. Its `path` is local to the owning node (cache directory or a
    /// sidecar next to the media), so when the file is remote it is fetched once into this
    /// file's transcode cache dir; the tmp cleanup removes it together with the segments.
    async fn external_srt_local(
        &self,
        context: &SubtitleContext,
        media_file_id: Uuid,
    ) -> Result<Option<PathBuf>, PlaybackSubtitleError> {
        let stream = &context.stream;
        if stream.codec_type != StreamCodecType::ExternalSubtitle {
            return Ok(None);
        }
        if context.external_srt_url.is_none() && context.external_srt_store.is_none() {
            return Ok(Some(PathBuf::from(&stream.path)));
        }
        let local = self.cache_dir(media_file_id).join(fetched_srt_name(stream.id));
        if !local.exists() {
            std::fs::create_dir_all(self.cache_dir(media_file_id))?;
            if let Some(url) = &context.external_srt_url {
                self.remote_node_client.download_to_file(url, &local).await?;
            } else if let Some(store) = &context.external_srt_store {
                // a sidecar .srt in the S3 library directory this node is attached to
                store.copy_to_local(&ObjectRef::parse(&stream.path)?.key, &local).await?;
            }
        }
        Ok(Some(local))
    }

    async fn resolve_input_path(&self, media_file: &MediaFile, directory: &Directory) -> Result<String, PlaybackSubtitleError> {
        let path = self.input_resolver.resolve(directory, media_file.id, &media_file.path).await?;
        self.transcode_service.register_source(&path, media_file.id, media_file.size);
        Ok(path)
    }

    /// The media file and its directory, each in one short statement.
    async fn media_file(&self, media_file_id: Uuid) -> Result<(MediaFile, Directory), PlaybackSubtitleError> {
        let query = format!("select {} from {} where id = $1", MediaFile::COLUMNS, MediaFile::TABLE);
        let media_file: MediaFile = sqlx::query_as(ister_db::sql(query))
            .bind(media_file_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| PlaybackSubtitleError::NotFound(format!("No media file {media_file_id}")))?;
        let directory = ister_storage::directories::find_by_id(&self.pool, media_file.directory_entity_id)
            .await?
            .ok_or_else(|| PlaybackSubtitleError::NotFound(format!("No directory of media file {media_file_id}")))?;
        Ok((media_file, directory))
    }

    async fn stream(&self, stream_id: Uuid) -> Result<Stream, PlaybackSubtitleError> {
        let query = format!("select {} from {} where id = $1", MediaFileStream::COLUMNS, MediaFileStream::TABLE);
        let row: Option<MediaFileStream> = sqlx::query_as(ister_db::sql(query)).bind(stream_id).fetch_optional(&self.pool).await?;
        row.as_ref().map(Stream::from).ok_or_else(|| PlaybackSubtitleError::NotFound(format!("No stream {stream_id}")))
    }

    async fn streams_of(&self, media_file_id: Uuid) -> Result<Vec<Stream>, PlaybackSubtitleError> {
        let query = format!(
            "select {} from {} where media_file_entity_id = $1 order by stream_index, id",
            MediaFileStream::COLUMNS,
            MediaFileStream::TABLE
        );
        let rows: Vec<MediaFileStream> = sqlx::query_as(ister_db::sql(query)).bind(media_file_id).fetch_all(&self.pool).await?;
        Ok(rows.iter().map(Stream::from).collect())
    }

    fn lock_for(&self, key: String) -> Arc<tokio::sync::Mutex<()>> {
        // The map is whole after every statement that touches it.
        self.subtitle_locks.lock().unwrap_or_else(PoisonError::into_inner).entry(key).or_default().clone()
    }

    fn cache_dir(&self, media_file_id: Uuid) -> PathBuf {
        self.tmp_dir.join(media_file_id.to_string())
    }
}

/// Serving a file counts as use: its modification time is what the cache cleanup goes by.
fn touch(file: &Path) -> std::io::Result<()> {
    // Opened for writing: a file opened to be read may not have its times set everywhere.
    std::fs::File::options().write(true).open(file)?.set_modified(SystemTime::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StreamCodecType;

    struct Build {
        text: bool,
        bitmap: bool,
    }

    impl BurnInSupport for Build {
        fn text(&self) -> bool {
            self.text
        }

        fn bitmap(&self) -> bool {
            self.bitmap
        }
    }

    fn file() -> (Vec<Stream>, Uuid, Uuid, Uuid) {
        let (ass, extracted, pgs) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let video = Stream { width: 1920, height: 800, ..Stream::new(Uuid::new_v4(), 0, StreamCodecType::Video, Some("hevc")) };
        let streams = vec![
            Stream::new(Uuid::new_v4(), 5, StreamCodecType::Video, Some("mjpeg")),
            video,
            Stream::new(Uuid::new_v4(), 1, StreamCodecType::Audio, Some("aac")),
            Stream::new(ass, 2, StreamCodecType::Subtitle, Some("ass")),
            Stream::new(extracted, 2, StreamCodecType::ExternalSubtitle, Some("srt")),
            Stream::new(pgs, 3, StreamCodecType::Subtitle, Some("hdmv_pgs_subtitle")),
        ];
        (streams, ass, extracted, pgs)
    }

    #[test]
    fn the_files_of_a_subtitle_are_named_after_its_stream() {
        let id = Uuid::new_v4();
        assert_eq!(Ok(id), segment_subtitle_id(&format!("seg_sub_{id}_00012.vtt")));
        assert_eq!(Ok(id), srt_subtitle_id(&format!("sub_{id}.srt")));
        assert_eq!(format!("sub_{id}_offset_g5.srt"), offset_srt_name(id));
        assert_eq!(format!("ext_{id}.srt"), fetched_srt_name(id));
        assert!(segment_subtitle_id("seg_sub_nothing.vtt").is_err());
        assert!(segment_subtitle_id("seg_video_720p_00001.ts").is_err());
        assert!(srt_subtitle_id("sub_.srt").is_err());
    }

    #[test]
    fn a_request_without_a_subtitle_to_burn_in_is_fine() {
        let (streams, ..) = file();
        assert_eq!(Ok(()), require_burnable(Uuid::new_v4(), &streams, None, Some(&Build { text: false, bitmap: false })));
    }

    #[test]
    fn a_stream_that_is_no_subtitle_of_the_file_is_refused() {
        let (streams, ..) = file();
        let media_file = Uuid::new_v4();
        let audio = streams[2].id;
        let refused = require_burnable(media_file, &streams, Some(audio), None).unwrap_err();
        assert_eq!(format!("Stream {audio} is not a subtitle of media file {media_file}"), refused.to_string());
        assert_eq!(None, burn_in_source(&streams, audio));
    }

    #[test]
    fn a_subtitle_is_refused_where_ffmpeg_cannot_draw_its_kind() {
        let (streams, ass, extracted, pgs) = file();
        let media_file = Uuid::new_v4();
        let no_libass = Build { text: false, bitmap: true };
        assert_eq!(
            "This server's FFmpeg cannot burn in text subtitles",
            require_burnable(media_file, &streams, Some(extracted), Some(&no_libass)).unwrap_err().to_string()
        );
        assert_eq!(Ok(()), require_burnable(media_file, &streams, Some(pgs), Some(&no_libass)));
        assert_eq!(
            Err(SubtitleRequestError::BurnInUnavailable("bitmap")),
            require_burnable(media_file, &streams, Some(pgs), Some(&Build { text: true, bitmap: false }))
        );
        // Without knowing what FFmpeg can do, nothing is refused for it.
        assert_eq!(Ok(()), require_burnable(media_file, &streams, Some(ass), None));
    }

    #[test]
    fn a_pass_knows_its_subtitle_by_the_stream_the_player_named() {
        let (streams, ass, extracted, pgs) = file();
        // The SRT the player knows stands for the styled stream it was extracted from.
        let (source, stream) = burn_in_source(&streams, extracted).unwrap();
        assert_eq!(Source { stream_id: extracted, bitmap: false, stream_index: 2, video_width: Some(1920) }, source);
        assert_eq!(ass, stream.id);
        let (source, _) = burn_in_source(&streams, pgs).unwrap();
        assert_eq!(Source { stream_id: pgs, bitmap: true, stream_index: 3, video_width: Some(1920) }, source);
        let (source, _) = burn_in_source(&streams[2..], pgs).unwrap();
        assert_eq!(None, source.video_width, "a file without a picture");
    }
}

#[cfg(test)]
mod service_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::extract::{Path as UrlPath, Query, State};
    use ister_core::ffmpeg::Ffmpeg;
    use ister_db::testing::TestDb;
    use ister_node::NodeTokenManager;
    use ister_storage::fake::FakeObjectStore;
    use ister_storage::tmp::TmpStore;
    use ister_storage::{S3Properties, S3TmpStore};
    use tempfile::TempDir;

    use crate::bitmap_subtitle_service::BITMAP_GENERATION;
    use crate::bitmapsub::test_streams::PgsStreamBuilder;
    use crate::ffprobe::VideoTiming;
    use crate::test_media::{self, FFMPEG_DIR};
    use crate::transcode_service::test_support::{FakeFfmpeg, FakeProbes};

    const LOCAL_NODE_NAME: &str = "test-node";
    const VIDEO: &str = "/test/video.mkv";
    const HELLO: &str = "1\n00:00:01,000 --> 00:00:03,000\nHello\n\n";

    /// What a node is put together from in these tests; the defaults are a node with an FFmpeg
    /// that does not exist, no bucket and no shared tmp store.
    struct Setup {
        ffmpeg_dir: &'static str,
        stores: Vec<(String, Arc<dyn ObjectStore>)>,
        shared: Option<Arc<dyn TmpStore>>,
        burn_in_support: Option<Arc<dyn BurnInSupport + Send + Sync>>,
    }

    impl Default for Setup {
        fn default() -> Self {
            Self { ffmpeg_dir: "/nonexistent/ffmpeg-dir", stores: Vec::new(), shared: None, burn_in_support: None }
        }
    }

    struct Fixture {
        db: TestDb,
        tmp: TempDir,
        probes: Arc<FakeProbes>,
        subject: Arc<PlaybackSubtitles>,
        /// A LOCAL directory of this node.
        directory: Uuid,
    }

    impl Fixture {
        async fn create() -> Option<Self> {
            Self::create_with(Setup::default()).await
        }

        /// On the real FFmpeg; `None` (and a line saying so) when there is none.
        async fn create_with_ffmpeg() -> Option<Self> {
            if !test_media::ffmpeg_installed() {
                eprintln!("skipped: no ffmpeg in {FFMPEG_DIR}");
                return None;
            }
            Self::create_with(Setup { ffmpeg_dir: FFMPEG_DIR, ..Setup::default() }).await
        }

        async fn create_with(setup: Setup) -> Option<Self> {
            let db = TestDb::create().await?;
            let tmp = TempDir::new().unwrap();
            let settings = TranscoderSettings::with_tmp_dir(tmp.path().join("tmp"));
            let probes = Arc::new(FakeProbes::default());
            let transcode_service = HlsTranscodeService::new(Arc::new(FakeFfmpeg::new()), probes.clone(), settings.clone());
            let tokens = Arc::new(NodeTokenManager::fixed(db.pool.clone(), "tok", "up"));
            let stores = Arc::new(ObjectStoreRegistry::of(setup.stores).unwrap());
            let resolver = Arc::new(MediaFileInputResolver::new(
                db.pool.clone(),
                tokens.clone(),
                stores.clone(),
                S3Properties::default(),
                LOCAL_NODE_NAME,
                "http://127.0.0.1:8080",
            ));
            let provider = Arc::new(TmpStoreProvider::of(setup.shared));
            let ffmpeg = Arc::new(Ffmpeg::new(setup.ffmpeg_dir));
            let mut subject = PlaybackSubtitles::new(
                HlsSubtitleService::new(ffmpeg.clone()),
                HlsBitmapSubtitleService::new(ffmpeg, "/usr/bin/mkvextract"),
                transcode_service,
                db.pool.clone(),
                RemoteNodeClient::new(tokens),
                resolver,
                stores,
                provider.clone(),
                Arc::new(SharedTmpReadThrough::new(provider, &settings)),
                &settings,
            );
            if let Some(support) = setup.burn_in_support {
                subject = subject.with_burn_in_support(support);
            }
            let mut fixture = Self { db, tmp, probes, subject: Arc::new(subject), directory: Uuid::nil() };
            fixture.directory = fixture.local_directory(LOCAL_NODE_NAME, "http://localhost:8080").await;
            Some(fixture)
        }

        async fn local_directory(&self, node_name: &str, node_url: &str) -> Uuid {
            let (node, directory) = (Uuid::new_v4(), Uuid::new_v4());
            sqlx::query("insert into node_entity (id, date_created, date_updated, name, url) values ($1, now(), now(), $2, $3)")
                .bind(node)
                .bind(node_name)
                .bind(node_url)
                .execute(&self.db.pool)
                .await
                .unwrap();
            sqlx::query(
                "insert into directory_entity (id, date_created, date_updated, node_entity_id, name, path, directory_type)
                 values ($1, now(), now(), $2, $3, '/test', 'LIBRARY')",
            )
            .bind(directory)
            .bind(node)
            .bind(format!("dir-{node_name}"))
            .execute(&self.db.pool)
            .await
            .unwrap();
            directory
        }

        async fn media_file(&self, path: &str) -> Uuid {
            self.media_file_in(self.directory, path).await
        }

        async fn media_file_in(&self, directory: Uuid, path: &str) -> Uuid {
            let id = Uuid::new_v4();
            sqlx::query(
                "insert into media_file_entity (id, date_created, date_updated, directory_entity_id, path, size)
                 values ($1, now(), now(), $2, $3, 0)",
            )
            .bind(id)
            .bind(directory)
            .bind(path)
            .execute(&self.db.pool)
            .await
            .unwrap();
            id
        }

        /// A stream row of the media file; `path` is where an external subtitle lies.
        async fn stream(&self, media_file: Uuid, index: i32, codec_type: &str, codec_name: &str, path: &str) -> Uuid {
            let id = Uuid::new_v4();
            sqlx::query(
                "insert into media_file_stream_entity
                    (id, date_created, date_updated, media_file_entity_id, stream_index, codec_name, codec_type, width, height, path)
                 values ($1, now(), now(), $2, $3, $4, $5, 0, 0, $6)",
            )
            .bind(id)
            .bind(media_file)
            .bind(index)
            .bind(codec_name)
            .bind(codec_type)
            .bind(path)
            .execute(&self.db.pool)
            .await
            .unwrap();
            id
        }

        /// A media file with one external SRT beside it that holds `srt`.
        async fn file_with_external_srt(&self, srt: &str) -> (Uuid, Uuid) {
            let srt_file = self.tmp.path().join("sub.srt");
            std::fs::write(&srt_file, srt).unwrap();
            let media_file = self.media_file(VIDEO).await;
            let subtitle = self.stream(media_file, 0, "EXTERNAL_SUBTITLE", "srt", &srt_file.to_string_lossy()).await;
            (media_file, subtitle)
        }

        /// What ffprobe says of a file: its keyframes and its length. The ends of the video are
        /// unmeasured, so the grid falls back to the container duration and nothing is trimmed.
        fn probed(&self, path: &str, keyframes: &[f64], duration: f64) {
            self.probes.video_timing(
                path,
                VideoTiming { cut_candidates: keyframes.to_vec(), last_keyframe: f64::NAN, last_packet_end: f64::NAN },
            );
            self.probes.duration(path, duration);
        }

        fn cache_dir(&self, media_file: Uuid) -> PathBuf {
            self.tmp.path().join("tmp").join(media_file.to_string())
        }
    }

    /// A Matroska file holding nothing but subtitle streams, one per given text: the stream
    /// with index n says `texts[n]` from 1 s to 3 s.
    async fn mkv_with_subtitles(dir: &Path, texts: &[&str]) -> PathBuf {
        let inputs: Vec<Vec<String>> = texts
            .iter()
            .enumerate()
            .map(|(n, text)| {
                let srt = dir.join(format!("in{n}.srt"));
                std::fs::write(&srt, format!("1\n00:00:01,000 --> 00:00:03,000\n{text}\n\n")).unwrap();
                test_media::file(&srt)
            })
            .collect();
        let mut output: Vec<String> = (0..texts.len()).flat_map(|n| ["-map".to_string(), n.to_string()]).collect();
        output.extend(["-c:s".to_string(), "srt".to_string()]);
        let output: Vec<&str> = output.iter().map(String::as_str).collect();
        let mkv = dir.join("video.mkv");
        test_media::run_ffmpeg(&test_media::ffmpeg(), &inputs, &output, &mkv).await;
        mkv
    }

    fn segment_name(subtitle: Uuid) -> String {
        format!("seg_sub_{subtitle}_00000.vtt")
    }

    // ========== Subtitle segment (SRT to WebVTT) ==========

    #[tokio::test]
    async fn segment_converts_basic_srt() {
        let Some(fixture) = Fixture::create().await else { return };
        let (media_file, subtitle) =
            fixture.file_with_external_srt("1\n00:00:01,000 --> 00:00:03,000\nHello World\n\n").await;
        fixture.probed(VIDEO, &[0.0], 10.0);

        let vtt = fixture.subject.segment(media_file, &segment_name(subtitle)).await.unwrap();

        assert!(vtt.starts_with("WEBVTT"));
        // Timestamps are shifted by the offset of the MPEG-TS muxer (1480 ms).
        assert!(vtt.contains("00:00:02.480 --> 00:00:04.480"), "{vtt}");
        assert!(vtt.contains("Hello World"));
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn segment_excludes_entries_outside_window() {
        let Some(fixture) = Fixture::create().await else { return };
        let (media_file, subtitle) = fixture
            .file_with_external_srt(
                "1\n00:00:01,000 --> 00:00:03,000\nInside\n\n2\n00:00:20,000 --> 00:00:25,000\nOutside\n\n",
            )
            .await;
        // Two segments: 0-10 s and 10-30 s; "Inside" is in segment 0, "Outside" in segment 1.
        fixture.probed(VIDEO, &[0.0, 10.0], 30.0);

        let vtt = fixture.subject.segment(media_file, &segment_name(subtitle)).await.unwrap();

        assert!(vtt.contains("Inside"));
        assert!(!vtt.contains("Outside"));
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn segment_formats_vtt_timestamps_correctly() {
        let Some(fixture) = Fixture::create().await else { return };
        // 1h2m3s,456ms
        let (media_file, subtitle) = fixture.file_with_external_srt("1\n01:02:03,456 --> 01:02:05,789\nText\n\n").await;
        fixture.probed(VIDEO, &[0.0], 4000.0);

        let vtt = fixture.subject.segment(media_file, &segment_name(subtitle)).await.unwrap();

        assert!(vtt.contains("01:02:04.936 --> 01:02:07.269"), "{vtt}");
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn segment_is_cached() {
        let Some(fixture) = Fixture::create().await else { return };
        let (media_file, subtitle) = fixture.file_with_external_srt(HELLO).await;
        fixture.probed(VIDEO, &[0.0], 10.0);

        let first = fixture.subject.segment(media_file, &segment_name(subtitle)).await.unwrap();
        let second = fixture.subject.segment(media_file, &segment_name(subtitle)).await.unwrap();

        assert_eq!(first, second);
        // ffprobe is asked once: for the generation on the first call; the second is a cache hit.
        assert_eq!(1, fixture.probes.times_asked("get_video_timing", VIDEO));
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn a_cached_segment_is_served_without_the_database_and_counts_as_used() {
        let Some(fixture) = Fixture::create().await else { return };
        let (media_file, subtitle) = fixture.file_with_external_srt(HELLO).await;
        fixture.probed(VIDEO, &[0.0], 10.0);
        let first = fixture.subject.segment(media_file, &segment_name(subtitle)).await.unwrap();
        let cached = fixture.cache_dir(media_file).join(segment_name(subtitle));
        let long_ago = SystemTime::now() - std::time::Duration::from_secs(3 * 24 * 3600);
        std::fs::File::open(&cached).unwrap().set_modified(long_ago).unwrap();
        fixture.db.pool.close().await;

        assert_eq!(first, fixture.subject.segment(media_file, &segment_name(subtitle)).await.unwrap());

        assert!(std::fs::metadata(&cached).unwrap().modified().unwrap() > long_ago + std::time::Duration::from_secs(3600));
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn a_segment_of_an_older_generation_is_made_again() {
        let Some(fixture) = Fixture::create().await else { return };
        let (media_file, subtitle) = fixture.file_with_external_srt(HELLO).await;
        fixture.probed(VIDEO, &[0.0], 10.0);
        let cache_dir = fixture.cache_dir(media_file);
        std::fs::create_dir_all(&cache_dir).unwrap();
        // A segment from before the generation markers existed.
        std::fs::write(cache_dir.join(segment_name(subtitle)), "WEBVTT\n\nstale").unwrap();

        let vtt = fixture.subject.segment(media_file, &segment_name(subtitle)).await.unwrap();

        assert!(vtt.contains("Hello"), "{vtt}");
        assert!(!vtt.contains("stale"));
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn a_segment_of_nothing_that_exists_is_not_found_and_a_name_that_is_none_is_refused() {
        let Some(fixture) = Fixture::create().await else { return };
        let media_file = fixture.media_file("/test/other.mkv").await;
        let (_, subtitle) = fixture.file_with_external_srt(HELLO).await;

        let no_stream = fixture.subject.segment(media_file, &segment_name(Uuid::new_v4())).await;
        assert!(matches!(no_stream, Err(PlaybackSubtitleError::NotFound(_))), "{no_stream:?}");
        let no_file = fixture.subject.segment(Uuid::new_v4(), &segment_name(subtitle)).await;
        assert!(matches!(no_file, Err(PlaybackSubtitleError::NotFound(_))), "{no_file:?}");
        let no_name = fixture.subject.segment(media_file, "seg_video_720p_00000.ts").await;
        assert!(matches!(no_name, Err(PlaybackSubtitleError::Request(SubtitleRequestError::BadFileName(_)))));
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn segment_with_embedded_subtitle_extracts_via_ffmpeg() {
        let Some(fixture) = Fixture::create_with_ffmpeg().await else { return };
        let mkv = mkv_with_subtitles(fixture.tmp.path(), &["Zero", "One", "Hello"]).await;
        let mkv = mkv.to_string_lossy();
        let media_file = fixture.media_file(&mkv).await;
        let subtitle = fixture.stream(media_file, 2, "SUBTITLE", "subrip", "").await;
        fixture.probed(&mkv, &[0.0], 10.0);

        let vtt = fixture.subject.segment(media_file, &segment_name(subtitle)).await.unwrap();

        assert!(vtt.starts_with("WEBVTT"));
        assert!(vtt.contains("Hello"), "{vtt}");
        assert!(fixture.cache_dir(media_file).join(format!("sub_{subtitle}.srt")).exists());
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn segment_with_embedded_subtitle_uses_cached_srt_file() {
        let Some(fixture) = Fixture::create().await else { return };
        let media_file = fixture.media_file(VIDEO).await;
        let subtitle = fixture.stream(media_file, 2, "SUBTITLE", "subrip", "").await;
        fixture.probed(VIDEO, &[0.0], 10.0);
        let cache_dir = fixture.cache_dir(media_file);
        std::fs::create_dir_all(&cache_dir).unwrap();
        // The SRT is there already: it is read without running FFmpeg, which this node has not.
        std::fs::write(cache_dir.join(format!("sub_{subtitle}.srt")), "1\n00:00:01,000 --> 00:00:03,000\nCached\n\n").unwrap();

        let vtt = fixture.subject.segment(media_file, &segment_name(subtitle)).await.unwrap();

        assert!(vtt.contains("Cached"));
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn segment_parses_edge_case_srt_formats() {
        let Some(fixture) = Fixture::create().await else { return };
        // An unexpected non-blank line, a timestamp without milliseconds, an invalid timestamp.
        let (media_file, subtitle) = fixture
            .file_with_external_srt(
                "Unexpected line\n1\n00:00:01 --> 00:00:03\nNoMilliseconds\n\nbad-ts --> 00:00:05\nBadEntry\n\n",
            )
            .await;
        fixture.probed(VIDEO, &[0.0], 10.0);

        let vtt = fixture.subject.segment(media_file, &segment_name(subtitle)).await.unwrap();

        assert!(vtt.starts_with("WEBVTT"));
        assert!(vtt.contains("NoMilliseconds"));
        assert!(!vtt.contains("BadEntry"));
        fixture.db.close().await;
    }

    // ========== SRT subtitle ==========

    #[tokio::test]
    async fn srt_external_returns_offset_file() {
        let Some(fixture) = Fixture::create().await else { return };
        let (media_file, subtitle) = fixture.file_with_external_srt(HELLO).await;
        // The cache dir is there already: for an external subtitle nothing else makes it.
        std::fs::create_dir_all(fixture.cache_dir(media_file)).unwrap();

        let result = fixture.subject.srt(media_file, &format!("sub_{subtitle}.srt")).await.unwrap();

        assert!(result.to_string_lossy().ends_with(&format!("_offset_g{SUBTITLE_GENERATION}.srt")));
        assert_eq!(fixture.cache_dir(media_file).join(offset_srt_name(subtitle)), result);
        let content = std::fs::read_to_string(result).unwrap();
        // Timestamps shifted by 1480 ms.
        assert!(content.contains("00:00:02,480 --> 00:00:04,480"), "{content}");
        assert!(content.contains("Hello"));
        // Nothing is read from the media file for it.
        assert!(fixture.probes.asked.lock().unwrap().is_empty());
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn srt_external_is_cached() {
        let Some(fixture) = Fixture::create().await else { return };
        let (media_file, subtitle) = fixture.file_with_external_srt(HELLO).await;
        std::fs::create_dir_all(fixture.cache_dir(media_file)).unwrap();
        let filename = format!("sub_{subtitle}.srt");

        let first = fixture.subject.srt(media_file, &filename).await.unwrap();
        // The source changing shows whether the offset file is written again.
        std::fs::write(fixture.tmp.path().join("sub.srt"), "1\n00:00:01,000 --> 00:00:03,000\nChanged\n\n").unwrap();
        let second = fixture.subject.srt(media_file, &filename).await.unwrap();

        assert_eq!(first, second);
        assert!(std::fs::read_to_string(second).unwrap().contains("Hello"));
        fixture.db.close().await;
    }

    /// The download endpoint of another node, counting how often it was asked.
    async fn remote_node(srt: &'static str) -> (String, Arc<AtomicUsize>, Arc<Mutex<Vec<String>>>) {
        type Seen = (Arc<AtomicUsize>, Arc<Mutex<Vec<String>>>, &'static str);
        async fn download(
            State((hits, asked, srt)): State<Seen>,
            UrlPath(stream): UrlPath<String>,
            Query(query): Query<HashMap<String, String>>,
        ) -> &'static str {
            hits.fetch_add(1, Ordering::SeqCst);
            asked.lock().unwrap().push(format!("{stream}?token={}", query.get("token").cloned().unwrap_or_default()));
            srt
        }
        let (hits, asked) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(Vec::new())));
        let app = axum::Router::new()
            .route("/mediaFileStream/{stream}/download", axum::routing::get(download))
            .with_state((hits.clone(), asked.clone(), srt));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, hits, asked)
    }

    /// An external subtitle's path is local to the owning node. A node transcoding someone
    /// else's file fetches the SRT once through the owner's download endpoint.
    #[tokio::test]
    async fn srt_external_on_remote_node_downloads_the_srt_once() {
        let Some(fixture) = Fixture::create().await else { return };
        let (remote_url, hits, asked) = remote_node(HELLO).await;
        let remote_directory = fixture.local_directory("remote", &remote_url).await;
        let media_file = fixture.media_file_in(remote_directory, "/remote/video.mkv").await;
        let subtitle = fixture.stream(media_file, 0, "EXTERNAL_SUBTITLE", "srt", "/remote/cache/sub.srt").await;
        let filename = format!("sub_{subtitle}.srt");

        let result = fixture.subject.srt(media_file, &filename).await.unwrap();
        fixture.subject.srt(media_file, &filename).await.unwrap();

        assert!(std::fs::read_to_string(result).unwrap().contains("Hello"));
        assert_eq!(1, hits.load(Ordering::SeqCst));
        assert_eq!(vec![format!("{subtitle}?token=tok")], *asked.lock().unwrap());
        assert_eq!(HELLO, std::fs::read_to_string(fixture.cache_dir(media_file).join(format!("ext_{subtitle}.srt"))).unwrap());
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn srt_embedded_extracts_from_media() {
        let Some(fixture) = Fixture::create_with_ffmpeg().await else { return };
        let mkv = mkv_with_subtitles(fixture.tmp.path(), &["Zero", "One", "Hello"]).await;
        let media_file = fixture.media_file(&mkv.to_string_lossy()).await;
        let subtitle = fixture.stream(media_file, 2, "SUBTITLE", "subrip", "").await;

        let result = fixture.subject.srt(media_file, &format!("sub_{subtitle}.srt")).await.unwrap();

        assert!(result.to_string_lossy().ends_with(&format!("_offset_g{SUBTITLE_GENERATION}.srt")));
        let content = std::fs::read_to_string(result).unwrap();
        assert!(content.contains("00:00:02,480 --> 00:00:04,480\nHello"), "{content}");
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn the_srt_beside_a_file_in_a_bucket_is_copied_out_of_the_bucket_once() {
        let bucket = Arc::new(FakeObjectStore::new("media"));
        bucket.insert("films/Film (2020)/Film.en.srt", HELLO);
        let store: Arc<dyn ObjectStore> = bucket.clone();
        let setup = Setup { stores: vec![("garage".to_string(), store)], ..Setup::default() };
        let Some(fixture) = Fixture::create_with(setup).await else { return };
        let directory = Uuid::new_v4();
        sqlx::query(
            "insert into directory_entity
                (id, date_created, date_updated, name, path, directory_type, storage_kind, s3_connection, s3_bucket, s3_prefix)
             values ($1, now(), now(), 'films', 's3://media/films', 'LIBRARY', 'S3', 'garage', 'media', 'films')",
        )
        .bind(directory)
        .execute(&fixture.db.pool)
        .await
        .unwrap();
        let media_file = fixture.media_file_in(directory, "s3://media/films/Film (2020)/Film.mkv").await;
        let subtitle =
            fixture.stream(media_file, 0, "EXTERNAL_SUBTITLE", "srt", "s3://media/films/Film (2020)/Film.en.srt").await;
        let filename = format!("sub_{subtitle}.srt");

        let result = fixture.subject.srt(media_file, &filename).await.unwrap();
        bucket.insert("films/Film (2020)/Film.en.srt", "1\n00:00:01,000 --> 00:00:03,000\nChanged\n\n");
        std::fs::remove_file(&result).unwrap();
        let again = fixture.subject.srt(media_file, &filename).await.unwrap();

        assert_eq!(HELLO, std::fs::read_to_string(fixture.cache_dir(media_file).join(format!("ext_{subtitle}.srt"))).unwrap());
        assert!(std::fs::read_to_string(again).unwrap().contains("Hello"));
        fixture.db.close().await;
    }

    // ========== Bitmap subtitles ==========

    #[tokio::test]
    async fn bitmap_file_serves_the_cache_without_touching_the_database() {
        let Some(fixture) = Fixture::create().await else { return };
        let (media_file, stream) = (Uuid::new_v4(), Uuid::new_v4());
        let dir = fixture.cache_dir(media_file);
        std::fs::create_dir_all(&dir).unwrap();
        let index = dir.join(format!("bsub_{stream}.json"));
        std::fs::write(&index, "{}").unwrap();
        std::fs::write(dir.join(format!("bsub_{stream}.gen")), BITMAP_GENERATION.to_string()).unwrap();
        fixture.db.pool.close().await;

        assert_eq!(index, fixture.subject.bitmap_file(media_file, &format!("bsub_{stream}.json")).await.unwrap());
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn bitmap_file_is_not_found_for_a_file_without_bitmap_streams() {
        let Some(fixture) = Fixture::create().await else { return };
        let media_file = fixture.media_file(VIDEO).await;
        let name = format!("bsub_{}.json", Uuid::new_v4());

        let missing = fixture.subject.bitmap_file(media_file, &name).await.unwrap_err();

        assert!(matches!(&missing, PlaybackSubtitleError::NotFound(_)), "{missing:?}");
        assert_eq!(format!("No bitmap subtitle file {name}"), missing.to_string());
        let no_name = fixture.subject.bitmap_file(media_file, "seg_video_720p_00000.ts").await;
        assert!(matches!(no_name, Err(PlaybackSubtitleError::NotABitmapFile(_))));
        fixture.db.close().await;
    }

    /// A Matroska file with one PGS track: a 300x40 picture from 1 s to 3 s.
    async fn pgs_in_a_container(dir: &Path) -> PathBuf {
        let sup = dir.join("in.sup");
        let stream = PgsStreamBuilder::new(1920, 1080).show(1000, 100, 900, 300, 40, 200, 128, 128, 255).clear(3000).build();
        std::fs::write(&sup, stream).unwrap();
        let mkv = dir.join("pgs.mkv");
        test_media::run_ffmpeg(&test_media::ffmpeg(), &[test_media::file(&sup)], &["-c:s", "copy"], &mkv).await;
        mkv
    }

    #[tokio::test]
    async fn the_first_miss_makes_the_bitmap_files_and_publishes_them_with_the_marker_last() {
        if !test_media::ffmpeg_installed() {
            eprintln!("skipped: no ffmpeg in {FFMPEG_DIR}");
            return;
        }
        let bucket = Arc::new(FakeObjectStore::new("tmp"));
        let shared: Arc<dyn TmpStore> = Arc::new(S3TmpStore::new(bucket.clone(), "hls"));
        let setup = Setup { ffmpeg_dir: FFMPEG_DIR, shared: Some(shared), ..Setup::default() };
        let Some(fixture) = Fixture::create_with(setup).await else { return };
        let mkv = pgs_in_a_container(fixture.tmp.path()).await;
        let media_file = fixture.media_file(&mkv.to_string_lossy()).await;
        let pgs = fixture.stream(media_file, 0, "SUBTITLE", "hdmv_pgs_subtitle", "").await;
        fixture.stream(media_file, 1, "SUBTITLE", "subrip", "").await;

        let index = fixture.subject.bitmap_file(media_file, &format!("bsub_{pgs}.json")).await.unwrap();

        assert!(std::fs::read_to_string(&index).unwrap().contains("\"w\":300,\"h\":40"));
        let sheet = fixture.subject.bitmap_file(media_file, &format!("bsub_{pgs}_00.png")).await.unwrap();
        assert!(sheet.exists());
        let mut published = bucket.keys();
        published.sort();
        let of = |name: &str| format!("hls/{media_file}/bsub_{pgs}{name}");
        assert_eq!(vec![of(".gen"), of(".json"), of("_00.png")], published);

        // Another node finds them in the shared store and generates nothing: its media file's
        // source is not even there.
        std::fs::remove_dir_all(fixture.cache_dir(media_file)).unwrap();
        std::fs::remove_file(&mkv).unwrap();
        let read_through = fixture.subject.bitmap_file(media_file, &format!("bsub_{pgs}.json")).await.unwrap();
        assert!(std::fs::read_to_string(read_through).unwrap().contains("\"w\":300,\"h\":40"));
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn warming_starts_only_for_a_file_with_bitmap_subtitles_and_never_fails_playback() {
        let Some(fixture) = Fixture::create().await else { return };
        let media_file = fixture.media_file("/test/no-such.mkv").await;
        let pgs = fixture.stream(media_file, 3, "SUBTITLE", "hdmv_pgs_subtitle", "").await;
        let text = Stream::new(Uuid::new_v4(), 2, StreamCodecType::Subtitle, Some("subrip"));
        let bitmap = Stream::new(pgs, 3, StreamCodecType::Subtitle, Some("hdmv_pgs_subtitle"));

        assert!(fixture.subject.warm_bitmap(media_file, std::slice::from_ref(&text)).is_none());

        // This node has no FFmpeg: the generation fails, the task ends quietly.
        fixture.subject.warm_bitmap(media_file, &[text, bitmap]).unwrap().await.unwrap();
        assert!(!fixture.cache_dir(media_file).join(format!("bsub_{pgs}.json")).exists());
        fixture.db.close().await;
    }

    // ========== Burned in ==========

    struct Build {
        text: bool,
    }

    impl BurnInSupport for Build {
        fn text(&self) -> bool {
            self.text
        }

        fn bitmap(&self) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn a_burn_in_request_is_checked_against_this_nodes_ffmpeg_when_that_is_known() {
        let setup = Setup { burn_in_support: Some(Arc::new(Build { text: false })), ..Setup::default() };
        let Some(without_libass) = Fixture::create_with(setup).await else { return };
        let Some(unknown) = Fixture::create().await else { return };
        let (media_file, text, pgs) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let streams = vec![
            Stream::new(text, 2, StreamCodecType::ExternalSubtitle, Some("srt")),
            Stream::new(pgs, 3, StreamCodecType::Subtitle, Some("hdmv_pgs_subtitle")),
        ];

        assert_eq!(
            Err(SubtitleRequestError::BurnInUnavailable("text")),
            without_libass.subject.require_burnable(media_file, &streams, Some(text))
        );
        assert_eq!(Ok(()), without_libass.subject.require_burnable(media_file, &streams, Some(pgs)));
        assert_eq!(Ok(()), without_libass.subject.require_burnable(media_file, &streams, None));
        assert_eq!(Ok(()), unknown.subject.require_burnable(media_file, &streams, Some(text)));
        let not_a_subtitle = Uuid::new_v4();
        assert_eq!(
            Err(SubtitleRequestError::NotASubtitle { stream: not_a_subtitle, media_file }),
            unknown.subject.require_burnable(media_file, &streams, Some(not_a_subtitle))
        );
        without_libass.db.close().await;
        unknown.db.close().await;
    }

    #[tokio::test]
    async fn a_burned_in_pass_gets_the_srt_of_an_external_subtitle_and_nothing_for_one_inside_the_file() {
        let Some(fixture) = Fixture::create().await else { return };
        let (media_file_id, external) = fixture.file_with_external_srt(HELLO).await;
        let pgs = fixture.stream(media_file_id, 3, "SUBTITLE", "hdmv_pgs_subtitle", "").await;
        let (media_file, directory) = fixture.subject.media_file(media_file_id).await.unwrap();
        let mut streams = fixture.subject.streams_of(media_file_id).await.unwrap();
        streams.push(Stream { width: 1920, height: 1080, ..Stream::new(Uuid::new_v4(), 1, StreamCodecType::Video, Some("h264")) });

        let plan = fixture.subject.burn_in_plan(&media_file, &directory, &streams, external).await.unwrap();
        assert_eq!(&Source { stream_id: external, bitmap: false, stream_index: 0, video_width: Some(1920) }, plan.source());
        let request = fixture.subject.burn_in_request(&plan).await.unwrap();
        assert_eq!(plan.source(), &request.source);
        assert_eq!(Some(fixture.tmp.path().join("sub.srt")), request.external_srt);

        let plan = fixture.subject.burn_in_plan(&media_file, &directory, &streams, pgs).await.unwrap();
        let request = fixture.subject.burn_in_request(&plan).await.unwrap();
        assert_eq!(Source { stream_id: pgs, bitmap: true, stream_index: 3, video_width: Some(1920) }, request.source);
        assert_eq!(None, request.external_srt);

        let not_a_subtitle = streams[2].id;
        let refused = fixture.subject.burn_in_plan(&media_file, &directory, &streams, not_a_subtitle).await;
        assert!(matches!(
            refused,
            Err(PlaybackSubtitleError::Request(SubtitleRequestError::NotASubtitle { stream, .. })) if stream == not_a_subtitle
        ));
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn a_burned_in_pass_of_a_file_on_another_node_fetches_the_srt_when_it_runs() {
        let Some(fixture) = Fixture::create().await else { return };
        let (remote_url, hits, _) = remote_node(HELLO).await;
        let remote_directory = fixture.local_directory("remote", &remote_url).await;
        let media_file_id = fixture.media_file_in(remote_directory, "/remote/video.mkv").await;
        let subtitle = fixture.stream(media_file_id, 0, "EXTERNAL_SUBTITLE", "srt", "/remote/cache/sub.srt").await;
        let (media_file, directory) = fixture.subject.media_file(media_file_id).await.unwrap();
        let streams = fixture.subject.streams_of(media_file_id).await.unwrap();

        let plan = fixture.subject.burn_in_plan(&media_file, &directory, &streams, subtitle).await.unwrap();
        assert_eq!(0, hits.load(Ordering::SeqCst), "planning does not wait for a download");

        let request = fixture.subject.burn_in_request(&plan).await.unwrap();
        assert_eq!(Some(fixture.cache_dir(media_file_id).join(format!("ext_{subtitle}.srt"))), request.external_srt);
        assert_eq!(1, hits.load(Ordering::SeqCst));

        // A node that is gone: the pass is told which subtitle it could not get.
        let gone = fixture.local_directory("gone", "http://127.0.0.1:1").await;
        let media_file_id = fixture.media_file_in(gone, "/gone/video.mkv").await;
        let subtitle = fixture.stream(media_file_id, 0, "EXTERNAL_SUBTITLE", "srt", "/gone/sub.srt").await;
        let (media_file, directory) = fixture.subject.media_file(media_file_id).await.unwrap();
        let streams = fixture.subject.streams_of(media_file_id).await.unwrap();
        let plan = fixture.subject.burn_in_plan(&media_file, &directory, &streams, subtitle).await.unwrap();
        let failed = fixture.subject.burn_in_request(&plan).await.unwrap_err();
        assert!(
            failed.to_string().starts_with(&format!("Could not fetch subtitle {subtitle} of {media_file_id} for burning in: ")),
            "{failed}"
        );
        fixture.db.close().await;
    }
}
