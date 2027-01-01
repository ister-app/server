//! The HLS service against an FFmpeg and an ffprobe that run nothing, over a real database.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use ister_wire::enums::{EventType, SubtitleFormat};
use ister_wire::messages::TranscodePassRequestedData;
use tokio::sync::Semaphore;
use uuid::Uuid;

use super::test_support::{Fixture, Setup, audio_stream, peer, sound, subtitle_stream, timing, video_stream};
use super::*;
use crate::playback_subtitles::BurnInSupport;
use crate::transcode_service::PassRange;
use crate::transcode_service::test_support::{FakeRun, await_until};
use crate::{AudioQuality, burn_in};

const FIVE_SECONDS: Duration = Duration::from_secs(5);

fn request(direct: bool, transcode: bool, subtitle_format: SubtitleFormat) -> MasterRequest {
    MasterRequest::new(direct, transcode, subtitle_format)
}

async fn generate(f: &Fixture, id: Uuid, wanted: &MasterRequest) -> bool {
    f.hls().generate_all_playlists(id, wanted, None).await.unwrap()
}

/// A film in the directory of this node: 1080p video and English sound.
async fn film(f: &Fixture, path: &str) -> Uuid {
    f.node.media_file(path, &[video_stream(0, 1920, 1080), audio_stream(1, "eng", "English")]).await
}

fn on_start(f: &Fixture, action: impl FnMut(&[String]) + Send + 'static) {
    *f.ffmpeg.on_start.lock().unwrap() = Some(Box::new(action));
}

fn start_video_720p(f: &Fixture, id: Uuid, file_path: &str, cache_dir: &Path) {
    let transcode = f.node.transcode.clone();
    let (file_path, cache_dir) = (file_path.to_string(), cache_dir.to_path_buf());
    f.node.transcode.ensure_pass_started(
        &format!("{id}_video_720p"),
        async move { transcode.start_video_pass(&file_path, &cache_dir, VideoQuality::Q720p, false, PassRange::whole()).await },
        false,
    );
}

fn start_audio_192k(f: &Fixture, id: Uuid, file_path: &str, cache_dir: &Path) {
    let transcode = f.node.transcode.clone();
    let (file_path, cache_dir) = (file_path.to_string(), cache_dir.to_path_buf());
    f.node.transcode.ensure_pass_started(
        &format!("{id}_audio_1_192k"),
        async move {
            transcode.start_audio_pass(&file_path, &cache_dir, 1, AudioQuality::Q192k, "aac", false, PassRange::whole()).await
        },
        false,
    );
}

fn assert_contains_sequence(args: &[String], expected: &[&str]) {
    let found = args.windows(expected.len()).any(|window| window.iter().map(String::as_str).eq(expected.iter().copied()));
    assert!(found, "{args:?} should contain {expected:?}");
}

/// The arguments before the output of the one run that was started.
fn input_arguments(f: &Fixture) -> Vec<String> {
    let arguments = f.ffmpeg.arguments();
    let overwrite = arguments.iter().position(|argument| argument == "-y").expect("-y before the output");
    arguments[..overwrite].to_vec()
}

fn write_if_absent(file: &Path, content: &str) {
    use std::io::Write;
    if let Ok(mut created) = std::fs::File::options().write(true).create_new(true).open(file) {
        created.write_all(content.as_bytes()).unwrap();
    }
}

/// Waits until this many FFmpeg runs were started, and checks that no more come.
async fn assert_runs(f: &Fixture, expected: usize, what: &str) {
    await_until(FIVE_SECONDS, what, || f.ffmpeg.runs() >= expected).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(expected, f.ffmpeg.runs(), "{what}");
}

fn pass_request(id: Uuid, pass_key: String, category: &str, quality_label: &str) -> TranscodePassRequestedData {
    TranscodePassRequestedData {
        event_type: Some(EventType::TranscodePassRequested),
        media_file_id: Some(id),
        pass_key: Some(pass_key),
        pass_category: Some(category.to_string()),
        quality_label: Some(quality_label.to_string()),
        ..TranscodePassRequestedData::default()
    }
}

// ========== Master playlist ==========

#[tokio::test]
async fn get_master_playlist_direct_only() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    f.probed("/test/video.mkv", &[0.0, 5.0], 10.0);
    let wanted = request(true, false, SubtitleFormat::Webvtt);

    generate(&f, id, &wanted).await;
    let master = f.hls().get_master_playlist(id, &wanted).await.unwrap();

    assert!(master.contains("#EXTM3U"));
    assert!(master.contains("stream_video_copy.m3u8"));
    assert!(!master.contains("stream_video_720p.m3u8"));
    assert!(!master.contains("stream_video_480p.m3u8"));
    assert!(master.contains("audio-copy"));
    f.close().await;
}

#[tokio::test]
async fn get_master_playlist_transcode_only() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    f.probed("/test/video.mkv", &[0.0, 5.0], 10.0);
    let wanted = request(false, true, SubtitleFormat::Webvtt);

    generate(&f, id, &wanted).await;
    let master = f.hls().get_master_playlist(id, &wanted).await.unwrap();

    assert!(!master.contains("stream_video_copy.m3u8"));
    assert!(master.contains("stream_video_720p.m3u8"));
    assert!(master.contains("stream_video_480p.m3u8"));
    // Both transcoded variants use the same audio group (192k)
    assert!(master.contains("audio-192k"));
    assert!(!master.contains("audio-64k"));
    f.close().await;
}

#[tokio::test]
async fn get_master_playlist_transcode_with_copied_audio() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    f.probed("/test/video.mkv", &[0.0, 5.0], 10.0);
    let wanted = MasterRequest { copy_audio: true, ..request(false, true, SubtitleFormat::Srt) };

    generate(&f, id, &wanted).await;
    let master = f.hls().get_master_playlist(id, &wanted).await.unwrap();

    assert!(!master.contains("stream_video_copy.m3u8"));
    assert!(master.contains("stream_video_720p.m3u8"));
    assert!(master.contains("AUDIO=\"audio-copy\""));
    assert!(!master.contains("audio-192k"));
    // The playlist the master points at was written too, and is kept apart from the master of
    // the same request without copied audio.
    assert!(f.hls().get_stream_playlist(id, "stream_audio_1_copy.m3u8").await.unwrap().contains("#EXTINF"));
    let plain = request(false, true, SubtitleFormat::Srt);
    generate(&f, id, &plain).await;
    assert!(f.hls().get_master_playlist(id, &plain).await.unwrap().contains("audio-192k"));
    f.close().await;
}

#[tokio::test]
async fn get_master_playlist_direct_with_converted_audio() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    f.probed("/test/video.mkv", &[0.0, 5.0], 10.0);
    let wanted = MasterRequest { convert_audio: true, ..request(true, false, SubtitleFormat::Srt) };

    generate(&f, id, &wanted).await;
    let master = f.hls().get_master_playlist(id, &wanted).await.unwrap();

    assert!(master.contains("stream_video_copy.m3u8"));
    assert!(!master.contains("stream_video_720p.m3u8"));
    assert!(master.contains("AUDIO=\"audio-192k\""));
    assert!(!master.contains("audio-copy"));
    // The playlist the master points at was written too, and is kept apart from the master of
    // the same request with the audio as it is.
    assert!(f.hls().get_stream_playlist(id, "stream_audio_1_192k.m3u8").await.unwrap().contains("#EXTINF"));
    let plain = request(true, false, SubtitleFormat::Srt);
    generate(&f, id, &plain).await;
    assert!(f.hls().get_master_playlist(id, &plain).await.unwrap().contains("audio-copy"));
    f.close().await;
}

#[tokio::test]
async fn get_master_playlist_both_direct_and_transcode() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    f.probed("/test/video.mkv", &[0.0, 5.0], 10.0);
    let wanted = request(true, true, SubtitleFormat::Webvtt);

    generate(&f, id, &wanted).await;
    let master = f.hls().get_master_playlist(id, &wanted).await.unwrap();

    assert!(master.contains("stream_video_copy.m3u8"));
    assert!(master.contains("stream_video_720p.m3u8"));
    assert!(master.contains("stream_video_480p.m3u8"));
    f.close().await;
}

#[tokio::test]
async fn get_master_playlist_includes_subtitle_tracks() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    let subtitle_id = f.node.stream(id, &subtitle_stream(2, "nld", "Nederlands")).await;
    f.probed("/test/video.mkv", &[0.0, 5.0], 10.0);
    let wanted = request(true, false, SubtitleFormat::Webvtt);

    generate(&f, id, &wanted).await;
    let master = f.hls().get_master_playlist(id, &wanted).await.unwrap();

    assert!(master.contains("SUBTITLES=\"subs\""));
    assert!(master.contains("TYPE=SUBTITLES"));
    assert!(master.contains(&format!("stream_sub_{subtitle_id}")));
    f.close().await;
}

#[tokio::test]
async fn get_master_playlist_is_cached() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    f.probed("/test/video.mkv", &[0.0, 5.0], 10.0);
    let wanted = request(true, false, SubtitleFormat::Webvtt);

    generate(&f, id, &wanted).await;
    f.hls().get_master_playlist(id, &wanted).await.unwrap();
    f.hls().get_master_playlist(id, &wanted).await.unwrap();

    // ffprobe is only asked once (by the generation; the later calls hit the cache)
    assert_eq!(1, f.probes.video_timings_asked());
    f.close().await;
}

