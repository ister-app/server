//! The transcode service against an FFmpeg and an ffprobe that run nothing: who may run, what
//! FFmpeg is told, and what a pass leaves on disk.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use ister_core::ffmpeg::{BackgroundFfmpeg, Ffmpeg};
use tempfile::TempDir;
use tokio::sync::Semaphore;
use uuid::Uuid;

use super::test_support::{FakeFfmpeg, FakeGridStore, FakeProbes, FakeRun, await_until};
use super::*;
use crate::ffprobe::VideoTiming;
use crate::pass_work_dir::DIR_PREFIX;
use crate::renditions::playlist_name_for;
use crate::settings::TranscoderSettings;

struct Fixture {
    temp_dir: TempDir,
    ffmpeg: Arc<FakeFfmpeg>,
    probes: Arc<FakeProbes>,
    service: Arc<HlsTranscodeService>,
}

impl Fixture {
    fn dir(&self) -> &Path {
        self.temp_dir.path()
    }

    fn put_generation(&self, key: &str, handle: PassHandle) -> PassHandle {
        self.service.state().active_generations.insert(key.to_string(), handle.clone());
        handle
    }

    fn has_generation(&self, key: &str) -> bool {
        self.service.state().active_generations.contains_key(key)
    }
}

fn settings(tmp_dir: &Path) -> TranscoderSettings {
    let mut settings = TranscoderSettings::with_tmp_dir(tmp_dir);
    settings.segment_timeout = Duration::from_millis(5000);
    settings.hwaccel = "none".to_string();
    settings.hwaccel_device = "/dev/dri/renderD128".to_string();
    settings.max_concurrent_files = 2;
    settings.max_concurrent_passes = 4;
    settings.max_background_files = 10;
    settings.max_background_passes = 4;
    settings.pass_timeout_multiplier = 4.0;
    settings.pass_timeout_min = Duration::from_secs(1800);
    settings.pass_stall_timeout = Duration::from_secs(60);
    settings.cache_retention = Duration::from_secs(2 * 3600);
    settings
}

fn fixture() -> Fixture {
    fixture_with(|_| {})
}

fn fixture_with(adjust: impl FnOnce(&mut TranscoderSettings)) -> Fixture {
    let temp_dir = tempfile::tempdir().unwrap();
    let mut settings = settings(temp_dir.path());
    adjust(&mut settings);
    let ffmpeg = Arc::new(FakeFfmpeg::new());
    let probes = Arc::new(FakeProbes::default());
    let service = HlsTranscodeService::new(ffmpeg.clone(), probes.clone(), settings);
    Fixture { temp_dir, ffmpeg, probes, service }
}

/// A video probe that pins nothing down: NaN ends mean "could not be measured", so the grid
/// falls back to the container duration and nothing is trimmed. Tests about trimming pass real
/// ends instead.
fn timing(keyframes: &[f64]) -> VideoTiming {
    VideoTiming { cut_candidates: keyframes.to_vec(), last_keyframe: f64::NAN, last_packet_end: f64::NAN }
}

fn assert_contains_sequence(args: &[String], expected: &[&str]) {
    let found = args.windows(expected.len()).any(|window| window.iter().map(String::as_str).eq(expected.iter().copied()));
    assert!(found, "{args:?} should contain {expected:?}");
}

fn assert_does_not_contain(args: &[String], argument: &str) {
    assert!(!args.iter().any(|arg| arg == argument), "{args:?} should not contain {argument}");
}

/// Sets the modification time of a file to `age` ago.
fn aged(path: &Path, age: Duration) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - age).unwrap();
}

const HOURS: u64 = 3600;
const DAYS: u64 = 24 * HOURS;

fn now() -> i64 {
    now_millis()
}

/// A count that is waited for: every `count_down` lets one `wait_for` through.
#[derive(Clone)]
struct Latch(Arc<Semaphore>);

impl Latch {
    fn new() -> Self {
        Self(Arc::new(Semaphore::new(0)))
    }

    fn count_down(&self) {
        self.0.add_permits(1);
    }

    /// Whether `count` count-downs came within `timeout`.
    async fn wait_for(&self, count: u32, timeout: Duration) -> bool {
        match tokio::time::timeout(timeout, self.0.acquire_many(count)).await {
            Ok(Ok(permits)) => {
                permits.forget();
                true
            }
            _ => false,
        }
    }

    /// Waits for one count-down, however long that takes.
    async fn wait(&self) {
        self.0.acquire().await.unwrap().forget();
    }
}

fn never_polled() -> impl std::future::Future<Output = Result<(), PassError>> + Send + 'static {
    async { panic!("Should not be called") }
}

// ========== init ==========

#[test]
fn init_creates_semaphore_with_configured_permits() {
    let f = fixture();
    assert_eq!(2, f.service.concurrent_file_slots.available_permits());
}

// ========== isPassActive ==========

#[test]
fn is_pass_active_returns_false_when_no_pass_registered() {
    assert!(!fixture().service.is_pass_active("nonexistent_key"));
}

#[test]
fn is_pass_active_returns_true_when_pass_is_running() {
    let f = fixture();
    f.put_generation("test_video_720p", PassHandle::pending()); // never completes

    assert!(f.service.is_pass_active("test_video_720p"));
}

#[test]
fn is_pass_active_returns_false_when_pass_completed() {
    let f = fixture();
    f.put_generation("test_video_720p", PassHandle::completed());

    assert!(!f.service.is_pass_active("test_video_720p"));
}

// ========== getActiveFuture ==========

#[test]
fn get_active_future_returns_none_when_no_pass_registered() {
    assert!(fixture().service.get_active_future("nonexistent").is_none());
}

#[test]
fn get_active_future_returns_registered_future() {
    let f = fixture();
    let handle = f.put_generation("test_key", PassHandle::pending());

    assert!(f.service.get_active_future("test_key").unwrap().same(&handle));
}

// ========== hasCompletedPass ==========

#[test]
fn has_completed_pass_returns_false_when_no_pass() {
    assert!(!fixture().service.has_completed_pass("nonexistent"));
}

#[test]
fn has_completed_pass_returns_true_when_normally_completed() {
    let f = fixture();
    let key = "test_video_720p";
    std::fs::create_dir_all(f.dir().join("test")).unwrap();
    std::fs::write(f.dir().join("test").join("done_seg_video_720p_"), "").unwrap();
    f.put_generation(key, PassHandle::completed());

    assert!(f.service.has_completed_pass(key));
}

#[test]
fn has_completed_pass_forgets_pass_whose_output_was_wiped_from_disk() {
    // Re-analysis deletes the cache dir; the playlists come back, the segments and marker do not.
    let f = fixture();
    let id = Uuid::new_v4();
    std::fs::create_dir_all(f.dir().join(id.to_string())).unwrap();
    let key = format!("{id}_audio_1_copy");
    f.put_generation(&key, PassHandle::completed());

    assert!(!f.service.has_completed_pass(&key));
    assert!(!f.has_generation(&key));
}

#[test]
fn segment_prefix_of_maps_pass_keys_to_their_segment_prefix() {
    let id = Uuid::new_v4();
    assert_eq!(Some("seg_video_720p_".to_string()), segment_prefix_of(&format!("{id}_video_720p")));
    assert_eq!(Some("seg_audio_1_copy_".to_string()), segment_prefix_of(&format!("{id}_audio_1_copy")));
    assert_eq!(None, segment_prefix_of(&format!("{id}_sub_x")));
    assert_eq!(None, segment_prefix_of("nokey"));
}

