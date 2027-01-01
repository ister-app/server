//! Runs the real FFmpeg passes and verifies that the produced segments concatenate into a clean
//! MPEG-TS stream: an HLS client reads them back to back, and any packet flagged corrupt at a
//! segment boundary is a decode hiccup every few seconds of playback. Guards against the
//! unterminated final PES packet the segment muxer emits without `omit_video_pes_length=0`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use ister_core::ffmpeg::Ffmpeg;
use serde_json::Value;
use tempfile::TempDir;

use super::test_support::{service, stop_copy_passes};
use super::{HlsTranscodeService, PassRange};
use crate::{AudioQuality, StreamRole, VideoQuality, test_media};

struct Fixture {
    temp_dir: TempDir,
    ffmpeg: Arc<Ffmpeg>,
    service: Arc<HlsTranscodeService>,
}

/// The fixture, or `None` on a machine without ffmpeg.
fn set_up() -> Option<Fixture> {
    if !test_media::ffmpeg_installed() {
        eprintln!("skipped: ffmpeg not installed");
        return None;
    }
    let ffmpeg = Arc::new(test_media::ffmpeg());
    let temp_dir = tempfile::tempdir().unwrap();
    let service = service(&ffmpeg, temp_dir.path());
    Some(Fixture { temp_dir, ffmpeg, service })
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl Fixture {
    /// Source, segments and glued result share one directory.
    fn dir(&self) -> &Path {
        self.temp_dir.path()
    }

    /// 12 s of 2 s-GOP h264 with an AC-3 (MPEG-TS-native) audio track.
    async fn generate_source(&self) -> PathBuf {
        self.generate_source_of(12.0, 12.0, "src.mkv").await
    }

    async fn generate_source_of(&self, video_seconds: f64, audio_seconds: f64, name: &str) -> PathBuf {
        test_media::source(&self.ffmpeg, self.dir(), video_seconds, audio_seconds, name).await
    }

    async fn video(&self, src: &Path, quality: VideoQuality) {
        self.service.start_video_pass(&text(src), self.dir(), quality, false, PassRange::whole()).await.unwrap();
    }

    async fn copy_audio(&self, src: &Path) {
        self.service
            .start_audio_pass(&text(src), self.dir(), 1, AudioQuality::Copy, "ac3", false, PassRange::whole())
            .await
            .unwrap();
    }

    fn concatenate(&self, prefix: &str) -> PathBuf {
        test_media::concatenate(self.dir(), prefix).unwrap()
    }

    /// The flags and the decode time of every packet of a file, as ffprobe prints them.
    async fn packets_of(&self, ts_file: &Path) -> Vec<(Option<String>, Option<String>)> {
        let output = self
            .ffmpeg
            .ffprobe()
            .args(["-loglevel", "level+error", "-show_packets", "-print_format", "json", "-i"])
            .arg(ts_file)
            .stdin(Stdio::null())
            .output()
            .await
            .expect("ffprobe starts");
        assert!(output.status.success(), "ffprobe failed: {}", String::from_utf8_lossy(&output.stderr));
        let answer: Value = serde_json::from_slice(&output.stdout).expect("ffprobe answers in JSON");
        let field = |packet: &Value, name: &str| packet.get(name).and_then(Value::as_str).map(str::to_string);
        answer
            .get("packets")
            .and_then(Value::as_array)
            .map(|packets| packets.iter().map(|packet| (field(packet, "flags"), field(packet, "dts_time"))).collect())
            .unwrap_or_default()
    }

    async fn assert_no_corrupt_packets(&self, concatenated: &Path) {
        let packets = self.packets_of(concatenated).await;
        assert!(!packets.is_empty(), "expected packets in {}", concatenated.display());
        let corrupt: Vec<_> =
            packets.iter().filter(|(flags, _)| flags.as_deref().is_some_and(|flags| flags.contains('C'))).collect();
        assert!(
            corrupt.is_empty(),
            "{} corrupt-flagged packets at segment boundaries, first at dts_time={:?}",
            corrupt.len(),
            corrupt.first().and_then(|(_, dts_time)| dts_time.clone())
        );
    }

    fn has(&self, name: &str) -> bool {
        self.dir().join(name).exists()
    }

    /// How many segments with `prefix` the passes wrote.
    fn produced(&self, prefix: &str) -> usize {
        test_media::segments(self.dir(), prefix).unwrap().len()
    }

    /// Number of segments a playlist advertises for `role`.
    async fn advertised(&self, src: &Path, role: StreamRole) -> usize {
        self.service.grid_for(&text(src), role).await.unwrap().segment_count()
    }

    async fn tear_down(self) {
        stop_copy_passes(&self.service).await;
    }
}

#[tokio::test]
async fn copy_video_segments_concatenate_without_corrupt_packets() {
    let Some(f) = set_up() else { return };
    let src = f.generate_source().await;

    f.video(&src, VideoQuality::Copy).await;

    assert!(f.has("seg_video_copy_00001.ts"), "expected the copy pass to produce multiple segments");
    f.assert_no_corrupt_packets(&f.concatenate("seg_video_copy_")).await;
    f.tear_down().await;
}

#[tokio::test]
async fn copy_audio_segments_concatenate_without_corrupt_packets() {
    let Some(f) = set_up() else { return };
    let src = f.generate_source().await;

    // Stream index 1 is the AC-3 audio track; MPEG-TS-native, so the pass stream-copies it.
    f.copy_audio(&src).await;

    assert!(f.has("seg_audio_1_copy_00001.ts"), "expected the copy audio pass to produce multiple segments");
    f.assert_no_corrupt_packets(&f.concatenate("seg_audio_1_copy_")).await;
    f.tear_down().await;
}

#[tokio::test]
async fn audio_ending_before_the_video_is_not_advertised_past_its_own_end() {
    // Video runs to 12 s, audio stops at 9.3 s. The cut grid (0, 2, …, 10) comes from the video
    // keyframes, so the cut at 10 s lands past the end of the audio and FFmpeg writes nothing
    // for it — while a playlist that promised that segment anyway is a permanent 503 for the
    // client.
    let Some(f) = set_up() else { return };
    let src = f.generate_source_of(12.0, 9.3, "short-audio.mkv").await;

    f.copy_audio(&src).await;

    assert_eq!(
        f.produced("seg_audio_1_copy_"),
        f.advertised(&src, StreamRole::Audio(1)).await,
        "the playlist must advertise exactly the segments the pass wrote"
    );
    f.tear_down().await;
}

#[tokio::test]
async fn copy_video_is_not_advertised_past_where_the_stream_copy_ends() {
    let Some(f) = set_up() else { return };
    let src = f.generate_source().await;

    f.video(&src, VideoQuality::Copy).await;

    assert_eq!(
        f.produced("seg_video_copy_"),
        f.advertised(&src, StreamRole::VideoCopy).await,
        "the playlist must advertise exactly the segments the pass wrote"
    );
    f.tear_down().await;
}

#[tokio::test]
async fn a_healthy_file_keeps_every_segment() {
    // The other side of the coin: trimming must not eat a real segment.
    let Some(f) = set_up() else { return };
    let src = f.generate_source().await;

    f.video(&src, VideoQuality::Q480p).await;

    let advertised = f.advertised(&src, StreamRole::VideoEncode).await;
    assert_eq!(f.produced("seg_video_480p_"), advertised);
    assert!(advertised >= 6, "expected a 12s file to cut into several segments");
    f.tear_down().await;
}

#[tokio::test]
async fn transcoded_video_segments_concatenate_without_corrupt_packets() {
    let Some(f) = set_up() else { return };
    let src = f.generate_source().await;

    f.video(&src, VideoQuality::Q480p).await;

    f.assert_no_corrupt_packets(&f.concatenate("seg_video_480p_")).await;
    f.tear_down().await;
}