// ========== Stream playlists ==========

#[tokio::test]
async fn get_stream_playlist_for_video_720p_uses_keyframes() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[]).await;
    f.probed("/test/video.mkv", &[0.0, 5.0, 10.0], 15.0);

    let playlist = f.hls().get_stream_playlist(id, "stream_video_720p.m3u8").await.unwrap();

    assert!(playlist.contains("seg_video_720p_00000.ts"));
    assert!(playlist.contains("seg_video_720p_00001.ts"));
    assert!(playlist.contains("seg_video_720p_00002.ts"));
    assert!(playlist.contains("#EXT-X-ENDLIST"));
    f.close().await;
}

#[tokio::test]
async fn get_stream_playlist_for_audio_copy_uses_keyframed_segments() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[]).await;
    f.probed("/test/video.mkv", &[0.0, 30.0], 60.0);

    let playlist = f.hls().get_stream_playlist(id, "stream_audio_1_copy.m3u8").await.unwrap();

    assert!(playlist.contains("seg_audio_1_copy_00000.ts"));
    assert!(playlist.contains("seg_audio_1_copy_00001.ts"));
    assert!(playlist.contains("#EXT-X-ENDLIST"));
    f.close().await;
}

#[tokio::test]
async fn get_stream_playlist_for_audio_192k_uses_keyframes() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[]).await;
    f.probed("/test/video.mkv", &[0.0, 4.0], 8.0);

    let playlist = f.hls().get_stream_playlist(id, "stream_audio_1_192k.m3u8").await.unwrap();

    assert!(playlist.contains("seg_audio_1_192k_00000.ts"));
    assert!(playlist.contains("seg_audio_1_192k_00001.ts"));
    f.close().await;
}

#[tokio::test]
async fn get_stream_playlist_unknown_filename_throws() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[]).await;

    // Rejected on the filename alone, before anything is probed.
    let refused = f.hls().get_stream_playlist(id, "stream_unknown_foo.m3u8").await;

    assert!(matches!(refused, Err(HlsError::BadRequest(_))), "{refused:?}");
    assert_eq!(0, f.probes.video_timings_asked());
    f.close().await;
}

#[tokio::test]
async fn get_stream_playlist_is_cached() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[]).await;
    f.probed("/test/video.mkv", &[0.0, 5.0], 10.0);

    f.hls().get_stream_playlist(id, "stream_video_720p.m3u8").await.unwrap();
    f.hls().get_stream_playlist(id, "stream_video_720p.m3u8").await.unwrap();

    assert_eq!(1, f.probes.video_timings_asked());
    f.close().await;
}

#[tokio::test]
async fn vod_playlist_has_correct_target_duration() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[]).await;
    // Segments: 0-7s (7s), 7-10s (3s) → max=7 → target=7
    f.probed("/test/video.mkv", &[0.0, 7.0], 10.0);

    let playlist = f.hls().get_stream_playlist(id, "stream_video_720p.m3u8").await.unwrap();

    assert!(playlist.contains("#EXT-X-TARGETDURATION:7"));
    f.close().await;
}

#[tokio::test]
async fn vod_playlist_throws_when_no_keyframes() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[]).await;
    f.probed("/test/video.mkv", &[], 10.0);

    let failed = f.hls().get_stream_playlist(id, "stream_video_720p.m3u8").await;

    assert!(matches!(failed, Err(HlsError::Internal(_))), "{failed:?}");
    f.close().await;
}

// ========== Background pass management ==========

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_segments_of_same_quality_start_only_one_pass() {
    let Some(f) = Fixture::create().await else { return };
    let id = Uuid::new_v4();
    let cache_dir = f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0, 10.0]));

    let (pass_started, has_started) = mpsc::channel::<()>();
    let (release_pass, until_released) = mpsc::channel::<()>();
    let dir = cache_dir.clone();
    on_start(&f, move |_| {
        pass_started.send(()).unwrap();
        let _ = until_released.recv_timeout(FIVE_SECONDS);
        std::fs::write(dir.join("seg_video_720p_00000.ts"), "video-data-0").unwrap();
        std::fs::write(dir.join("seg_video_720p_00001.ts"), "video-data-1").unwrap();
    });

    // The pass is started explicitly, as the consumer of the event does.
    start_video_720p(&f, id, "/test/video.mkv", &cache_dir);
    tokio::task::spawn_blocking(move || has_started.recv_timeout(Duration::from_secs(3)).unwrap()).await.unwrap();

    let (first, second) = (f.hls().clone(), f.hls().clone());
    let first = tokio::spawn(async move { first.get_video_segment(id, "seg_video_720p_00000.ts").await });
    let second = tokio::spawn(async move { second.get_video_segment(id, "seg_video_720p_00001.ts").await });

    release_pass.send(()).unwrap();

    tokio::time::timeout(FIVE_SECONDS, first).await.unwrap().unwrap().unwrap();
    tokio::time::timeout(FIVE_SECONDS, second).await.unwrap().unwrap().unwrap();

    // Only ONE FFmpeg pass started for both segments of the same quality
    assert_eq!(1, f.ffmpeg.runs());
    f.close().await;
}

#[tokio::test]
async fn bookkeeping_is_bounded_by_quality_count() {
    let Some(f) = Fixture::create().await else { return };
    let id = Uuid::new_v4();
    let cache_dir = f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));
    let dir = cache_dir.clone();
    on_start(&f, move |_| {
        for index in 0..2 {
            std::fs::write(dir.join(format!("seg_video_720p_{index:05}.ts")), "data").unwrap();
        }
    });

    start_video_720p(&f, id, "/test/video.mkv", &cache_dir);
    for index in 0..2 {
        f.hls().get_video_segment(id, &format!("seg_video_720p_{index:05}.ts")).await.unwrap();
    }

    // One entry per quality level (not one per segment)
    assert!(locked(&f.hls().planners).len() <= 1, "one planner per quality, not per segment");
    assert_eq!(1, f.ffmpeg.runs());
    f.close().await;
}

#[tokio::test]
async fn audio_and_video_passes_are_independent() {
    let Some(f) = Fixture::create().await else { return };
    let id = Uuid::new_v4();
    let cache_dir = f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));
    let dir = cache_dir.clone();
    on_start(&f, move |arguments| {
        if arguments.iter().any(|argument| argument.contains("seg_video_720p_")) {
            std::fs::write(dir.join("seg_video_720p_00000.ts"), "video-data").unwrap();
        } else {
            std::fs::write(dir.join("seg_audio_1_192k_00000.ts"), "audio-data").unwrap();
        }
    });

    start_video_720p(&f, id, "/test/video.mkv", &cache_dir);
    start_audio_192k(&f, id, "/test/video.mkv", &cache_dir);

    let video = f.hls().get_video_segment(id, "seg_video_720p_00000.ts").await.unwrap();
    let audio = f.hls().get_audio_segment(id, "seg_audio_1_192k_00000.ts").await.unwrap();

    assert_eq!(2, f.ffmpeg.runs());
    assert!(video.to_string_lossy().contains("seg_video_720p_00000.ts"));
    assert!(audio.to_string_lossy().contains("seg_audio_1_192k_00000.ts"));
    f.close().await;
}

// ========== Audio COPY segment ==========

const COPY_SEGMENT: &str = "seg_audio_0.000000_60.000000_1_copy.ts";

/// On-demand generation writes to a `.part` sibling that is moved into place — the FFmpeg that
/// runs nothing must do the same.
fn writes_the_part_file(f: &Fixture, cache_dir: &Path) {
    let part = cache_dir.join(format!("{COPY_SEGMENT}.part"));
    on_start(f, move |_| std::fs::write(&part, "audio-copy-data").unwrap());
}

#[tokio::test]
async fn get_audio_segment_copy_mode_generates_on_demand() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[]).await;
    writes_the_part_file(&f, &f.existing_cache_dir(id));

    let result = f.hls().get_audio_segment(id, COPY_SEGMENT).await.unwrap();

    assert!(result.to_string_lossy().ends_with(COPY_SEGMENT));
    assert_eq!("audio-copy-data", std::fs::read_to_string(result).unwrap());
    f.close().await;
}

#[tokio::test]
async fn get_audio_segment_copy_mode_is_cached() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[]).await;
    writes_the_part_file(&f, &f.existing_cache_dir(id));

    f.hls().get_audio_segment(id, COPY_SEGMENT).await.unwrap();
    f.hls().get_audio_segment(id, COPY_SEGMENT).await.unwrap();

    // FFmpeg is only called once (the second call hits the cache)
    assert_eq!(1, f.ffmpeg.runs());
    f.close().await;
}

// ========== Hardware acceleration ==========

