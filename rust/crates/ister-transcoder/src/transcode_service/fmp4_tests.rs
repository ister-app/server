//! Runs the real FFmpeg and holds the copied video in fragmented MP4 against the same video in
//! MPEG-TS. The two are one rendition in two containers: a player takes the pictures from the
//! one and the sound from the MPEG-TS audio renditions, so every picture must sit at the very
//! moment it has in MPEG-TS, whichever segment the pass began at.
//!
//! On an FFmpeg older than 9 these tests skip, as the seek tests do.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ister_core::ffmpeg::Ffmpeg;
use tempfile::TempDir;

use super::test_support::{service, stop_copy_passes};
use super::{HlsTranscodeService, PassRange};
use crate::ffprobe::{Probe, probe_with};
use crate::seek_recipe::MPEGTS_OFFSET;
use crate::{AudioQuality, StreamRole, VideoQuality, pass_work_dir, test_media};

/// MPEG-TS rounds to its 90 kHz clock, MP4 keeps the time base of the stream.
const TICK: f64 = 2.0 / 90000.0;
const HALFWAY: i32 = 5;
const PREFIX: &str = "seg_video_fmp4_";

/// The sound of a source in E-AC-3, which a browser reads out of fragmented MP4 only.
const SOUND: &str = "seg_audio_1_fmp4_";

struct Fixture {
    temp_dir: TempDir,
    ffmpeg: Arc<Ffmpeg>,
    service: Arc<HlsTranscodeService>,
    from_zero: PathBuf,
    from_halfway: PathBuf,
}

/// The fixture, or `None` when these tests cannot run here.
fn set_up() -> Option<Fixture> {
    if !test_media::ffmpeg_installed() {
        eprintln!("skipped: ffmpeg not installed");
        return None;
    }
    let ffmpeg = Arc::new(test_media::ffmpeg());
    if !test_media::supports_seek_passes(&ffmpeg) {
        eprintln!("skipped: passes that begin halfway need FFmpeg 9 or newer");
        return None;
    }
    let temp_dir = tempfile::tempdir().unwrap();
    let service = service(&ffmpeg, temp_dir.path());
    let from_zero = temp_dir.path().join("from-zero");
    let from_halfway = temp_dir.path().join("from-halfway");
    std::fs::create_dir(&from_zero).unwrap();
    std::fs::create_dir(&from_halfway).unwrap();
    Some(Fixture { temp_dir, ffmpeg, service, from_zero, from_halfway })
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Names of the fragmented MP4 video segments in `dir`, in index order.
fn segments(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(PREFIX) && name.ends_with(".m4s"))
        .collect();
    names.sort();
    names
}

/// The initialization segment and the segments behind it: what a player reads.
fn assembled(dir: &Path, init: &Path) -> PathBuf {
    let all = dir.join("assembled.mp4");
    let mut out = File::create(&all).unwrap();
    io::copy(&mut File::open(init).unwrap(), &mut out).unwrap();
    for name in segments(dir) {
        io::copy(&mut File::open(dir.join(name)).unwrap(), &mut out).unwrap();
    }
    all
}

fn sorted(mut times: Vec<f64>) -> Vec<f64> {
    times.sort_by(f64::total_cmp);
    times
}

fn assert_close(expected: f64, actual: f64, tolerance: f64, what: &str) {
    assert!((expected - actual).abs() <= tolerance, "{what}: expected {expected}, got {actual}");
}

impl Fixture {
    fn dir(&self) -> &Path {
        self.temp_dir.path()
    }

    /// 20 s, 2 s GOPs, B-frames (so decode order differs from display order), AC-3 audio.
    async fn matroska(&self) -> PathBuf {
        test_media::source_with(&self.ffmpeg, self.dir(), 20.0, 20.0, "src.mkv", "ac3", 2).await
    }

    async fn segment_count(&self, src: &Path, role: StreamRole) -> usize {
        self.service.grid_for(&text(src), role).await.unwrap().segment_count()
    }

    async fn fmp4(&self, src: &Path, dir: &Path, tag: &str, range: PassRange) {
        self.service.start_fmp4_video_pass(&text(src), dir, tag, false, range).await.unwrap();
    }

    async fn audio(&self, src: &Path, dir: &Path, quality: AudioQuality, range: PassRange) {
        self.service.start_audio_pass(&text(src), dir, 1, quality, "eac3", false, range).await.unwrap();
    }

