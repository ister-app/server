//! What the tests of the transcode service, and of what is built on it, start from: a service
//! on the real FFmpeg, and stand-ins for FFmpeg, ffprobe and the keyframe grid store.

// Which of these a build uses depends on the tests that exist; none is to be dropped for not
// being called yet.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ister_core::ffmpeg::{BackgroundFfmpeg, Ffmpeg};
use uuid::Uuid;

use super::{FfmpegRun, FfmpegRunner, GridStore, HlsTranscodeService, Probes, ProcessFfmpeg};
use crate::ffprobe::{FfprobeError, FfprobeService, SourceTiming, VideoTiming};
use crate::settings::TranscoderSettings;

/// The settings of the tests that run the real FFmpeg.
pub(crate) fn real_settings(tmp_dir: &Path) -> TranscoderSettings {
    let mut settings = TranscoderSettings::with_tmp_dir(tmp_dir);
    settings.segment_timeout = Duration::from_millis(60_000);
    settings.hwaccel = "none".to_string();
    settings.max_concurrent_files = 2;
    settings.max_concurrent_passes = 4;
    settings.max_background_files = 10;
    settings.max_background_passes = 4;
    settings.pass_timeout_multiplier = 4.0;
    settings.pass_timeout_min = Duration::from_secs(120);
    settings.pass_stall_timeout = Duration::from_secs(60);
    settings.cache_retention = Duration::from_secs(2 * 3600);
    settings
}

/// A transcode service on the real FFmpeg, with `tmp_dir` as its tmp root. There is no nice
/// wrapper: every pass runs the real ffmpeg.
pub(crate) fn service(ffmpeg: &Arc<Ffmpeg>, tmp_dir: &Path) -> Arc<HlsTranscodeService> {
    service_with(ffmpeg, real_settings(tmp_dir))
}

/// As [`service`], on settings of the caller's (start from [`real_settings`]).
pub(crate) fn service_with(ffmpeg: &Arc<Ffmpeg>, settings: TranscoderSettings) -> Arc<HlsTranscodeService> {
    let background = BackgroundFfmpeg::set_up(ffmpeg.dir(), &settings.tmp_dir, "/usr/bin/nice", 0);
    let probes = FfprobeService::new(ffmpeg, &settings);
    HlsTranscodeService::new(Arc::new(ProcessFfmpeg::new(ffmpeg.clone(), background)), Arc::new(probes), settings)
}

/// Ends the passes of a service: they must not outlive a test and write into a directory that is
/// being deleted. Passes that are running get twenty seconds to end by themselves.
pub(crate) async fn stop_copy_passes(service: &HlsTranscodeService) {
    service.shut_down(Duration::from_secs(20)).await;
}

/// How the next FFmpeg a [`FakeFfmpeg`] starts behaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FakeRun {
    /// It has ended already, with exit code 0.
    Completed,
    /// It runs until it is stopped.
    NeverCompletes,
    /// It has ended already, but whoever waits first is kept waiting.
    TimesOutOnce,
    /// It has ended already, and failed.
    Fails(String),
}

/// An FFmpeg that runs nothing and remembers what it was asked.
pub(crate) struct FakeFfmpeg {
    pub(crate) major_version: i32,
    pub(crate) filters: Vec<String>,
    /// Every run that was started: whether it was background work, and its arguments.
    pub(crate) started: Mutex<Vec<(bool, Vec<String>)>>,
    pub(crate) behaviour: Mutex<FakeRun>,
    /// Called with the arguments of every run as it starts.
    pub(crate) on_start: Mutex<Option<Box<dyn FnMut(&[String]) + Send>>>,
    /// How often a wait on a [`FakeRun::TimesOutOnce`] run was left hanging.
    pub(crate) timeouts: Arc<AtomicUsize>,
}

impl FakeFfmpeg {
    /// An FFmpeg of an unknown, old version whose runs have ended at once.
    pub(crate) fn new() -> Self {
        Self {
            major_version: 0,
            filters: Vec::new(),
            started: Mutex::default(),
            behaviour: Mutex::new(FakeRun::Completed),
            on_start: Mutex::default(),
            timeouts: Arc::default(),
        }
    }