#[test]
fn has_completed_pass_returns_false_when_pass_failed() {
    let f = fixture();
    f.put_generation("test_video_720p", PassHandle::failed(PassError::Failed("crash".to_string())));

    assert!(!f.service.has_completed_pass("test_video_720p"));
}

#[test]
fn has_completed_pass_returns_false_when_pass_still_running() {
    let f = fixture();
    f.put_generation("test_video_720p", PassHandle::pending());

    assert!(!f.service.has_completed_pass("test_video_720p"));
}

// ========== hasAnyActiveOrCompletedPassForFile ==========

#[test]
fn has_any_active_or_completed_pass_for_file_returns_false_when_no_pass() {
    assert!(!fixture().service.has_any_active_or_completed_pass_for_file(Uuid::new_v4()));
}

#[test]
fn has_any_active_or_completed_pass_for_file_returns_true_when_active_pass() {
    let f = fixture();
    let id = Uuid::new_v4();
    f.put_generation(&format!("{id}_video_720p"), PassHandle::pending());

    assert!(f.service.has_any_active_or_completed_pass_for_file(id));
}

#[test]
fn has_any_active_or_completed_pass_for_file_returns_true_when_completed_pass() {
    let f = fixture();
    let id = Uuid::new_v4();
    f.put_generation(&format!("{id}_video_720p"), PassHandle::completed());

    assert!(f.service.has_any_active_or_completed_pass_for_file(id));
}

#[test]
fn has_any_active_or_completed_pass_for_file_returns_false_when_only_failed_pass() {
    let f = fixture();
    let id = Uuid::new_v4();
    f.put_generation(&format!("{id}_video_720p"), PassHandle::failed(PassError::Failed("err".to_string())));

    assert!(!f.service.has_any_active_or_completed_pass_for_file(id));
}

// ========== getCachedKeyframes ==========

#[tokio::test]
async fn get_cached_keyframes_calls_ffprobe_on_first_call() {
    let f = fixture();
    f.probes.video_timing("/test/video.mkv", timing(&[0.0, 5.0, 10.0]));

    let result = f.service.get_cached_keyframes("/test/video.mkv").await.unwrap();

    assert_eq!(vec![0.0, 5.0, 10.0], *result);
    assert_eq!(1, f.probes.times_asked("get_video_timing", "/test/video.mkv"));
}

#[tokio::test]
async fn get_cached_keyframes_returns_cached_result_on_subsequent_calls() {
    let f = fixture();
    f.probes.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));

    f.service.get_cached_keyframes("/test/video.mkv").await.unwrap();
    f.service.get_cached_keyframes("/test/video.mkv").await.unwrap();

    assert_eq!(1, f.probes.times_asked("get_video_timing", "/test/video.mkv"));
}

// ========== getTotalDuration ==========

#[tokio::test]
async fn get_total_duration_delegates_to_ffprobe() {
    let f = fixture();
    f.probes.duration("/test/video.mkv", 120.5);

    assert_eq!(120.5, f.service.get_total_duration("/test/video.mkv").await.unwrap());
}

// ========== stableSegmentOrNull ==========

#[test]
fn stable_segment_or_null_returns_none_when_file_does_not_exist() {
    let f = fixture();
    assert_eq!(None, f.service.stable_segment_or_null(&f.dir().join("missing.ts")).unwrap());
}

#[test]
fn stable_segment_or_null_returns_none_when_file_is_empty() {
    let f = fixture();
    let empty = f.dir().join("empty.ts");
    std::fs::write(&empty, "").unwrap();
    assert_eq!(None, f.service.stable_segment_or_null(&empty).unwrap());
}

#[test]
fn a_segment_in_the_cache_dir_is_served_at_once() {
    // It only gets there by an atomic move, so there is no "still being written" to wait out.
    let f = fixture();
    let seg = f.dir().join("stable.ts");
    std::fs::write(&seg, "video segment data").unwrap();

    assert_eq!(Some(seg.clone()), f.service.stable_segment_or_null(&seg).unwrap());
}

// ========== cleanupOldFiles ==========

#[tokio::test]
async fn cleanup_old_files_does_nothing_when_root_does_not_exist() {
    let f = fixture_with(|settings| settings.tmp_dir = settings.tmp_dir.join("nonexistent"));
    f.service.cleanup_old_files().await;
}

#[tokio::test]
async fn cleanup_old_files_removes_stale_dir_and_clears_generation() {
    let f = fixture();
    let stale_dir = f.dir().join("stale-dir-uuid");
    std::fs::create_dir_all(&stale_dir).unwrap();
    let stale_file = stale_dir.join("seg_video_720p_00000.ts");
    std::fs::write(&stale_file, "old data").unwrap();
    aged(&stale_file, Duration::from_secs(3 * HOURS));
    f.put_generation("stale-dir-uuid_video_720p", PassHandle::completed());

    f.service.cleanup_old_files().await;

    assert!(!stale_dir.exists());
    assert!(!f.has_generation("stale-dir-uuid_video_720p"));
}

#[tokio::test]
async fn cleanup_old_files_keeps_dir_with_recent_file() {
    let f = fixture();
    let recent_dir = f.dir().join("recent-dir-uuid");
    std::fs::create_dir_all(&recent_dir).unwrap();
    std::fs::write(recent_dir.join("seg_video_720p_00000.ts"), "new data").unwrap();

    f.service.cleanup_old_files().await;

    assert!(recent_dir.exists());
}

#[tokio::test]
async fn cleanup_old_files_keeps_playlist_only_dir_forever() {
    // Pre-generated playlists (e.g. scan-time music playlists) have no .ts segments; they are
    // kilobytes and keeping them is what makes first play instant.
    let f = fixture();
    let playlist_dir = f.dir().join("playlist-only-uuid");
    std::fs::create_dir_all(&playlist_dir).unwrap();
    let master = playlist_dir.join("master_d1_t1_sWEBVTT.m3u8");
    std::fs::write(&master, "#EXTM3U").unwrap();
    aged(&master, Duration::from_secs(30 * DAYS));

    f.service.cleanup_old_files().await;

    assert!(playlist_dir.exists());
}

#[tokio::test]
async fn cleanup_old_files_removes_stale_subtitle_only_dir() {
    // A dir with extracted subtitles but no segments (direct play with subtitles) is not a
    // pre-generated playlist dir and must still age out.
    let f = fixture();
    let sub_dir = f.dir().join("subtitle-only-uuid");
    std::fs::create_dir_all(&sub_dir).unwrap();
    for name in ["master_d1_t1_sWEBVTT.m3u8", "sub_abc.srt", "seg_sub_abc_00000.vtt"] {
        let file = sub_dir.join(name);
        std::fs::write(&file, "old data").unwrap();
        aged(&file, Duration::from_secs(3 * HOURS));
    }

    f.service.cleanup_old_files().await;

    assert!(!sub_dir.exists());
}

#[tokio::test]
async fn cleanup_old_files_keeps_dir_with_mix_of_old_and_recent_files() {
    let f = fixture();
    let dir = f.dir().join("mixed-dir-uuid");
    std::fs::create_dir_all(&dir).unwrap();
    let old_file = dir.join("seg_video_720p_00000.ts");
    std::fs::write(&old_file, "old data").unwrap();
    aged(&old_file, Duration::from_secs(3 * HOURS));
    std::fs::write(dir.join("seg_video_720p_00001.ts"), "new data").unwrap();

    f.service.cleanup_old_files().await;

    assert!(dir.exists());
}

