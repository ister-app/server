//! What ffprobe tells about a file for on-demand HLS segmentation: the grid segments are cut on,
//! where the file and its streams begin and end, and which packet a pass can start on.
//!
//! ffprobe runs as a child process and answers in JSON. Timestamps are taken from the integer
//! `pts` and the stream's time base wherever both are there, see [`exact_seconds`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ister_core::ffmpeg::Ffmpeg;
use serde_json::Value;
use tokio::io::AsyncReadExt;
use tracing::{debug, warn};

use crate::java_fmt::fixed;
use crate::matroska_cues;
use crate::settings::TranscoderSettings;

/// Cues further apart than this make segments nobody wants to wait for or seek in: such a file
/// gets the packet scan, which finds every keyframe.
pub const MAX_CUE_GAP_SECONDS: f64 = 15.0;

/// Cues that end this long before the file does are not an index of all of it.
pub const MAX_CUE_TAIL_SECONDS: f64 = 60.0;

/// How much of the beginning of a file is read to find its first keyframe.
const CUE_HEAD_SECONDS: f64 = 2.0;

/// Seconds read past the wanted position by a probe that cannot stop on its own stream.
const SEEK_INTERVAL_MARGIN: f64 = 4.0;

/// Why a probe gave no answer.
#[derive(Debug, thiserror::Error)]
pub enum FfprobeError {
    /// The ffprobe binary could not be started or its output could not be read.
    #[error("could not run ffprobe on {input}: {source}")]
    Io {
        input: String,
        #[source]
        source: std::io::Error,
    },
    /// ffprobe ran and said it failed.
    #[error("ffprobe failed on {input} ({status}): {stderr}")]
    Failed { input: String, status: String, stderr: String },
    /// A probe that seeks was still reading when its time was up, and has been stopped.
    #[error("ffprobe did not finish within {millis} ms on {input}")]
    TimedOut { input: String, millis: u128 },
    /// ffprobe answered something that is not the JSON it was asked for.
    #[error("could not read what ffprobe answered on {input}: {source}")]
    Unreadable {
        input: String,
        #[source]
        source: serde_json::Error,
    },
    /// The answer has no `format` section where one was asked for.
    #[error("ffprobe told nothing about the container of {input}")]
    NoFormat { input: String },
}

/// One ffprobe run: what is asked of which input.
///
/// [`Probe::arguments`] puts the options in a fixed order, whatever order they were set in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    select_streams: Option<String>,
    show_format: bool,
    show_entries: Option<String>,
    show_streams: bool,
    count_frames: bool,
    read_intervals: Option<String>,
    format: Option<String>,
    input: String,
}

impl Probe {
    /// A probe of `input` (a path or a URL) that asks for nothing yet.
    pub fn of(input: impl Into<String>) -> Self {
        Self {
            select_streams: None,
            show_format: false,
            show_entries: None,
            show_streams: false,
            count_frames: false,
            read_intervals: None,
            format: None,
            input: input.into(),
        }
    }

    /// `-select_streams`: every other stream is discarded by ffprobe, also for seeking.
    pub fn select_streams(mut self, specifier: impl Into<String>) -> Self {
        self.select_streams = Some(specifier.into());
        self
    }

    /// `-show_format`.
    pub fn show_format(mut self) -> Self {
        self.show_format = true;
        self
    }

    /// `-show_entries`.
    pub fn show_entries(mut self, entries: impl Into<String>) -> Self {
        self.show_entries = Some(entries.into());
        self
    }

    /// `-show_streams`.
    pub fn show_streams(mut self) -> Self {
        self.show_streams = true;
        self
    }

    /// `-count_frames`.
    pub fn count_frames(mut self) -> Self {
        self.count_frames = true;
        self
    }

    /// `-read_intervals`.
    pub fn read_intervals(mut self, intervals: impl Into<String>) -> Self {
        self.read_intervals = Some(intervals.into());
        self
    }

    /// `-f`: the container format, for an input that does not tell by itself.
    pub fn format(mut self, format: impl Into<String>) -> Self {
        self.format = Some(format.into());
        self
    }

    /// The input this probe reads.
    pub fn input(&self) -> &str {
        &self.input
    }

    /// The `-select_streams` of this probe, if it has one.
    pub fn selected_streams(&self) -> Option<&str> {
        self.select_streams.as_deref()
    }

    /// The `-read_intervals` of this probe, if it has one.
    pub fn intervals(&self) -> Option<&str> {
        self.read_intervals.as_deref()
    }

    /// The `-show_entries` of this probe, if it has one.
    pub fn entries(&self) -> Option<&str> {
        self.show_entries.as_deref()
    }

    /// The arguments ffprobe is started with.
    pub fn arguments(&self) -> Vec<String> {
        let mut arguments = vec!["-loglevel".to_string(), "level+error".to_string()];
        let option = |arguments: &mut Vec<String>, name: &str, value: &Option<String>| {
            if let Some(value) = value {
                arguments.push(name.to_string());
                arguments.push(value.clone());
            }
        };
        option(&mut arguments, "-select_streams", &self.select_streams);
        if self.show_format {
            arguments.push("-show_format".to_string());
        }
        option(&mut arguments, "-show_entries", &self.show_entries);
        if self.show_streams {
            arguments.push("-show_streams".to_string());
        }
        if self.count_frames {
            arguments.push("-count_frames".to_string());
        }
        option(&mut arguments, "-read_intervals", &self.read_intervals);
        arguments.extend(["-show_private_data", "-print_format", "json"].map(str::to_string));
        option(&mut arguments, "-f", &self.format);
        arguments.push("-i".to_string());
        arguments.push(self.input.clone());
        arguments
    }
}

/// What runs a [`Probe`] and hands back what ffprobe wrote to its standard output.
///
/// With a `limit` the run is stopped, and the process with it, when it takes longer.
#[async_trait]
pub trait ProbeRunner: fmt::Debug + Send + Sync {
    async fn run(&self, probe: &Probe, limit: Option<Duration>) -> Result<String, FfprobeError>;
}

/// Runs the ffprobe binary itself.
#[derive(Debug, Clone)]
pub struct ProcessRunner {
    ffprobe: PathBuf,
}

impl ProcessRunner {
    /// A runner of the ffprobe at `ffprobe`.
    pub fn new(ffprobe: impl Into<PathBuf>) -> Self {
        Self { ffprobe: ffprobe.into() }
    }

    /// The path of the binary this runner starts.
    pub fn ffprobe(&self) -> &Path {
        &self.ffprobe
    }
}