    pub(crate) fn behaves(&self, behaviour: FakeRun) {
        *self.behaviour.lock().unwrap() = behaviour;
    }

    /// How many runs were started.
    pub(crate) fn runs(&self) -> usize {
        self.started.lock().unwrap().len()
    }

    /// The arguments of the output of the one run that was started: everything behind `-y`.
    pub(crate) fn output_arguments(&self) -> Vec<String> {
        let arguments = self.arguments();
        let overwrite = arguments.iter().position(|argument| argument == "-y").expect("-y before the output");
        arguments[overwrite + 1..].to_vec()
    }

    /// All arguments of the one run that was started.
    pub(crate) fn arguments(&self) -> Vec<String> {
        let started = self.started.lock().unwrap();
        assert_eq!(1, started.len(), "expected exactly one FFmpeg run, got {started:?}");
        started[0].1.clone()
    }
}

impl FfmpegRunner for FakeFfmpeg {
    fn major_version(&self) -> i32 {
        self.major_version
    }

    fn has_filter(&self, name: &str) -> bool {
        self.filters.iter().any(|filter| filter == name)
    }

    fn start(&self, background: bool, arguments: &[String]) -> io::Result<Box<dyn FfmpegRun>> {
        self.started.lock().unwrap().push((background, arguments.to_vec()));
        if let Some(on_start) = self.on_start.lock().unwrap().as_mut() {
            on_start(arguments);
        }
        Ok(Box::new(FakeProcess {
            behaviour: self.behaviour.lock().unwrap().clone(),
            waits: 0,
            stopped: false,
            timeouts: self.timeouts.clone(),
        }))
    }
}

struct FakeProcess {
    behaviour: FakeRun,
    waits: usize,
    stopped: bool,
    timeouts: Arc<AtomicUsize>,
}

#[async_trait]
impl FfmpegRun for FakeProcess {
    async fn wait(&mut self) -> Result<(), String> {
        self.waits += 1;
        match &self.behaviour {
            FakeRun::Completed => Ok(()),
            FakeRun::Fails(said) => Err(said.clone()),
            FakeRun::NeverCompletes if self.stopped => Err("stopped".to_string()),
            FakeRun::NeverCompletes => std::future::pending().await,
            FakeRun::TimesOutOnce if self.waits == 1 => {
                self.timeouts.fetch_add(1, Ordering::SeqCst);
                std::future::pending().await
            }
            FakeRun::TimesOutOnce => Ok(()),
        }
    }

    async fn stop(&mut self) {
        self.stopped = true;
    }

    async fn kill(&mut self) {
        self.stopped = true;
    }
}

/// An ffprobe that answers what a test told it, and counts what it was asked.
///
/// What it was not told: a duration of 0, no colours, no stream ends, and an error for the
/// timing of a video or of a source.
#[derive(Default)]
pub(crate) struct FakeProbes {
    pub(crate) video_timings: Mutex<HashMap<String, VideoTiming>>,
    pub(crate) scanned_timings: Mutex<HashMap<String, VideoTiming>>,
    pub(crate) source_timings: Mutex<HashMap<String, SourceTiming>>,
    pub(crate) durations: Mutex<HashMap<String, f64>>,
    pub(crate) first_packets: Mutex<HashMap<String, f64>>,
    /// Every question, as `<method> <file>`.
    pub(crate) asked: Mutex<Vec<String>>,
}

impl FakeProbes {
    pub(crate) fn video_timing(&self, file_path: &str, timing: VideoTiming) {
        self.video_timings.lock().unwrap().insert(file_path.to_string(), timing);
    }

    pub(crate) fn scanned_timing(&self, file_path: &str, timing: VideoTiming) {
        self.scanned_timings.lock().unwrap().insert(file_path.to_string(), timing);
    }

    pub(crate) fn source_timing(&self, file_path: &str, timing: SourceTiming) {
        self.source_timings.lock().unwrap().insert(file_path.to_string(), timing);
    }