#[tokio::test]
async fn cleanup_old_files_skips_dir_with_unexpired_keep_until() {
    let f = fixture();
    let media_file_id = Uuid::new_v4();
    let keep_dir = f.dir().join(media_file_id.to_string());
    std::fs::create_dir_all(&keep_dir).unwrap();
    let stale_file = keep_dir.join("seg.ts");
    std::fs::write(&stale_file, "data").unwrap();
    aged(&stale_file, Duration::from_secs(3 * HOURS));

    f.service.extend_keep_until(media_file_id, now() + 60_000);
    // Retention deadline is set, but the segment itself is stale
    aged(&stale_file, Duration::from_secs(3 * HOURS));

    f.service.cleanup_old_files().await;

    assert!(keep_dir.exists());
}

fn age_all(dir: &Path) {
    for file in std::fs::read_dir(dir).unwrap() {
        aged(&file.unwrap().path(), Duration::from_secs(3 * HOURS));
    }
}

#[tokio::test]
async fn cleanup_old_files_removes_dir_with_expired_keep_until() {
    let f = fixture();
    let media_file_id = Uuid::new_v4();
    let keep_dir = f.dir().join(media_file_id.to_string());
    std::fs::create_dir_all(&keep_dir).unwrap();
    f.service.extend_keep_until(media_file_id, now() - 1_000);
    std::fs::write(keep_dir.join("seg.ts"), "data").unwrap();
    age_all(&keep_dir);

    f.service.cleanup_old_files().await;

    assert!(!keep_dir.exists());
}

#[test]
fn extend_keep_until_keeps_highest_deadline() {
    let f = fixture();
    let media_file_id = Uuid::new_v4();
    let high = now() + 3_600_000;
    f.service.extend_keep_until(media_file_id, high);
    f.service.extend_keep_until(media_file_id, now() + 60_000);

    let keep_until_file = f.dir().join(media_file_id.to_string()).join("keep_until");
    assert!(keep_until_file.exists());
    assert_eq!(high, std::fs::read_to_string(keep_until_file).unwrap().trim().parse::<i64>().unwrap());
}

#[tokio::test]
async fn cleanup_old_files_deletes_legacy_keep_files() {
    let f = fixture();
    let legacy = f.dir().join("pretranscode_keep_abc.txt");
    std::fs::write(&legacy, "some-id\n").unwrap();

    f.service.cleanup_old_files().await;

    assert!(!legacy.exists());
}

#[tokio::test]
async fn cleanup_old_files_releases_stale_transcode_slot() {
    let f = fixture();
    let dir_name = "slot-holder-uuid";
    let stale_dir = f.dir().join(dir_name);
    std::fs::create_dir_all(&stale_dir).unwrap();
    let stale_file = stale_dir.join("seg.ts");
    std::fs::write(&stale_file, "data").unwrap();
    aged(&stale_file, Duration::from_secs(3 * HOURS));

    f.service.state().files_with_acquired_slot.insert(dir_name.to_string());
    f.service.concurrent_file_slots.forget_permits(2);
    assert_eq!(0, f.service.concurrent_file_slots.available_permits());

    f.service.cleanup_old_files().await;

    assert_eq!(1, f.service.concurrent_file_slots.available_permits());
    assert!(!f.service.state().files_with_acquired_slot.contains(dir_name));
}

#[tokio::test]
async fn cleanup_old_files_ignores_keep_file_with_blank_lines() {
    let f = fixture();
    let keep_dir = f.dir().join("keep-blank-uuid");
    std::fs::create_dir_all(&keep_dir).unwrap();
    let stale_file = keep_dir.join("seg.ts");
    std::fs::write(&stale_file, "data").unwrap();
    aged(&stale_file, Duration::from_secs(3 * HOURS));

    // Keep file that contains blank lines and another ID — NOT this dir's
    std::fs::write(f.dir().join("pretranscode_keep_xyz.txt"), "\n  \nother-id\n").unwrap();

    f.service.cleanup_old_files().await;

    // Dir is not in keep list → should be removed
    assert!(!keep_dir.exists());
}

// ========== ensurePassStarted ==========

#[tokio::test]
async fn ensure_pass_started_is_no_op_when_pass_already_running() {
    let f = fixture();
    let key = "file_video_720p";
    let running = f.put_generation(key, PassHandle::pending()); // never completes

    f.service.ensure_pass_started(key, never_polled(), false);

    assert!(f.service.get_active_future(key).unwrap().same(&running));
}

// ========== ended passes & capacity ==========

const FIVE_SECONDS: Duration = Duration::from_secs(5);
const TWO_SECONDS: Duration = Duration::from_secs(2);

#[tokio::test]
async fn a_pass_that_ran_to_its_end_is_remembered_as_finished() {
    let f = fixture();
    f.service.ensure_pass_started("file-a_video_720p@12", async { Ok(()) }, false);

    await_until(FIVE_SECONDS, "the pass ended", || !f.service.recently_ended_snapshot().is_empty()).await;
    let ended = f.service.recently_ended_snapshot().remove(0);
    assert_eq!("file-a", ended.media_file_id);
    assert_eq!(12, ended.start_segment);
    assert_eq!(EndOutcome::Finished, ended.outcome);
    assert_eq!(None, ended.reason);
    assert_eq!(-1, ended.last_segment, "it delivered nothing");
    assert!(ended.ended_at_millis >= ended.started_at_millis);
}

#[tokio::test]
async fn a_failed_pass_is_remembered_with_its_message_and_newest_comes_first() {
    let f = fixture();
    f.service.ensure_pass_started("file-a_video_720p", async { Ok(()) }, false);
    await_until(FIVE_SECONDS, "the first pass ended", || f.service.recently_ended_snapshot().len() == 1).await;
    f.service.ensure_pass_started(
        "file-b_audio_0_192k",
        async { Err(PassError::Failed("FFmpeg timed out".to_string())) },
        false,
    );

    await_until(FIVE_SECONDS, "the second pass ended", || f.service.recently_ended_snapshot().len() == 2).await;
    let newest = f.service.recently_ended_snapshot().remove(0);
    assert_eq!("file-b", newest.media_file_id);
    assert_eq!(EndOutcome::Failed, newest.outcome);
    assert_eq!(Some("FFmpeg timed out".to_string()), newest.reason);
}

#[tokio::test]
async fn only_the_last_ended_passes_are_kept() {
    let f = fixture();
    for n in 0..ENDED_CAPACITY + 5 {
        f.service.ensure_pass_started(&format!("file-{n}_video_720p"), async { Ok(()) }, false);
        let file = format!("file-{n}");
        await_until(FIVE_SECONDS, "the pass ended", || {
            f.service.recently_ended_snapshot().iter().any(|pass| pass.media_file_id == file)
        })
        .await;
    }

    assert_eq!(ENDED_CAPACITY, f.service.recently_ended_snapshot().len());
}

#[tokio::test]
async fn capacity_counts_running_and_waiting_passes() {
    let f = fixture();
    let release = Latch::new();
    let started = Latch::new();
    let (until_released, has_started) = (release.clone(), started.clone());
    f.service.ensure_pass_started(
        "file-a_video_720p",
        async move {
            has_started.count_down();
            until_released.wait().await;
            Ok(())
        },
        false,
    );
    assert!(started.wait_for(1, FIVE_SECONDS).await);

    let busy = f.service.capacity();
    assert_eq!(2, busy.file_slots);
    assert_eq!(1, busy.file_slots_in_use);
    assert_eq!(4, busy.pass_threads);
    assert_eq!(1, busy.passes_running);
    assert_eq!(0, busy.passes_waiting);
    let running = f.service.running_passes_snapshot().remove(0);
    assert_eq!(0, running.start_segment);
    assert_eq!(-1, running.last_segment);

    release.count_down();
    await_until(FIVE_SECONDS, "the slot came free", || f.service.capacity().file_slots_in_use == 0).await;
}