    /// The packet times of one sound segment behind its header, which must be E-AC-3.
    async fn sound_of(&self, dir: &Path, segment: &str, init: &Path) -> Vec<f64> {
        let whole = self.dir().join(format!("whole-{segment}.mp4"));
        let mut out = File::create(&whole).unwrap();
        io::copy(&mut File::open(init).unwrap(), &mut out).unwrap();
        io::copy(&mut File::open(dir.join(segment)).unwrap(), &mut out).unwrap();
        drop(out);
        assert_eq!(Some("eac3".to_string()), test_media::audio_codec(&self.ffmpeg, &whole).await);
        test_media::packet_times(&self.ffmpeg, &whole).await
    }

    async fn what_mpeg_ts_cannot_hold_keeps_its_times_and_colours(&self, encoder: &str, tag: &str, codec: &str) {
        let src = test_media::modern(&self.ffmpeg, &self.dir().join(format!("{codec}.mkv")), encoder).await;
        let count = self.segment_count(&src, StreamRole::VideoCopy).await;
        assert!(count > HALFWAY as usize + 1, "expected more segments, got {count}");
        let init = self.dir().join("init.mp4");

        self.service.generate_fmp4_init(&text(&src), &init, tag).await.unwrap();
        self.fmp4(&src, &self.from_zero, tag, PassRange::whole()).await;
        self.fmp4(&src, &self.from_halfway, tag, PassRange::from(HALFWAY)).await;

        assert_eq!(count, segments(&self.from_zero).len());
        assert_eq!(count - HALFWAY as usize, segments(&self.from_halfway).len());
        for name in segments(&self.from_halfway) {
            assert!(
                std::fs::read(self.from_zero.join(&name)).unwrap() == std::fs::read(self.from_halfway.join(&name)).unwrap(),
                "{name}"
            );
        }

        let whole = assembled(&self.from_zero, &init);
        let video = probe_with(&self.ffmpeg, &Probe::of(text(&whole)).show_streams()).await.unwrap();
        assert_eq!(Some(codec.to_string()), video.first_stream_string("codec_name"));
        assert_eq!(Some("yuv420p10le".to_string()), video.first_stream_string("pix_fmt"));
        assert_eq!(Some("smpte2084".to_string()), video.first_stream_string("color_transfer"));
        assert_eq!(Some("bt2020".to_string()), video.first_stream_string("color_primaries"));
        assert_eq!(480, test_media::decodable_frames(&self.ffmpeg, &whole, None).await);
        let times = sorted(test_media::packet_times(&self.ffmpeg, &whole).await);
        assert_eq!(480, times.len());
        for (i, time) in times.iter().enumerate() {
            // Matroska rounds to whole milliseconds.
            assert_close(i as f64 / 24.0 + MPEGTS_OFFSET, *time, 0.0011, &format!("picture {i}"));
        }
    }

    async fn tear_down(self) {
        stop_copy_passes(&self.service).await;
    }
}

#[tokio::test]
async fn the_pictures_sit_where_they_do_in_mpeg_ts() {
    let Some(f) = set_up() else { return };
    let src = f.matroska().await;
    let count = f.segment_count(&src, StreamRole::VideoCopy).await;
    let init = f.dir().join("init.mp4");

    f.service.start_video_pass(&text(&src), &f.from_zero, VideoQuality::Copy, false, PassRange::whole()).await.unwrap();
    f.fmp4(&src, &f.from_zero, "avc1", PassRange::whole()).await;
    f.service.generate_fmp4_init(&text(&src), &init, "avc1").await.unwrap();

    assert_eq!(count, segments(&f.from_zero).len());
    let ts = sorted(
        test_media::packet_times(&f.ffmpeg, &test_media::concatenate(&f.from_zero, "seg_video_copy_").unwrap()).await,
    );
    let mp4 = sorted(test_media::packet_times(&f.ffmpeg, &assembled(&f.from_zero, &init)).await);
    assert_eq!(ts.len(), mp4.len(), "pictures in MPEG-TS and in fragmented MP4");
    for (i, (ts, mp4)) in ts.iter().zip(&mp4).enumerate() {
        assert_close(*ts, *mp4, TICK, &format!("picture {i}"));
    }
    f.tear_down().await;
}

#[tokio::test]
async fn a_segment_holds_no_header_of_its_own() {
    let Some(f) = set_up() else { return };
    let src = f.matroska().await;

    f.fmp4(&src, &f.from_zero, "avc1", PassRange::whole()).await;

    let names = segments(&f.from_zero);
    assert!(!names.is_empty(), "the pass wrote no segment");
    for name in names {
        let file = File::open(f.from_zero.join(&name)).unwrap();
        assert_eq!(0, pass_work_dir::header_length(&file).unwrap(), "{name} must begin with its moof");
        assert!(file.metadata().unwrap().len() > 8, "{name} is empty");
    }
    f.tear_down().await;
}