#[tokio::test]
async fn vaapi_mode_starts_video_pass_normally() {
    let Some(f) = Fixture::create_with(|settings| settings.hwaccel = "vaapi".to_string()).await else { return };
    let id = Uuid::new_v4();
    let cache_dir = f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));
    let dir = cache_dir.clone();
    on_start(&f, move |_| std::fs::write(dir.join("seg_video_720p_00000.ts"), "video-data").unwrap());

    start_video_720p(&f, id, "/test/video.mkv", &cache_dir);
    f.hls().get_video_segment(id, "seg_video_720p_00000.ts").await.unwrap();

    assert_eq!(1, f.ffmpeg.runs());
    // -vaapi_device must precede -i, and the VAAPI encoder + hwupload filter must be used.
    assert_contains_sequence(&input_arguments(&f), &["-vaapi_device", "/dev/dri/renderD128"]);
    let output = f.ffmpeg.output_arguments();
    assert_contains_sequence(&output, &["-c:v", "h264_vaapi"]);
    assert_contains_sequence(&output, &["-vf", "scale=1280:720,format=nv12,hwupload"]);
    f.close().await;
}

#[tokio::test]
async fn nvdec_mode_starts_video_pass_normally() {
    let Some(f) = Fixture::create_with(|settings| settings.hwaccel = "nvdec".to_string()).await else { return };
    let id = Uuid::new_v4();
    let cache_dir = f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));
    let dir = cache_dir.clone();
    on_start(&f, move |_| std::fs::write(dir.join("seg_video_720p_00000.ts"), "video-data").unwrap());

    start_video_720p(&f, id, "/test/video.mkv", &cache_dir);
    f.hls().get_video_segment(id, "seg_video_720p_00000.ts").await.unwrap();

    assert_eq!(1, f.ffmpeg.runs());
    // CUDA decode is requested on the input; the NVENC encoder and cuda scaler on the output.
    assert_contains_sequence(&input_arguments(&f), &["-hwaccel", "cuda"]);
    assert_contains_sequence(&input_arguments(&f), &["-hwaccel_output_format", "cuda"]);
    let output = f.ffmpeg.output_arguments();
    assert_contains_sequence(&output, &["-c:v", "h264_nvenc"]);
    assert_contains_sequence(&output, &["-vf", "scale_cuda=1280:720:format=nv12"]);
    assert_contains_sequence(&output, &["-preset", "fast"]);
    f.close().await;
}

#[tokio::test]
async fn hwaccel_does_not_affect_audio_pass() {
    let Some(f) = Fixture::create_with(|settings| settings.hwaccel = "vaapi".to_string()).await else { return };
    let id = Uuid::new_v4();
    let cache_dir = f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));
    let dir = cache_dir.clone();
    on_start(&f, move |_| std::fs::write(dir.join("seg_audio_1_192k_00000.ts"), "audio-data").unwrap());

    start_audio_192k(&f, id, "/test/video.mkv", &cache_dir);
    f.hls().get_audio_segment(id, "seg_audio_1_192k_00000.ts").await.unwrap();

    assert_eq!(1, f.ffmpeg.runs());
    // An audio-only pass never touches the video hardware, whatever the hwaccel setting is.
    assert!(!input_arguments(&f).iter().any(|argument| argument == "-vaapi_device"));
    f.close().await;
}

// ========== Concurrent file limit ==========

#[tokio::test]
async fn multiple_passes_for_same_file_use_only_one_slot() {
    // With max=1, two quality passes for the same file both succeed because they share a slot.
    let Some(f) = Fixture::create_with(|settings| settings.max_concurrent_files = 1).await else { return };
    let id = Uuid::new_v4();
    let cache_dir = f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));
    let dir = cache_dir.clone();
    on_start(&f, move |_| {
        write_if_absent(&dir.join("seg_video_720p_00000.ts"), "video-data");
        write_if_absent(&dir.join("seg_audio_1_192k_00000.ts"), "audio-data");
    });

    start_video_720p(&f, id, "/test/video.mkv", &cache_dir);
    start_audio_192k(&f, id, "/test/video.mkv", &cache_dir);

    f.hls().get_video_segment(id, "seg_video_720p_00000.ts").await.unwrap();
    f.hls().get_audio_segment(id, "seg_audio_1_192k_00000.ts").await.unwrap();
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn second_file_waits_when_limit_reached() {
    // With max=1: file 1 holds the slot; file 2 must wait until file 1 is done
    let Some(f) = Fixture::create_with(|settings| {
        settings.max_concurrent_files = 1;
        settings.segment_timeout = Duration::from_millis(10_000);
    })
    .await
    else {
        return;
    };
    let (id1, id2) = (Uuid::new_v4(), Uuid::new_v4());
    let (cache_dir1, cache_dir2) = (f.existing_cache_dir(id1), f.existing_cache_dir(id2));
    f.probes.told.video_timing("/test/video1.mkv", timing(&[0.0, 5.0]));
    f.probes.told.video_timing("/test/video2.mkv", timing(&[0.0, 5.0]));

    let (file1_started, file1_has_started) = mpsc::channel::<()>();
    let (release_file1, until_file1_released) = mpsc::channel::<()>();
    let released = Arc::new(AtomicBool::new(false));
    let file2_ran_while_file1_active = Arc::new(AtomicBool::new(false));
    let pass_order = AtomicUsize::new(0);
    let (dir1, dir2) = (cache_dir1.clone(), cache_dir2.clone());
    let (was_released, ran_early) = (released.clone(), file2_ran_while_file1_active.clone());
    on_start(&f, move |_| {
        if pass_order.fetch_add(1, Ordering::SeqCst) == 0 {
            // The pass of file 1: signal started, then wait
            file1_started.send(()).unwrap();
            let _ = until_file1_released.recv_timeout(FIVE_SECONDS);
            std::fs::write(dir1.join("seg_video_720p_00000.ts"), "data1").unwrap();
        } else {
            // The pass of file 2: check that the slot of file 1 has been released
            ran_early.store(!was_released.load(Ordering::SeqCst), Ordering::SeqCst);
            std::fs::write(dir2.join("seg_video_720p_00000.ts"), "data2").unwrap();
        }
    });

    start_video_720p(&f, id1, "/test/video1.mkv", &cache_dir1);
    tokio::task::spawn_blocking(move || file1_has_started.recv_timeout(Duration::from_secs(3)).unwrap()).await.unwrap();

    let first = f.hls().clone();
    let first = tokio::spawn(async move { first.get_video_segment(id1, "seg_video_720p_00000.ts").await });

    // File 2 starts while file 1 holds the slot — it is queued. Its pass is registered at once,
    // so the segment request below finds somebody working on it.
    start_video_720p(&f, id2, "/test/video2.mkv", &cache_dir2);
    let second = f.hls().clone();
    let second = tokio::spawn(async move { second.get_video_segment(id2, "seg_video_720p_00000.ts").await });

    await_until(FIVE_SECONDS, "the pass of file 2 is registered", || {
        f.node.transcode.is_pass_active(&format!("{id2}_video_720p"))
    })
    .await;
    released.store(true, Ordering::SeqCst);
    release_file1.send(()).unwrap();

    tokio::time::timeout(FIVE_SECONDS, first).await.unwrap().unwrap().unwrap();
    tokio::time::timeout(FIVE_SECONDS, second).await.unwrap().unwrap().unwrap();

    assert!(!file2_ran_while_file1_active.load(Ordering::SeqCst), "file 2 should have waited for the slot of file 1");
    assert_eq!(2, f.ffmpeg.runs());
    f.close().await;
}

#[tokio::test]
async fn slot_is_released_after_all_passes_complete() {
    let Some(f) = Fixture::create_with(|settings| settings.max_concurrent_files = 1).await else { return };
    let id = Uuid::new_v4();
    let cache_dir = f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));
    let dir = cache_dir.clone();
    on_start(&f, move |_| std::fs::write(dir.join("seg_video_720p_00000.ts"), "data").unwrap());

    start_video_720p(&f, id, "/test/video.mkv", &cache_dir);
    // The pass was started here, not through a request: until it has taken its place the
    // request side sees nobody working on the rendition and would ask for a pass itself (a
    // duplicate the transcoder ignores, but one this test has no media file row for).
    let segment = cache_dir.join("seg_video_720p_00000.ts");
    await_until(FIVE_SECONDS, "the segment is there", || segment.exists()).await;
    f.hls().get_video_segment(id, "seg_video_720p_00000.ts").await.unwrap();

    // After all passes of the file are done, the slot is back.
    await_until(FIVE_SECONDS, "the slot is released after all passes complete", || {
        f.node.transcode.capacity().file_slots_in_use == 0
    })
    .await;
    assert_eq!(1, f.node.transcode.capacity().file_slots);
    f.close().await;
}

#[tokio::test]
async fn failed_pass_is_restarted_on_next_request() {
    let Some(f) = Fixture::create().await else { return };
    let id = Uuid::new_v4();
    let cache_dir = f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));

    // First pass: fails
    f.ffmpeg.behaves(FakeRun::Fails("Simulated FFmpeg crash".to_string()));
    start_video_720p(&f, id, "/test/video.mkv", &cache_dir);
    let failed = f.hls().get_video_segment(id, "seg_video_720p_00000.ts").await;
    assert!(matches!(failed, Err(HlsError::Unavailable(_))), "{failed:?}");

    // Second pass: restarts because the first one ended in failure
    f.ffmpeg.behaves(FakeRun::Completed);
    let dir = cache_dir.clone();
    on_start(&f, move |_| std::fs::write(dir.join("seg_video_720p_00000.ts"), "data").unwrap());
    start_video_720p(&f, id, "/test/video.mkv", &cache_dir);
    f.hls().get_video_segment(id, "seg_video_720p_00000.ts").await.unwrap();
    assert_eq!(2, f.ffmpeg.runs());
    f.close().await;
}

