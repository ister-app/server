//! What ffprobe and ffmpeg tell about a video file: streams, duration, crop, chapters, a still.


mod common;
mod media_support;

use common::world::{ffmpeg_dir, has_ffmpeg};
use ister_core::ffmpeg::Ffmpeg;
use ister_disk::media::crop::{CropRect, detect_crop, finalize_crop, parse_crop_line, union};
use ister_disk::media::streams::{DOVI_SIDE_DATA, UNKNOWN, check_for_streams, read_streams, video_format};
use ister_disk::media::{background, boundaries, duration, tools};
use media_support::ffmpeg;
use serde_json::json;

fn tool() -> Ffmpeg {
    Ffmpeg::new(ffmpeg_dir())
}

// ===== streams =====

#[tokio::test]
async fn check_media_file_for_streams() {
    if !has_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.mkv");
    let path = path.to_str().unwrap();
    ffmpeg(&["-f", "lavfi", "-i", "testsrc=size=64x64:rate=25", "-t", "1", "-c:v", "libvpx-vp9", path]);
    let result = check_for_streams(&tool(), path).await.unwrap();
    assert_eq!(result.streams[0].codec_name, "vp9");
    assert_eq!(result.streams[0].codec_type, "VIDEO");
    assert_eq!((result.streams[0].width, result.streams[0].height), (64, 64));
    assert_eq!(result.duration_in_milliseconds, 1000);
    assert!(!result.has_attached_pic);
}

/// A data stream ffprobe cannot name (here: a QuickTime timecode track) must not yield an empty codec name.
#[tokio::test]
async fn data_stream_without_codec_name_gets_placeholder() {
    if !has_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("streams.mov");
    let path = path.to_str().unwrap();
    ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc=size=64x64:rate=25", "-t", "0.2", "-timecode", "00:00:00:00", "-c:v", "libx264",
        "-pix_fmt", "yuv420p", path,
    ]);
    let result = check_for_streams(&tool(), path).await.unwrap();
    assert!(result.streams.len() >= 2, "expected a video and a timecode stream");
    assert!(result.streams.iter().all(|stream| !stream.codec_name.is_empty()));
    assert!(result.streams.iter().any(|stream| stream.codec_type == "DATA"));
}

/// What makes a stream HDR, and what a playlist names its codec by, comes from the header of the file.
#[tokio::test]
async fn video_stream_carries_its_format() {
    if !has_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("format.mkv");
    let path = path.to_str().unwrap();
    ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc=size=64x64:rate=24", "-t", "0.5", "-c:v", "libx264", "-preset", "ultrafast",
        "-pix_fmt", "yuv420p10le", "-x264-params", "colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc", path,
    ]);
    let video = check_for_streams(&tool(), path).await.unwrap().streams.remove(0);
    assert_eq!(video.format.pix_fmt.as_deref(), Some("yuv420p10le"));
    assert_eq!(video.format.color_transfer.as_deref(), Some("smpte2084"));
    assert_eq!(video.format.color_primaries.as_deref(), Some("bt2020"));
    assert_eq!(video.format.profile.as_deref(), Some("High 10"));
    assert!(video.format.level.is_some());
    assert!((video.format.frame_rate.unwrap() - 24.0).abs() < 0.01);
    assert_eq!(video.format.dv_profile, None, "a stream without Dolby Vision carries none");
}

/// ffprobe reports Dolby Vision as side data of the stream; no encoder here can make such a file.
#[test]
fn dolby_vision_configuration_is_read_from_the_side_data() {
    let stream = json!({
        "side_data_list": [
            {"side_data_type": "Mastering display metadata"},
            {"side_data_type": DOVI_SIDE_DATA, "dv_profile": 8, "dv_level": 6, "dv_bl_signal_compatibility_id": 1}
        ]
    });
    let format = video_format(&stream);
    assert_eq!(format.dv_profile, Some(8));
    assert_eq!(format.dv_level, Some(6));
    assert_eq!(format.dv_compatibility, Some(1));
    assert_eq!(format.pix_fmt.as_deref(), Some(UNKNOWN), "looked at, so the backfill does not return");
    assert_eq!(format.frame_rate, None);
}

