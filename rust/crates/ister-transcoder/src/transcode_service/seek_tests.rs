//! Runs the real FFmpeg and holds a pass that starts halfway a file against one that started at
//! the beginning: for the segments both wrote, every packet must carry the same timestamp.
//!
//! That equality is the whole basis of range passes. A viewer who resumes at minute sixty gets a
//! pass that begins there, and later plays on into segments some other pass produced; if the two
//! disagree by even one audio frame, that seam is audible — and with a per-segment encoder it
//! used to be audible at *every* segment.
//!
//! On an FFmpeg older than 9 these tests skip; the CI job that runs them on the FFmpeg the
//! images ship sets `ISTER_REQUIRE_SEEK_TESTS` and does not let them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ister_core::ffmpeg::Ffmpeg;
use tempfile::TempDir;

use super::test_support::{real_settings, service_with, stop_copy_passes};
use super::{HlsTranscodeService, LEGACY_TIMING_MARKER, PassRange};
use crate::pass_work_dir::DIR_PREFIX;
use crate::seek_recipe::MPEGTS_OFFSET;
use crate::settings::{SeekStart, TranscoderSettings};
use crate::{AudioQuality, StreamRole, VideoQuality, playlist, test_media};

/// Timestamps come through MPEG-TS's 90 kHz clock; two passes may round a tick apart.
const TICK: f64 = 2.0 / 90000.0;

/// Matroska stores timestamps in whole milliseconds, while FFmpeg times a copied audio stream by
/// adding up frame durations from the first packet it read. A pass that starts halfway takes its
/// first timestamp from the container, so it can sit up to half a millisecond off the running
/// count of a pass from zero — a fiftieth of one audio frame.
const MATROSKA_ROUNDING: f64 = 0.001;

const HALFWAY: i32 = 5;

struct Fixture {
    temp_dir: TempDir,
    ffmpeg: Arc<Ffmpeg>,
    service: Arc<HlsTranscodeService>,
    from_zero: PathBuf,
    from_halfway: PathBuf,
}

/// The fixture, or `None` when these tests cannot run here.
fn set_up() -> Option<Fixture> {
    set_up_with(|_| {})
}

fn set_up_with(adjust: impl FnOnce(&mut TranscoderSettings)) -> Option<Fixture> {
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
    let mut settings = real_settings(temp_dir.path());
    adjust(&mut settings);
    let service = service_with(&ffmpeg, settings);
    let from_zero = temp_dir.path().join("from-zero");
    let from_halfway = temp_dir.path().join("from-halfway");
    std::fs::create_dir(&from_zero).unwrap();
    std::fs::create_dir(&from_halfway).unwrap();
    Some(Fixture { temp_dir, ffmpeg, service, from_zero, from_halfway })
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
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

    async fn video(&self, src: &Path, dir: &Path, quality: VideoQuality, range: PassRange) {
        self.service.start_video_pass(&text(src), dir, quality, false, range).await.unwrap();
    }

    async fn audio(&self, src: &Path, dir: &Path, quality: AudioQuality, codec: &str, range: PassRange) {
        self.service.start_audio_pass(&text(src), dir, 1, quality, codec, false, range).await.unwrap();
    }

    async fn assert_same_segments_from(&self, start: i32, prefix: &str, segment_count: usize) {
        self.assert_same_segments_within(start, prefix, segment_count, TICK).await;
    }

    async fn assert_same_segments_within(&self, start: i32, prefix: &str, segment_count: usize, tolerance: f64) {
        let halfway = test_media::segments(&self.from_halfway, prefix).unwrap();
        assert_eq!(
            segment_count - start as usize,
            halfway.len(),
            "the pass from segment {start} must write exactly the segments from there: {halfway:?}"
        );
        for i in start as usize..segment_count {
            let name = format!("{prefix}{i:05}.ts");
            assert!(halfway.contains(&name), "{name} missing from the pass that started halfway");
            let expected = test_media::packet_times(&self.ffmpeg, &self.from_zero.join(&name)).await;
            let actual = test_media::packet_times(&self.ffmpeg, &self.from_halfway.join(&name)).await;
            assert_eq!(expected.len(), actual.len(), "packet count of {name}");
            for (p, (expected, actual)) in expected.iter().zip(&actual).enumerate() {
                assert!((expected - actual).abs() <= tolerance, "packet {p} of {name}: expected {expected}, got {actual}");
            }
        }
    }

    async fn tear_down(self) {
        stop_copy_passes(&self.service).await;
    }
}