// ========== startAllPasses ==========

#[tokio::test]
async fn start_all_passes_transcode_only_starts_four_passes() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));

    f.hls().start_all_passes(id, false, true, PassFilter::none(), None).await.unwrap();

    // 720p + 480p video, 192k + 64k audio
    assert_runs(&f, 4, "all 4 passes should have started").await;
    f.close().await;
}

#[tokio::test]
async fn start_all_passes_direct_starts_copy_video_and_copy_audio_passes() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    let cache_dir = f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));
    // Copied audio is a segmented background pass just like copied video, so a direct-only
    // warm-up starts exactly two passes: video copy + audio copy.
    on_start(&f, move |_| std::fs::write(cache_dir.join("seg_video_copy_00000.ts"), "data").unwrap());

    f.hls().start_all_passes(id, true, false, PassFilter::none(), None).await.unwrap();

    assert_runs(&f, 2, "the copy of the video and of the audio").await;
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_all_passes_skips_already_active_pass() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    let cache_dir = f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));

    // The 720p pass announces that it runs and is held there until the others were asked for.
    let (in_execute, is_in_execute) = mpsc::channel::<()>();
    let hold = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let (held, dir) = (hold.clone(), cache_dir.clone());
    on_start(&f, move |_| {
        let _ = in_execute.send(());
        let (released, changed) = &*held;
        let _ = changed.wait_timeout_while(released.lock().unwrap(), FIVE_SECONDS, |released| !*released).unwrap();
        std::fs::write(dir.join("seg_video_720p_00000.ts"), "data").unwrap();
        std::fs::write(dir.join("seg_video_480p_00000.ts"), "data").unwrap();
        std::fs::write(dir.join("seg_audio_1_192k_00000.ts"), "data").unwrap();
        std::fs::write(dir.join("seg_audio_1_64k_00000.ts"), "data").unwrap();
    });

    start_video_720p(&f, id, "/test/video.mkv", &cache_dir);
    tokio::task::spawn_blocking(move || is_in_execute.recv_timeout(Duration::from_secs(3)).expect("720p pass should be running"))
        .await
        .unwrap();

    // 720p is running; start_all_passes must skip it
    f.hls().start_all_passes(id, false, true, PassFilter::none(), None).await.unwrap();
    *hold.0.lock().unwrap() = true;
    hold.1.notify_all();

    // 1 (manual 720p) + 3 (480p + 192k + 64k) = 4 in total; 720p is NOT restarted
    assert_runs(&f, 4, "all passes should complete, 720p only once").await;
    f.close().await;
}

#[tokio::test]
async fn start_all_passes_with_two_audio_streams_starts_six_passes() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    f.node.stream(id, &audio_stream(2, "nld", "Dutch")).await;
    f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));

    f.hls().start_all_passes(id, false, true, PassFilter::none(), None).await.unwrap();

    // 720p + 480p video, 192k×2 + 64k×2 audio
    assert_runs(&f, 6, "all 6 passes should have started").await;
    f.close().await;
}

#[tokio::test]
async fn pre_transcode_finishes_all_passes_even_when_only_one_may_run_at_a_time() {
    // Only one background pass fits at a time, so five of the six passes are dropped at request
    // time. Each finished pass must pull in the next one, or the file would need six
    // pre-transcode cycles to complete.
    let Some(f) = Fixture::create_with(|settings| settings.max_background_passes = 1).await else { return };
    f.hls().register_background_pass_resume();
    let id = film(&f, "/test/video.mkv").await;
    f.node.stream(id, &audio_stream(2, "nld", "Dutch")).await;
    f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));

    f.hls().start_all_passes(id, false, true, PassFilter::none(), None).await.unwrap();

    await_until(Duration::from_secs(30), "all 6 passes should have run despite the budget of 1", || f.ffmpeg.runs() >= 6).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(6, f.ffmpeg.runs());
    f.close().await;
}

fn languages(tags: &[&str]) -> Vec<String> {
    tags.iter().map(|tag| tag.to_string()).collect()
}

#[tokio::test]
async fn pre_transcode_only_transcodes_the_preferred_languages_at_192k() {
    // The case this filter exists for: an episode with seven audio streams used to cost
    // 2 video + 7 x 2 audio = 16 passes. With the users' languages known it is 4.
    let Some(f) = Fixture::create().await else { return };
    let id = f
        .node
        .media_file(
            "/test/video.mkv",
            &[
                video_stream(0, 1920, 1080),
                audio_stream(1, "eng", "English"),
                audio_stream(2, "nld", "Dutch"),
                audio_stream(3, "fra", "French"),
                audio_stream(4, "deu", "German"),
                audio_stream(5, "spa", "Spanish"),
                audio_stream(6, "ita", "Italian"),
                audio_stream(7, "pol", "Polish"),
            ],
        )
        .await;
    f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));

    let filter = PassFilter::pre_transcode(Some(&languages(&["nl", "en"])), None);
    f.hls().start_all_passes(id, false, true, filter, None).await.unwrap();

    // 720p + 480p + audio_1_192k (eng) + audio_2_192k (nld). No 64k: no master points at it.
    assert_runs(&f, 4, "720p, 480p and the two preferred audio streams").await;
    let outputs: Vec<String> = f.ffmpeg.started.lock().unwrap().iter().map(|(_, arguments)| arguments.join(" ")).collect();
    for prefix in ["seg_video_720p_", "seg_video_480p_", "seg_audio_1_192k_", "seg_audio_2_192k_"] {
        assert!(outputs.iter().any(|arguments| arguments.contains(prefix)), "{prefix} in {outputs:?}");
    }
    f.close().await;
}

#[tokio::test]
async fn pre_transcode_falls_back_to_the_first_audio_stream_when_no_language_matches() {
    let Some(f) = Fixture::create().await else { return };
    let id = f
        .node
        .media_file(
            "/test/video.mkv",
            &[video_stream(0, 1920, 1080), audio_stream(1, "jpn", "Japanese"), audio_stream(2, "kor", "Korean")],
        )
        .await;
    f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));

    let filter = PassFilter::pre_transcode(Some(&languages(&["nl", "en"])), None);
    f.hls().start_all_passes(id, false, true, filter, None).await.unwrap();

    // 720p + 480p + the first audio stream at 192k
    assert_runs(&f, 3, "a warm file must not be mute").await;
    f.close().await;
}

#[tokio::test]
async fn pre_transcode_honours_the_users_video_quality_cap() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[video_stream(0, 1920, 1080), audio_stream(1, "nld", "Dutch")]).await;
    f.existing_cache_dir(id);
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));

    let filter = PassFilter::pre_transcode(Some(&languages(&["nl"])), Some(480));
    f.hls().start_all_passes(id, false, true, filter, None).await.unwrap();

    // 480p only (720p exceeds the cap) + the Dutch audio stream at 192k
    assert_runs(&f, 2, "480p and the Dutch sound").await;
    f.close().await;
}

// ========== generateAllPlaylists edge cases ==========

#[tokio::test]
async fn a_duplicate_request_does_not_wait_for_the_generation_that_is_running() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/slow.mkv").await;
    f.probed("/test/slow.mkv", &[0.0, 5.0], 10.0);
    let (scanning, release) = (Arc::new(Semaphore::new(0)), Arc::new(Semaphore::new(0)));
    *f.probes.video_timing_gate.lock().unwrap() = Some((scanning.clone(), release.clone()));
    let wanted = request(true, false, SubtitleFormat::Webvtt);

    let (hls, asked) = (f.hls().clone(), wanted.clone());
    let first = tokio::spawn(async move { hls.generate_all_playlists(id, &asked, None).await });
    tokio::time::timeout(Duration::from_secs(10), scanning.acquire()).await.unwrap().unwrap().forget();

    // The re-sent event of the same viewer: it must come back at once, not sit on a second
    // consumer for as long as the scan runs.
    let duplicate = tokio::time::timeout(FIVE_SECONDS, f.hls().generate_all_playlists(id, &wanted, None)).await.unwrap();
    assert!(!duplicate.unwrap());

    release.add_permits(100);
    assert!(tokio::time::timeout(Duration::from_secs(10), first).await.unwrap().unwrap().unwrap());
    // And once it is done the next request is an ordinary cache hit again.
    assert!(generate(&f, id, &wanted).await);
    assert_eq!(1, f.probes.video_timings_asked());
    f.close().await;
}