#[tokio::test]
async fn a_copy_pass_does_not_wait_for_a_thread_of_the_encodes() {
    // A player looked at every rendition of the file: the four places in the pool are encoding.
    let f = fixture();
    let release = Latch::new();
    let encoding = Latch::new();
    for rendition in ["video_720p", "video_480p", "audio_1_192k", "audio_2_192k"] {
        let (until_released, is_encoding) = (release.clone(), encoding.clone());
        f.service.ensure_pass_started(
            &format!("file-a_{rendition}"),
            async move {
                is_encoding.count_down();
                until_released.wait().await;
                Ok(())
            },
            false,
        );
    }
    assert!(encoding.wait_for(4, FIVE_SECONDS).await);

    let copied = Latch::new();
    for key in ["file-a_video_copy", "file-a_video_fmp4@12", "file-a_audio_1_copy"] {
        let has_copied = copied.clone();
        f.service.ensure_pass_started(
            key,
            async move {
                has_copied.count_down();
                Ok(())
            },
            false,
        );
    }
    assert!(copied.wait_for(3, FIVE_SECONDS).await, "the copies ran while every place in the pool was taken");
    assert_eq!(4, f.service.capacity().passes_running);

    for _ in 0..4 {
        release.count_down();
    }
    await_until(FIVE_SECONDS, "the slot came free", || f.service.capacity().file_slots_in_use == 0).await;
}

#[test]
fn which_passes_copy_their_stream() {
    assert!(copies_its_stream("id_video_copy"));
    assert!(copies_its_stream("id_video_copy@40"));
    assert!(copies_its_stream("id_video_fmp4"));
    assert!(copies_its_stream("id_audio_3_copy@7"));
    assert!(copies_its_stream("id_audio_3_fmp4@7"));
    assert!(!copies_its_stream("id_audio_3_ac3"));
    assert!(!copies_its_stream("id_video_720p"));
    assert!(!copies_its_stream("id_audio_3_192k"));
    assert!(!copies_its_stream("nothing"));
}

#[test]
fn start_segment_comes_from_the_pass_key() {
    assert_eq!(0, start_segment_of("id_video_720p"));
    assert_eq!(37, start_segment_of("id_video_720p@37"));
    assert_eq!(0, start_segment_of("id_video_720p@x"));
}

// ========== background niceness ==========