fn no_work_dir_in(dir: &Path) -> bool {
    std::fs::read_dir(dir).unwrap().flatten().all(|entry| !entry.file_name().to_string_lossy().starts_with(DIR_PREFIX))
}

#[tokio::test]
async fn re_encoded_video_from_halfway_matches_the_pass_from_zero() {
    let Some(f) = set_up() else { return };
    let src = f.matroska().await;
    let count = f.segment_count(&src, StreamRole::VideoEncode).await;

    f.video(&src, &f.from_zero, VideoQuality::Q480p, PassRange::whole()).await;
    f.video(&src, &f.from_halfway, VideoQuality::Q480p, PassRange::from(HALFWAY)).await;

    assert!(count > HALFWAY as usize + 2, "expected the file to cut into more segments, got {count}");
    assert_eq!(count, test_media::segments(&f.from_zero, "seg_video_480p_").unwrap().len());
    f.assert_same_segments_from(HALFWAY, "seg_video_480p_", count).await;
    f.tear_down().await;
}

#[tokio::test]
async fn copied_video_from_halfway_matches_the_pass_from_zero() {
    let Some(f) = set_up() else { return };
    let src = f.matroska().await;
    let count = f.segment_count(&src, StreamRole::VideoCopy).await;

    f.video(&src, &f.from_zero, VideoQuality::Copy, PassRange::whole()).await;
    f.video(&src, &f.from_halfway, VideoQuality::Copy, PassRange::from(HALFWAY)).await;

    assert_eq!(count, test_media::segments(&f.from_zero, "seg_video_copy_").unwrap().len());
    f.assert_same_segments_from(HALFWAY, "seg_video_copy_", count).await;
    f.tear_down().await;
}

#[tokio::test]
async fn re_encoded_audio_from_halfway_matches_the_pass_from_zero() {
    let Some(f) = set_up() else { return };
    let src = f.matroska().await;
    let count = f.segment_count(&src, StreamRole::Audio(1)).await;

    f.audio(&src, &f.from_zero, AudioQuality::Q192k, "ac3", PassRange::whole()).await;
    f.audio(&src, &f.from_halfway, AudioQuality::Q192k, "ac3", PassRange::from(HALFWAY)).await;

    assert_eq!(count, test_media::segments(&f.from_zero, "seg_audio_1_192k_").unwrap().len());
    // Exactly the segments from HALFWAY: the warm-up frames in front must not surface as a segment.
    f.assert_same_segments_from(HALFWAY, "seg_audio_1_192k_", count).await;
    f.tear_down().await;
}

#[tokio::test]
async fn copied_audio_from_halfway_matches_the_pass_from_zero() {
    let Some(f) = set_up() else { return };
    let src = f.matroska().await;
    let count = f.segment_count(&src, StreamRole::Audio(1)).await;

    f.audio(&src, &f.from_zero, AudioQuality::Copy, "ac3", PassRange::whole()).await;
    f.audio(&src, &f.from_halfway, AudioQuality::Copy, "ac3", PassRange::from(HALFWAY)).await;

    assert_eq!(count, test_media::segments(&f.from_zero, "seg_audio_1_copy_").unwrap().len());
    f.assert_same_segments_within(HALFWAY, "seg_audio_1_copy_", count, MATROSKA_ROUNDING).await;
    f.tear_down().await;
}