#[tokio::test]
async fn a_playlist_written_meanwhile_by_another_thread_keeps_its_segments() {
    let Some(f) = Fixture::create().await else { return };
    // Learn the name of the audio playlist from an ordinary run.
    let reference = film(&f, "/test/reference.mkv").await;
    f.probed("/test/reference.mkv", &[0.0, 5.0], 10.0);
    f.probed("/test/raced.mkv", &[0.0, 5.0], 10.0);
    let wanted = request(true, false, SubtitleFormat::Webvtt);
    generate(&f, reference, &wanted).await;
    let audio_playlist = std::fs::read_dir(f.cache_dir(reference))
        .unwrap()
        .flatten()
        .map(|file| file.file_name().to_string_lossy().into_owned())
        .find(|name| name.starts_with("stream_audio_"))
        .unwrap();
    let rendition = audio_playlist.strip_prefix("stream_").unwrap().strip_suffix(".m3u8").unwrap();
    let segment = format!("seg_{rendition}_00000.ts");

    // Now a file for which, while this request is still probing the audio, another one
    // publishes that playlist and a pass writes its first segment.
    let id = film(&f, "/test/raced.mkv").await;
    let cache_dir = f.cache_dir(id);
    let by_the_other = format!("{}\n#written-by-the-other-thread\n", playlist::GRID_TAG);
    let (dir, name, segment_name, content) = (cache_dir.clone(), audio_playlist.clone(), segment.clone(), by_the_other.clone());
    *f.probes.on_stream_ends.lock().unwrap() = Some(Box::new(move |file_path| {
        if file_path == "/test/raced.mkv" {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(&name), &content).unwrap();
            std::fs::write(dir.join(&segment_name), "segment").unwrap();
        }
    }));

    generate(&f, id, &wanted).await;

    assert_eq!(by_the_other, std::fs::read_to_string(cache_dir.join(&audio_playlist)).unwrap());
    assert!(cache_dir.join(&segment).exists(), "the segment of the current playlist was deleted");
    let left_behind = std::fs::read_dir(&cache_dir).unwrap().flatten().any(|file| file.file_name().to_string_lossy().ends_with(".tmp"));
    assert!(!left_behind, "a temp file was left behind");
    f.close().await;
}

#[tokio::test]
async fn generate_all_playlists_is_no_op_when_already_cached() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    f.probed("/test/video.mkv", &[0.0, 5.0], 10.0);
    let wanted = request(true, false, SubtitleFormat::Webvtt);

    // The first call generates the cache; the second does not ask ffprobe again.
    generate(&f, id, &wanted).await;
    let finds = f.node.finds();
    generate(&f, id, &wanted).await;

    assert_eq!(1, f.probes.video_timings_asked());
    assert_eq!(finds, f.node.finds(), "a duplicate request stays free of the database");
    f.close().await;
}

#[tokio::test]
async fn generate_all_playlists_skips_when_no_stream_entries() {
    let Some(f) = Fixture::create().await else { return };
    // A media file without streams → a master playlist without EXT-X-MEDIA or EXT-X-STREAM-INF
    let id = f.node.media_file("/test/video.mkv", &[]).await;

    // Does not fail, but does not write a cache file either
    generate(&f, id, &request(true, false, SubtitleFormat::Webvtt)).await;

    let cache_file = f.cache_dir(id).join("master_d1_t0_sWEBVTT.m3u8");
    assert!(!cache_file.exists(), "a master playlist without streams is not cached");
    f.close().await;
}

/// A film in a directory of another node, which is reached at `remote_url`; what ffprobe is
/// given for it answers as a film of ten seconds.
async fn remote_film(f: &Fixture, remote_url: &str) -> Uuid {
    let directory = f.node.local_directory("remote-node", remote_url, "remote-dir", "/remote").await;
    let id = f
        .node
        .media_file_in(directory, "/remote/video.mkv", &[video_stream(0, 1920, 1080), audio_stream(1, "eng", "English")])
        .await;
    f.probed(&format!("{remote_url}/mediaFile/{id}/download?token=node-token-123"), &[0.0, 5.0], 10.0);
    id
}

#[tokio::test]
async fn generate_all_playlists_uploads_to_remote_node() {
    let Some(f) = Fixture::create().await else { return };
    let (remote_url, remote) = peer().await;
    let id = remote_film(&f, &remote_url).await;

    generate(&f, id, &request(true, false, SubtitleFormat::Webvtt)).await;

    let uploads = remote.uploads.lock().unwrap().clone();
    assert!(!uploads.is_empty());
    assert!(uploads.iter().all(|(media_file, _)| *media_file == id.to_string()), "{uploads:?}");
    // The master goes last: once that is there, the others are too.
    assert_eq!(Some("master_d1_t0_sWEBVTT.m3u8"), remote.names().last().map(String::as_str));
    assert!(remote.names().contains(&"stream_video_copy.m3u8".to_string()));
    f.close().await;
}

/// The owner played the file itself before: the node that asks now has nothing yet.
#[tokio::test]
async fn playlists_that_are_there_already_are_sent_to_a_node_that_asks_for_them() {
    let Some(f) = Fixture::create().await else { return };
    let (asking_url, asking) = peer().await;
    let id = film(&f, "/test/video.mkv").await;
    f.probed("/test/video.mkv", &[0.0, 5.0], 10.0);
    let wanted = request(true, false, SubtitleFormat::Webvtt);
    generate(&f, id, &wanted).await;
    assert_eq!(0, asking.attempts.load(Ordering::SeqCst));

    assert!(f.hls().generate_all_playlists(id, &wanted, Some(&asking_url)).await.unwrap());

    let names = asking.names();
    let video = names.iter().position(|name| name == "stream_video_copy.m3u8").expect("the playlist of the video");
    let master = names.iter().position(|name| name == "master_d1_t0_sWEBVTT.m3u8").expect("the master");
    assert!(video < master, "{names:?}");
    assert_eq!(master, names.len() - 1, "{names:?}");
    f.close().await;
}

// ========== sound for a television ==========

#[tokio::test]
async fn a_master_with_ac3_has_every_playlist_it_names() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[video_stream(0, 1920, 1080), sound(1, "truehd", "eng", "truehd")]).await;
    let ac3 = f.node.stream(id, &sound(2, "ac3", "eng", "ac3")).await;
    f.probed("/test/video.mkv", &[0.0, 5.0], 10.0);
    let wanted = MasterRequest {
        convert_audio: true,
        convert_to_ac3: true,
        default_audio: Some(ac3),
        ..request(true, false, SubtitleFormat::Srt)
    };

    generate(&f, id, &wanted).await;
    let master = f.hls().get_master_playlist(id, &wanted).await.unwrap();

    assert!(f.node.events.playlists_asked().is_empty());
    assert!(master.contains("audio-ac3"), "{master}");
    let named: Vec<&str> = master
        .split(|character: char| !(character.is_alphanumeric() || character == '_' || character == '.'))
        .filter(|word| word.starts_with("stream_") && word.ends_with(".m3u8"))
        .collect();
    assert_eq!(3, named.len(), "{master}");
    for playlist in named {
        assert!(f.cache_dir(id).join(playlist).exists(), "{playlist}");
    }
    f.close().await;
}

#[tokio::test]
async fn a_default_track_the_file_does_not_have_is_left_out_of_the_request() {
    let Some(f) = Fixture::create_with(|settings| settings.master_playlist_timeout = Duration::from_millis(100)).await
    else {
        return;
    };
    let id = f.node.media_file("/test/video.mkv", &[video_stream(0, 1920, 1080)]).await;
    let track = f.node.stream(id, &sound(1, "ac3", "eng", "ac3")).await;
    let wanted = MasterRequest {
        convert_audio: true,
        convert_to_ac3: true,
        fmp4_audio: true,
        default_audio: Some(track),
        ..request(true, false, SubtitleFormat::Srt)
    };

    let timed_out = f.hls().get_master_playlist(id, &wanted).await;
    assert!(matches!(timed_out, Err(HlsError::Unavailable(_))), "{timed_out:?}");
    let unknown_track = MasterRequest { default_audio: Some(Uuid::new_v4()), ..wanted.clone() };
    let timed_out = f.hls().get_master_playlist(id, &unknown_track).await;
    assert!(matches!(timed_out, Err(HlsError::Unavailable(_))), "{timed_out:?}");

    let sent = f.node.events.playlists_asked();
    assert_eq!(Some(track), sent.first().unwrap().default_audio_stream_id);
    assert_eq!(None, sent.last().unwrap().default_audio_stream_id);
    // What is sent asks the transcoding node for the very same.
    assert_eq!(wanted, MasterRequest::of(sent.first().unwrap()).unwrap());
    f.close().await;
}

// ========== burned-in subtitles ==========