#[test]
fn the_streams_of_a_document_without_the_cover_art_and_with_the_longest_duration() {
    let document = json!({"streams": [
        {"index": 0, "codec_name": "hevc", "codec_type": "video", "width": 3840, "height": 2160,
         "avg_frame_rate": "0/0", "r_frame_rate": "24000/1001", "duration": "12.345",
         "tags": {"DURATION": "00:00:13.500000000", "title": "Main"}},
        {"index": 1, "codec_type": "audio", "codec_name": "aac", "tags": {"language": "nld", "DURATION-eng": "00:00:14.250"}},
        {"index": 2, "codec_name": "mjpeg", "codec_type": "video", "width": 600, "height": 600,
         "disposition": {"attached_pic": 1}},
        {"index": 3, "codec_type": "subtitle", "codec_name": "subrip", "tags": {"DURATION": "not a time"}},
        {"index": 4}
    ]});
    let result = read_streams(&document);
    assert!(result.has_attached_pic);
    assert_eq!(result.duration_in_milliseconds, 14_250);
    let kinds: Vec<_> = result.streams.iter().map(|s| (s.stream_index, s.codec_type, s.codec_name.as_str())).collect();
    assert_eq!(kinds, [(0, "VIDEO", "hevc"), (1, "AUDIO", "aac"), (3, "SUBTITLE", "subrip"), (4, "UNKNOWN", "unknown")]);
    assert_eq!(result.streams[0].title.as_deref(), Some("Main"));
    assert!((result.streams[0].format.frame_rate.unwrap() - 23.976).abs() < 0.001, "0/0 falls back to the container's rate");
    assert_eq!(result.streams[1].language.as_deref(), Some("nld"));
    assert_eq!(result.streams[1].format.pix_fmt, None, "only a video stream has a format");
    assert!(result.streams[2].is_extractable());
    assert!(!result.streams[0].is_extractable());
}

#[test]
fn a_time_of_day_in_milliseconds() {
    assert_eq!(tools::milliseconds_of_day("00:00:03.000000000"), Some(3000));
    assert_eq!(tools::milliseconds_of_day("01:02:03.4567"), Some(3_723_456));
    assert_eq!(tools::milliseconds_of_day("01:02"), Some(3_720_000));
    assert_eq!(tools::milliseconds_of_day("24:00:00"), None);
    assert_eq!(tools::milliseconds_of_day("1:02:03"), None);
    assert_eq!(tools::milliseconds_of_day("00:00:03.0000000001"), None);
}

/// The input of a file on another node carries that node's token, which must stay out of the logs.
#[tokio::test]
async fn a_failed_probe_does_not_name_the_token_of_its_input() {
    if !has_ffmpeg() {
        return;
    }
    let error = check_for_streams(&tool(), "/nowhere/at-all.mkv?token=secret").await.unwrap_err();
    assert!(error.to_string().contains("/nowhere/at-all.mkv"), "{error}");
    assert!(!error.to_string().contains("secret"), "{error}");
    let error = duration::duration_by_decoding(&tool(), "/nowhere/at-all.mkv?token=secret").await.unwrap_err();
    assert!(!error.to_string().contains("secret"), "{error}");
}

// ===== duration =====

#[test]
fn get_duration_from_streams() {
    let document = json!({"streams": [{"duration": "4.000000", "tags": {"DURATION": "00:00:03.000000000"}}]});
    assert_eq!(duration::duration_from_streams(&document), 4000);
}

#[test]
fn get_duration_from_stream_tag() {
    let document = json!({"streams": [{"tags": {"DURATION": "00:00:03.000000000"}}]});
    assert_eq!(duration::duration_from_streams(&document), 3000);
}

#[test]
fn get_duration_with_ffmpeg_because_streams_are_empty() {
    assert_eq!(duration::duration_from_streams(&json!({"streams": []})), 0);
    assert_eq!(duration::last_progress_milliseconds(""), 0);
    let progress = "frame=10\nout_time_us=400000\nprogress=continue\nout_time_us=N/A\nout_time_us=2000999\nprogress=end\n";
    assert_eq!(duration::last_progress_milliseconds(progress), 2000);
}

#[tokio::test]
async fn the_duration_of_a_real_file_from_its_streams_and_by_reading_it() {
    if !has_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("two.mkv");
    let path = path.to_str().unwrap();
    media_support::video(path, "2");
    assert_eq!(duration::duration(&tool(), path).await.unwrap(), 2000);
    let decoded = duration::duration_by_decoding(&tool(), path).await.unwrap();
    assert!((1900..=2000).contains(&decoded), "{decoded}");
    assert!(duration::duration_by_decoding(&tool(), "/nowhere/at-all.mkv").await.is_err());
}

// ===== still =====

#[tokio::test]
async fn create_background() {
    if !has_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.mkv");
    media_support::video(path.to_str().unwrap(), "2");
    let to_path = dir.path().join("item.jpg");
    background::create_background(&tool(), &to_path, path.to_str().unwrap(), 1000).await.unwrap();
    assert!(to_path.is_file());
    assert_eq!(&std::fs::read(&to_path).unwrap()[..2], [0xFF, 0xD8], "a JPEG");
}

// ===== crop =====

#[test]
fn parse_crop_line_reads_width_height_x_y() {
    let crop = parse_crop_line(
        "[Parsed_cropdetect_0 @ 0x55] x1:0 x2:719 y1:74 y2:501 w:720 h:428 x:0 y:74 pts:12 t:0.5 crop=720:428:0:74",
    );
    assert_eq!(crop, Some(CropRect::new(0, 74, 720, 428)));
}