#[tokio::test]
async fn copied_true_hd_stays_true_hd_and_matches_from_halfway() {
    // TrueHD is what a receiver decodes itself: it has to reach the player as it is.
    let Some(f) = set_up() else { return };
    let src = test_media::true_hd(&f.ffmpeg, &f.matroska().await, &f.dir().join("truehd.mkv")).await;
    let count = f.segment_count(&src, StreamRole::Audio(1)).await;

    f.audio(&src, &f.from_zero, AudioQuality::Copy, "truehd", PassRange::whole()).await;
    f.audio(&src, &f.from_halfway, AudioQuality::Copy, "truehd", PassRange::from(HALFWAY)).await;

    let segments = test_media::segments(&f.from_zero, "seg_audio_1_copy_").unwrap();
    assert_eq!(count, segments.len());
    assert_eq!(Some("truehd".to_string()), test_media::audio_codec(&f.ffmpeg, &f.from_zero.join(&segments[0])).await);
    f.assert_same_segments_within(HALFWAY, "seg_audio_1_copy_", count, MATROSKA_ROUNDING).await;
    f.tear_down().await;
}

#[tokio::test]
async fn audio_that_starts_later_than_the_video_keeps_its_offset_from_halfway() {
    // The audio track begins a third of a second into the file. Both the encoder's frame grid
    // and the A/V offset hang on that start; a pass from halfway must reproduce both.
    let Some(f) = set_up() else { return };
    let src = test_media::remux(&f.ffmpeg, &f.matroska().await, &f.dir().join("late.mkv"), 0.337).await;
    let count = f.segment_count(&src, StreamRole::Audio(1)).await;

    f.audio(&src, &f.from_zero, AudioQuality::Q192k, "ac3", PassRange::whole()).await;
    f.audio(&src, &f.from_halfway, AudioQuality::Q192k, "ac3", PassRange::from(HALFWAY)).await;
    f.assert_same_segments_from(HALFWAY, "seg_audio_1_192k_", count).await;

    let first_audio = test_media::packet_times(&f.ffmpeg, &f.from_zero.join("seg_audio_1_192k_00000.ts")).await[1];
    assert!(
        (0.337 + MPEGTS_OFFSET - first_audio).abs() <= 0.002,
        "the audio must stay as late as it is in the source: {first_audio}"
    );
    f.tear_down().await;
}

#[tokio::test]
async fn surround_sound_becomes_ac3_with_its_channels_and_matches_from_halfway() {
    let Some(f) = set_up() else { return };
    let src = test_media::with_sound(&f.ffmpeg, &f.matroska().await, &f.dir().join("surround.mkv"), "truehd", "5.1").await;
    let count = f.segment_count(&src, StreamRole::Audio(1)).await;

    f.audio(&src, &f.from_zero, AudioQuality::Ac3, "truehd", PassRange::whole()).await;
    f.audio(&src, &f.from_halfway, AudioQuality::Ac3, "truehd", PassRange::from(HALFWAY)).await;

    let first = f.from_zero.join("seg_audio_1_ac3_00000.ts");
    assert_eq!(Some("ac3".to_string()), test_media::audio_codec(&f.ffmpeg, &first).await);
    assert_eq!(6, test_media::channels(&f.ffmpeg, &first).await);
    assert_eq!(count, test_media::segments(&f.from_zero, "seg_audio_1_ac3_").unwrap().len());
    // Exactly the segments from HALFWAY: the warm-up frames in front must not surface as a segment.
    f.assert_same_segments_from(HALFWAY, "seg_audio_1_ac3_", count).await;
    assert!(!f.from_halfway.join(LEGACY_TIMING_MARKER).exists());
    f.tear_down().await;
}

#[tokio::test]
async fn ac3_keeps_stereo_and_brings_seven_one_down_to_five_one() {
    let Some(f) = set_up() else { return };
    let matroska = f.matroska().await;
    for (layout, channels) in [("stereo", 2), ("7.1", 6)] {
        let src = test_media::with_sound(&f.ffmpeg, &matroska, &f.dir().join(format!("{layout}.mkv")), "pcm_s16le", layout).await;
        let dir = f.dir().join(format!("out-{layout}"));
        f.audio(&src, &dir, AudioQuality::Ac3, "pcm_s16le", PassRange::whole()).await;
        assert_eq!(channels, test_media::channels(&f.ffmpeg, &dir.join("seg_audio_1_ac3_00000.ts")).await, "{layout}");
    }
    f.tear_down().await;
}