#[tokio::test]
async fn get_master_playlist_with_a_burned_in_subtitle_serves_its_own_renditions() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    let subtitle_id = f.node.stream(id, &subtitle_stream(2, "nld", "Nederlands")).await;
    f.probed("/test/video.mkv", &[0.0, 5.0], 10.0);

    let burning = MasterRequest { burn_subtitle: Some(subtitle_id), ..request(true, true, SubtitleFormat::Webvtt) };
    generate(&f, id, &burning).await;
    // Whatever else the request said, it is the same master: a subtitle in the picture leaves
    // only the re-encoded variants.
    let otherwise = MasterRequest {
        convert_audio: true,
        fmp4: true,
        burn_subtitle: Some(subtitle_id),
        ..request(false, false, SubtitleFormat::Srt)
    };
    let master = f.hls().get_master_playlist(id, &otherwise).await.unwrap();

    assert!(master.contains(&format!("stream_video_720p-burn-{subtitle_id}.m3u8")));
    assert!(master.contains(&format!("stream_video_480p-burn-{subtitle_id}.m3u8")));
    assert!(!master.contains("stream_video_copy.m3u8"));
    assert!(!master.contains("TYPE=SUBTITLES"));
    assert!(f.node.events.playlists_asked().is_empty());
    let playlist = f.hls().get_stream_playlist(id, &format!("stream_video_720p-burn-{subtitle_id}.m3u8")).await.unwrap();
    assert!(playlist.contains(&format!("seg_video_720p-burn-{subtitle_id}_00001.ts")));
    // The master of the same file without a burned-in subtitle is another one.
    let plain = request(true, true, SubtitleFormat::Webvtt);
    generate(&f, id, &plain).await;
    assert!(f.hls().get_master_playlist(id, &plain).await.unwrap().contains("stream_video_copy.m3u8"));
    f.close().await;
}

#[tokio::test]
async fn get_master_playlist_refuses_to_burn_in_what_is_no_subtitle_of_the_file() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    let wanted = MasterRequest { burn_subtitle: Some(Uuid::new_v4()), ..request(true, true, SubtitleFormat::Webvtt) };

    let refused = f.hls().get_master_playlist(id, &wanted).await;

    assert!(matches!(refused, Err(HlsError::BadRequest(_))), "{refused:?}");
    assert!(f.node.events.playlists_asked().is_empty());
    f.close().await;
}

struct NoLibass;

impl BurnInSupport for NoLibass {
    fn text(&self) -> bool {
        false
    }

    fn bitmap(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn get_master_playlist_refuses_text_on_an_ffmpeg_without_libass() {
    let setup = Setup { burn_in_support: Some(Arc::new(NoLibass)) };
    let Some(f) = Fixture::set_up(|_| {}, setup).await else { return };
    let id = f.node.media_file("/test/video.mkv", &[video_stream(0, 1920, 1080)]).await;
    let subtitle_id = f.node.stream(id, &subtitle_stream(2, "nld", "Nederlands")).await;
    let wanted = MasterRequest { burn_subtitle: Some(subtitle_id), ..request(true, true, SubtitleFormat::Webvtt) };

    let refused = f.hls().get_master_playlist(id, &wanted).await;

    assert!(matches!(refused, Err(HlsError::BurnInUnavailable(_))), "{refused:?}");
    assert_eq!(409, refused.unwrap_err().http_status());
    assert!(f.node.events.playlists_asked().is_empty());
    f.close().await;
}

#[tokio::test]
async fn a_burn_in_master_request_carries_the_subtitle_to_the_transcoding_node() {
    let Some(f) = Fixture::create_with(|settings| settings.master_playlist_timeout = Duration::from_millis(100)).await
    else {
        return;
    };
    let id = f.node.media_file("/test/video.mkv", &[video_stream(0, 1920, 1080)]).await;
    let subtitle_id = f.node.stream(id, &subtitle_stream(2, "nld", "Nederlands")).await;
    let wanted = MasterRequest { burn_subtitle: Some(subtitle_id), ..request(true, true, SubtitleFormat::Webvtt) };

    let timed_out = f.hls().get_master_playlist(id, &wanted).await;

    assert!(matches!(timed_out, Err(HlsError::Unavailable(_))), "{timed_out:?}");
    let sent = f.node.events.playlists_asked();
    assert_eq!(Some(subtitle_id), sent.last().unwrap().burn_subtitle_stream_id);
    f.close().await;
}

#[tokio::test]
async fn start_pass_with_a_burn_label_draws_the_subtitle_into_that_quality() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[video_stream(0, 1920, 1080)]).await;
    let mut pgs = subtitle_stream(3, "eng", "English");
    pgs.codec_type = "SUBTITLE";
    pgs.codec_name = "hdmv_pgs_subtitle";
    let subtitle_id = f.node.stream(id, &pgs).await;
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0]));
    let label = burn_in::label(VideoQuality::Q720p, subtitle_id);
    let pass_key = format!("{id}_video_{label}");

    f.hls().start_pass(&pass_request(id, pass_key, "video", &label)).await.unwrap();

    await_until(FIVE_SECONDS, "the burn-in pass ran", || f.ffmpeg.runs() == 1).await;
    let arguments = f.ffmpeg.output_arguments().join(" ");
    assert!(arguments.contains("[0:3]scale=1920:-2[burn];[0:v:0][burn]overlay"), "{arguments}");
    assert!(arguments.contains("-map [v]"), "{arguments}");
    assert!(arguments.contains(&format!("seg_video_{label}_")), "{arguments}");
    f.close().await;
}

#[tokio::test]
async fn start_pass_refuses_a_burn_label_of_a_stream_that_is_no_subtitle() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[video_stream(0, 1920, 1080)]).await;
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0]));
    let label = burn_in::label(VideoQuality::Q480p, Uuid::new_v4());

    let refused = f.hls().start_pass(&pass_request(id, format!("{id}_video_{label}"), "video", &label)).await;

    assert!(matches!(refused, Err(HlsError::Internal(_))), "{refused:?}");
    assert_eq!(0, f.ffmpeg.runs());
    f.close().await;
}

// ========== getMasterPlaylist edge cases ==========

#[tokio::test]
async fn get_master_playlist_throws_when_media_has_no_streams() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[]).await;

    let failed = f.hls().get_master_playlist(id, &request(true, false, SubtitleFormat::Webvtt)).await;

    assert!(matches!(failed, Err(HlsError::Unavailable(_))), "{failed:?}");
    f.close().await;
}

async fn timing_out_fixture() -> Option<Fixture> {
    Fixture::create_with(|settings| settings.master_playlist_timeout = Duration::from_millis(100)).await
}

#[tokio::test]
async fn get_master_playlist_timeout_throws_io_exception() {
    let Some(f) = timing_out_fixture().await else { return };
    let id = film(&f, "/test/video.mkv").await;

    // Nothing generates the playlists, so the cache file never appears
    let timed_out = f.hls().get_master_playlist(id, &request(true, false, SubtitleFormat::Webvtt)).await;

    assert!(matches!(timed_out, Err(HlsError::Unavailable(_))), "{timed_out:?}");
    assert_eq!(503, timed_out.unwrap_err().http_status());
    // Sent once on the cache miss, re-sent once after the first wait timed out
    let sent = f.node.events.transcode_requested.lock().unwrap().clone();
    assert_eq!(2, sent.len());
    let (data, directory) = &sent[0];
    assert_eq!("test-dir", directory);
    assert_eq!(Some(EventType::TranscodeRequested), data.event_type);
    assert_eq!(Some(id), data.media_file_id);
    assert_eq!((Some(true), Some(false)), (data.direct, data.transcode));
    assert_eq!(Some(SubtitleFormat::Webvtt), data.subtitle_format);
    assert_eq!(None, data.convert_audio_to);
    assert_eq!(None, data.max_height);
    assert_eq!(vec!["app.ister.server.TranscodeRequested.test-dir".to_string()], *f.node.queues.asked.lock().unwrap());
    f.close().await;
}

#[tokio::test]
async fn get_master_playlist_fails_fast_when_no_transcode_queue_exists() {
    // A long timeout: the point is that the wait for it never starts.
    let Some(f) = Fixture::create_with(|settings| settings.master_playlist_timeout = Duration::from_millis(60_000)).await
    else {
        return;
    };
    let id = f.node.media_file("/test/video.mkv", &[video_stream(0, 1920, 1080)]).await;
    // No node declared a transcode queue for this directory, so the event would be dropped.
    f.node.queues.exist.store(false, Ordering::SeqCst);

    let failed = tokio::time::timeout(FIVE_SECONDS, f.hls().get_master_playlist(id, &request(true, false, SubtitleFormat::Webvtt)))
        .await
        .expect("no wait for a playlist that cannot come");

    assert!(matches!(failed, Err(HlsError::Unavailable(_))), "{failed:?}");
    assert!(f.node.events.playlists_asked().is_empty());
    f.close().await;
}

#[tokio::test]
async fn get_master_playlist_deletes_and_regenerates_stale_cache() {
    let Some(f) = timing_out_fixture().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    // A stale cache file (no #EXT-X-MEDIA or #EXT-X-STREAM-INF)
    let cache_file = f.existing_cache_dir(id).join("master_d1_t0_sWEBVTT.m3u8");
    std::fs::write(&cache_file, "#EXTM3U\n# empty/stale\n").unwrap();

    // Deletes the stale file and sends TRANSCODE_REQUESTED, then times out
    let timed_out = f.hls().get_master_playlist(id, &request(true, false, SubtitleFormat::Webvtt)).await;

    assert!(matches!(timed_out, Err(HlsError::Unavailable(_))), "{timed_out:?}");
    assert!(!cache_file.exists(), "the stale cache file should be deleted");
    assert_eq!(2, f.node.events.playlists_asked().len());
    f.close().await;
}