#[test]
fn parse_crop_line_rejects_garbage() {
    assert_eq!(parse_crop_line("frame=  60 fps=0.0"), None);
}

#[test]
fn union_keeps_everything_any_sample_considered_picture() {
    // A dark sample over-crops (smaller picture rect); the union discards that.
    let result =
        union(&[CropRect::new(0, 74, 720, 428), CropRect::new(100, 120, 400, 300), CropRect::new(0, 72, 720, 432)]);
    assert_eq!(result, CropRect::new(0, 72, 720, 432));
}

#[test]
fn finalize_keeps_meaningful_letterbox() {
    // 720x576 frame with 74px bars top/bottom.
    assert_eq!(finalize_crop(CropRect::new(0, 74, 720, 428), 720, 576), CropRect::new(0, 74, 720, 428));
}

#[test]
fn finalize_returns_full_frame_for_tiny_bars() {
    // 8px bars on 1080 = under the 3% threshold.
    assert_eq!(finalize_crop(CropRect::new(0, 8, 1920, 1064), 1920, 1080), CropRect::new(0, 0, 1920, 1080));
}

#[test]
fn finalize_returns_full_frame_for_implausibly_large_bars() {
    // Half the frame "cropped" = dark-scene misdetection.
    assert_eq!(finalize_crop(CropRect::new(0, 270, 1920, 540), 1920, 1080), CropRect::new(0, 0, 1920, 1080));
}

#[test]
fn finalize_rounds_to_even_and_clamps() {
    let result = finalize_crop(CropRect::new(1, 73, 719, 429), 720, 576);
    assert_eq!(result.x % 2, 0);
    assert_eq!(result.y % 2, 0);
    assert!(result.x + result.w <= 720);
    assert!(result.y + result.h <= 576);
    // Still a meaningful vertical crop.
    assert!(result.h < 576);
}

#[tokio::test]
async fn black_bars_in_a_real_file_are_found_and_a_file_that_cannot_be_read_gives_nothing() {
    if !has_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("letterbox.mkv");
    let path = path.to_str().unwrap();
    ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc=size=128x96:rate=25", "-t", "4", "-vf", "pad=128:128:0:16:black", "-c:v",
        "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", path,
    ]);
    assert_eq!(detect_crop(&tool(), path, 4000, 128, 128).await, Some(CropRect::new(0, 16, 128, 96)));
    assert_eq!(detect_crop(&tool(), path, 0, 128, 128).await, None);
    assert_eq!(detect_crop(&tool(), "/nowhere/at-all.mkv", 4000, 128, 128).await, None);
}

// ===== episode boundaries =====

const HOUR_AND_HALF: i64 = 5_400_000;

#[test]
fn one_chapter_per_episode_is_used_directly() {
    assert_eq!(boundaries::boundaries_from_chapters(&[0, 2_650_000], HOUR_AND_HALF, 2), [0, 2_650_000]);
}

#[test]
fn one_chapter_per_episode_is_normalized_to_start_at_zero() {
    assert_eq!(boundaries::boundaries_from_chapters(&[5_000, 2_650_000], HOUR_AND_HALF, 2), [0, 2_650_000]);
}

#[test]
fn scene_markers_pick_the_chapter_nearest_to_the_equal_split_point() {
    // 6 scene markers, 2 episodes: the marker nearest to the file midpoint (2,700,000) wins.
    let chapters = [0, 900_000, 1_800_000, 2_640_000, 3_600_000, 4_500_000];
    assert_eq!(boundaries::boundaries_from_chapters(&chapters, HOUR_AND_HALF, 2), [0, 2_640_000]);
}

#[test]
fn scene_markers_that_would_make_an_episode_implausibly_short_fall_back_to_equal_split() {
    // Nearest marker to the midpoint sits at 96% of the file: falls back to an equal split.
    assert_eq!(boundaries::boundaries_from_chapters(&[0, 5_200_000, 5_300_000], HOUR_AND_HALF, 2), [0, 2_700_000]);
}

#[test]
fn no_chapters_splits_equally() {
    assert_eq!(boundaries::boundaries_from_chapters(&[], 5_400_000, 3), [0, 1_800_000, 3_600_000]);
}

#[test]
fn fewer_chapters_than_episodes_splits_equally() {
    assert_eq!(boundaries::boundaries_from_chapters(&[0], 5_400_000, 2), [0, 2_700_000]);
}

#[tokio::test]
async fn the_chapters_of_a_real_file_are_the_boundaries_and_an_unreadable_file_is_split_equally() {
    if !has_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s04e06-e07.mkv");
    let path = path.to_str().unwrap();
    media_support::video_with_chapters(path, "4", &[0, 1500], 4000);
    assert_eq!(boundaries::boundary_starts(&tool(), path, 4000, 2).await, [0, 1500]);
    assert_eq!(boundaries::boundary_starts(&tool(), "/nowhere/at-all.mkv", 4000, 2).await, [0, 2000]);
}