#[test]
fn background_pass_uses_nice_wrapper_when_available() {
    if !Path::new("/usr/bin/nice").exists() {
        eprintln!("skipped: no /usr/bin/nice");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let ffmpeg = Arc::new(Ffmpeg::new("/usr/bin"));
    let background = BackgroundFfmpeg::set_up(ffmpeg.dir(), dir.path(), "/usr/bin/nice", 10);
    let wrapper_dir = background.wrapper_dir().expect("a nice wrapper").to_path_buf();
    let runner = ProcessFfmpeg::new(ffmpeg, background);

    assert_eq!(wrapper_dir.join("ffmpeg"), runner.binary_for(true));
    assert_eq!(PathBuf::from("/usr/bin/ffmpeg"), runner.binary_for(false));
}

#[test]
fn background_pass_falls_back_to_normal_ffmpeg_without_wrapper() {
    let dir = tempfile::tempdir().unwrap();
    let ffmpeg = Arc::new(Ffmpeg::new("/usr/bin"));
    let background = BackgroundFfmpeg::set_up(ffmpeg.dir(), dir.path(), "/usr/bin/nice", 0);
    let runner = ProcessFfmpeg::new(ffmpeg, background);

    assert_eq!(PathBuf::from("/usr/bin/ffmpeg"), runner.binary_for(true));
}

// ========== background priority & preemption ==========

#[tokio::test]
async fn background_pass_is_dropped_when_no_background_file_slot_available() {
    let f = fixture_with(|settings| settings.max_background_files = 0);
    let started = Arc::new(AtomicBool::new(false));
    let has_started = started.clone();

    f.service.ensure_pass_started(
        "bg-file_video_720p",
        async move {
            has_started.store(true, Ordering::SeqCst);
            Ok(())
        },
        true,
    );

    await_until(TWO_SECONDS, "the pass was dropped", || !f.has_generation("bg-file_video_720p")).await;
    assert!(!started.load(Ordering::SeqCst), "dropped background pass must not start FFmpeg");
}

#[tokio::test]
async fn background_pass_is_dropped_when_pass_budget_exhausted() {
    let f = fixture_with(|settings| settings.max_background_passes = 0);
    let started = Arc::new(AtomicBool::new(false));
    let has_started = started.clone();

    f.service.ensure_pass_started(
        "bg-file_video_720p",
        async move {
            has_started.store(true, Ordering::SeqCst);
            Ok(())
        },
        true,
    );

    await_until(TWO_SECONDS, "the pass was dropped", || !f.has_generation("bg-file_video_720p")).await;
    assert!(!started.load(Ordering::SeqCst), "dropped background pass must not start FFmpeg");
}

#[tokio::test]
async fn interactive_pass_preempts_running_background_pass_for_file_slot() {
    let f = fixture_with(|settings| settings.max_concurrent_files = 1);
    let background_running = Latch::new();
    let interactive_ran = Latch::new();

    let is_running = background_running.clone();
    f.service.ensure_pass_started(
        "bg-file_video_720p",
        async move {
            is_running.count_down();
            // Stands for a long FFmpeg pass; preemption ends the wait
            tokio::time::sleep(Duration::from_secs(30)).await;
            Err(PassError::Failed("pass was not preempted".to_string()))
        },
        true,
    );
    assert!(background_running.wait_for(1, TWO_SECONDS).await);

    let has_run = interactive_ran.clone();
    f.service.ensure_pass_started(
        "fg-file_video_copy",
        async move {
            has_run.count_down();
            Ok(())
        },
        false,
    );

    assert!(interactive_ran.wait_for(1, FIVE_SECONDS).await, "interactive pass should run after preempting background");
    // The preempted background pass is forgotten so a later event can restart it
    await_until(TWO_SECONDS, "the background pass is forgotten", || !f.has_generation("bg-file_video_720p")).await;
    let preempted = f.service.recently_ended_snapshot().into_iter().find(|pass| pass.media_file_id == "bg-file").unwrap();
    assert_eq!(EndOutcome::Preempted, preempted.outcome);
}

#[tokio::test]
async fn background_request_does_not_restart_failed_pass() {
    let f = fixture();
    let key = "bg-file_video_720p";
    f.put_generation(key, PassHandle::failed(PassError::Failed("boom".to_string())));

    f.service.ensure_pass_started(key, never_polled(), true);

    assert!(f.service.get_active_future(key).unwrap().is_completed_exceptionally());
}

// ========== startAudioPass ==========

#[tokio::test]
async fn start_audio_pass_cuts_audio_only_files_on_the_same_synthetic_grid_as_the_playlist() {
    let f = fixture();
    f.probes.video_timing("/test/audio.mkv", timing(&[]));
    f.probes.duration("/test/audio.mkv", 30.0);

    // Non-AAC source (e.g. Opus) must be re-encoded to AAC
    f.service.start_audio_pass("/test/audio.mkv", f.dir(), 0, AudioQuality::Q192k, "opus", false, PassRange::whole()).await.unwrap();

    let args = f.ffmpeg.output_arguments();
    assert_contains_sequence(&args, &["-c:a", "aac"]);
    assert_contains_sequence(&args, &["-b:a", "192k"]);
    // Jittery source timestamps must not reach the AAC packets: hls.js would inject silent
    // frames on every jump and the web player's audio would fall behind the picture.
    assert_contains_sequence(&args, &["-af", "aresample=async=1"]);
    // A file without keyframes (audio-only) gets a synthetic 10s grid, and the pass cuts on
    // exactly the boundaries the playlist advertises. A plain -segment_time would slice it into
    // pieces the playlist never mentions.
    assert_contains_sequence(&args, &["-segment_times", "10.000000,20.000000"]);
    assert_does_not_contain(&args, "-segment_time");
}

#[tokio::test]
async fn start_audio_pass_copies_when_source_is_aac() {
    let f = fixture();
    f.probes.video_timing("/test/audio.m4a", timing(&[]));

    // AAC source targeting the AAC 192k quality → stream copy instead of a re-encode, so the
    // AAC encoder (which can hang on some inputs) is never invoked.
    f.service.start_audio_pass("/test/audio.m4a", f.dir(), 0, AudioQuality::Q192k, "aac", false, PassRange::whole()).await.unwrap();

    let args = f.ffmpeg.output_arguments();
    assert_contains_sequence(&args, &["-c:a", "copy"]);
    // A stream copy has no filter graph; -af would make FFmpeg reject the command.
    assert_does_not_contain(&args, "-af");
    // -force_key_frames is meaningless (and rejected) with -c:a copy
    assert_does_not_contain(&args, "-force_key_frames");
}

#[tokio::test]
async fn start_audio_pass_copy_quality_stream_copies_mpeg_ts_native_codec() {
    let f = fixture();
    f.probes.video_timing("/test/video.mkv", timing(&[]));

    // DTS is MPEG-TS native: the copy quality must never re-encode it.
    f.service.start_audio_pass("/test/video.mkv", f.dir(), 1, AudioQuality::Copy, "dts", false, PassRange::whole()).await.unwrap();

    let args = f.ffmpeg.output_arguments();
    assert_contains_sequence(&args, &["-c:a", "copy"]);
    assert_does_not_contain(&args, "-force_key_frames");
}

#[tokio::test]
async fn start_audio_pass_copy_quality_stream_copies_true_hd() {
    let f = fixture();
    f.probes.video_timing("/test/video.mkv", timing(&[]));

    // A receiver only decodes TrueHD (and the Atmos in it) that arrives as it is in the file.
    f.service.start_audio_pass("/test/video.mkv", f.dir(), 1, AudioQuality::Copy, "truehd", false, PassRange::whole()).await.unwrap();

    assert_contains_sequence(&f.ffmpeg.output_arguments(), &["-c:a", "copy"]);
}

#[tokio::test]
async fn start_audio_pass_copy_quality_transcodes_non_native_codec_to_aac() {
    let f = fixture();
    f.probes.video_timing("/test/video.mkv", timing(&[]));

    // FLAC cannot be carried in MPEG-TS: the copy quality falls back to AAC at 192k.
    f.service.start_audio_pass("/test/video.mkv", f.dir(), 1, AudioQuality::Copy, "flac", false, PassRange::whole()).await.unwrap();

    let args = f.ffmpeg.output_arguments();
    assert_contains_sequence(&args, &["-c:a", "aac"]);
    assert_contains_sequence(&args, &["-b:a", "192k"]);
    assert_contains_sequence(&args, &["-af", "aresample=async=1"]);
}

#[tokio::test]
async fn start_video_pass_writes_explicit_pes_lengths_for_clean_segment_boundaries() {
    let f = fixture();
    f.probes.video_timing("/test/video.mkv", timing(&[0.0, 2.0, 4.0]));
    f.probes.duration("/test/video.mkv", 6.0);

    f.service.start_video_pass("/test/video.mkv", f.dir(), VideoQuality::Copy, false, PassRange::whole()).await.unwrap();

    let args = f.ffmpeg.output_arguments();
    assert_contains_sequence(&args, &["-c:v", "copy"]);
    // Without explicit PES lengths the final PES packet of every segment is unbounded and
    // clients reading segments back to back flag it corrupt on each boundary.
    assert_contains_sequence(&args, &["-segment_format_options", "omit_video_pes_length=0"]);
    // The cut grid must stay exactly the keyframe grid the playlists advertise.
    assert_contains_sequence(&args, &["-segment_times", "2.000000,4.000000"]);
}

#[tokio::test]
async fn start_audio_pass_force_stops_stalled_pass_that_produces_no_output() {
    let f = fixture_with(|settings| settings.pass_stall_timeout = Duration::ZERO);
    f.probes.video_timing("/test/audio.mkv", timing(&[]));
    f.probes.duration("/test/audio.mkv", 30.0);
    // A pass that never completes and never writes a segment → must be reaped as stalled.
    f.ffmpeg.behaves(FakeRun::NeverCompletes);

    let stalled = f.service.start_audio_pass("/test/audio.mkv", f.dir(), 0, AudioQuality::Q192k, "opus", false, PassRange::whole()).await;

    assert!(matches!(stalled, Err(PassError::Failed(message)) if message.contains("stalled")));
}

// ========== generateVideoSegment ==========

#[tokio::test]
async fn generate_video_segment_copy_mode_calls_execute() {
    let f = fixture();

    f.service.generate_video_segment("/test/video.mkv", &f.dir().join("out.ts"), 0.0, 10.0, VideoQuality::Copy).await.unwrap();

    let args = f.ffmpeg.output_arguments();
    assert_contains_sequence(&args, &["-c:v", "copy"]);
    assert_does_not_contain(&args, "-b:v");
    assert_does_not_contain(&args, "-vf");
}

#[tokio::test]
async fn generate_video_segment_transcode_mode_calls_execute() {
    let f = fixture();

    f.service.generate_video_segment("/test/video.mkv", &f.dir().join("out.ts"), 0.0, 10.0, VideoQuality::Q720p).await.unwrap();

    let args = f.ffmpeg.output_arguments();
    assert_contains_sequence(&args, &["-c:v", "libx264"]);
    assert_contains_sequence(&args, &["-vf", "scale=1280:720,format=yuv420p"]);
    assert_contains_sequence(&args, &["-b:v", "2000k"]);
    // A ceiling, so no segment blows through what the master advertises.
    assert_contains_sequence(&args, &["-maxrate", "4000k"]);
    assert_contains_sequence(&args, &["-bufsize", "4000k"]);
    assert_contains_sequence(&args, &["-preset", "ultrafast"]);
}

// ========== generateAudioSegment ==========

#[tokio::test]
async fn generate_audio_segment_transcode_mode_calls_execute() {
    let f = fixture();

    f.service
        .generate_audio_segment("/test/audio.mkv", &f.dir().join("out.ts"), 0.0, 10.0, 0, AudioQuality::Q192k, "aac")
        .await
        .unwrap();

    assert_contains_sequence(&f.ffmpeg.output_arguments(), &["-af", "aresample=async=1"]);
}

#[tokio::test]
async fn generate_audio_segment_copy_mode_native_codec_calls_execute() {
    let f = fixture();

    // AAC and MP3 are MPEG-TS native — stream copy should be used
    f.service
        .generate_audio_segment("/test/audio.mp3", &f.dir().join("out.ts"), 0.0, 10.0, 0, AudioQuality::Copy, "mp3")
        .await
        .unwrap();

    assert_contains_sequence(&f.ffmpeg.output_arguments(), &["-c:a", "copy"]);
}

#[tokio::test]
async fn generate_audio_segment_copy_mode_non_native_codec_transcodes_to_aac() {
    let f = fixture();

    // FLAC cannot be muxed into MPEG-TS — must be transcoded to AAC
    f.service
        .generate_audio_segment("/test/audio.flac", &f.dir().join("out.ts"), 0.0, 10.0, 0, AudioQuality::Copy, "flac")
        .await
        .unwrap();

    assert_contains_sequence(&f.ffmpeg.output_arguments(), &["-c:a", "aac"]);
}

#[tokio::test]
async fn generate_video_segment_fails_when_ffmpeg_fails() {
    let f = fixture();
    f.ffmpeg.behaves(FakeRun::Fails("boom".to_string()));

    let failed = f.service.generate_video_segment("/test/video.mkv", &f.dir().join("out.ts"), 0.0, 10.0, VideoQuality::Copy).await;

    assert!(matches!(failed, Err(PassError::Failed(_))));
}

// ========== pass timeouts ==========

#[tokio::test]
async fn start_video_pass_force_stops_pass_that_exceeds_the_overall_timeout() {
    let f = fixture_with(|settings| {
        settings.pass_timeout_multiplier = 0.0;
        settings.pass_timeout_min = Duration::ZERO;
        settings.pass_stall_timeout = Duration::from_secs(3600);
    });
    f.probes.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));
    f.probes.duration("/test/video.mkv", 10.0);
    f.ffmpeg.behaves(FakeRun::NeverCompletes);

    let timed_out = f.service.start_video_pass("/test/video.mkv", f.dir(), VideoQuality::Q720p, false, PassRange::whole()).await;

    assert!(matches!(timed_out, Err(PassError::Failed(message)) if message.contains("timed out")));
}

