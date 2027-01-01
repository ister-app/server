//! One embedded text subtitle stream of a media file as an SRT file.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use ister_db::rows::MediaFileStream;
use tokio::process::Command;
use uuid::Uuid;

pub const CODEC_TYPE_SUBTITLE: &str = "SUBTITLE";
pub const CODEC_TYPE_EXTERNAL_SUBTITLE: &str = "EXTERNAL_SUBTITLE";
/// The codec name of the row of an extracted SRT.
pub const EXTRACTED_CODEC_NAME: &str = "subtitle srt";

/// Text codecs only. Bitmap subtitles (PGS, VobSub) are not turned into text at all: the
/// transcoder serves their pictures to the player, when playback is set up.
pub const TEXT_SUBTITLE_CODECS: [&str; 6] = ["subrip", "ass", "ssa", "mov_text", "webvtt", "text"];

/// The languages whose bibliographic ISO 639-2 code differs from their ISO 639-3 code. Files
/// are tagged with either; the language preferences of the players are ISO 639-3 and would
/// never match `fre`, `dut` or `ger`.
const BIBLIOGRAPHIC_CODES: [(&str, &str); 20] = [
    ("tib", "bod"),
    ("cze", "ces"),
    ("wel", "cym"),
    ("ger", "deu"),
    ("gre", "ell"),
    ("baq", "eus"),
    ("per", "fas"),
    ("fre", "fra"),
    ("arm", "hye"),
    ("ice", "isl"),
    ("geo", "kat"),
    ("mac", "mkd"),
    ("mao", "mri"),
    ("may", "msa"),
    ("bur", "mya"),
    ("dut", "nld"),
    ("rum", "ron"),
    ("slo", "slk"),
    ("alb", "sqi"),
    ("chi", "zho"),
];

/// An extracted subtitle: the SRT on disk and the language its stream row is to carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedSubtitle {
    pub srt_file: PathBuf,
    pub language: String,
}

/// What came of one stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Extraction {
    Extracted(ExtractedSubtitle),
    /// A codec that is not text: nothing was tried.
    Unsupported,
    /// FFmpeg was run and failed. The caller records that on the stream row, so that a message
    /// that is delivered again does not try the stream once more; a re-analysis writes new
    /// stream rows and with them a new try.
    Failed,
}

impl Extraction {
    pub fn extracted(self) -> Option<ExtractedSubtitle> {
        match self {
            Self::Extracted(subtitle) => Some(subtitle),
            Self::Unsupported | Self::Failed => None,
        }
    }
}

/// Extracts with the `ffmpeg` of a directory.
#[derive(Debug, Clone)]
pub struct SubtitleExtractor {
    ffmpeg: PathBuf,
}

impl SubtitleExtractor {
    pub fn new(ffmpeg_dir: &Path) -> Self {
        Self { ffmpeg: ffmpeg_dir.join("ffmpeg") }
    }

    /// Extracts one embedded subtitle stream into `srt_dir`.
    ///
    /// `input` is the media file: a local path, or the tokenized download URL of the node that
    /// has it when this node helps with a directory of another node. `sub_idx` is the rank of
    /// the stream among the subtitle streams of the file (FFmpeg's `0:s:N`).
    pub async fn extract_one(
        &self,
        input: &str,
        media_file_id: Uuid,
        stream: &MediaFileStream,
        sub_idx: usize,
        srt_dir: &Path,
    ) -> Extraction {
        let language = normalize_language(stream.language.as_deref());
        let srt_file = srt_dir.join(srt_filename(media_file_id, stream.stream_index.unwrap_or(0), &language));
        let codec_name = stream.codec_name.to_lowercase();

        if srt_file.exists() {
            tracing::debug!("SRT already extracted, skipping: {}", srt_file.display());
        } else if TEXT_SUBTITLE_CODECS.contains(&codec_name.as_str()) {
            if !self.extract_text_subtitle(input, sub_idx, &srt_file).await {
                return Extraction::Failed;
            }
        } else {
            tracing::debug!(
                "Skipping subtitle stream {} with unsupported codec: {codec_name}",
                stream.stream_index.unwrap_or(0)
            );
            return Extraction::Unsupported;
        }
        Extraction::Extracted(ExtractedSubtitle { srt_file, language })
    }

    async fn extract_text_subtitle(&self, input: &str, sub_idx: usize, srt_file: &Path) -> bool {
        let output = Command::new(&self.ffmpeg)
            .args(arguments(input, sub_idx, srt_file))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output()
            .await;
        let failure = match output {
            Ok(output) if output.status.success() => {
                tracing::debug!("Extracted text subtitle to {}", srt_file.display());
                return true;
            }
            Ok(output) => format!("{}: {}", output.status, String::from_utf8_lossy(&output.stderr).trim()),
            Err(error) => error.to_string(),
        };
        tracing::warn!("Failed to extract text subtitle (stream 0:s:{sub_idx}): {failure}");
        false
    }
}

/// The arguments of the extraction, without the program.
pub fn arguments(input: &str, sub_idx: usize, srt_file: &Path) -> Vec<String> {
    let mut arguments: Vec<String> = vec!["-loglevel".into(), "error".into()];
    arguments.extend(ister_node::ffmpeg_input_arguments(input).into_iter().map(String::from));
    arguments.extend(["-i".to_string(), input.to_string(), "-y".to_string()]);
    arguments.extend(["-map".to_string(), format!("0:s:{sub_idx}"), "-c:s".to_string(), "srt".to_string()]);
    arguments.push(srt_file.to_string_lossy().into_owned());
    arguments
}

/// The name of the SRT file: the same on every node, so that a copy handed to another node
/// lands under the name the row records.
pub fn srt_filename(media_file_id: Uuid, stream_index: i32, normalized_language: &str) -> String {
    format!("{media_file_id}_{stream_index}_{normalized_language}.srt")
}

/// Whether this is a stream that can be turned into an SRT.
pub fn is_extractable(stream: &MediaFileStream) -> bool {
    stream.codec_type == CODEC_TYPE_SUBTITLE && TEXT_SUBTITLE_CODECS.contains(&stream.codec_name.to_lowercase().as_str())
}

/// The ISO 639-3 code of a language tag; `und` for none, and a tag that is not known as it is.
pub fn normalize_language(language: Option<&str>) -> String {
    match language {
        Some(language) if !language.trim().is_empty() => BIBLIOGRAPHIC_CODES
            .iter()
            .find(|(bibliographic, _)| *bibliographic == language)
            .map_or(language, |(_, iso_639_3)| iso_639_3)
            .to_string(),
        _ => "und".to_string(),
    }
}