    pub(crate) fn duration(&self, file_path: &str, seconds: f64) {
        self.durations.lock().unwrap().insert(file_path.to_string(), seconds);
    }

    /// How often `method` was asked about `file_path`.
    pub(crate) fn times_asked(&self, method: &str, file_path: &str) -> usize {
        let question = format!("{method} {file_path}");
        self.asked.lock().unwrap().iter().filter(|asked| **asked == question).count()
    }

    fn note(&self, method: &str, file_path: &str) {
        self.asked.lock().unwrap().push(format!("{method} {file_path}"));
    }

    fn untold(file_path: &str) -> FfprobeError {
        FfprobeError::NoFormat { input: file_path.to_string() }
    }
}

#[async_trait]
impl Probes for FakeProbes {
    async fn get_video_timing(&self, file_path: &str) -> Result<VideoTiming, FfprobeError> {
        self.note("get_video_timing", file_path);
        self.video_timings.lock().unwrap().get(file_path).cloned().ok_or_else(|| Self::untold(file_path))
    }

    async fn scan_video_timing(&self, file_path: &str) -> Result<VideoTiming, FfprobeError> {
        self.note("scan_video_timing", file_path);
        self.scanned_timings.lock().unwrap().get(file_path).cloned().ok_or_else(|| Self::untold(file_path))
    }

    async fn get_source_timing(&self, file_path: &str) -> Result<SourceTiming, FfprobeError> {
        self.note("get_source_timing", file_path);
        self.source_timings.lock().unwrap().get(file_path).cloned().ok_or_else(|| Self::untold(file_path))
    }

    async fn get_stream_ends(&self, file_path: &str, _total_duration: f64) -> BTreeMap<i32, f64> {
        self.note("get_stream_ends", file_path);
        BTreeMap::new()
    }

    async fn first_packet_at_or_after(&self, file_path: &str, _stream_index: i32, _at_or_after: f64) -> Result<f64, FfprobeError> {
        self.note("first_packet_at_or_after", file_path);
        Ok(self.first_packets.lock().unwrap().get(file_path).copied().unwrap_or(0.0))
    }

    async fn first_packet_of(&self, segment_file: &str) -> Result<f64, FfprobeError> {
        self.note("first_packet_of", segment_file);
        Ok(self.first_packets.lock().unwrap().get(segment_file).copied().unwrap_or(f64::NAN))
    }

    async fn get_color_transfer(&self, file_path: &str) -> Result<Option<String>, FfprobeError> {
        self.note("get_color_transfer", file_path);
        Ok(None)
    }

    async fn get_total_duration(&self, file_path: &str) -> Result<f64, FfprobeError> {
        self.note("get_total_duration", file_path);
        Ok(self.durations.lock().unwrap().get(file_path).copied().unwrap_or(0.0))
    }
}

/// A keyframe grid store in memory that remembers what was loaded and saved.
#[derive(Default)]
pub(crate) struct FakeGridStore {
    pub(crate) stored: Mutex<HashMap<(Uuid, i64), VideoTiming>>,
    pub(crate) loads: Mutex<Vec<(Uuid, i64)>>,
    pub(crate) saves: Mutex<Vec<(Uuid, i64, VideoTiming)>>,
}

#[async_trait]
impl GridStore for FakeGridStore {
    async fn load(&self, media_file_id: Uuid, file_size: i64) -> Option<VideoTiming> {
        self.loads.lock().unwrap().push((media_file_id, file_size));
        self.stored.lock().unwrap().get(&(media_file_id, file_size)).cloned()
    }

    async fn save(&self, media_file_id: Uuid, file_size: i64, timing: &VideoTiming) {
        self.saves.lock().unwrap().push((media_file_id, file_size, timing.clone()));
    }
}

/// Waits until `condition` holds, and panics when it does not within `timeout`.
pub(crate) async fn await_until(timeout: Duration, what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + timeout;
    while !condition() {
        assert!(tokio::time::Instant::now() < deadline, "not within {timeout:?}: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