#[async_trait]
impl ProbeRunner for ProcessRunner {
    async fn run(&self, probe: &Probe, limit: Option<Duration>) -> Result<String, FfprobeError> {
        let io = |source: std::io::Error| FfprobeError::Io { input: probe.input.clone(), source };
        let mut child = tokio::process::Command::new(&self.ffprobe)
            .args(probe.arguments())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // A caller that gives up (its request is gone, the node shuts down) must not leave
            // an ffprobe reading a film behind.
            .kill_on_drop(true)
            .spawn()
            .map_err(io)?;
        let mut stdout = child.stdout.take().ok_or_else(|| io(std::io::Error::other("no pipe to its output")))?;
        let mut stderr = child.stderr.take().ok_or_else(|| io(std::io::Error::other("no pipe to its errors")))?;
        let finished = {
            let run = async {
                let mut out = Vec::new();
                let mut err = Vec::new();
                let (read_out, read_err, status) =
                    tokio::join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err), child.wait());
                read_out?;
                read_err?;
                Ok::<_, std::io::Error>((status?, out, err))
            };
            match limit {
                Some(limit) => tokio::time::timeout(limit, run).await.ok(),
                None => Some(run.await),
            }
        };
        let Some(finished) = finished else {
            // Killing waits for the process too: nothing of it is left when the error is out.
            let _ = child.kill().await;
            return Err(FfprobeError::TimedOut {
                input: probe.input.clone(),
                millis: limit.unwrap_or_default().as_millis(),
            });
        };
        let (status, out, err) = finished.map_err(io)?;
        if !status.success() {
            return Err(FfprobeError::Failed {
                input: probe.input.clone(),
                status: status.to_string(),
                stderr: String::from_utf8_lossy(&err).trim().to_string(),
            });
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

/// One section entry of ffprobe's answer (a packet, a stream, the format, a frame).
#[derive(Debug, Clone, Default)]
struct Entry(serde_json::Map<String, Value>);

impl Entry {
    /// The value, unless it is absent or one of the ways ffprobe writes "not known".
    fn known(&self, key: &str) -> Option<&Value> {
        self.0.get(key).filter(|value| !matches!(value, Value::Null) && !matches!(value.as_str(), Some("" | "N/A")))
    }

    fn string(&self, key: &str) -> Option<String> {
        match self.known(key)? {
            Value::String(text) => Some(text.clone()),
            other => Some(other.to_string()),
        }
    }

    fn long(&self, key: &str) -> Option<i64> {
        match self.known(key)? {
            Value::Number(number) => number.as_i64().or_else(|| number.as_f64().map(|float| float as i64)),
            other => other.as_str()?.parse().ok(),
        }
    }

    fn integer(&self, key: &str) -> Option<i32> {
        match self.known(key)? {
            Value::Number(number) => number.as_i64().map(|long| long as i32),
            other => other.as_str()?.parse().ok(),
        }
    }

    /// Seconds as ffprobe prints them, in single precision: the precision the grids of files
    /// already playing were computed in, so it is part of what every node has to agree on.
    fn float(&self, key: &str) -> Option<f32> {
        match self.known(key)? {
            Value::Number(number) => number.as_f64().map(|double| double as f32),
            other => other.as_str()?.trim().parse().ok(),
        }
    }
}

/// ffprobe's answer, as far as it is read here.
#[derive(Debug, Clone, Default)]
pub(crate) struct ProbeOutput {
    packets: Vec<Entry>,
    streams: Vec<Entry>,
    frames: Vec<Entry>,
    format: Option<Entry>,
}

impl ProbeOutput {
    fn parse(probe: &Probe, json: &str) -> Result<Self, FfprobeError> {
        let mut root: Value = serde_json::from_str(json)
            .map_err(|source| FfprobeError::Unreadable { input: probe.input.clone(), source })?;
        let mut section = |name: &str| -> Vec<Entry> {
            match root.get_mut(name).map(Value::take) {
                Some(Value::Array(entries)) => entries
                    .into_iter()
                    .filter_map(|entry| match entry {
                        Value::Object(fields) => Some(Entry(fields)),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            }
        };
        let packets = section("packets");
        let streams = section("streams");
        let frames = section("frames");
        let format = match root.get_mut("format").map(Value::take) {
            Some(Value::Object(fields)) => Some(Entry(fields)),
            _ => None,
        };
        Ok(Self { packets, streams, frames, format })
    }

    /// `num/den` of the first (the single selected) stream, if the answer names it.
    fn time_base(&self) -> Option<TimeBase> {
        parse_time_base(self.streams.first()?.string("time_base").as_deref())
    }

    /// The time base of every stream, by absolute stream index.
    fn time_bases(&self) -> HashMap<i32, TimeBase> {
        let mut time_bases = HashMap::new();
        for stream in &self.streams {
            let time_base = parse_time_base(stream.string("time_base").as_deref());
            if let (Some(index), Some(time_base)) = (stream.integer("index"), time_base) {
                time_bases.insert(index, time_base);
            }
        }
        time_bases
    }

    /// The value of `key` in the first stream of the answer, as text.
    #[cfg(test)]
    pub(crate) fn first_stream_string(&self, key: &str) -> Option<String> {
        self.streams.first()?.string(key)
    }

    /// The value of `key` in the first stream of the answer, as a whole number.
    #[cfg(test)]
    pub(crate) fn first_stream_long(&self, key: &str) -> Option<i64> {
        self.streams.first()?.long(key)
    }

    /// Whether the answer names no stream at all.
    #[cfg(test)]
    pub(crate) fn has_no_streams(&self) -> bool {
        self.streams.is_empty()
    }

    /// The timestamp of every packet in the answer, in the order ffprobe gave them, each by the
    /// time base of the first stream.
    #[cfg(test)]
    pub(crate) fn packet_times(&self) -> Vec<f64> {
        let time_base = self.time_base();
        self.packets.iter().map(|packet| timestamp_of(packet, time_base)).collect()
    }
}

/// Runs `probe` without a time limit on the ffprobe of `ffmpeg` and reads the answer.
#[cfg(test)]
pub(crate) async fn probe_with(ffmpeg: &Ffmpeg, probe: &Probe) -> Result<ProbeOutput, FfprobeError> {
    let json = ProcessRunner::new(ffmpeg.ffprobe_path()).run(probe, None).await?;
    ProbeOutput::parse(probe, &json)
}

/// The timestamp of a packet, or NaN when it has none.
fn timestamp_of(packet: &Entry, time_base: Option<TimeBase>) -> f64 {
    exact_seconds(packet.long("pts"), packet.float("pts_time"), time_base)
}

/// Where a packet ends (its timestamp when it has no duration), or NaN when it has no timestamp.
fn end_of(packet: &Entry, time_base: Option<TimeBase>) -> f64 {
    let pts = timestamp_of(packet, time_base);
    let duration = exact_seconds(packet.long("duration"), packet.float("duration_time"), time_base);
    if duration.is_nan() { pts } else { pts + duration }
}

fn is_keyframe(packet: &Entry) -> bool {
    packet.string("flags").is_some_and(|flags| flags.contains('K'))
}

/// Half rounds up, whatever the sign: how a timestamp becomes whole microseconds.
fn round_half_up(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 { floor + 1.0 } else { floor }
}

/// A timestamp in seconds, rounded to the microsecond the way FFmpeg itself rounds it.
///
/// The seconds ffprobe prints are read in single precision, which at one hour into a file is
/// only good to a quarter of a millisecond. That does not matter for a cut with 50 ms of
/// tolerance, but a pass that *starts* on a keyframe seeks to exactly this value: rounded up by
/// a fraction of a frame, the seek lands past the keyframe and the pass begins a whole GOP late.
/// The integer `pts` times the stream's time base is exact.
///
/// NaN when the packet carries no timestamp.
pub fn exact_seconds(ticks: Option<i64>, printed_seconds: Option<f32>, time_base: Option<TimeBase>) -> f64 {
    if let (Some(ticks), Some(time_base)) = (ticks, time_base) {
        let micros = round_half_up(ticks as f64 * time_base.num as f64 * 1_000_000.0 / time_base.den as f64) as i64;
        return micros as f64 / 1_000_000.0;
    }
    printed_seconds.map_or(f64::NAN, f64::from)
}

/// A stream's time base: one tick lasts `num/den` seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeBase {
    pub num: i64,
    pub den: i64,
}

/// `1/1000` as ffprobe writes a time base; `None` for anything else, zero and negative parts included.
pub fn parse_time_base(time_base: Option<&str>) -> Option<TimeBase> {
    let (num, den) = time_base?.split_once('/')?;
    if num.is_empty() {
        return None;
    }
    let num: i64 = num.trim().parse().ok()?;
    let den: i64 = den.trim().parse().ok()?;
    (num > 0 && den > 0).then_some(TimeBase { num, den })
}

/// What one look at the video packets tells: the cut grid, and where the stream really ends.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoTiming {
    /// Keyframe timestamps at least 2 seconds apart: the grid segments are cut on.
    pub cut_candidates: Vec<f64>,
    /// The last keyframe of the stream, **unfiltered**. An MPEG-TS stream copy ends here: it
    /// drops the final GOP, so a cut at or past this point yields no segment at all. Taken from
    /// the filtered list it would be too early whenever the final keyframe sits less than two
    /// seconds after the one before it.
    pub last_keyframe: f64,
    /// End of the last video packet: where a re-encode ends.
    pub last_packet_end: f64,
}

/// Where a file and each of its streams start: what decides whether a pass may begin halfway
/// (see [`crate::SeekRecipe`]) and where the AAC encoder's frame grid sits.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceTiming {
    /// ffprobe's `format_name`, e.g. `matroska,webm`.
    pub format_name: Option<String>,
    /// The container's start time; NaN when unknown.
    pub format_start: f64,
    /// Start time per absolute stream index; streams without one are absent.
    pub stream_starts: BTreeMap<i32, f64>,
    /// Start of the first video stream; NaN when it has none or there is no video.
    pub video_start: f64,
    /// Start of every audio stream, in stream order; NaN for one without a start time.
    pub audio_starts: Vec<f64>,
}