#[tokio::test]
async fn a_pass_from_halfway_writes_the_very_segments_of_the_pass_from_zero() {
    let Some(f) = set_up() else { return };
    let src = f.matroska().await;
    let count = f.segment_count(&src, StreamRole::VideoCopy).await;

    f.fmp4(&src, &f.from_zero, "avc1", PassRange::whole()).await;
    f.fmp4(&src, &f.from_halfway, "avc1", PassRange::from(HALFWAY)).await;

    assert!(count > HALFWAY as usize + 2, "expected the file to cut into more segments, got {count}");
    let halfway = segments(&f.from_halfway);
    assert_eq!(
        count - HALFWAY as usize,
        halfway.len(),
        "the pass from halfway must write exactly the segments from there: {halfway:?}"
    );
    for name in &halfway {
        assert!(std::fs::read(f.from_zero.join(name)).unwrap() == std::fs::read(f.from_halfway.join(name)).unwrap(), "{name}");
    }
    f.tear_down().await;
}

#[tokio::test]
async fn what_mpeg_ts_cannot_hold_keeps_its_times_and_colours_av1() {
    let Some(f) = set_up() else { return };
    if !test_media::has_encoder("libsvtav1").await.unwrap() {
        eprintln!("skipped: libsvtav1 not in this FFmpeg");
        return;
    }
    f.what_mpeg_ts_cannot_hold_keeps_its_times_and_colours("libsvtav1", "av01", "av1").await;
    f.tear_down().await;
}

#[tokio::test]
async fn what_mpeg_ts_cannot_hold_keeps_its_times_and_colours_vp9() {
    let Some(f) = set_up() else { return };
    if !test_media::has_encoder("libvpx-vp9").await.unwrap() {
        eprintln!("skipped: libvpx-vp9 not in this FFmpeg");
        return;
    }
    f.what_mpeg_ts_cannot_hold_keeps_its_times_and_colours("libvpx-vp9", "vp09", "vp9").await;
    f.tear_down().await;
}

#[tokio::test]
async fn the_sound_sits_where_it_does_in_mpeg_ts_wherever_the_pass_began() {
    let Some(f) = set_up() else { return };
    let src = test_media::with_sound(&f.ffmpeg, &f.matroska().await, &f.dir().join("eac3.mkv"), "eac3", "5.1").await;
    let count = f.segment_count(&src, StreamRole::Audio(1)).await;
    let init = f.dir().join("init-audio.mp4");
    f.service.generate_fmp4_audio_init(&text(&src), &init, 1).await.unwrap();
    // With the header beside it, as when a player asked for it, a pass checks its own timing.
    std::fs::copy(&init, f.from_zero.join(format!("{SOUND}init.mp4"))).unwrap();
    std::fs::copy(&init, f.from_halfway.join(format!("{SOUND}init.mp4"))).unwrap();

    f.audio(&src, &f.from_zero, AudioQuality::Copy, PassRange::whole()).await;
    f.audio(&src, &f.from_zero, AudioQuality::CopyFmp4, PassRange::whole()).await;
    f.audio(&src, &f.from_halfway, AudioQuality::CopyFmp4, PassRange::from(HALFWAY)).await;

    for i in 0..count {
        let name = format!("{SOUND}{i:05}.m4s");
        let ts = test_media::packet_times(&f.ffmpeg, &f.from_zero.join(format!("seg_audio_1_copy_{i:05}.ts"))).await;
        let mp4 = f.sound_of(&f.from_zero, &name, &init).await;
        assert_eq!(ts.len(), mp4.len(), "packets of segment {i}");
        for (p, (ts, mp4)) in ts.iter().zip(&mp4).enumerate() {
            assert_close(*ts, *mp4, 0.001, &format!("packet {p} of segment {i}"));
        }
        assert_eq!(i >= HALFWAY as usize, f.from_halfway.join(&name).exists(), "{name}");
        if i >= HALFWAY as usize {
            let halfway = f.sound_of(&f.from_halfway, &name, &init).await;
            assert_eq!(mp4.len(), halfway.len(), "packets of segment {i} from halfway");
            assert_close(mp4[0], halfway[0], 0.001, &format!("start of segment {i} from halfway"));
        }
    }
    f.tear_down().await;
}