#[tokio::test]
async fn start_video_pass_keeps_running_while_it_produces_segments() {
    // The stall deadline has already passed and the wait for FFmpeg times out on the first
    // poll, so the pass loop really evaluates the stall check. FFmpeg has written into its work
    // dir → the pass is judged healthy and runs on to completion.
    let f = fixture_with(|settings| settings.pass_stall_timeout = Duration::ZERO);
    let cache_dir = f.dir().join("producing");
    std::fs::create_dir_all(&cache_dir).unwrap();
    f.probes.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));
    f.probes.duration("/test/video.mkv", 10.0);
    f.ffmpeg.behaves(FakeRun::TimesOutOnce);
    let dir = cache_dir.clone();
    *f.ffmpeg.on_start.lock().unwrap() = Some(Box::new(move |_| {
        let work_dir = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .find(|entry| entry.file_name().to_string_lossy().starts_with(DIR_PREFIX))
            .expect("a work dir");
        std::fs::write(work_dir.path().join("seg_video_720p_00000.ts"), "data").unwrap();
    }));

    f.service.start_video_pass("/test/video.mkv", &cache_dir, VideoQuality::Q720p, false, PassRange::whole()).await.unwrap();

    assert_eq!(1, f.ffmpeg.timeouts.load(Ordering::SeqCst), "the pass must have gone through the stall check");
    assert!(f.service.has_done_marker(&cache_dir, "seg_video_720p_"));
    assert_eq!(
        "data",
        std::fs::read_to_string(cache_dir.join("seg_video_720p_00000.ts")).unwrap(),
        "the segment must have been delivered out of the work dir"
    );
}

#[tokio::test]
async fn start_video_pass_is_force_stopped_when_it_produces_no_segment_before_the_stall_deadline() {
    // Same timing as the test above, but with an empty cache dir: the stall check now trips.
    let f = fixture_with(|settings| settings.pass_stall_timeout = Duration::ZERO);
    let cache_dir = f.dir().join("stalled");
    std::fs::create_dir_all(&cache_dir).unwrap();
    f.probes.video_timing("/test/video.mkv", timing(&[0.0, 5.0]));
    f.probes.duration("/test/video.mkv", 10.0);
    f.ffmpeg.behaves(FakeRun::TimesOutOnce);

    let stalled = f.service.start_video_pass("/test/video.mkv", &cache_dir, VideoQuality::Q720p, false, PassRange::whole()).await;

    assert!(matches!(stalled, Err(PassError::Failed(message)) if message.contains("stalled")));
    assert!(!f.service.has_done_marker(&cache_dir, "seg_video_720p_"));
}

// ========== done markers ==========

#[test]
fn has_done_marker_is_false_before_a_pass_completed() {
    let f = fixture();
    assert!(!f.service.has_done_marker(f.dir(), "seg_video_720p_"));
}

#[tokio::test]
async fn start_audio_pass_writes_done_marker() {
    let f = fixture();
    f.probes.video_timing("/test/audio.mkv", timing(&[]));

    f.service.start_audio_pass("/test/audio.mkv", f.dir(), 1, AudioQuality::Q192k, "opus", false, PassRange::whole()).await.unwrap();

    assert!(f.service.has_done_marker(f.dir(), "seg_audio_1_192k_"));
}

// ========== cache dir failures ==========

#[tokio::test]
async fn start_video_pass_fails_when_cache_dir_cannot_be_created() {
    let f = fixture();
    let regular_file = f.dir().join("not-a-dir");
    std::fs::write(&regular_file, "x").unwrap();
    let impossible_cache_dir = regular_file.join("cache");

    let failed = f.service.start_video_pass("/test/video.mkv", &impossible_cache_dir, VideoQuality::Q720p, false, PassRange::whole()).await;

    assert!(matches!(failed, Err(PassError::Failed(message)) if message.starts_with("Could not create cache dir")));
}

#[tokio::test]
async fn start_audio_pass_fails_when_cache_dir_cannot_be_created() {
    let f = fixture();
    let regular_file = f.dir().join("not-a-dir-audio");
    std::fs::write(&regular_file, "x").unwrap();
    let impossible_cache_dir = regular_file.join("cache");

    let failed = f
        .service
        .start_audio_pass("/test/audio.mkv", &impossible_cache_dir, 0, AudioQuality::Q192k, "opus", false, PassRange::whole())
        .await;

    assert!(matches!(failed, Err(PassError::Failed(message)) if message.starts_with("Could not create cache dir")));
}

// ========== hasActivePassForFile ==========

#[test]
fn has_active_pass_for_file_is_true_while_a_pass_is_encoding() {
    let f = fixture();
    let id = Uuid::new_v4();
    f.put_generation(&format!("{id}_video_720p"), PassHandle::pending());

    assert!(f.service.has_active_pass_for_file(id));
}

#[test]
fn has_active_pass_for_file_is_false_when_all_passes_finished() {
    let f = fixture();
    let id = Uuid::new_v4();
    f.put_generation(&format!("{id}_video_720p"), PassHandle::completed());

    assert!(!f.service.has_active_pass_for_file(id));
    assert!(!f.service.has_active_pass_for_file(Uuid::new_v4()));
}

// ========== probe cache seeding ==========

#[tokio::test]
async fn seed_audio_only_keyframes_skips_the_keyframe_probe() {
    let f = fixture();
    f.service.seed_audio_only_keyframes("/test/audio.mp3");

    assert!(f.service.get_cached_keyframes("/test/audio.mp3").await.unwrap().is_empty());
    assert_eq!(0, f.probes.times_asked("get_video_timing", "/test/audio.mp3"));
}