impl SourceTiming {
    /// Start times closer to zero than this are zero: one millisecond is the Matroska time base.
    const ZERO_TOLERANCE: f64 = 0.0015;

    /// The start of the stream with that absolute index, or NaN when it is not known.
    pub fn stream_start(&self, stream_index: i32) -> f64 {
        self.stream_starts.get(&stream_index).copied().unwrap_or(f64::NAN)
    }

    /// The container and its video start at zero, so source time is also FFmpeg's output time.
    pub fn starts_at_zero(&self) -> bool {
        self.format_start.abs() < Self::ZERO_TOLERANCE && self.video_start.abs() < Self::ZERO_TOLERANCE
    }

    /// Matroska/WebM and the MP4 family: the containers the seek recipes were verified on.
    pub fn is_seekable_container(&self) -> bool {
        let Some(name) = &self.format_name else { return false };
        let name = name.to_lowercase();
        ["matroska", "webm", "mp4", "mov"].iter().any(|container| name.contains(container))
    }
}

/// The keyframes of the video one probe came across, in microseconds, and where its last packet ends.
struct SeenVideo {
    keyframes: BTreeSet<i64>,
    last_packet_end: f64,
}

/// The ffprobe questions of the transcoder. Cheap to clone: the clones share the runner.
#[derive(Debug, Clone)]
pub struct FfprobeService {
    runner: Arc<dyn ProbeRunner>,
    /// mkvextract reads the Cues of a Matroska file; without it every file gets the packet scan.
    mkvextract_path: String,
    /// How long a probe that seeks into a file may run. Such a probe reads a few seconds of
    /// packets; one that is still busy after this long is reading the file end to end, and on a
    /// 70 GB film that holds a listener for minutes.
    seek_probe_timeout: Duration,
}

impl FfprobeService {
    /// The service on the ffprobe of this node's FFmpeg installation.
    pub fn new(ffmpeg: &Ffmpeg, settings: &TranscoderSettings) -> Self {
        Self::with_runner(Arc::new(ProcessRunner::new(ffmpeg.ffprobe_path())), settings)
    }

    /// The service on another way of running a probe.
    pub fn with_runner(runner: Arc<dyn ProbeRunner>, settings: &TranscoderSettings) -> Self {
        Self {
            runner,
            mkvextract_path: settings.mkvextract_path.clone(),
            seek_probe_timeout: settings.seek_probe_timeout,
        }
    }

    /// A probe that reads from the start of its input, or only its headers: it ends by itself.
    async fn execute(&self, probe: &Probe) -> Result<ProbeOutput, FfprobeError> {
        let json = self.runner.run(probe, None).await?;
        ProbeOutput::parse(probe, &json)
    }

    /// Runs a probe whose `-read_intervals` starts halfway the file.
    ///
    /// **Such a probe must not carry `-select_streams`.** ffprobe discards every stream that is
    /// not selected, and the seek then has to go by one that is left. In Matroska only the video
    /// stream has an index (the Cues), so with just an audio stream selected there is nothing to
    /// seek by: FFmpeg falls back to reading the file from its first byte up to the position
    /// asked for. On a 74 GB film that is nine minutes per audio stream. Read every stream and
    /// filter on `stream_index` instead.
    ///
    /// The time limit is the safety net for whatever else can make a seek degrade into a full
    /// read (a file without an index, storage that stalls).
    async fn execute_seeking(&self, probe: &Probe) -> Result<ProbeOutput, FfprobeError> {
        let json = self.runner.run(probe, Some(self.seek_probe_timeout)).await?;
        ProbeOutput::parse(probe, &json)
    }

    /// Keyframe timestamps (seconds) of the first video stream, filtered so consecutive ones
    /// are at least 2 seconds apart.
    pub async fn get_keyframes(&self, file_path: &str) -> Result<Vec<f64>, FfprobeError> {
        Ok(self.get_video_timing(file_path).await?.cut_candidates)
    }

    /// The cut grid of a file and the two end timestamps a segment pass can reach: from the
    /// file's own index when it has one that holds up ([`Self::cue_video_timing`]), else from a
    /// scan of every video packet ([`Self::scan_video_timing`]).
    ///
    /// The two need not give the same grid for a file, so whoever plays a part in one rendition
    /// must go by the same answer: it is stored with the media file
    /// ([`crate::keyframe_grid_store::KeyframeGridStore`]).
    pub async fn get_video_timing(&self, file_path: &str) -> Result<VideoTiming, FfprobeError> {
        match self.cue_video_timing(file_path).await {
            Ok(Some(from_cues)) => return Ok(from_cues),
            Ok(None) => {}
            Err(error) => debug!("The cues of {file_path} gave no grid: {error}"),
        }
        self.scan_video_timing(file_path).await
    }

    /// The grid of a Matroska file from its Cues, or `None` when it has to be scanned.
    ///
    /// The Cues name keyframes of the video, not necessarily all of them, so a grid cut on them
    /// is as good as one cut on every keyframe: a segment begins on a keyframe either way. That
    /// they *are* keyframes of the first video stream, as FFmpeg numbers and times it, is
    /// checked on the file itself: the last cue and three in between are looked up, in the same
    /// probe that reads the beginning (for the first keyframe, which need not be a cue) and the
    /// end (for the last keyframe and the last packet, which a cue does not tell). Whatever does
    /// not hold up (no cues, cues far apart or ending early, a cue that is no keyframe) means
    /// the scan.
    pub async fn cue_video_timing(&self, file_path: &str) -> Result<Option<VideoTiming>, FfprobeError> {
        if !matroska_cues::is_local_matroska(Some(file_path)) {
            return Ok(None);
        }
        let header =
            self.execute(&Probe::of(file_path).show_entries("stream=index,codec_type,time_base:format=duration")).await?;
        let video = header
            .streams
            .iter()
            .filter(|stream| stream.string("codec_type").as_deref() == Some("video"))
            .find_map(|stream| stream.integer("index"));
        let duration = header.format.as_ref().and_then(|format| format.float("duration"));
        let (Some(video), Some(duration)) = (video, duration) else { return Ok(None) };

        let cues = self.usable_cues(file_path, video, duration).await;
        if cues.is_empty() {
            return Ok(None);
        }
        let looked_up =
            [cues[cues.len() / 4], cues[cues.len() / 2], cues[cues.len() * 3 / 4], cues[cues.len() - 1]];
        let seen = self.look_up(file_path, video, header.time_bases().get(&video).copied(), &looked_up).await?;
        let begins_in_time = seen.keyframes.first().is_some_and(|first| *first <= cues[0]);
        if !begins_in_time || !looked_up.iter().all(|cue| seen.keyframes.contains(cue)) {
            debug!("The cues of {file_path} are not the keyframes of its video");
            return Ok(None);
        }

        // Every keyframe that was seen is one a scan would have found too.
        let mut keyframes = seen.keyframes;
        keyframes.extend(cues.iter().copied());
        let mut candidates = Vec::new();
        let mut last_pts = f64::NEG_INFINITY;
        for keyframe in &keyframes {
            let pts = *keyframe as f64 / 1_000_000.0;
            if candidates.is_empty() || pts - last_pts >= 2.0 {
                candidates.push(pts);
                last_pts = pts;
            }
        }
        let last_keyframe = keyframes.last().map_or(f64::NAN, |last| *last as f64 / 1_000_000.0);
        debug!(
            "Took {} cut candidates from the {} cues of {file_path} (last keyframe {last_keyframe}, last packet ends {})",
            candidates.len(),
            cues.len(),
            seen.last_packet_end
        );
        Ok(Some(VideoTiming { cut_candidates: candidates, last_keyframe, last_packet_end: seen.last_packet_end }))
    }

