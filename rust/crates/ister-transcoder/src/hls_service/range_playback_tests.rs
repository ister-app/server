//! The whole chain a player drives, on the real FFmpeg: playlists, a segment request halfway a
//! cold file, the pass that request starts, a second viewer at the beginning, and playing on
//! across the place where the two passes meet. Only the broker is a stand-in (a pass request is
//! handed straight to the service).
//!
//! On an FFmpeg older than 9 these tests skip; the CI job that runs them on the FFmpeg the
//! images ship sets `ISTER_REQUIRE_SEEK_TESTS` and does not let them.

use std::time::Duration;

use super::test_support::{FilmFixture, video};
use crate::pass_filter::PassFilter;
use crate::seek_recipe::AAC_FRAME;
use crate::transcode_service::test_support::await_until;
use crate::{StreamRole, playlist, test_media};

const HALFWAY: i32 = 6;

async fn set_up() -> Option<FilmFixture> {
    FilmFixture::create(24.0, "ac3", 2, |_| {}).await
}

fn audio(index: i32) -> String {
    format!("seg_audio_1_192k_{index:05}.ts")
}

async fn audio_size(f: &FilmFixture, index: i32) -> u64 {
    let segment = f.hls().get_audio_segment(f.id, &audio(index)).await.unwrap();
    std::fs::metadata(segment).unwrap().len()
}

async fn await_both_done(f: &FilmFixture, timeout: Duration) {
    await_until(timeout, "both renditions are complete", || {
        f.node.transcode.has_done_marker(&f.cache_dir, "seg_video_480p_")
            && f.node.transcode.has_done_marker(&f.cache_dir, "seg_audio_1_192k_")
    })
    .await;
}

/// Consecutive audio packets one frame apart: no gap, overlap or repeat anywhere, seams included.
fn assert_evenly_spaced(times: &[f64], step: f64, what: &str) {
    assert!(times.len() > 10, "{what} has too few packets: {}", times.len());
    for (index, pair) in times.windows(2).enumerate() {
        assert!(
            (step - (pair[1] - pair[0])).abs() <= 0.0005,
            "{what} packet {} at {} does not follow {}",
            index + 1,
            pair[1],
            pair[0]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_viewer_who_resumes_halfway_is_served_from_there_and_the_rendition_still_completes() {
    let Some(f) = set_up().await else { return };
    let source = f.source.to_string_lossy().into_owned();
    let count = f.node.transcode.grid_for(&source, StreamRole::VideoEncode).await.unwrap().segment_count() as i32;
    assert!(count > HALFWAY + 3, "expected more segments, got {count}");
    assert!(
        std::fs::read_to_string(f.cache_dir.join("stream_video_480p.m3u8")).unwrap().contains(playlist::SEEK_TAG),
        "the playlist must tell the requesting side that passes may begin halfway"
    );

    // Resume halfway, on a cold cache.
    assert!(f.video_size(HALFWAY).await > 0);
    assert!(audio_size(&f, HALFWAY).await > 0);

    assert!(!f.cache_dir.join(video(0)).exists(), "the pass must have begun at the requested segment");
    assert!(!f.cache_dir.join(audio(0)).exists());
    let first = f.requested().remove(0);
    assert_eq!(Some(HALFWAY), first.start_segment);
    assert_eq!(Some(format!("{}_video_480p@{HALFWAY}", f.id)), first.pass_key);

    // The player reads on: the same pass serves it, nothing new is asked for.
    f.video_size(HALFWAY + 1).await;
    audio_size(&f, HALFWAY + 1).await;
    assert_eq!(2, f.requested().len(), "one pass per rendition, however many segments are read from it");

    // A second viewer starts at the beginning and plays across the place the first one entered.
    for index in 0..count {
        assert!(f.video_size(index).await > 0, "{}", video(index));
        assert!(audio_size(&f, index).await > 0, "{}", audio(index));
    }
    let requested = f.requested();
    let from_zero = requested
        .iter()
        .find(|request| {
            request.start_segment.is_none() && request.pass_category.as_deref().is_some_and(|category| category.eq_ignore_ascii_case("VIDEO"))
        })
        .expect("a pass from the beginning");
    assert_eq!(Some(format!("{}_video_480p", f.id)), from_zero.pass_key);

    await_both_done(&f, Duration::from_secs(30)).await;
    assert_eq!(count as usize, test_media::segments(&f.cache_dir, "seg_video_480p_").unwrap().len());

    // Two passes per rendition, one stream for the player.
    let video_stream = test_media::concatenate(&f.cache_dir, "seg_video_480p_").unwrap();
    assert_eq!(
        test_media::decodable_frames(&f.ffmpeg, &f.source, None).await,
        test_media::decodable_frames(&f.ffmpeg, &video_stream, Some("mpegts")).await,
        "every source frame must decode from the assembled video"
    );
    let audio_stream = test_media::concatenate(&f.cache_dir, "seg_audio_1_192k_").unwrap();
    assert_evenly_spaced(&test_media::packet_times(&f.ffmpeg, &audio_stream).await, AAC_FRAME, "audio");
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn seeking_back_before_the_open_position_starts_a_pass_that_stops_where_the_first_began() {
    let Some(f) = set_up().await else { return };
    f.video_size(HALFWAY).await;
    f.await_no_video_pass_running(Duration::from_secs(30)).await;

    f.video_size(2).await;

    let back = f.requested().pop().unwrap();
    assert_eq!(Some(2), back.start_segment);
    assert_eq!(Some(HALFWAY), back.end_segment, "up to the first segment that is already there");
    f.await_no_video_pass_running(Duration::from_secs(30)).await;
    assert!(!f.cache_dir.join(video(1)).exists(), "nothing before the seek target is encoded");
    for index in 2..HALFWAY {
        assert!(f.cache_dir.join(video(index)).exists(), "{}", video(index));
    }
    assert!(!f.node.transcode.has_done_marker(&f.cache_dir, "seg_video_480p_"));
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pre_transcode_begins_where_the_viewer_left_off_and_then_fills_in_what_came_before() {
    let Some(f) = set_up().await else { return };
    let source = f.source.to_string_lossy().into_owned();
    let grid = f.node.transcode.grid_for(&source, StreamRole::VideoEncode).await.unwrap();
    let resume_segment = 5;
    let resume_ms = (grid.starts[resume_segment] * 1000.0).round() as i64 + 500;

    let filter = PassFilter::pre_transcode(Some(&["en".to_string()]), Some(480));
    f.hls().start_all_passes(f.id, false, true, filter, Some(resume_ms)).await.unwrap();

    await_both_done(&f, Duration::from_secs(60)).await;
    assert_eq!(grid.segment_count(), test_media::segments(&f.cache_dir, "seg_video_480p_").unwrap().len());
    assert!(!f.cache_dir.join("seg_video_720p_00000.ts").exists(), "capped at 480p");
    // FFmpeg closed the segment at the resume position before it ever opened the first one.
    let modified = |index: i32| std::fs::metadata(f.cache_dir.join(video(index))).unwrap().modified().unwrap();
    assert!(modified(resume_segment as i32) <= modified(0), "the part the viewer is about to watch must be transcoded first");
    assert_eq!(
        test_media::decodable_frames(&f.ffmpeg, &f.source, None).await,
        test_media::decodable_frames(&f.ffmpeg, &test_media::concatenate(&f.cache_dir, "seg_video_480p_").unwrap(), Some("mpegts")).await
    );
    f.close().await;
}