#[tokio::test]
async fn ac3_that_starts_later_than_the_video_keeps_its_offset_from_halfway() {
    // Not twenty seconds: that is exactly 625 frames, and one sample of rounding in the
    // container then decides whether the encoder closes with one more.
    let Some(f) = set_up() else { return };
    let plain = test_media::source_with(&f.ffmpeg, f.dir(), 20.0, 19.71, "plain.mkv", "ac3", 2).await;
    let src = test_media::remux(&f.ffmpeg, &plain, &f.dir().join("late-ac3.mkv"), 0.337).await;
    let other = test_media::with_codec(&f.ffmpeg, &src, &f.dir().join("late-flac.mkv"), "flac").await;
    let count = f.segment_count(&other, StreamRole::Audio(1)).await;

    f.audio(&other, &f.from_zero, AudioQuality::Ac3, "flac", PassRange::whole()).await;
    f.audio(&other, &f.from_halfway, AudioQuality::Ac3, "flac", PassRange::from(HALFWAY)).await;

    f.assert_same_segments_from(HALFWAY, "seg_audio_1_ac3_", count).await;
    f.tear_down().await;
}

#[tokio::test]
async fn aac_in_mp4_is_copied_from_halfway_on_the_same_packets() {
    // AAC is the codec the transcode qualities target, so it is stream-copied; MP4 stores its
    // timestamps in 1/sample-rate units rather than milliseconds.
    let Some(f) = set_up() else { return };
    let src = test_media::source_with(&f.ffmpeg, f.dir(), 20.0, 20.0, "src.mp4", "aac", 2).await;
    let count = f.segment_count(&src, StreamRole::Audio(1)).await;

    f.audio(&src, &f.from_zero, AudioQuality::Q192k, "aac", PassRange::whole()).await;
    f.audio(&src, &f.from_halfway, AudioQuality::Q192k, "aac", PassRange::from(HALFWAY)).await;
    f.assert_same_segments_from(HALFWAY, "seg_audio_1_192k_", count).await;

    f.video(&src, &f.from_zero, VideoQuality::Copy, PassRange::whole()).await;
    f.video(&src, &f.from_halfway, VideoQuality::Copy, PassRange::from(HALFWAY)).await;
    let video_count = f.segment_count(&src, StreamRole::VideoCopy).await;
    f.assert_same_segments_from(HALFWAY, "seg_video_copy_", video_count).await;
    f.tear_down().await;
}

#[tokio::test]
async fn copied_video_and_audio_share_one_timeline() {
    // No pass shifts its timestamps, so the first video frame and the first audio packet sit
    // where the source has them. FFmpeg's own handling moved the video of a file with B-frames
    // ~80 ms behind its audio, each pass normalising by a different amount.
    let Some(f) = set_up() else { return };
    let src = f.matroska().await;

    f.video(&src, &f.from_zero, VideoQuality::Copy, PassRange::whole()).await;
    f.audio(&src, &f.from_zero, AudioQuality::Copy, "ac3", PassRange::whole()).await;

    let first_video = test_media::packet_times(&f.ffmpeg, &f.from_zero.join("seg_video_copy_00000.ts")).await[0];
    let first_audio = test_media::packet_times(&f.ffmpeg, &f.from_zero.join("seg_audio_1_copy_00000.ts")).await[0];
    assert!((MPEGTS_OFFSET - first_video).abs() <= 0.001, "{first_video}");
    assert!((MPEGTS_OFFSET - first_audio).abs() <= 0.01, "{first_audio}");
    f.tear_down().await;
}