#[tokio::test]
async fn seed_duration_skips_the_duration_probe() {
    let f = fixture();
    f.service.seed_duration("/test/audio.mp3", 42.0);

    assert_eq!(42.0, f.service.get_total_duration("/test/audio.mp3").await.unwrap());
    assert_eq!(0, f.probes.times_asked("get_total_duration", "/test/audio.mp3"));
}

// ========== stableSegmentOrNull ==========

#[test]
fn a_segment_that_was_cleaned_up_is_no_longer_served() {
    let f = fixture();
    let seg = f.dir().join("gone.ts");
    std::fs::write(&seg, "data").unwrap();
    assert_eq!(Some(seg.clone()), f.service.stable_segment_or_null(&seg).unwrap());

    std::fs::remove_file(&seg).unwrap();

    assert_eq!(None, f.service.stable_segment_or_null(&seg).unwrap());
}

// ========== pass admission failures ==========

#[tokio::test]
async fn pass_fails_when_the_service_is_already_shut_down() {
    let f = fixture();
    f.service.shut_down(Duration::ZERO).await;
    let key = "shutdown-file_video_720p";

    // never runs: the pool is gone
    f.service.ensure_pass_started(key, async { Ok(()) }, true);

    assert!(f.service.get_active_future(key).unwrap().is_completed_exceptionally());
}

#[tokio::test]
async fn background_pass_is_dropped_when_all_file_slots_are_taken() {
    let f = fixture();
    f.service.concurrent_file_slots.forget_permits(2);
    f.service.background_file_budget.forget_permits(1);
    assert_eq!(1, f.service.background_file_budget.available_permits());

    f.service.ensure_pass_started(
        "bg-file_video_720p",
        async { panic!("dropped background pass must not start FFmpeg") },
        true,
    );

    await_until(TWO_SECONDS, "the pass was dropped", || !f.has_generation("bg-file_video_720p")).await;
    // The background budget is handed back when the file slot could not be acquired.
    assert_eq!(1, f.service.background_file_budget.available_permits());
}

#[tokio::test]
async fn start_audio_pass_aligns_keyframes_when_reencoding() {
    let f = fixture();
    f.probes.video_timing("/test/audio.mkv", timing(&[0.0, 5.0, 10.0]));
    f.probes.duration("/test/audio.mkv", 15.0);

    // Non-AAC source with keyframes → the AAC encoder is forced onto the segment cut points.
    f.service.start_audio_pass("/test/audio.mkv", f.dir(), 0, AudioQuality::Q64k, "opus", false, PassRange::whole()).await.unwrap();

    let args = f.ffmpeg.output_arguments();
    assert_contains_sequence(&args, &["-c:a", "aac"]);
    assert_contains_sequence(&args, &["-b:a", "64k"]);
    // The keyframe list (0, 5, 10) drives both the encoder's key frames and the segment cuts;
    // the leading 0.0 is not a cut point.
    assert_contains_sequence(&args, &["-force_key_frames", "5.000000,10.000000"]);
    assert_contains_sequence(&args, &["-segment_times", "5.000000,10.000000"]);
    assert_contains_sequence(&args, &["-segment_time_delta", "0.05"]);
    assert!(f.service.has_done_marker(f.dir(), "seg_audio_0_64k_"));
}

#[test]
fn extend_keep_until_survives_an_unwritable_cache_root() {
    let dir = tempfile::tempdir().unwrap();
    let regular_file = dir.path().join("tmp-root-is-a-file");
    std::fs::write(&regular_file, "x").unwrap();
    let service = HlsTranscodeService::new(Arc::new(FakeFfmpeg::new()), Arc::new(FakeProbes::default()), settings(&regular_file));

    service.extend_keep_until(Uuid::new_v4(), now() + 60_000);
}

// ========== cleanup edge cases ==========

#[tokio::test]
async fn cleanup_old_files_skips_the_nice_wrapper_directory() {
    let f = fixture();
    let wrapper_dir = f.dir().join("ffmpeg-nice");
    std::fs::create_dir_all(&wrapper_dir).unwrap();
    let script = wrapper_dir.join("ffmpeg");
    std::fs::write(&script, "#!/bin/sh\n").unwrap();
    aged(&script, Duration::from_secs(30 * DAYS));

    f.service.cleanup_old_files().await;

    assert!(script.exists(), "the nice wrapper must survive the cache cleanup");
}

#[tokio::test]
async fn cleanup_old_files_removes_dir_with_unreadable_keep_until_file() {
    let f = fixture();
    let dir = f.dir().join("bad-keep-until-uuid");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("keep_until"), "not-a-number").unwrap();
    std::fs::write(dir.join("seg.ts"), "data").unwrap();
    age_all(&dir);

    f.service.cleanup_old_files().await;

    assert!(!dir.exists());
}

// ========== Playlist reconciliation ==========

fn write_playlist(dir: &Path, name: &str, entries: usize) -> PathBuf {
    let mut playlist = String::from(
        "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n\n",
    );
    for i in 0..entries {
        playlist.push_str(&format!("#EXTINF:2.000000,\nseg_video_copy_{i:05}.ts\n"));
    }
    playlist.push_str("#EXT-X-ENDLIST\n");
    let path = dir.join(name);
    std::fs::write(&path, playlist).unwrap();
    path
}

fn write_segments(dir: &Path, prefix: &str, count: usize) {
    for i in 0..count {
        std::fs::write(dir.join(format!("{prefix}{i:05}.ts")), "data").unwrap();
    }
}

fn extinf_count(playlist: &Path) -> usize {
    std::fs::read_to_string(playlist).unwrap().lines().filter(|line| line.starts_with("#EXTINF:")).count()
}

#[tokio::test]
async fn a_pass_that_ran_to_the_end_trims_a_playlist_that_promises_more() {
    let f = fixture();
    let playlist = write_playlist(f.dir(), "stream_video_copy.m3u8", 6);
    write_segments(f.dir(), "seg_video_copy_", 5);

    f.service.finish_rendition(f.dir(), "seg_video_copy_", true, Some(4)).await;

    assert_eq!(5, extinf_count(&playlist));
    let content = std::fs::read_to_string(&playlist).unwrap();
    assert!(content.contains("seg_video_copy_00004.ts"));
    assert!(!content.contains("seg_video_copy_00005.ts"));
    assert!(content.ends_with("#EXT-X-ENDLIST\n"));
    assert!(content.starts_with("#EXTM3U"));
    assert!(!f.dir().join("stream_video_copy.m3u8.tmp").exists());
    let temporary = std::fs::read_dir(f.dir()).unwrap().flatten().any(|file| file.file_name().to_string_lossy().ends_with(".tmp"));
    assert!(!temporary, "no temporary playlist may be left");
    assert!(f.service.has_done_marker(f.dir(), "seg_video_copy_"));
}

#[tokio::test]
async fn a_matching_playlist_is_left_alone() {
    let f = fixture();
    let playlist = write_playlist(f.dir(), "stream_video_copy.m3u8", 5);
    write_segments(f.dir(), "seg_video_copy_", 5);
    let before = std::fs::read_to_string(&playlist).unwrap();

    f.service.finish_rendition(f.dir(), "seg_video_copy_", true, Some(4)).await;

    assert_eq!(before, std::fs::read_to_string(&playlist).unwrap());
}

