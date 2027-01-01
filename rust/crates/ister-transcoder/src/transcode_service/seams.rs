//! What the transcode service needs from outside itself: an FFmpeg to run, an ffprobe to ask,
//! and a place where a keyframe scan survives a restart.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use async_trait::async_trait;
use ister_core::ffmpeg::{BackgroundFfmpeg, Ffmpeg};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::task::JoinHandle;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::ffprobe::{FfprobeError, FfprobeService, SourceTiming, VideoTiming};
use crate::keyframe_grid_store::KeyframeGridStore;

/// How much of what FFmpeg wrote to stderr is kept for the message of a failed run.
const KEPT_STDERR_BYTES: usize = 8 * 1024;

/// The FFmpeg of this node.
pub trait FfmpegRunner: Send + Sync {
    /// The major version, or -1 when it cannot be told. May run the binary: not for an async task.
    fn major_version(&self) -> i32;

    /// Whether this FFmpeg has the filter. May run the binary: not for an async task.
    fn has_filter(&self, name: &str) -> bool;

    /// Starts FFmpeg with the arguments, under `nice` for background work where that is set up.
    fn start(&self, background: bool, arguments: &[String]) -> io::Result<Box<dyn FfmpegRun>>;
}

/// One running FFmpeg. Dropping it kills the process.
#[async_trait]
pub trait FfmpegRun: Send {
    /// Waits for FFmpeg to end by itself: `Ok` when it exited with code 0, else what it said.
    /// May be dropped and called again.
    async fn wait(&mut self) -> Result<(), String>;

    /// Asks FFmpeg to stop: it is sent `qq`, as if the key were pressed twice.
    async fn stop(&mut self);

    /// Ends FFmpeg without asking.
    async fn kill(&mut self);
}

/// The FFmpeg installation of the node, and the niced one background passes run on.
#[derive(Debug, Clone)]
pub struct ProcessFfmpeg {
    ffmpeg: Arc<Ffmpeg>,
    background: BackgroundFfmpeg,
}

impl ProcessFfmpeg {
    pub fn new(ffmpeg: Arc<Ffmpeg>, background: BackgroundFfmpeg) -> Self {
        Self { ffmpeg, background }
    }

    /// The binary a pass runs: background passes use the nice wrapper when there is one.
    pub fn binary_for(&self, background: bool) -> PathBuf {
        match self.background.wrapper_dir() {
            Some(wrapper_dir) if background => wrapper_dir.join("ffmpeg"),
            _ => self.ffmpeg.ffmpeg_path(),
        }
    }
}

impl FfmpegRunner for ProcessFfmpeg {
    fn major_version(&self) -> i32 {
        self.ffmpeg.major_version()
    }

    fn has_filter(&self, name: &str) -> bool {
        self.ffmpeg.has_filter(name)
    }

    fn start(&self, background: bool, arguments: &[String]) -> io::Result<Box<dyn FfmpegRun>> {
        let mut child = tokio::process::Command::new(self.binary_for(background))
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        // Taken out of the child: waiting for it would close the pipe, and FFmpeg is stopped
        // through it.
        let stdin = child.stdin.take();
        let said = child.stderr.take().map(|stderr| {
            tokio::spawn(async move {
                let mut kept = String::new();
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    warn!(target: "ffmpeg", "{line}");
                    if kept.len() < KEPT_STDERR_BYTES {
                        kept.push_str(&line);
                        kept.push('\n');
                    }
                }
                kept
            })
        });
        Ok(Box::new(ProcessRun { child, stdin, said, ended: None }))
    }
}

struct ProcessRun {
    child: Child,
    stdin: Option<ChildStdin>,
    said: Option<JoinHandle<String>>,
    ended: Option<Result<(), String>>,
}

#[async_trait]
impl FfmpegRun for ProcessRun {
    async fn wait(&mut self) -> Result<(), String> {
        if let Some(ended) = &self.ended {
            return ended.clone();
        }
        let status = match self.child.wait().await {
            Ok(status) => status,
            Err(error) => return Err(format!("could not wait for FFmpeg: {error}")),
        };
        let said = match self.said.as_mut() {
            Some(said) => said.await.unwrap_or_default(),
            None => String::new(),
        };
        self.said = None;
        let ended = if status.success() {
            Ok(())
        } else {
            Err(format!("Process execution has ended with non-zero status ({status}): {}", said.trim()))
        };
        self.ended = Some(ended.clone());
        ended
    }