#[tokio::test]
async fn a_pass_stops_at_a_segment_that_is_already_there_and_the_gaps_fill_up_to_a_complete_rendition() {
    let Some(f) = set_up() else { return };
    let src = f.matroska().await;
    let grid = f.service.grid_for(&text(&src), StreamRole::VideoEncode).await.unwrap();
    let count = grid.segment_count();
    let prefix = "seg_video_480p_";
    std::fs::write(
        f.from_halfway.join("stream_video_480p.m3u8"),
        playlist::build_stream_playlist("stream_video_480p.m3u8", &grid.starts, grid.end).unwrap(),
    )
    .unwrap();

    // A viewer resumes at segment 7, another one at 3, and only then somebody starts at 0.
    f.video(&src, &f.from_halfway, VideoQuality::Q480p, PassRange::from(7)).await;
    assert_eq!(count - 7, test_media::segments(&f.from_halfway, prefix).unwrap().len());
    assert!(!f.service.has_done_marker(&f.from_halfway, prefix), "a rendition with holes is not done");

    f.video(&src, &f.from_halfway, VideoQuality::Q480p, PassRange::from(3)).await;
    assert_eq!(
        count - 3,
        test_media::segments(&f.from_halfway, prefix).unwrap().len(),
        "the pass from 3 must stop where the one from 7 began"
    );

    f.video(&src, &f.from_halfway, VideoQuality::Q480p, PassRange::from(0)).await;
    assert_eq!(count, test_media::segments(&f.from_halfway, prefix).unwrap().len());
    assert!(f.service.has_done_marker(&f.from_halfway, prefix), "every segment exists, so the rendition is done");
    assert!(no_work_dir_in(&f.from_halfway), "no work dir may outlive its pass");

    // Three passes, one stream: it must read back exactly like the one-pass rendition.
    f.video(&src, &f.from_zero, VideoQuality::Q480p, PassRange::whole()).await;
    let one_pass = test_media::packet_times(&f.ffmpeg, &test_media::concatenate(&f.from_zero, prefix).unwrap()).await;
    let assembled = test_media::packet_times(&f.ffmpeg, &test_media::concatenate(&f.from_halfway, prefix).unwrap()).await;
    assert_eq!(one_pass.len(), assembled.len(), "frames across the seams");
    for (i, (one_pass, assembled)) in one_pass.iter().zip(&assembled).enumerate() {
        assert!((one_pass - assembled).abs() <= TICK, "packet {i}: expected {one_pass}, got {assembled}");
    }
    assert_eq!(
        test_media::decodable_frames(&f.ffmpeg, &src, None).await,
        test_media::decodable_frames(&f.ffmpeg, &test_media::concatenate(&f.from_halfway, prefix).unwrap(), Some("mpegts")).await,
        "every source frame must decode from the assembled stream"
    );
    f.tear_down().await;
}

/// A copy of a short file is over before the first look at what FFmpeg wrote. A pass that was
/// asked for the stretch before a segment that is already there then ends "by itself", with
/// the last segment of its range as the last one it delivered: that is not where the file
/// ends, and the playlist keeps every segment. Seen between two nodes: the owner cut its
/// playlist to the range a viewer on the other node had asked for.
#[tokio::test]
async fn a_pass_over_a_range_that_ffmpeg_ran_past_does_not_cut_the_playlist() {
    let Some(f) = set_up() else { return };
    let src = f.matroska().await;
    let grid = f.service.grid_for(&text(&src), StreamRole::VideoCopy).await.unwrap();
    let count = grid.segment_count();
    let halfway = (count / 2) as i32;
    assert!(halfway >= 1 && (halfway as usize) < count, "the source must have segments on both sides");
    let prefix = "seg_video_copy_";
    let playlist = f.from_halfway.join("stream_video_copy.m3u8");
    let whole = playlist::build_stream_playlist("stream_video_copy.m3u8", &grid.starts, grid.end).unwrap();
    std::fs::write(&playlist, &whole).unwrap();

    // Somebody goes on halfway, and only then asks for the beginning.
    f.video(&src, &f.from_halfway, VideoQuality::Copy, PassRange::from(halfway)).await;
    f.video(&src, &f.from_halfway, VideoQuality::Copy, PassRange { start: 0, end_exclusive: halfway }).await;

    assert_eq!(whole, std::fs::read_to_string(&playlist).unwrap(), "the playlist must keep every segment");
    assert_eq!(count, test_media::segments(&f.from_halfway, prefix).unwrap().len());
    assert!(f.service.has_done_marker(&f.from_halfway, prefix), "every segment exists, so the rendition is done");
    f.tear_down().await;
}