#[tokio::test]
async fn a_pass_that_stopped_before_the_end_never_trims_the_playlist() {
    // Its range was done; the segments after it are simply not written yet.
    let f = fixture();
    let playlist = write_playlist(f.dir(), "stream_video_copy.m3u8", 6);
    write_segments(f.dir(), "seg_video_copy_", 2);
    let before = std::fs::read_to_string(&playlist).unwrap();

    f.service.finish_rendition(f.dir(), "seg_video_copy_", false, None).await;

    assert_eq!(before, std::fs::read_to_string(&playlist).unwrap());
    assert!(!f.service.has_done_marker(f.dir(), "seg_video_copy_"));
}

#[tokio::test]
async fn a_rendition_with_a_hole_is_not_done() {
    let f = fixture();
    write_playlist(f.dir(), "stream_video_copy.m3u8", 6);
    write_segments(f.dir(), "seg_video_copy_", 2);
    for i in 3..6 {
        std::fs::write(f.dir().join(format!("seg_video_copy_{i:05}.ts")), "data").unwrap();
    }

    f.service.finish_rendition(f.dir(), "seg_video_copy_", false, None).await;

    assert!(!f.service.has_done_marker(f.dir(), "seg_video_copy_"));
}

#[tokio::test]
async fn a_rendition_assembled_from_several_passes_is_done_once_every_segment_exists() {
    let f = fixture();
    let playlist = write_playlist(f.dir(), "stream_video_copy.m3u8", 6);
    write_segments(f.dir(), "seg_video_copy_", 6);

    f.service.finish_rendition(f.dir(), "seg_video_copy_", false, None).await;

    assert!(f.service.has_done_marker(f.dir(), "seg_video_copy_"));
    assert_eq!(6, extinf_count(&playlist));
}

#[tokio::test]
async fn a_range_pass_reaching_the_end_of_the_file_trims_the_tail_it_could_not_write() {
    // Started at 3, the file ended after segment 4: the playlist's sixth segment will never exist.
    let f = fixture();
    let playlist = write_playlist(f.dir(), "stream_video_copy.m3u8", 6);
    write_segments(f.dir(), "seg_video_copy_", 5);

    f.service.finish_rendition(f.dir(), "seg_video_copy_", false, Some(4)).await;

    assert_eq!(5, extinf_count(&playlist));
    assert!(f.service.has_done_marker(f.dir(), "seg_video_copy_"), "what is left of the playlist is all there");
}

#[tokio::test]
async fn trimming_notifies_so_a_remote_playlist_can_be_reuploaded() {
    let f = fixture();
    write_playlist(f.dir(), "stream_video_copy.m3u8", 6);
    write_segments(f.dir(), "seg_video_copy_", 5);
    let rewritten: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let seen = rewritten.clone();
    f.service.set_playlist_rewritten_listener(Arc::new(move |playlist| {
        let seen = seen.clone();
        Box::pin(async move {
            seen.lock().unwrap().push(playlist);
        })
    }));

    f.service.trim_playlist(f.dir(), "seg_video_copy_", 5).await;

    let rewritten = rewritten.lock().unwrap();
    assert_eq!(1, rewritten.len());
    assert_eq!("stream_video_copy.m3u8", rewritten[0].file_name().unwrap().to_string_lossy());
}

#[tokio::test]
async fn finishing_does_nothing_without_a_playlist() {
    let f = fixture();
    f.service.finish_rendition(f.dir(), "seg_video_copy_", false, Some(3)).await;
}

#[test]
fn pass_keys_carry_the_segment_a_range_pass_starts_at() {
    assert_eq!("id_video_720p", pass_key_for("id_video_720p", 0));
    assert_eq!("id_video_720p@42", pass_key_for("id_video_720p", 42));
    assert_eq!("id_video_720p", rendition_of("id_video_720p@42"));
    assert_eq!("id_audio_1_192k", rendition_of("id_audio_1_192k"));
    assert_eq!(Some("seg_video_720p_".to_string()), segment_prefix_of("id_video_720p@42"));
}

// ========== keyframe grid kept in the database ==========

#[tokio::test]
async fn the_keyframe_scan_is_stored_for_the_media_file_it_belongs_to() {
    let f = fixture();
    let store = Arc::new(FakeGridStore::default());
    f.service.set_keyframe_grid_store(store.clone());
    let id = Uuid::new_v4();
    let scanned = timing(&[0.0, 5.0]);
    f.probes.video_timing("/test/stored.mkv", scanned.clone());
    f.service.register_source("/test/stored.mkv", id, 77);

    assert_eq!(vec![0.0, 5.0], *f.service.get_cached_keyframes("/test/stored.mkv").await.unwrap());

    let saves = store.saves.lock().unwrap();
    assert_eq!(1, saves.len());
    assert_eq!((id, 77), (saves[0].0, saves[0].1));
    assert_eq!(scanned.cut_candidates, saves[0].2.cut_candidates);
}

#[tokio::test]
async fn a_stored_keyframe_scan_spares_the_file_from_being_read_again() {
    let f = fixture();
    let store = Arc::new(FakeGridStore::default());
    f.service.set_keyframe_grid_store(store.clone());
    let id = Uuid::new_v4();
    store.stored.lock().unwrap().insert((id, 77), timing(&[0.0, 4.0, 8.0]));
    f.service.register_source("/test/known.mkv", id, 77);

    assert_eq!(vec![0.0, 4.0, 8.0], *f.service.get_cached_keyframes("/test/known.mkv").await.unwrap());

    assert_eq!(0, f.probes.times_asked("get_video_timing", "/test/known.mkv"));
}

#[tokio::test]
async fn a_file_whose_playlists_are_out_keeps_the_grid_of_the_packet_scan() {
    // Its playlists were written from a scan of every packet and the row is gone: what the
    // file's own index gives may cut elsewhere, and a pass must cut where they say.
    let f = fixture();
    let store = Arc::new(FakeGridStore::default());
    f.service.set_keyframe_grid_store(store.clone());
    let id = Uuid::new_v4();
    std::fs::create_dir_all(f.dir().join(id.to_string())).unwrap();
    std::fs::write(f.dir().join(id.to_string()).join("stream_video_copy.m3u8"), "#EXTM3U\n").unwrap();
    f.probes.scanned_timing("/test/out.mkv", timing(&[0.0, 5.0]));
    f.service.register_source("/test/out.mkv", id, 77);

    assert_eq!(vec![0.0, 5.0], *f.service.get_cached_keyframes("/test/out.mkv").await.unwrap());

    assert_eq!(0, f.probes.times_asked("get_video_timing", "/test/out.mkv"));
    let saves = store.saves.lock().unwrap();
    assert_eq!(1, saves.len());
    assert_eq!((id, 77), (saves[0].0, saves[0].1));
}

#[tokio::test]
async fn a_file_nobody_registered_is_scanned_and_not_stored() {
    let f = fixture();
    let store = Arc::new(FakeGridStore::default());
    f.service.set_keyframe_grid_store(store.clone());
    f.probes.video_timing("/test/loose.mkv", timing(&[0.0, 5.0]));

    f.service.get_cached_keyframes("/test/loose.mkv").await.unwrap();

    assert!(store.loads.lock().unwrap().is_empty());
    assert!(store.saves.lock().unwrap().is_empty());
}

#[test]
fn playlist_name_is_derived_from_the_segment_prefix() {
    assert_eq!(Some("stream_video_copy.m3u8".to_string()), playlist_name_for("seg_video_copy_"));
    assert_eq!(Some("stream_video_480p.m3u8".to_string()), playlist_name_for("seg_video_480p_"));
    assert_eq!(Some("stream_audio_1_192k.m3u8".to_string()), playlist_name_for("seg_audio_1_192k_"));
    assert_eq!(None, playlist_name_for("seg_sub_7_"));
}