#[tokio::test]
async fn get_master_playlist_regenerates_master_of_old_generation() {
    let Some(f) = timing_out_fixture().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    // A complete-looking master written before the current generation (still advertising SRT
    // renditions) must not be served from the cache.
    let cache_file = f.existing_cache_dir(id).join("master_d1_t0_sSRT.m3u8");
    std::fs::write(
        &cache_file,
        "#EXTM3U\n#EXT-X-VERSION:6\n\n#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",URI=\"stream_sub_x_srt.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1\nstream_video_copy.m3u8\n",
    )
    .unwrap();

    let timed_out = f.hls().get_master_playlist(id, &request(true, false, SubtitleFormat::Srt)).await;

    assert!(matches!(timed_out, Err(HlsError::Unavailable(_))), "{timed_out:?}");
    assert!(!cache_file.exists(), "the master of an old generation should be deleted");
    assert_eq!(2, f.node.events.playlists_asked().len());
    f.close().await;
}

/// Writes a file after a short while, as an FFmpeg somewhere else does.
fn appears_later(file: PathBuf, content: &'static str) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        std::fs::write(file, content).unwrap();
    });
}

#[tokio::test]
async fn get_master_playlist_waits_for_file_to_appear() {
    let Some(f) = Fixture::create_with(|settings| settings.master_playlist_timeout = Duration::from_millis(2000)).await
    else {
        return;
    };
    let id = f.node.media_file("/test/video.mkv", &[video_stream(0, 1920, 1080)]).await;
    let master_content = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=3000000\nstream.m3u8\n";
    appears_later(f.existing_cache_dir(id).join("master_d1_t0_sWEBVTT.m3u8"), master_content);

    let result = f.hls().get_master_playlist(id, &request(true, false, SubtitleFormat::Webvtt)).await.unwrap();

    assert_eq!(master_content, result);
    assert_eq!(1, f.node.events.playlists_asked().len());
    f.close().await;
}

// ========== segments send TRANSCODE_PASS_REQUESTED ==========

#[tokio::test]
async fn get_video_segment_sends_transcode_pass_requested_when_no_active_pass() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[video_stream(0, 1920, 1080)]).await;
    // The segment is written after a short while, as an FFmpeg elsewhere produces it
    appears_later(f.existing_cache_dir(id).join("seg_video_720p_00000.ts"), "segment-data");

    // No pass is active — a TRANSCODE_PASS_REQUESTED must be sent
    f.hls().get_video_segment(id, "seg_video_720p_00000.ts").await.unwrap();

    let sent = f.node.events.pass_requested.lock().unwrap().clone();
    assert_eq!(1, sent.len());
    let (data, directory) = &sent[0];
    assert_eq!("test-dir", directory);
    assert_eq!(Some(EventType::TranscodePassRequested), data.event_type);
    assert_eq!(Some(id), data.media_file_id);
    assert_eq!(Some(format!("{id}_video_720p")), data.pass_key);
    assert_eq!(Some("/test/video.mkv".to_string()), data.media_file_path);
    assert_eq!(Some("video".to_string()), data.pass_category);
    assert_eq!(Some("720p".to_string()), data.quality_label);
    assert_eq!((None, None, None), (data.audio_stream_index, data.start_segment, data.background));
    assert_eq!(None, data.requesting_node_url);
    f.close().await;
}

#[tokio::test]
async fn get_audio_segment_transcoded_sends_transcode_pass_requested() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[audio_stream(1, "eng", "English")]).await;
    appears_later(f.existing_cache_dir(id).join("seg_audio_1_192k_00000.ts"), "audio-segment-data");

    f.hls().get_audio_segment(id, "seg_audio_1_192k_00000.ts").await.unwrap();

    let sent = f.node.events.passes_asked();
    assert_eq!(1, sent.len());
    assert_eq!(Some(format!("{id}_audio_1_192k")), sent[0].pass_key);
    assert_eq!(Some("audio".to_string()), sent[0].pass_category);
    assert_eq!(Some("192k".to_string()), sent[0].quality_label);
    assert_eq!(Some(1), sent[0].audio_stream_index);
    f.close().await;
}

// ========== startPass ==========

#[tokio::test]
async fn start_pass_video_category_starts_pass() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[]).await;
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0]));
    let pass_key = format!("{id}_video_720p");

    f.hls().start_pass(&pass_request(id, pass_key.clone(), "video", "720p")).await.unwrap();

    assert!(f.node.finds() >= 1);
    // The keyframe grid was read before the pass was registered.
    assert!(f.probes.told.times_asked("get_video_timing", "/test/video.mkv") >= 1);
    let pass = f.node.transcode.get_active_future(&pass_key).expect("the pass is registered");
    await_until(FIVE_SECONDS, "the pass ended", || pass.is_done()).await;
    assert_eq!(1, f.ffmpeg.runs());
    assert!(f.ffmpeg.arguments().join(" ").contains("seg_video_720p_"));
    f.close().await;
}

#[tokio::test]
async fn start_pass_audio_category_starts_pass() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[]).await;
    f.probes.told.video_timing("/test/video.mkv", timing(&[0.0]));
    let pass_key = format!("{id}_audio_1_192k");
    let data = TranscodePassRequestedData { audio_stream_index: Some(1), ..pass_request(id, pass_key.clone(), "audio", "192k") };

    f.hls().start_pass(&data).await.unwrap();

    assert!(f.node.finds() >= 1);
    let pass = f.node.transcode.get_active_future(&pass_key).expect("the pass is registered");
    await_until(FIVE_SECONDS, "the pass ended", || pass.is_done()).await;
    assert_eq!(1, f.ffmpeg.runs());
    assert!(f.ffmpeg.arguments().join(" ").contains("seg_audio_1_192k_"));
    f.close().await;
}

/// The segments of a pass for a file of another node go to the node that asked for it, and to
/// the owner of the file when nobody in particular did.
#[tokio::test]
async fn start_pass_for_a_remote_file_uploads_its_segments_to_the_requester() {
    let Some(f) = Fixture::create().await else { return };
    let (owner_url, owner) = peer().await;
    let (asking_url, asking) = peer().await;
    let id = remote_film(&f, &owner_url).await;
    let cache_dir = f.existing_cache_dir(id);
    let dir = cache_dir.clone();
    on_start(&f, move |arguments| {
        let quality = if arguments.iter().any(|argument| argument.contains("seg_video_720p_")) { "720p" } else { "480p" };
        std::fs::write(dir.join(format!("seg_video_{quality}_00000.ts")), "ts-data").unwrap();
    });

    f.hls().start_pass(&pass_request(id, format!("{id}_video_720p"), "video", "720p")).await.unwrap();
    await_until(FIVE_SECONDS, "the owner got the segment", || owner.names().contains(&"seg_video_720p_00000.ts".to_string())).await;
    assert_eq!(0, asking.attempts.load(Ordering::SeqCst));

    let asked = TranscodePassRequestedData {
        requesting_node_url: Some(asking_url),
        ..pass_request(id, format!("{id}_video_480p"), "video", "480p")
    };
    f.hls().start_pass(&asked).await.unwrap();
    await_until(FIVE_SECONDS, "the requester got the segment", || asking.names().contains(&"seg_video_480p_00000.ts".to_string())).await;
    assert!(!owner.names().contains(&"seg_video_480p_00000.ts".to_string()));
    assert!(asking.uploads.lock().unwrap().iter().all(|(media_file, _)| *media_file == id.to_string()));
    f.close().await;
}

// ========== Pre-transcoded cache hit (done marker) ==========

#[tokio::test]
async fn get_video_segment_serves_completed_pass_from_disk_without_restarting_pass() {
    // A file the pre-transcoder finished: done marker + segments on disk, but no pass record in
    // memory (after a restart, say). Playback serves from the cache and does not re-encode.
    let Some(f) = Fixture::create().await else { return };
    let id = Uuid::new_v4();
    let cache_dir = f.existing_cache_dir(id);
    let segment = cache_dir.join("seg_video_720p_00000.ts");
    std::fs::write(&segment, "video-segment-data").unwrap();
    std::fs::write(cache_dir.join("done_seg_video_720p_"), "").unwrap();

    let result = f.hls().get_video_segment(id, "seg_video_720p_00000.ts").await.unwrap();

    assert_eq!(segment, result);
    assert!(f.node.events.passes_asked().is_empty());
    assert_eq!(0, f.node.finds());
    assert_eq!(0, f.ffmpeg.runs());
    f.close().await;
}

#[tokio::test]
async fn get_audio_segment_serves_completed_pass_from_disk_without_restarting_pass() {
    let Some(f) = Fixture::create().await else { return };
    let id = Uuid::new_v4();
    let cache_dir = f.existing_cache_dir(id);
    let segment = cache_dir.join("seg_audio_1_192k_00000.ts");
    std::fs::write(&segment, "audio-segment-data").unwrap();
    std::fs::write(cache_dir.join("done_seg_audio_1_192k_"), "").unwrap();

    let result = f.hls().get_audio_segment(id, "seg_audio_1_192k_00000.ts").await.unwrap();

    assert_eq!(segment, result);
    assert!(f.node.events.passes_asked().is_empty());
    assert_eq!(0, f.node.finds());
    assert_eq!(0, f.ffmpeg.runs());
    f.close().await;
}