/// A stream copy runs far ahead of the 100 ms in which its segments are collected: by the time
/// it is told to stop at the segment that was already there, FFmpeg is dozens of segments
/// further. It must be gone before its work directory is removed, or it keeps writing into the
/// directory that is being deleted. That race was seen in production (a work dir with four
/// segments left) and does not show on a fast local disk, so this test guards the outcome
/// without being able to provoke the cause.
#[tokio::test]
async fn a_fast_copy_pass_that_is_stopped_leaves_no_work_dir_behind() {
    let Some(f) = set_up() else { return };
    let src = f.matroska().await;
    let count = f.segment_count(&src, StreamRole::Audio(1)).await;
    let prefix = "seg_audio_1_copy_";

    for round in 0..5 {
        let dir = f.from_halfway.join(format!("round{round}"));
        std::fs::create_dir_all(&dir).unwrap();
        f.audio(&src, &dir, AudioQuality::Copy, "ac3", PassRange::from(HALFWAY)).await;
        f.audio(&src, &dir, AudioQuality::Copy, "ac3", PassRange::from(0)).await;

        assert_eq!(count, test_media::segments(&dir, prefix).unwrap().len());
        assert!(no_work_dir_in(&dir), "no work dir may outlive its pass (round {round})");
    }
    f.tear_down().await;
}

#[tokio::test]
async fn a_ten_bit_source_is_transcoded_to_eight_bit() {
    // The master playlist announces plain High profile; a High 10 stream under that label is one
    // many hardware decoders show as a black or green picture.
    let Some(f) = set_up() else { return };
    let src = test_media::ten_bit(&f.ffmpeg, &f.matroska().await, &f.dir().join("ten-bit.mkv")).await;
    if test_media::pixel_format(&f.ffmpeg, &src, None).await.as_deref() != Some("yuv420p10le") {
        eprintln!("skipped: this libx264 build cannot encode a 10-bit test source");
        return;
    }

    f.video(&src, &f.from_zero, VideoQuality::Q480p, PassRange::whole()).await;

    assert_eq!(
        Some("yuv420p".to_string()),
        test_media::pixel_format(&f.ffmpeg, &f.from_zero.join("seg_video_480p_00000.ts"), Some("mpegts")).await
    );
    f.tear_down().await;
}

#[tokio::test]
async fn an_mpeg_ts_source_is_always_produced_from_its_first_segment() {
    // MPEG-TS seeks and reports its start differently; such a file keeps the from-zero pass.
    let Some(f) = set_up() else { return };
    let src = test_media::remux(&f.ffmpeg, &f.matroska().await, &f.dir().join("src.ts"), 0.0).await;

    assert!(!f.service.is_seekable(&text(&src), &f.from_halfway).await.unwrap());
    f.video(&src, &f.from_halfway, VideoQuality::Q480p, PassRange::from(HALFWAY)).await;

    assert!(
        f.from_halfway.join("seg_video_480p_00000.ts").exists(),
        "a file that cannot be entered halfway must be produced from zero"
    );
    assert!(f.service.has_done_marker(&f.from_halfway, "seg_video_480p_"));
    f.tear_down().await;
}

#[tokio::test]
async fn with_seek_start_video_the_audio_starts_at_zero_but_video_does_not() {
    let Some(f) = set_up_with(|settings| settings.seek_start = SeekStart::Video) else { return };
    let src = f.matroska().await;

    f.audio(&src, &f.from_halfway, AudioQuality::Q192k, "ac3", PassRange::from(HALFWAY)).await;
    f.video(&src, &f.from_halfway, VideoQuality::Q480p, PassRange::from(HALFWAY)).await;

    assert!(f.from_halfway.join("seg_audio_1_192k_00000.ts").exists());
    assert!(!f.from_halfway.join("seg_video_480p_00000.ts").exists());
    assert!(f.from_halfway.join(format!("seg_video_480p_{HALFWAY:05}.ts")).exists());
    f.tear_down().await;
}

#[tokio::test]
async fn with_seek_start_off_every_pass_starts_at_zero() {
    let Some(f) = set_up_with(|settings| settings.seek_start = SeekStart::Off) else { return };
    let src = f.matroska().await;

    f.video(&src, &f.from_halfway, VideoQuality::Q480p, PassRange::from(HALFWAY)).await;

    assert!(f.from_halfway.join("seg_video_480p_00000.ts").exists());
    f.tear_down().await;
}