    /// The cues of the video track when there are enough of them for a grid, or none: at least
    /// two, none further apart than [`MAX_CUE_GAP_SECONDS`] and the last one no more than
    /// [`MAX_CUE_TAIL_SECONDS`] before the end of the file.
    async fn usable_cues(&self, file_path: &str, video: i32, duration: f32) -> Vec<i64> {
        // mkvextract numbers the tracks as FFmpeg numbers the streams; the lookups are what
        // that rests on. It is waited for on a thread of its own: it can take twenty seconds.
        let (mkvextract, file) = (self.mkvextract_path.clone(), file_path.to_string());
        let cues = tokio::task::spawn_blocking(move || matroska_cues::read(Some(&mkvextract), &file, video))
            .await
            .unwrap_or_else(|error| {
                debug!("Reading the cues of {file_path} was broken off: {error}");
                Vec::new()
            });
        let Some(last_cue) = cues.last().copied().filter(|_| cues.len() >= 2) else { return Vec::new() };
        if matroska_cues::longest_gap(&cues) as f64 > MAX_CUE_GAP_SECONDS * 1_000_000.0
            || f64::from(duration) - last_cue as f64 / 1_000_000.0 > MAX_CUE_TAIL_SECONDS
        {
            debug!(
                "The cues of {file_path} are too sparse for a grid ({} of them, the last at {} s of {duration} s)",
                cues.len(),
                last_cue as f64 / 1_000_000.0
            );
            return Vec::new();
        }
        cues
    }

    /// Reads the beginning of the file, a moment at each of `looked_up` but the last, and from
    /// the last one to the end.
    async fn look_up(
        &self,
        file_path: &str,
        video: i32,
        time_base: Option<TimeBase>,
        looked_up: &[i64],
    ) -> Result<SeenVideo, FfprobeError> {
        let mut intervals = format!("%+{}", fixed(CUE_HEAD_SECONDS, 1));
        let (last, between) = looked_up.split_last().unwrap_or((&0, &[]));
        for cue in between {
            intervals.push_str(&format!(",{}%+0.1", fixed(*cue as f64 / 1_000_000.0, 6)));
        }
        // The last interval has an end too, past the end of the file, and the probe asks for
        // packets only: FFprobe 9.0.3 on the images returns nothing for an interval without an
        // end when the streams are asked for with it (the same build does on a desktop).
        intervals.push_str(&format!(
            ",{}%+{}",
            fixed(*last as f64 / 1_000_000.0, 6),
            fixed(2.0 * MAX_CUE_TAIL_SECONDS, 0)
        ));
        // No -select_streams, see execute_seeking.
        let result = self
            .execute_seeking(
                &Probe::of(file_path)
                    .show_entries("packet=stream_index,pts,pts_time,duration,duration_time,flags")
                    .read_intervals(intervals),
            )
            .await?;

        let mut keyframes = BTreeSet::new();
        let mut last_packet_end = f64::NAN;
        for packet in &result.packets {
            if packet.integer("stream_index") != Some(video) {
                continue;
            }
            let pts = timestamp_of(packet, time_base);
            if pts.is_nan() {
                continue;
            }
            let end = end_of(packet, time_base);
            if last_packet_end.is_nan() || end > last_packet_end {
                last_packet_end = end;
            }
            if is_keyframe(packet) {
                keyframes.insert(round_half_up(pts * 1_000_000.0) as i64);
            }
        }
        Ok(SeenVideo { keyframes, last_packet_end })
    }

    /// Scans the video packets once and reports both the cut grid and the two end timestamps a
    /// segment pass can reach. One scan, three answers: the packets are being read anyway.
    pub async fn scan_video_timing(&self, file_path: &str) -> Result<VideoTiming, FfprobeError> {
        // Only the fields the scan uses: a two-hour film has ~170k video packets, and every
        // extra field is parsed and held for each of them. The stream entry carries the time
        // base, so timestamps can be taken from the integer pts instead of the rounded seconds
        // ffprobe prints (see exact_seconds).
        let result = self
            .execute(
                &Probe::of(file_path)
                    .show_entries("packet=pts,pts_time,duration,duration_time,flags:stream=index,time_base")
                    .select_streams("v:0"),
            )
            .await?;

        let time_base = result.time_base();
        let mut keyframes = Vec::new();
        let mut last_pts = f64::NEG_INFINITY;
        let mut last_keyframe = f64::NAN;
        let mut last_packet_end = f64::NAN;

        for packet in &result.packets {
            let pts = timestamp_of(packet, time_base);
            if pts.is_nan() {
                continue;
            }
            let end = end_of(packet, time_base);
            if last_packet_end.is_nan() || end > last_packet_end {
                last_packet_end = end;
            }
            if is_keyframe(packet) {
                last_keyframe = pts;
                if keyframes.is_empty() || pts - last_pts >= 2.0 {
                    keyframes.push(pts);
                    last_pts = pts;
                }
            }
        }

        debug!(
            "Found {} keyframes in {file_path} (last keyframe {last_keyframe}, last packet ends {last_packet_end})",
            keyframes.len()
        );
        Ok(VideoTiming { cut_candidates: keyframes, last_keyframe, last_packet_end })
    }

    /// One cheap probe (headers only): the container's and every stream's start time.
    pub async fn get_source_timing(&self, file_path: &str) -> Result<SourceTiming, FfprobeError> {
        let result = self.execute(&Probe::of(file_path).show_format().show_streams()).await?;
        let mut stream_starts = BTreeMap::new();
        let mut video_start = f64::NAN;
        let mut audio_starts = Vec::new();
        for stream in &result.streams {
            let start = exact_seconds(
                stream.long("start_pts"),
                stream.float("start_time"),
                parse_time_base(stream.string("time_base").as_deref()),
            );
            if let Some(index) = stream.integer("index").filter(|_| !start.is_nan()) {
                stream_starts.insert(index, start);
            }
            let codec_type = stream.string("codec_type");
            if codec_type.as_deref() == Some("video") && video_start.is_nan() {
                video_start = start;
            } else if codec_type.as_deref() == Some("audio") {
                // An audio stream without a start time cannot be placed on the frame grid; NaN
                // here makes the caller's "every track starts early" check fail.
                audio_starts.push(start);
            }
        }
        let format_start = result.format.as_ref().and_then(|format| format.float("start_time"));
        Ok(SourceTiming {
            format_name: result.format.as_ref().and_then(|format| format.string("format_name")),
            format_start: format_start.map_or(f64::NAN, f64::from),
            stream_starts,
            video_start,
            audio_starts,
        })
    }

    /// Timestamp of the first packet of the stream with absolute index `stream_index` at or
    /// after `at_or_after` seconds, or NaN when there is none. With a negative `at_or_after`
    /// that is simply the stream's first packet.
    ///
    /// A stream copy that starts halfway has to begin on a packet, and which packet a from-zero
    /// pass would have cut on is a property of the source: it is looked up, not computed.
    ///
    /// Only packets a stream can be entered on count. For nearly every audio codec that is all
    /// of them, but TrueHD has such a packet only every few milliseconds: FFmpeg begins a copy
    /// and cuts a segment on those alone.
    ///
    /// An error when the probe fails or runs out of time: where a pass begins is not guessed.
    pub async fn first_packet_at_or_after(
        &self,
        file_path: &str,
        stream_index: i32,
        at_or_after: f64,
    ) -> Result<f64, FfprobeError> {
        let probe = Probe::of(file_path).show_entries("packet=stream_index,pts,pts_time,flags:stream=index,time_base");
        let result = if at_or_after <= 0.0 {
            // Read from the start of the file: nothing to seek, so selecting the stream is safe.
            self.execute(&probe.select_streams(stream_index.to_string()).read_intervals("%+#8")).await?
        } else {
            // No -select_streams here, see execute_seeking. The interval then ends on the first
            // packet of ANY stream past its end, and streams are interleaved with some slack:
            // hence the wider margin behind the packet that is wanted.
            let intervals = format!(
                "{}%{}",
                fixed((at_or_after - 0.5).max(0.0), 6),
                fixed(at_or_after + SEEK_INTERVAL_MARGIN, 6)
            );
            self.execute_seeking(&probe.read_intervals(intervals)).await?
        };
        let time_base = result.time_bases().get(&stream_index).copied();
        let mut best = f64::NAN;
        for packet in &result.packets {
            let pts = entry_point(packet, stream_index, time_base);
            if pts >= at_or_after - 1e-7 && (best.is_nan() || pts < best) {
                best = pts;
            }
        }
        Ok(best)
    }

    /// Timestamp of the first packet in a produced segment file, or NaN when it has none.
    pub async fn first_packet_of(&self, segment_file: &str) -> Result<f64, FfprobeError> {
        let result = self
            .execute(&Probe::of(segment_file).show_entries("packet=pts,pts_time:stream=index,time_base").read_intervals("%+#1"))
            .await?;
        let time_base = result.time_base();
        Ok(result.packets.first().map_or(f64::NAN, |first| timestamp_of(first, time_base)))
    }