    async fn stop(&mut self) {
        let Some(mut stdin) = self.stdin.take() else { return };
        if let Err(error) = stdin.write_all(b"qq").await {
            debug!("Could not ask FFmpeg to stop: {error}");
        }
        // Whatever is not written by now never will be: the pipe is closed behind it.
        let _ = stdin.flush().await;
    }

    async fn kill(&mut self) {
        if let Err(error) = self.child.kill().await {
            debug!("Could not kill FFmpeg: {error}");
        }
    }
}

/// The questions the transcode service asks ffprobe, see [`FfprobeService`].
#[async_trait]
pub trait Probes: Send + Sync {
    /// The cut grid of the video and where it ends, by the cheapest way that is sure.
    async fn get_video_timing(&self, file_path: &str) -> Result<VideoTiming, FfprobeError>;
    /// As [`Probes::get_video_timing`], from a scan of every video packet.
    async fn scan_video_timing(&self, file_path: &str) -> Result<VideoTiming, FfprobeError>;
    /// Where the file and each of its streams start.
    async fn get_source_timing(&self, file_path: &str) -> Result<SourceTiming, FfprobeError>;
    /// Where each stream ends, by absolute stream index; empty when that could not be measured.
    async fn get_stream_ends(&self, file_path: &str, total_duration: f64) -> BTreeMap<i32, f64>;
    /// The first packet of the stream at or after a time; NaN when there is none.
    async fn first_packet_at_or_after(&self, file_path: &str, stream_index: i32, at_or_after: f64) -> Result<f64, FfprobeError>;
    /// The timestamp of the first packet of a produced segment; NaN when it has none.
    async fn first_packet_of(&self, segment_file: &str) -> Result<f64, FfprobeError>;
    /// How the colours of the video are to be read; `None` when the file does not say.
    async fn get_color_transfer(&self, file_path: &str) -> Result<Option<String>, FfprobeError>;
    /// The duration of the file in seconds; 0 when the container does not tell.
    async fn get_total_duration(&self, file_path: &str) -> Result<f64, FfprobeError>;
}

#[async_trait]
impl Probes for FfprobeService {
    async fn get_video_timing(&self, file_path: &str) -> Result<VideoTiming, FfprobeError> {
        FfprobeService::get_video_timing(self, file_path).await
    }

    async fn scan_video_timing(&self, file_path: &str) -> Result<VideoTiming, FfprobeError> {
        FfprobeService::scan_video_timing(self, file_path).await
    }

    async fn get_source_timing(&self, file_path: &str) -> Result<SourceTiming, FfprobeError> {
        FfprobeService::get_source_timing(self, file_path).await
    }

    async fn get_stream_ends(&self, file_path: &str, total_duration: f64) -> BTreeMap<i32, f64> {
        FfprobeService::get_stream_ends(self, file_path, total_duration).await
    }

    async fn first_packet_at_or_after(&self, file_path: &str, stream_index: i32, at_or_after: f64) -> Result<f64, FfprobeError> {
        FfprobeService::first_packet_at_or_after(self, file_path, stream_index, at_or_after).await
    }

    async fn first_packet_of(&self, segment_file: &str) -> Result<f64, FfprobeError> {
        FfprobeService::first_packet_of(self, segment_file).await
    }

    async fn get_color_transfer(&self, file_path: &str) -> Result<Option<String>, FfprobeError> {
        FfprobeService::get_color_transfer(self, file_path).await
    }

    async fn get_total_duration(&self, file_path: &str) -> Result<f64, FfprobeError> {
        FfprobeService::get_total_duration(self, file_path).await
    }
}

/// Where the scan of a file's video packets is kept across restarts, see [`KeyframeGridStore`].
#[async_trait]
pub trait GridStore: Send + Sync {
    /// The stored scan of the media file, if there is one for a file of this size.
    async fn load(&self, media_file_id: Uuid, file_size: i64) -> Option<VideoTiming>;
    /// Stores the scan of a file of this size.
    async fn save(&self, media_file_id: Uuid, file_size: i64, timing: &VideoTiming);
}

#[async_trait]
impl GridStore for KeyframeGridStore {
    async fn load(&self, media_file_id: Uuid, file_size: i64) -> Option<VideoTiming> {
        KeyframeGridStore::load(self, media_file_id, file_size).await
    }

    async fn save(&self, media_file_id: Uuid, file_size: i64, timing: &VideoTiming) {
        KeyframeGridStore::save(self, media_file_id, file_size, timing).await
    }
}