#[tokio::test]
async fn get_video_segment_with_done_marker_but_missing_segment_still_requests_pass() {
    // A done marker, but the segment that is asked for is gone: not a cache hit — the pass must
    // be requested (again) so the missing segment is produced.
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[video_stream(0, 1920, 1080)]).await;
    let cache_dir = f.existing_cache_dir(id);
    std::fs::write(cache_dir.join("done_seg_video_720p_"), "").unwrap();
    appears_later(cache_dir.join("seg_video_720p_00000.ts"), "video-segment-data");

    f.hls().get_video_segment(id, "seg_video_720p_00000.ts").await.unwrap();

    assert_eq!(1, f.node.events.passes_asked().len());
    f.close().await;
}

#[tokio::test]
async fn generate_all_playlists_with_srt_subtitle_format() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    let subtitle_id = f.node.stream(id, &subtitle_stream(2, "eng", "English")).await;
    f.probed("/test/video.mkv", &[0.0, 5.0], 10.0);

    generate(&f, id, &request(true, false, SubtitleFormat::Srt)).await;

    let subtitle_playlist = f.cache_dir(id).join(format!("stream_sub_{subtitle_id}_srt.m3u8"));
    assert!(subtitle_playlist.exists());
    assert!(std::fs::read_to_string(subtitle_playlist).unwrap().contains(&format!("sub_{subtitle_id}.srt")));
    f.close().await;
}

// ========== Audio-only files ==========

#[tokio::test]
async fn generate_all_playlists_audio_only_builds_synthetic_keyframes() {
    let Some(f) = Fixture::create().await else { return };
    // No video stream → synthetic keyframes, and the keyframe probe is skipped entirely
    let id = f.node.media_file("/test/audio.flac", &[audio_stream(0, "eng", "English")]).await;
    f.probes.told.duration("/test/audio.flac", 30.0);

    generate(&f, id, &request(false, true, SubtitleFormat::Webvtt)).await;

    assert!(f.cache_dir(id).join("master_d0_t1_sWEBVTT.m3u8").exists());
    assert_eq!(0, f.probes.video_timings_asked());
    f.close().await;
}

#[tokio::test]
async fn generate_all_playlists_audio_only_writes_all_master_variants() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/audio.flac", &[audio_stream(0, "eng", "English")]).await;
    f.probes.told.duration("/test/audio.flac", 30.0);

    generate(&f, id, &request(false, true, SubtitleFormat::Webvtt)).await;

    // Every direct/transcode/subtitle-format combination is a cache hit for audio-only files.
    for variant in ["d1_t0", "d0_t1", "d1_t1"] {
        for format in ["WEBVTT", "SRT"] {
            let master = f.cache_dir(id).join(format!("master_{variant}_s{format}.m3u8"));
            assert!(master.exists(), "expected master variant {variant}/{format}");
        }
    }
    f.close().await;
}

#[tokio::test]
async fn generate_all_playlists_audio_only_seeds_duration_from_database() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/audio.flac", &[audio_stream(0, "eng", "English")]).await;
    f.node.set_duration(id, 30_000).await;

    generate(&f, id, &request(false, true, SubtitleFormat::Webvtt)).await;

    // The duration came from the row, so no ffprobe at all ran for this file.
    assert_eq!(0, f.probes.durations_asked());
    assert_eq!(0, f.probes.video_timings_asked());
    assert!(f.cache_dir(id).join("master_d0_t1_sWEBVTT.m3u8").exists());
    f.close().await;
}

#[tokio::test]
async fn generate_all_playlists_swallows_a_failed_playlist_upload() {
    let Some(f) = Fixture::create().await else { return };
    let (remote_url, remote) = peer().await;
    remote.refuses.store(true, Ordering::SeqCst);
    let id = remote_film(&f, &remote_url).await;

    assert!(generate(&f, id, &request(true, false, SubtitleFormat::Webvtt)).await);

    assert!(remote.attempts.load(Ordering::SeqCst) >= 1);
    assert!(remote.uploads.lock().unwrap().is_empty());
    f.close().await;
}

// ========== Passes already completed on disk ==========

#[tokio::test]
async fn start_all_passes_skips_passes_that_completed_on_disk() {
    let Some(f) = Fixture::create().await else { return };
    let id = film(&f, "/test/video.mkv").await;
    let cache_dir = f.existing_cache_dir(id);
    for prefix in ["done_seg_video_720p_", "done_seg_video_480p_", "done_seg_audio_1_192k_", "done_seg_audio_1_64k_"] {
        std::fs::write(cache_dir.join(prefix), "").unwrap();
    }

    f.hls().start_all_passes(id, false, true, PassFilter::none(), None).await.unwrap();

    // Every pass already wrote its done marker — no FFmpeg is started at all.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(0, f.ffmpeg.runs());
    f.close().await;
}

#[tokio::test]
async fn get_video_segment_serves_stable_segment_without_requesting_a_pass() {
    let Some(f) = Fixture::create().await else { return };
    let id = Uuid::new_v4();
    let segment = f.existing_cache_dir(id).join("seg_video_720p_00000.ts");
    std::fs::write(&segment, "video-data").unwrap();

    let result = f.hls().get_video_segment(id, "seg_video_720p_00000.ts").await.unwrap();

    assert_eq!(segment, result);
    assert!(f.node.events.passes_asked().is_empty());
    assert_eq!(0, f.ffmpeg.runs());
    f.close().await;
}

// ========== Audio-only stream playlist ==========

#[tokio::test]
async fn get_stream_playlist_for_audio_only_file_uses_synthetic_keyframes() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/audio.flac", &[audio_stream(0, "eng", "English")]).await;
    f.node.set_duration(id, 25_000).await;

    let playlist = f.hls().get_stream_playlist(id, "stream_audio_0_192k.m3u8").await.unwrap();

    // Synthetic 10s grid: 0-10, 10-20, 20-25
    assert!(playlist.contains("seg_audio_0_192k_00000.ts"));
    assert!(playlist.contains("seg_audio_0_192k_00002.ts"));
    assert_eq!(0, f.probes.video_timings_asked());
    assert_eq!(0, f.probes.durations_asked());
    f.close().await;
}

// ========== Playlist generations ==========

#[tokio::test]
async fn a_cached_playlist_from_before_the_grid_was_trimmed_is_regenerated() {
    let Some(f) = Fixture::create().await else { return };
    let id = f.node.media_file("/test/video.mkv", &[]).await;
    // A playlist as it was written before the grid carried a generation tag, promising one
    // segment more than the pass could write.
    std::fs::write(
        f.existing_cache_dir(id).join("stream_video_720p.m3u8"),
        "#EXTM3U\n#EXT-X-VERSION:6\n#EXTINF:5.000000,\nseg_video_720p_00000.ts\n#EXTINF:5.000000,\nseg_video_720p_00001.ts\n#EXT-X-ENDLIST\n",
    )
    .unwrap();
    f.probed("/test/video.mkv", &[0.0, 5.0], 10.0);
    // A file whose playlists are out already keeps the grid of a scan of its packets.
    f.probes.told.scanned_timing("/test/video.mkv", timing(&[0.0, 5.0]));

    let playlist = f.hls().get_stream_playlist(id, "stream_video_720p.m3u8").await.unwrap();

    assert!(playlist.contains("#EXT-X-ISTER-GRID:"), "the stale playlist should have been rebuilt");
    assert_eq!(1, f.probes.told.times_asked("scan_video_timing", "/test/video.mkv"));
    f.close().await;
}

#[tokio::test]
async fn a_current_playlist_is_served_from_cache_untouched() {
    let Some(f) = Fixture::create().await else { return };
    let id = Uuid::new_v4();
    let cached = "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-ISTER-GRID:3\n#EXTINF:5.000000,\nseg_video_720p_00000.ts\n#EXT-X-ENDLIST\n";
    std::fs::write(f.existing_cache_dir(id).join("stream_video_720p.m3u8"), cached).unwrap();

    assert_eq!(cached, f.hls().get_stream_playlist(id, "stream_video_720p.m3u8").await.unwrap());
    assert_eq!(0, f.node.finds());
    f.close().await;
}

// ========== What a client is told ==========

#[test]
fn errors_map_to_the_statuses_a_client_is_told() {
    assert_eq!(404, HlsError::NotFound(String::new()).http_status());
    assert_eq!(404, HlsError::SegmentUnavailable(String::new()).http_status());
    assert_eq!(400, HlsError::BadRequest(String::new()).http_status());
    assert_eq!(409, HlsError::BurnInUnavailable(String::new()).http_status());
    assert_eq!(503, HlsError::Unavailable(String::new()).http_status());
    assert_eq!(500, HlsError::Internal(String::new()).http_status());
}

#[tokio::test]
async fn a_media_file_that_does_not_exist_is_not_found() {
    let Some(f) = Fixture::create().await else { return };

    let missing = f.hls().get_master_playlist(Uuid::new_v4(), &request(true, false, SubtitleFormat::Webvtt)).await;

    assert!(matches!(missing, Err(HlsError::NotFound(_))), "{missing:?}");
    f.close().await;
}