    /// End of the last packet of every stream that still has packets in the last 30 seconds of
    /// the file (or since the keyframe before them), by absolute stream index. A stream that is
    /// missing from the answer ended earlier or could not be measured; an empty map means the
    /// probe itself failed.
    ///
    /// Audio commonly ends before the container does, and the cut grid comes from the *video*
    /// keyframes, so without this a playlist advertises an audio segment past the end of its
    /// own stream, which FFmpeg never writes.
    ///
    /// Only the last 30 seconds are read: `-read_intervals` seeks straight there, which keeps
    /// this to a fraction of a second even on a 40-minute file, as long as no stream is
    /// deselected (see `execute_seeking`). That is also why this is one probe for all streams
    /// and not one per audio stream.
    /// **Never call this with an http(s) input**: the remote download endpoint serves no
    /// ranges, so the seek would degrade into streaming the whole file.
    pub async fn get_stream_ends(&self, file_path: &str, total_duration: f64) -> BTreeMap<i32, f64> {
        let from = (total_duration - 30.0).max(0.0);
        let probe = Probe::of(file_path)
            .show_entries("packet=stream_index,pts,pts_time,duration,duration_time:stream=index,time_base")
            // The length counts from the packet the seek ends up at, which is the keyframe
            // before `from`: 30 seconds stops as long before the end of the file. It does not
            // go without a length either, see look_up.
            .read_intervals(format!("{}%+90", fixed(from, 3)));
        let result = match self.execute_seeking(&probe).await {
            Ok(result) => result,
            Err(error) => {
                // Falling back to the container duration only costs the accuracy this probe
                // is meant to add; failing the playlist would cost playback.
                warn!("Could not probe where the streams of {file_path} end: {error}");
                return BTreeMap::new();
            }
        };
        let time_bases = result.time_bases();
        let mut ends: BTreeMap<i32, f64> = BTreeMap::new();
        for packet in &result.packets {
            let Some(index) = packet.integer("stream_index") else { continue };
            let end = end_of(packet, time_bases.get(&index).copied());
            if !end.is_nan() {
                ends.entry(index).and_modify(|known| *known = known.max(end)).or_insert(end);
            }
        }
        debug!("Streams of {file_path} end at {ends:?}");
        ends
    }

    /// How the colours of the video are to be read (`smpte2084`); `None` when the file does not
    /// say. Some files say it of the picture alone and not of the stream, so the first one is
    /// looked at as well.
    pub async fn get_color_transfer(&self, file_path: &str) -> Result<Option<String>, FfprobeError> {
        let result = self
            .execute(
                &Probe::of(file_path)
                    .show_entries("stream=index,color_transfer:frame=color_transfer")
                    .select_streams("v:0")
                    .read_intervals("%+#1"),
            )
            .await?;
        let of_stream = result.streams.first().and_then(|stream| stream.string("color_transfer"));
        if let Some(of_stream) = of_stream.filter(|transfer| transfer != "unknown") {
            return Ok(Some(of_stream));
        }
        Ok(result
            .frames
            .first()
            .filter(|frame| frame.string("media_type").as_deref() != Some("subtitle"))
            .and_then(|picture| picture.string("color_transfer")))
    }

    /// Total duration of the media file in seconds; 0 when the container does not tell.
    pub async fn get_total_duration(&self, file_path: &str) -> Result<f64, FfprobeError> {
        let result = self.execute(&Probe::of(file_path).show_format()).await?;
        let format = result.format.ok_or_else(|| FfprobeError::NoFormat { input: file_path.to_string() })?;
        Ok(format.float("duration").map_or(0.0, f64::from))
    }
}

