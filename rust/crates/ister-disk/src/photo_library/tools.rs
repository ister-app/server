//! The two outside tools a photo is read with, behind one seam: exiftool for what the file says
//! about itself, vipsthumbnail (and ffmpeg, for a video's frame) for the preview every thumbnail
//! is cut from.

use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use ister_config::{Config, ConfigError};
use uuid::Uuid;

use super::process::{self, ProcessError};
use crate::blurhash;
use crate::photos::exif::{self, EXIFTOOL_ARGUMENTS, PhotoMetadata};

const EXIFTOOL_TIMEOUT: Duration = Duration::from_secs(60);
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(3 * 60);
/// Blur-hash input: the hash is a small colour grid, more pixels only cost time.
const BLUR_SIZE: u32 = 32;
const PREVIEW_QUALITY: u32 = 85;

/// Why a tool gave no result for a file.
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error(transparent)]
    Process(#[from] ProcessError),
    /// The tool ran, but what it made of the file is of no use.
    #[error("{0}")]
    Failed(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl ToolError {
    /// The binary is not installed: the one failure that says nothing about the file.
    pub fn tool_missing(&self) -> bool {
        matches!(self, Self::Process(error) if error.not_started())
    }
}

/// What reading a photo needs of the outside world. The handlers only know this; the child
/// processes are behind [`ChildProcessTools`].
#[async_trait]
pub trait PhotoTools: Send + Sync {
    /// What the file says about itself. A file the reader cannot make sense of is not an error
    /// and yields the empty metadata; an error means the reader itself could not be run.
    async fn read_metadata(&self, file: &Path) -> Result<PhotoMetadata, ToolError>;

    /// The preview of an image file, as a temp file the caller moves away or deletes.
    async fn preview_of_image(&self, file: &Path) -> Result<PathBuf, ToolError>;

    /// The preview of a video: the frame at `at_millis`, scaled like a photo's preview.
    async fn preview_of_video(&self, ffmpeg_input: &str, at_millis: i64) -> Result<PathBuf, ToolError>;

    /// The blur-hash of a preview; `None` when it cannot be computed (never fatal).
    async fn blur_hash(&self, preview: &Path) -> Option<String>;
}

/// `app.ister.photos.*`, as far as reading and sweeping photos goes.
#[derive(Debug, Clone, PartialEq)]
pub struct PhotoSettings {
    /// The exiftool binary that reads EXIF/XMP/QuickTime metadata.
    pub exiftool: String,
    /// The libvips thumbnailer that decodes every photo format to a JPEG.
    pub vipsthumbnail: String,
    /// Long edge of the stored preview every thumbnail is cut from.
    pub preview_size: u32,
    /// How long a trashed photo stays restorable before its file is deleted.
    pub trash_retention: Duration,
    /// How often a node deletes what is due in the trash.
    pub purge_interval: Duration,
    /// An upload that received nothing for this long is dropped and its staged bytes removed.
    pub upload_idle_timeout: Duration,
    /// How often PHOTO directories are rescanned for files put there from outside; zero = never.
    pub scan_interval: Duration,
    /// Whether a reverse geocoder is configured (`geocoder.url`); without one only coordinates are kept.
    pub geocoder_enabled: bool,
}

impl Default for PhotoSettings {
    fn default() -> Self {
        Self {
            exiftool: "exiftool".to_string(),
            vipsthumbnail: "vipsthumbnail".to_string(),
            preview_size: 2048,
            trash_retention: Duration::from_secs(30 * 24 * 3600),
            purge_interval: Duration::from_secs(10 * 60),
            upload_idle_timeout: Duration::from_secs(24 * 3600),
            scan_interval: Duration::ZERO,
            geocoder_enabled: false,
        }
    }
}

impl PhotoSettings {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let defaults = Self::default();
        let millis = Duration::from_millis(1);
        let duration = |name: &str, default: Duration| config.duration_or(&key(name), millis, default);
        Ok(Self {
            exiftool: config.non_empty(&key("exiftool"))?.unwrap_or(defaults.exiftool),
            vipsthumbnail: config.non_empty(&key("vipsthumbnail"))?.unwrap_or(defaults.vipsthumbnail),
            preview_size: config.parse_or(&key("preview-size"), "number", defaults.preview_size)?,
            trash_retention: duration("trash-retention", defaults.trash_retention)?,
            purge_interval: duration("purge-interval", defaults.purge_interval)?,
            upload_idle_timeout: duration("upload-idle-timeout", defaults.upload_idle_timeout)?,
            scan_interval: duration("scan-interval", defaults.scan_interval)?,
            geocoder_enabled: config.non_empty(&key("geocoder.url"))?.is_some_and(|url| !url.trim().is_empty()),
        })
    }
}

fn key(name: &str) -> String {
    format!("app.ister.photos.{name}")
}

/// Reads a file's metadata with exiftool, which knows EXIF, XMP, HEIC, every RAW dialect and the
/// QuickTime atoms phones write into their videos. One process per file.
#[derive(Debug, Clone)]
pub struct ExifTool {
    binary: String,
}

impl ExifTool {
    pub fn new(binary: impl Into<String>) -> Self {
        Self { binary: binary.into() }
    }

    /// Fails when exiftool cannot be run at all (not installed, hanging); a file it cannot make
    /// sense of is not an error and yields the empty metadata.
    pub async fn read(&self, file: &Path) -> Result<PhotoMetadata, ProcessError> {
        let arguments = EXIFTOOL_ARGUMENTS.iter().map(|argument| argument.as_ref()).chain([file.as_os_str()]);
        match process::run(&self.binary, arguments, EXIFTOOL_TIMEOUT).await {
            Ok(json) => Ok(exif::parse(&json)),
            Err(error @ ProcessError::Exited { .. }) => {
                tracing::debug!("exiftool could not read {}: {error}", file.display());
                Ok(PhotoMetadata::default())
            }
            Err(error) => Err(error),
        }
    }
}

/// Turns any photo or video into the one thing everything downstream can handle: a plain sRGB
/// JPEG, rotated upright, at most `preview_size` on its long edge. libvips does the decoding
/// (JPEG, PNG, WebP, TIFF, HEIC/AVIF, RAW), streaming and in a fraction of the memory a full
/// decode takes; for a video ffmpeg grabs one frame first.
#[derive(Debug, Clone)]
pub struct PhotoPreviews {
    vipsthumbnail: String,
    preview_size: u32,
    ffmpeg: PathBuf,
    tmp_dir: PathBuf,
}

impl PhotoPreviews {
    /// `tmp_dir` is created on first use.
    pub fn new(
        vipsthumbnail: impl Into<String>,
        preview_size: u32,
        ffmpeg: impl Into<PathBuf>,
        tmp_dir: impl Into<PathBuf>,
    ) -> Self {
        Self { vipsthumbnail: vipsthumbnail.into(), preview_size, ffmpeg: ffmpeg.into(), tmp_dir: tmp_dir.into() }
    }

    /// The preview of an image file, as a temp file the caller moves away or deletes. Fails when
    /// the file cannot be decoded (corrupt, or a format this build of libvips has no loader for).
    pub async fn preview_of_image(&self, source: &Path) -> Result<PathBuf, ToolError> {
        self.resize(source, self.preview_size, PREVIEW_QUALITY).await
    }

    /// The preview of a video: the frame at `at_millis`, scaled like a photo's preview.
    pub async fn preview_of_video(&self, ffmpeg_input: &str, at_millis: i64) -> Result<PathBuf, ToolError> {
        let frame = self.temp_file("photo-frame-").await?;
        let result = self.preview_of_frame(&frame, ffmpeg_input, at_millis).await;
        delete_quietly(&frame).await;
        result
    }

    async fn preview_of_frame(&self, frame: &Path, ffmpeg_input: &str, at_millis: i64) -> Result<PathBuf, ToolError> {
        let shown = ister_node::strip_token(ffmpeg_input);
        let position = format!("{at_millis}ms");
        let mut arguments = vec!["-loglevel", "error"];
        arguments.extend(ister_node::ffmpeg_input_arguments(ffmpeg_input));
        arguments.extend(["-ss", &position, "-i", ffmpeg_input, "-y"]);
        // The frame as it is displayed: anamorphic video has non-square pixels.
        arguments.extend(["-vf", "scale='trunc(ih*dar):ih',setsar=1/1", "-frames:v", "1", "-q:v", "2"]);
        let arguments = arguments.into_iter().map(|argument| argument.as_ref()).chain([frame.as_os_str()]);
        process::run(&self.ffmpeg, arguments, PREVIEW_TIMEOUT)
            .await
            .map_err(|error| ToolError::Failed(format!("Cannot grab a frame of {shown}: {error}")))?;
        // Past the end of a clip ffmpeg succeeds without writing a frame.
        if size_of(frame).await == 0 {
            return Err(ToolError::Failed(format!("ffmpeg produced no frame for {shown}")));
        }
        self.resize(frame, self.preview_size, PREVIEW_QUALITY).await
    }

    /// A full-resolution JPEG of a format browsers cannot show themselves (HEIC, RAW, TIFF).
    pub async fn full_size_jpeg(&self, source: &Path) -> Result<PathBuf, ToolError> {
        self.resize(source, 0, 90).await
    }

    /// The blur-hash of a preview; `None` when it cannot be computed (never fatal).
    pub async fn blur_hash(&self, preview: &Path) -> Option<String> {
        let tiny = match self.resize(preview, BLUR_SIZE, 80).await {
            Ok(tiny) => tiny,
            Err(error) => {
                tracing::debug!("No blur-hash for {}: {error}", preview.display());
                return None;
            }
        };
        let decoded = tiny.clone();
        let hash = tokio::task::spawn_blocking(move || blurhash::of_file(&decoded, None)).await;
        delete_quietly(&tiny).await;
        match hash {
            Ok(Ok(hash)) => Some(hash),
            Ok(Err(error)) => {
                tracing::debug!("No blur-hash for {}: {error}", preview.display());
                None
            }
            Err(error) => {
                tracing::debug!("No blur-hash for {}: {error}", preview.display());
                None
            }
        }
    }

    /// `long_edge` is the maximum size of the long edge; never enlarges. 0 = keep the size.
    async fn resize(&self, source: &Path, long_edge: u32, quality: u32) -> Result<PathBuf, ToolError> {
        let target = self.temp_file("photo-preview-").await?;
        // ">" = only shrink. A huge bound stands in for "keep the size": vipsthumbnail always resizes.
        let size = if long_edge > 0 { format!("{long_edge}x{long_edge}>") } else { "100000x100000>".to_string() };
        // strip: the derivative carries no EXIF (the rotation is applied, the location must not
        // leak through a thumbnail). Keeping the ICC profile would bloat every thumbnail; vips
        // converts to sRGB.
        let mut output = target.clone().into_os_string();
        output.push(format!("[Q={quality},strip,optimize_coding]"));
        let arguments = [
            source.as_os_str(),
            "--size".as_ref(),
            size.as_ref(),
            "--export-profile".as_ref(),
            "srgb".as_ref(),
            "-o".as_ref(),
            output.as_os_str(),
        ];
        if let Err(error) = process::run(&self.vipsthumbnail, arguments, PREVIEW_TIMEOUT).await {
            delete_quietly(&target).await;
            return Err(error.into());
        }
        if size_of(&target).await == 0 {
            delete_quietly(&target).await;
            return Err(ToolError::Failed(format!("vipsthumbnail wrote nothing for {}", source.display())));
        }
        Ok(target)
    }

    /// A new, empty file in the tmp dir: a name nobody else has, there before the tool writes it.
    async fn temp_file(&self, prefix: &str) -> Result<PathBuf, std::io::Error> {
        tokio::fs::create_dir_all(&self.tmp_dir).await?;
        let path = self.tmp_dir.join(format!("{prefix}{}.jpg", Uuid::new_v4().simple()));
        tokio::fs::OpenOptions::new().write(true).create_new(true).open(&path).await?;
        Ok(path)
    }
}

async fn size_of(file: &Path) -> u64 {
    tokio::fs::metadata(file).await.map(|metadata| metadata.len()).unwrap_or(0)
}

/// Removes a temp file; one that will not go is left to the sweep of the tmp dir.
pub async fn delete_quietly(file: &Path) {
    if let Err(error) = tokio::fs::remove_file(file).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::debug!("Cannot remove {}: {error}", file.display());
    }
}

/// [`PhotoTools`] with the real tools, each run as a child process.
#[derive(Debug, Clone)]
pub struct ChildProcessTools {
    exiftool: ExifTool,
    previews: PhotoPreviews,
}

impl ChildProcessTools {
    pub fn new(exiftool: ExifTool, previews: PhotoPreviews) -> Self {
        Self { exiftool, previews }
    }

    pub fn previews(&self) -> &PhotoPreviews {
        &self.previews
    }
}

#[async_trait]
impl PhotoTools for ChildProcessTools {
    async fn read_metadata(&self, file: &Path) -> Result<PhotoMetadata, ToolError> {
        Ok(self.exiftool.read(file).await?)
    }

    async fn preview_of_image(&self, file: &Path) -> Result<PathBuf, ToolError> {
        self.previews.preview_of_image(file).await
    }

    async fn preview_of_video(&self, ffmpeg_input: &str, at_millis: i64) -> Result<PathBuf, ToolError> {
        self.previews.preview_of_video(ffmpeg_input, at_millis).await
    }

    async fn blur_hash(&self, preview: &Path) -> Option<String> {
        self.previews.blur_hash(preview).await
    }
}
