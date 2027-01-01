//! A window of the first audio stream of a media file as mono 16 kHz 16-bit PCM, for
//! fingerprinting. 16 kHz keeps every chroma band the fingerprinter uses (62 Hz–3.5 kHz) and
//! stays cheap: a window of ten minutes is about 19 MB of samples.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use async_trait::async_trait;
use tokio::process::Command;

pub const SAMPLE_RATE: u32 = 16_000;

/// Where the detection gets its samples from.
#[async_trait]
pub trait PcmSource: Send + Sync + 'static {
    /// The decoded window, or nothing when decoding failed (no audio stream, a file that
    /// cannot be read): the episode then gets no segments in this run.
    ///
    /// `input` is a local path, or the tokenized download URL of the node that has the file
    /// when this node helps with a directory of another node (FFmpeg seeks it with byte ranges).
    async fn read_mono_pcm(&self, input: &str, offset_ms: i64, duration_ms: i64) -> Vec<i16>;
}

/// Decodes with the `ffmpeg` of a directory.
#[derive(Debug, Clone)]
pub struct AudioPcmReader {
    ffmpeg: PathBuf,
}

impl AudioPcmReader {
    pub fn new(ffmpeg_dir: &Path) -> Self {
        Self { ffmpeg: ffmpeg_dir.join("ffmpeg") }
    }
}

/// The arguments of the decode, without the program.
pub fn arguments(input: &str, offset_ms: i64, duration_ms: i64) -> Vec<String> {
    let mut arguments: Vec<String> = vec!["-loglevel".into(), "error".into()];
    arguments.extend(ister_node::ffmpeg_input_arguments(input).into_iter().map(String::from));
    arguments.extend(["-ss".to_string(), format!("{offset_ms}ms"), "-i".to_string(), input.to_string()]);
    arguments.extend(["-f", "s16le", "-map", "0:a:0", "-ac", "1", "-ar"].map(String::from));
    arguments.extend([SAMPLE_RATE.to_string(), "-t".to_string(), format!("{duration_ms}ms"), "pipe:1".to_string()]);
    arguments
}

#[async_trait]
impl PcmSource for AudioPcmReader {
    async fn read_mono_pcm(&self, input: &str, offset_ms: i64, duration_ms: i64) -> Vec<i16> {
        if duration_ms <= 0 {
            return Vec::new();
        }
        let output = Command::new(&self.ffmpeg)
            .args(arguments(input, offset_ms, duration_ms))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output()
            .await;
        let failure = match output {
            Ok(output) if output.status.success() => {
                return output.stdout.chunks_exact(2).map(|pair| i16::from_le_bytes([pair[0], pair[1]])).collect();
            }
            Ok(output) => format!("{}: {}", output.status, String::from_utf8_lossy(&output.stderr).trim()),
            Err(error) => error.to_string(),
        };
        tracing::warn!("PCM decode at {offset_ms}ms failed for {}: {failure}", ister_node::strip_token(input));
        Vec::new()
    }
}