/// The timestamp of a packet of `stream_index` that a stream can be entered on, else NaN.
fn entry_point(packet: &Entry, stream_index: i32, time_base: Option<TimeBase>) -> f64 {
    let of_stream = packet.integer("stream_index") == Some(stream_index);
    // A packet that tells nothing about itself is taken for one that can be entered on.
    let keyframe = packet.string("flags").is_none_or(|flags| flags.contains('K'));
    if of_stream && keyframe { timestamp_of(packet, time_base) } else { f64::NAN }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_media;
    use serde_json::json;
    use std::sync::Mutex;

    /// Answers every probe with the same output (or fails) and remembers what was asked.
    #[derive(Debug)]
    struct Canned {
        answer: Option<String>,
        asked: Mutex<Vec<(Probe, Option<Duration>)>>,
    }

    impl Canned {
        fn answering(answer: Value) -> Arc<Self> {
            Arc::new(Self { answer: Some(answer.to_string()), asked: Mutex::new(Vec::new()) })
        }

        fn failing() -> Arc<Self> {
            Arc::new(Self { answer: None, asked: Mutex::new(Vec::new()) })
        }

        fn asked(&self) -> Vec<(Probe, Option<Duration>)> {
            self.asked.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl ProbeRunner for Canned {
        async fn run(&self, probe: &Probe, limit: Option<Duration>) -> Result<String, FfprobeError> {
            self.asked.lock().unwrap().push((probe.clone(), limit));
            self.answer.clone().ok_or_else(|| FfprobeError::Failed {
                input: probe.input().to_string(),
                status: "boom".to_string(),
                stderr: String::new(),
            })
        }
    }

    fn settings() -> TranscoderSettings {
        TranscoderSettings::with_tmp_dir(std::env::temp_dir())
    }

    fn service(runner: &Arc<Canned>) -> FfprobeService {
        FfprobeService::with_runner(runner.clone(), &settings())
    }

    /// A packet as the seconds ffprobe prints, without ticks.
    fn packet_of(stream_index: i32, pts_time: f32, duration_time: f32) -> Value {
        json!({"stream_index": stream_index, "pts_time": pts_time.to_string(), "duration_time": duration_time.to_string()})
    }

    fn packet(flags: Option<&str>, pts_time: Option<f32>) -> Value {
        let mut fields = serde_json::Map::new();
        if let Some(flags) = flags {
            fields.insert("flags".to_string(), json!(flags));
        }
        if let Some(pts_time) = pts_time {
            fields.insert("pts_time".to_string(), json!(pts_time.to_string()));
        }
        Value::Object(fields)
    }

    fn arguments(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[tokio::test]
    async fn the_stream_ends_come_from_one_probe_that_deselects_nothing() {
        let (video, audio_early, audio_last, other_audio) =
            (packet_of(0, 99.0, 0.5), packet_of(1, 97.0, 0.5), packet_of(1, 98.0, 0.5), packet_of(2, 95.0, 0.25));
        let runner = Canned::answering(json!({"packets": [audio_last, video, audio_early, other_audio]}));

        let ends = service(&runner).get_stream_ends("/test/video.mkv", 100.0).await;

        assert_eq!(BTreeMap::from([(0, 99.5), (1, 98.5), (2, 95.25)]), ends);
        let asked = runner.asked();
        // One probe, with a time limit.
        assert_eq!(1, asked.len());
        assert_eq!(Some(Duration::from_millis(30_000)), asked[0].1);
        assert_eq!(Some("70.000%+90"), asked[0].0.intervals());
        // ffprobe discards a deselected stream, and without the video stream a Matroska file
        // cannot be seeked in: the probe would read the whole file.
        assert_eq!(None, asked[0].0.selected_streams());
        assert_eq!(
            arguments(&[
                "-loglevel",
                "level+error",
                "-show_entries",
                "packet=stream_index,pts,pts_time,duration,duration_time:stream=index,time_base",
                "-read_intervals",
                "70.000%+90",
                "-show_private_data",
                "-print_format",
                "json",
                "-i",
                "/test/video.mkv",
            ]),
            asked[0].0.arguments()
        );
    }

    #[tokio::test]
    async fn a_failing_end_probe_costs_only_the_trim() {
        let runner = Canned::failing();

        assert_eq!(BTreeMap::new(), service(&runner).get_stream_ends("/test/video.mkv", 100.0).await);
    }

    #[tokio::test]
    async fn the_packet_lookup_halfway_a_file_reads_every_stream_and_picks_its_own() {
        let video = packet_of(0, 50.0, 0.04);
        let too_early = packet_of(3, 49.9, 0.03);
        let wanted = packet_of(3, 50.01, 0.03);
        let later = packet_of(3, 50.04, 0.03);
        let other_audio = packet_of(2, 50.0, 0.03);
        let runner = Canned::answering(json!({"packets": [too_early, video, other_audio, later, wanted]}));

        let found = service(&runner).first_packet_at_or_after("/test/video.mkv", 3, 50.0).await.unwrap();

        assert!((f64::from(50.01_f32) - found).abs() <= 1e-9, "{found}");
        let asked = runner.asked();
        assert_eq!(1, asked.len());
        assert_eq!(None, asked[0].0.selected_streams());
        assert!(asked[0].1.is_some(), "a probe that seeks has a time limit");
        assert_eq!(
            arguments(&[
                "-loglevel",
                "level+error",
                "-show_entries",
                "packet=stream_index,pts,pts_time,flags:stream=index,time_base",
                "-read_intervals",
                "49.500000%54.000000",
                "-show_private_data",
                "-print_format",
                "json",
                "-i",
                "/test/video.mkv",
            ]),
            asked[0].0.arguments()
        );
    }

    #[tokio::test]
    async fn the_first_packet_of_a_stream_needs_no_seek_and_may_select_it() {
        let runner = Canned::answering(json!({"packets": [packet_of(3, 0.012, 0.03), packet_of(3, 0.044, 0.03)]}));

        let found = service(&runner).first_packet_at_or_after("/test/video.mkv", 3, -1.0).await.unwrap();

        assert!((f64::from(0.012_f32) - found).abs() <= 1e-9, "{found}");
        let asked = runner.asked();
        assert_eq!(1, asked.len());
        assert_eq!(Some("3"), asked[0].0.selected_streams());
        assert_eq!(None, asked[0].1, "a read from the start is not a probe that seeks");
        assert_eq!(
            arguments(&[
                "-loglevel",
                "level+error",
                "-select_streams",
                "3",
                "-show_entries",
                "packet=stream_index,pts,pts_time,flags:stream=index,time_base",
                "-read_intervals",
                "%+#8",
                "-show_private_data",
                "-print_format",
                "json",
                "-i",
                "/test/video.mkv",
            ]),
            asked[0].0.arguments()
        );
    }

    async fn keyframes_of(packets: Vec<Value>) -> Vec<f64> {
        let runner = Canned::answering(json!({"packets": packets}));
        let keyframes = service(&runner).get_keyframes("/test/video.mkv").await.unwrap();
        let asked = runner.asked();
        // A file that is not there has no cues: the scan alone, from the start and so without a limit.
        assert_eq!(1, asked.len());
        assert_eq!(None, asked[0].1);
        assert_eq!(
            arguments(&[
                "-loglevel",
                "level+error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "packet=pts,pts_time,duration,duration_time,flags:stream=index,time_base",
                "-show_private_data",
                "-print_format",
                "json",
                "-i",
                "/test/video.mkv",
            ]),
            asked[0].0.arguments()
        );
        keyframes
    }

    #[tokio::test]
    async fn get_keyframes_filters_non_keyframe_packets() {
        let result = keyframes_of(vec![packet(Some("K_"), Some(0.0)), packet(Some("__"), Some(1.0))]).await;

        assert_eq!(vec![0.0], result);
    }

    #[tokio::test]
    async fn get_keyframes_enforces_two_second_gap() {
        // Three keyframes: 0s, 1s (too close), 3s (ok)
        let result =
            keyframes_of(vec![packet(Some("K_"), Some(0.0)), packet(Some("K_"), Some(1.0)), packet(Some("K_"), Some(3.0))])
                .await;

        assert_eq!(vec![0.0, 3.0], result);
    }

    #[tokio::test]
    async fn get_keyframes_exactly_two_seconds_apart_is_included() {
        let result = keyframes_of(vec![packet(Some("K_"), Some(0.0)), packet(Some("K_"), Some(2.0))]).await;

        assert_eq!(2, result.len());
        assert_eq!(2.0, result[1]);
    }

    #[tokio::test]
    async fn get_keyframes_skips_packets_with_null_flags() {
        let result = keyframes_of(vec![packet(None, Some(0.0)), packet(Some("K_"), Some(5.0))]).await;

        assert_eq!(vec![5.0], result);
    }

    #[tokio::test]
    async fn get_keyframes_skips_packets_with_null_pts_time() {
        let result = keyframes_of(vec![packet(Some("K_"), None), packet(Some("K_"), Some(3.0))]).await;

        assert_eq!(vec![3.0], result);
    }

    #[tokio::test]
    async fn get_keyframes_returns_empty_list_when_no_packets() {
        assert!(keyframes_of(vec![]).await.is_empty());
    }

    #[tokio::test]
    async fn get_total_duration_returns_format_duration() {
        let runner = Canned::answering(json!({"format": {"duration": "3723.5"}}));

        let result = service(&runner).get_total_duration("/test/video.mkv").await.unwrap();

        assert!((3723.5 - result).abs() <= 0.001);
        assert_eq!(
            arguments(&[
                "-loglevel",
                "level+error",
                "-show_format",
                "-show_private_data",
                "-print_format",
                "json",
                "-i",
                "/test/video.mkv"
            ]),
            runner.asked()[0].0.arguments()
        );
    }

    #[tokio::test]
    async fn get_total_duration_returns_zero_when_null_duration() {
        let runner = Canned::answering(json!({"format": {}}));

        assert_eq!(0.0, service(&runner).get_total_duration("/test/video.mkv").await.unwrap());
    }

    #[tokio::test]
    async fn a_probe_without_a_format_or_that_fails_is_an_error_where_the_answer_is_needed() {
        let nothing = Canned::answering(json!({}));
        assert!(matches!(
            service(&nothing).get_total_duration("/test/video.mkv").await,
            Err(FfprobeError::NoFormat { .. })
        ));
        let failing = Canned::failing();
        assert!(service(&failing).get_keyframes("/test/video.mkv").await.is_err());
        assert!(service(&failing).first_packet_at_or_after("/test/video.mkv", 1, 5.0).await.is_err());
        assert!(service(&failing).first_packet_of("/tmp/seg.ts").await.is_err());
        assert!(service(&failing).get_source_timing("/test/video.mkv").await.is_err());
        assert!(service(&failing).get_color_transfer("/test/video.mkv").await.is_err());
    }

    #[tokio::test]
    async fn every_probe_option_has_its_place() {
        let probe = Probe::of("/in")
            .format("mpegts")
            .read_intervals("%+#1")
            .count_frames()
            .show_streams()
            .show_entries("stream=index")
            .show_format()
            .select_streams("a");
        assert_eq!(
            arguments(&[
                "-loglevel",
                "level+error",
                "-select_streams",
                "a",
                "-show_format",
                "-show_entries",
                "stream=index",
                "-show_streams",
                "-count_frames",
                "-read_intervals",
                "%+#1",
                "-show_private_data",
                "-print_format",
                "json",
                "-f",
                "mpegts",
                "-i",
                "/in",
            ]),
            probe.arguments()
        );

        let runner = Canned::answering(json!({"streams": [{"index": 0, "color_transfer": "unknown"}], "frames": [{"color_transfer": "smpte2084"}]}));
        assert_eq!(Some("smpte2084".to_string()), service(&runner).get_color_transfer("/in").await.unwrap());
        let asked = &runner.asked()[0].0;
        assert_eq!((Some("v:0"), Some("%+#1")), (asked.selected_streams(), asked.intervals()));
        assert_eq!(Some("stream=index,color_transfer:frame=color_transfer"), asked.entries());

        let runner = Canned::answering(json!({"packets": [{"pts": 90000, "pts_time": "1.000000"}], "streams": [{"index": 0, "time_base": "1/90000"}]}));
        assert_eq!(1.0, service(&runner).first_packet_of("/tmp/seg.ts").await.unwrap());
        let asked = &runner.asked()[0];
        assert_eq!((None, Some("%+#1"), None), (asked.0.selected_streams(), asked.0.intervals(), asked.1));
        assert_eq!(Some("packet=pts,pts_time:stream=index,time_base"), asked.0.entries());
    }

    #[tokio::test]
    async fn the_source_timing_names_where_everything_starts() {
        let runner = Canned::answering(json!({
            "streams": [
                {"index": 0, "codec_type": "video", "start_pts": 0, "start_time": "0.000000", "time_base": "1/1000"},
                {"index": 1, "codec_type": "audio", "start_pts": 7, "start_time": "0.007000", "time_base": "1/1000"},
                {"index": 2, "codec_type": "audio"},
                {"index": 3, "codec_type": "subtitle", "start_time": "1.5"}
            ],
            "format": {"format_name": "matroska,webm", "start_time": "0.000000"}
        }));

        let timing = service(&runner).get_source_timing("/test/video.mkv").await.unwrap();

        assert_eq!(Some("matroska,webm"), timing.format_name.as_deref());
        assert_eq!(BTreeMap::from([(0, 0.0), (1, 0.007), (3, 1.5)]), timing.stream_starts);
        assert_eq!(0.0, timing.video_start);
        assert_eq!(2, timing.audio_starts.len());
        assert_eq!(0.007, timing.audio_starts[0]);
        assert!(timing.audio_starts[1].is_nan());
        assert!(timing.stream_start(2).is_nan());
        assert!(timing.starts_at_zero() && timing.is_seekable_container());
        assert_eq!(
            arguments(&[
                "-loglevel",
                "level+error",
                "-show_format",
                "-show_streams",
                "-show_private_data",
                "-print_format",
                "json",
                "-i",
                "/test/video.mkv"
            ]),
            runner.asked()[0].0.arguments()
        );
    }

    #[test]
    fn timestamps_come_from_the_ticks_when_they_are_there() {
        let millis = Some(TimeBase { num: 1, den: 1000 });
        // One hour and 41.708 ms: the printed seconds in single precision are off by more than a tick.
        assert_eq!(3600.042, exact_seconds(Some(3_600_042), Some(3600.042), millis));
        assert_eq!(f64::from(3600.042_f32), exact_seconds(None, Some(3600.042), millis));
        assert_eq!(f64::from(3600.042_f32), exact_seconds(Some(3_600_042), Some(3600.042), None));
        assert!(exact_seconds(None, None, millis).is_nan());
        // Rounded to the microsecond, half up.
        assert_eq!(0.041708, exact_seconds(Some(1001), None, Some(TimeBase { num: 1, den: 24000 })));
        assert_eq!(0.000001, exact_seconds(Some(1), None, Some(TimeBase { num: 1, den: 2_000_000 })));
        assert_eq!(-0.0, exact_seconds(Some(-1), None, Some(TimeBase { num: 1, den: 2_000_000 })));

        assert_eq!(Some(TimeBase { num: 1, den: 90000 }), parse_time_base(Some("1/90000")));
        assert_eq!(Some(TimeBase { num: 1001, den: 24000 }), parse_time_base(Some(" 1001 / 24000 ")));
        for bad in [None, Some("1000"), Some("/1000"), Some("0/1"), Some("1/0"), Some("-1/5"), Some("a/b"), Some("1/2/3")] {
            assert_eq!(None, parse_time_base(bad), "{bad:?}");
        }
    }

    // ---- The probes that seek into a file: what they answer on a real file with several audio
    // ---- streams, and that one that does not come back is stopped.

    fn no_ffmpeg() -> bool {
        if !test_media::ffmpeg_installed() {
            eprintln!("skipped: ffmpeg not installed");
        }
        !test_media::ffmpeg_installed()
    }

    fn real_service() -> FfprobeService {
        FfprobeService::new(&test_media::ffmpeg(), &settings())
    }

    /// Video of 20 s, a first audio stream that runs as long and a second one that stops at 12 s.
    async fn two_audio_streams(dir: &Path) -> String {
        let source = dir.join("two-audio.mkv");
        test_media::run_ffmpeg(
            &test_media::ffmpeg(),
            &[
                test_media::lavfi_for("testsrc2=s=320x180:r=25", 20_000),
                test_media::lavfi_for("sine=f=440", 20_000),
                test_media::lavfi_for("sine=f=880", 12_000),
            ],
            &["-map", "0", "-map", "1", "-map", "2", "-c:v", "libx264", "-preset", "ultrafast", "-g", "50", "-c:a", "ac3"],
            &source,
        )
        .await;
        source.to_string_lossy().into_owned()
    }

    fn assert_near(expected: f64, actual: Option<&f64>, delta: f64) {
        let actual = *actual.expect("the stream has an end");
        assert!((expected - actual).abs() <= delta, "expected {expected}, got {actual}");
    }

    #[tokio::test]
    async fn measures_the_end_of_every_stream_in_one_probe() {
        if no_ffmpeg() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let source = two_audio_streams(dir.path()).await;

        // Asked for the way the playlist code does: the last 30 seconds of the file.
        let ends = real_service().get_stream_ends(&source, 20.0).await;

        assert_near(20.0, ends.get(&0), 0.05);
        assert_near(20.0, ends.get(&1), 0.05);
        assert_near(12.0, ends.get(&2), 0.05);
    }

    /// The seek lands on the keyframe before the window, here ten seconds before it.
    #[tokio::test]
    async fn measures_the_real_end_also_when_the_keyframes_are_far_apart() {
        if no_ffmpeg() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("far-apart.mkv");
        test_media::run_ffmpeg(
            &test_media::ffmpeg(),
            &[test_media::lavfi_for("testsrc2=s=320x180:r=25", 60_000), test_media::lavfi_for("sine=f=440", 60_000)],
            &["-c:v", "libx264", "-preset", "ultrafast", "-g", "500", "-sc_threshold", "0", "-c:a", "ac3"],
            &source,
        )
        .await;

        let ends = real_service().get_stream_ends(&source.to_string_lossy(), 60.0).await;

        assert_near(60.0, ends.get(&1), 0.05);
    }

    #[tokio::test]
    async fn a_stream_that_ended_before_the_window_is_simply_absent() {
        if no_ffmpeg() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let source = two_audio_streams(dir.path()).await;

        // A container duration that puts the window at 15 s: the second audio stream stopped at 12.
        let ends = real_service().get_stream_ends(&source, 45.0).await;

        assert_near(20.0, ends.get(&1), 0.05);
        assert!(!ends.contains_key(&2), "stream 2 ended at 12 s, got {ends:?}");
    }

    #[tokio::test]
    async fn finds_halfway_the_same_packet_as_a_read_from_the_start() {
        if no_ffmpeg() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let source = two_audio_streams(dir.path()).await;
        let service = real_service();

        for stream in [1, 2] {
            for position in [3.0, 7.013, 11.5] {
                let expected = first_packet_by_reading_everything(&source, stream, position).await;
                let found = service.first_packet_at_or_after(&source, stream, position).await.unwrap();
                assert!((expected - found).abs() <= 1e-6, "stream {stream} at {position}: expected {expected}, got {found}");
            }
        }
        // Past the end of the short stream there is no packet left.
        assert!(service.first_packet_at_or_after(&source, 2, 15.0).await.unwrap().is_nan());
    }

    /// The reference: every packet of the stream from the first byte on, no seek involved.
    async fn first_packet_by_reading_everything(source: &str, stream: i32, at_or_after: f64) -> f64 {
        let probe = Probe::of(source)
            .show_entries("packet=pts,pts_time:stream=index,time_base")
            .select_streams(stream.to_string());
        let result = probe_with(&test_media::ffmpeg(), &probe).await.unwrap();
        assert!(!result.has_no_streams());
        result.packet_times().into_iter().filter(|pts| *pts >= at_or_after - 1e-7).fold(f64::NAN, f64::min)
    }

    /// The script is written by a shell and not by this process: a file this process holds open
    /// for writing is inherited by whatever another test forks at that moment, and running the
    /// script while such a child still lives fails with "text file busy".
    fn write_script(script: &Path, content: &str) {
        use std::io::Write;
        let mut writer = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("umask 077 && cat > \"$0\" && chmod 700 \"$0\"")
            .arg(script)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        writer.stdin.take().unwrap().write_all(content.as_bytes()).unwrap();
        assert!(writer.wait().unwrap().success());
    }

    async fn await_pid(pid_file: &Path) -> i64 {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let text = std::fs::read_to_string(pid_file).unwrap_or_default();
            if !text.trim().is_empty() {
                return text.trim().parse().unwrap();
            }
            assert!(tokio::time::Instant::now() < deadline, "the stand-in never wrote its pid");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn await_gone(pid: i64) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while Path::new(&format!("/proc/{pid}")).exists() {
            assert!(tokio::time::Instant::now() < deadline, "process {pid} was not stopped");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn a_probe_that_does_not_come_back_is_stopped() {
        let sleep = Path::new("/usr/bin/sleep");
        if !sleep.exists() || !Path::new("/bin/sh").exists() {
            eprintln!("skipped: no sleep or no shell");
            return;
        }
        // An "ffprobe" that hangs the way a full read of a 70 GB file does.
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        write_script(
            &dir.path().join("ffprobe"),
            &format!("#!/bin/sh\necho $$ > '{}'\nexec {} 120\n", pid_file.display(), sleep.display()),
        );
        let settings = TranscoderSettings { seek_probe_timeout: Duration::from_millis(500), ..settings() };
        let service = FfprobeService::new(&Ffmpeg::new(dir.path()), &settings);

        // The end of a stream is an optimisation: without it the playlist is just not trimmed.
        let ends = tokio::time::timeout(Duration::from_secs(20), service.get_stream_ends("/media/film.mkv", 7200.0))
            .await
            .expect("the probe is given up on");
        assert_eq!(BTreeMap::new(), ends);
        await_gone(await_pid(&pid_file).await).await;

        // Where a pass begins is not: that has to fail, not guess.
        std::fs::remove_file(&pid_file).unwrap();
        let first =
            tokio::time::timeout(Duration::from_secs(20), service.first_packet_at_or_after("/media/film.mkv", 2, 3600.0))
                .await
                .expect("the probe is given up on");
        match first {
            Err(FfprobeError::TimedOut { input, millis }) => assert_eq!(("/media/film.mkv", 500), (input.as_str(), millis)),
            other => panic!("expected a probe that ran out of time, got {other:?}"),
        }
        await_gone(await_pid(&pid_file).await).await;
    }

    // ---- The grid a Matroska file's own index gives, against the one a scan of every video
    // ---- packet gives: on the real ffprobe and mkvextract, because what is tested is that
    // ---- they agree.

    const MKVEXTRACT: &str = "/usr/bin/mkvextract";

    fn no_cue_tools() -> bool {
        if no_ffmpeg() {
            return true;
        }
        if !Path::new(MKVEXTRACT).exists() {
            eprintln!("skipped: mkvextract not installed");
            return true;
        }
        false
    }

    /// Video of `seconds` with a keyframe every `gop` frames at 25 fps; the audio comes first when asked.
    async fn film(dir: &Path, name: &str, seconds: i64, gop: i32, audio_first: bool) -> String {
        let source = dir.join(name);
        let gop = gop.to_string();
        test_media::run_ffmpeg(
            &test_media::ffmpeg(),
            &[
                test_media::lavfi_for("testsrc2=s=320x180:r=25", seconds * 1000),
                test_media::lavfi_for("sine=f=440", seconds * 1000),
            ],
            &[
                "-map",
                if audio_first { "1" } else { "0" },
                "-map",
                if audio_first { "0" } else { "1" },
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-bf",
                "2",
                "-g",
                &gop,
                "-keyint_min",
                &gop,
                "-sc_threshold",
                "0",
                "-c:a",
                "ac3",
            ],
            &source,
        )
        .await;
        source.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn the_cues_give_the_grid_of_the_scan() {
        if no_cue_tools() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let film = film(dir.path(), "film.mkv", 60, 25, false).await;
        let service = real_service();

        let from_cues =
            service.cue_video_timing(&film).await.unwrap().expect("a file FFmpeg wrote has a cue for every keyframe");

        assert_eq!(service.scan_video_timing(&film).await.unwrap(), from_cues);
        assert_eq!(from_cues, service.get_video_timing(&film).await.unwrap());
        assert!(from_cues.cut_candidates.len() >= 29, "a cut every two seconds: {:?}", from_cues.cut_candidates);
    }

    #[tokio::test]
    async fn the_video_need_not_be_the_first_track() {
        if no_cue_tools() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let film = film(dir.path(), "audio-first.mkv", 30, 25, true).await;
        let service = real_service();

        assert_eq!(Some(service.scan_video_timing(&film).await.unwrap()), service.cue_video_timing(&film).await.unwrap());
    }

    #[tokio::test]
    async fn cues_that_are_far_apart_mean_the_scan() {
        if no_cue_tools() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // A keyframe every 20 s: cut on those, a viewer who seeks waits for 20 s of video.
        let film = film(dir.path(), "long-gop.mkv", 60, 500, false).await;
        let service = real_service();

        assert_eq!(None, service.cue_video_timing(&film).await.unwrap());
        assert_eq!(service.scan_video_timing(&film).await.unwrap(), service.get_video_timing(&film).await.unwrap());
    }

    #[tokio::test]
    async fn a_file_that_is_not_matroska_is_scanned() {
        if no_cue_tools() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let film = film(dir.path(), "film.mp4", 10, 25, false).await;

        assert!(!matroska_cues::is_local_matroska(Some(&film)));
        assert_eq!(None, real_service().cue_video_timing(&film).await.unwrap());
        assert!(!matroska_cues::is_local_matroska(Some("https://node/mediaFile/1/download?token=x")));
        assert!(!matroska_cues::is_local_matroska(Some(&dir.path().join("gone.mkv").to_string_lossy())));
    }

    #[tokio::test]
    async fn without_mkvextract_every_file_is_scanned() {
        if no_cue_tools() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let film = film(dir.path(), "film.mkv", 10, 25, false).await;
        let with = |mkvextract_path: String| {
            FfprobeService::new(&test_media::ffmpeg(), &TranscoderSettings { mkvextract_path, ..settings() })
        };
        let service = with(dir.path().join("no-mkvextract").to_string_lossy().into_owned());

        assert_eq!(None, service.cue_video_timing(&film).await.unwrap());
        assert_eq!(service.scan_video_timing(&film).await.unwrap(), service.get_video_timing(&film).await.unwrap());
        assert_eq!(None, with(String::new()).cue_video_timing(&film).await.unwrap());
    }

    #[test]
    fn reads_the_cue_times_mkvextract_writes() {
        let cues = matroska_cues::parse([
            "timestamp=00:00:00.000000000 duration=- cluster_position=7560 relative_position=-",
            "timestamp=00:20:08.600000000 duration=- cluster_position=726912229 relative_position=-",
            "timestamp=00:00:00.480000000 duration=- cluster_position=68109 relative_position=-",
            "timestamp=00:00:00.480000000 duration=- cluster_position=68109 relative_position=3",
            "timestamp=01:00:00.041708333 duration=- cluster_position=1 relative_position=-",
            "something else",
        ]);

        assert_eq!(vec![0, 480_000, 1_208_600_000, 3_600_041_708], cues);
        assert_eq!(1_208_120_000, matroska_cues::longest_gap(&[0, 480_000, 1_208_600_000]));
        assert_eq!(0, matroska_cues::longest_gap(&[5]));
    }

    /// What the real ffprobe is started with is what it understands, and its answer is read.
    #[tokio::test]
    async fn the_real_ffprobe_answers_every_question() {
        if no_ffmpeg() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let source = test_media::source(&test_media::ffmpeg(), dir.path(), 6.0, 4.0, "src.mkv").await;
        let source = source.to_string_lossy().into_owned();
        let service = real_service();

        assert!((6.0 - service.get_total_duration(&source).await.unwrap()).abs() < 0.05);
        assert_eq!(vec![0.0, 2.0, 4.0], service.get_keyframes(&source).await.unwrap());
        let timing = service.get_source_timing(&source).await.unwrap();
        assert!(timing.starts_at_zero() && timing.is_seekable_container(), "{timing:?}");
        assert_eq!(1, timing.audio_starts.len());
        // The file begins with an AC-3 packet that starts a little before zero.
        assert_eq!(-0.006, service.first_packet_of(&source).await.unwrap());
        assert_eq!(-0.006, service.first_packet_at_or_after(&source, 1, -1.0).await.unwrap());
        assert_eq!(0.0, service.first_packet_at_or_after(&source, 0, -1.0).await.unwrap());
        assert_eq!(None, service.get_color_transfer(&source).await.unwrap().filter(|transfer| transfer == "smpte2084"));
        assert!(service.get_total_duration(&dir.path().join("gone.mkv").to_string_lossy()).await.is_err());
    }
}
