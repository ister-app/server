//! Passes that are held back by where their viewer is, on the real FFmpeg: a pass stops a
//! minute ahead of its viewer, one of a rendition that was only opened stops after half a
//! minute, one whose viewer left stops — and in each case the next stretch is started when
//! somebody needs it.
//!
//! On an FFmpeg older than 9 these tests skip; the CI job that runs them on the FFmpeg the
//! images ship sets `ISTER_REQUIRE_SEEK_TESTS` and does not let them.

use std::sync::Arc;
use std::time::Duration;

use uuid::Uuid;

use super::test_support::{FilmFixture, video};
use crate::transcode_service::EndOutcome;
use crate::transcode_service::test_support::await_until;
use crate::viewer_demand::{DemandSettings, PROBE_LEAD_SECONDS, PlaybackSessions, ViewerDemand, Viewer};
use crate::StreamRole;

const VIDEO: &str = "seg_video_480p_";

/// Long enough that a pass cannot finish the file before a limit stops it.
const SOURCE_SECONDS: f64 = 900.0;

const A_MINUTE: Duration = Duration::from_secs(60);

/// Nobody has a playback session: the only sign of a viewer is a segment request.
struct NoSessions;

impl PlaybackSessions for NoSessions {
    fn viewers_of(&self, _media_file_id: Uuid) -> Vec<Viewer> {
        Vec::new()
    }
}

struct Fixture {
    film: FilmFixture,
    demand: Arc<ViewerDemand>,
    segment_count: i32,
}

async fn set_up() -> Option<Fixture> {
    let limits = DemandSettings { max_lead_seconds: 0, idle_stop_seconds: 0, pause_stop_seconds: 0 };
    let demand = Arc::new(ViewerDemand::new(Arc::new(NoSessions), limits));
    let for_the_node = demand.clone();
    let film = FilmFixture::create(SOURCE_SECONDS, "ac3", 0, move |node| {
        node.transcode.set_viewer_demand(for_the_node.clone());
        node.hls.set_viewer_demand(for_the_node);
    })
    .await?;
    let source = film.source.to_string_lossy().into_owned();
    let segment_count = film.node.transcode.grid_for(&source, StreamRole::VideoEncode).await.unwrap().segment_count() as i32;
    Some(Fixture { film, demand, segment_count })
}

impl Fixture {
    fn requested(&self) -> usize {
        self.film.requested().len()
    }

    fn highest_segment(&self) -> i32 {
        self.film.node.transcode.existing_segments(&self.film.cache_dir, VIDEO).into_iter().max().unwrap_or(-1)
    }

    fn start_of(&self, index: i32) -> f64 {
        self.demand.start_of(&self.film.cache_dir, VIDEO, index)
    }

    /// Asks for a segment that is there, with a fresh look ahead, once a second until a second
    /// pass was requested.
    async fn watch_until_the_next_stretch_is_asked_for(&self, index: i32) {
        let deadline = tokio::time::Instant::now() + A_MINUTE;
        loop {
            self.film.hls().reset_look_ahead();
            self.film.hls().get_video_segment(self.film.id, &video(index)).await.unwrap();
            if self.requested() == 2 {
                return;
            }
            assert!(tokio::time::Instant::now() < deadline, "no second pass was asked for within a minute");
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pass_stops_ahead_of_its_viewer_and_the_next_stretch_is_started_before_they_get_there() {
    let Some(f) = set_up().await else { return };
    f.demand.set_limits(60, 0);

    // The viewer starts at the beginning and stays there.
    assert!(f.film.video_size(0).await > 0);
    assert!(f.film.video_size(2).await > 0);
    f.film.await_no_video_pass_running(A_MINUTE).await;

    let reached = f.highest_segment();
    let reached_seconds = f.start_of(reached);
    assert!(reached_seconds >= 60.0, "a pass may get a minute ahead, it stopped at {reached_seconds}");
    assert!(reached < f.segment_count - 1, "the pass ran to the end of the file ({} segments)", f.segment_count);
    assert!(!f.film.node.transcode.has_done_marker(&f.film.cache_dir, VIDEO));
    assert_eq!(1, f.requested());

    // They watch on. Well before the end of what is there nothing new is asked for …
    f.film.hls().reset_look_ahead();
    f.film.hls().get_video_segment(f.film.id, &video(1)).await.unwrap();
    assert_eq!(1, f.requested());

    // … but within the look-ahead (half the lead) of it, the next stretch is started, at the
    // first segment that is missing, without the viewer having to wait for anything.
    let mut near = reached;
    while f.start_of(near) > reached_seconds - 10.0 {
        near -= 1;
    }
    // (The planner gives a pass it did not see end twenty seconds to show another segment.)
    f.watch_until_the_next_stretch_is_asked_for(near).await;
    assert_eq!(Some(reached + 1), f.film.requested()[1].start_segment);
    let next = f.film.cache_dir.join(video(reached + 1));
    await_until(Duration::from_secs(30), "the next stretch has begun", || next.exists()).await;
    f.film.await_no_video_pass_running(A_MINUTE).await;
    assert!(f.highest_segment() < f.segment_count - 1, "the second pass is held back like the first");
    f.film.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rendition_a_player_only_looked_at_is_not_transcoded_further() {
    let Some(f) = set_up().await else { return };
    // The lead it would otherwise get is the whole file.
    f.demand.set_limits(3600, 0);

    // mpv reads the first segment of every rendition of the master and asks for the second
    // ahead of time, and plays another one.
    assert!(f.film.video_size(0).await > 0);
    assert!(f.film.video_size(1).await > 0);
    f.film.await_no_video_pass_running(A_MINUTE).await;

    let ended = f.film.node.transcode.recently_ended_snapshot().remove(0);
    assert_eq!(Some("only opened, not played"), ended.reason.as_deref());
    assert_eq!(EndOutcome::Stopped, ended.outcome);
    let reached = f.highest_segment();
    assert!(f.start_of(reached) >= PROBE_LEAD_SECONDS, "half a minute is there for a player that does go on with it");
    assert!(reached < f.segment_count - 1, "the pass ran to the end of the file ({} segments)", f.segment_count);
    assert!(!f.film.node.transcode.has_done_marker(&f.film.cache_dir, VIDEO));

    // The player does go on with it after all: what is missing is started for them.
    f.watch_until_the_next_stretch_is_asked_for(2).await;
    assert_eq!(Some(reached + 1), f.film.requested()[1].start_segment);
    f.demand.set_limits(60, 0);
    f.film.await_no_video_pass_running(A_MINUTE).await;
    f.film.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pass_stops_when_its_viewer_is_gone_and_coming_back_starts_one_where_they_are() {
    let Some(f) = set_up().await else { return };
    f.demand.set_limits(0, 1);

    assert!(f.film.video_size(0).await > 0);
    // Not another request: the viewer closed the player.
    f.film.await_no_video_pass_running(A_MINUTE).await;
    let reached = f.highest_segment();
    assert!(reached < f.segment_count - 1, "the pass ran to the end of the file ({} segments)", f.segment_count);
    assert!(!f.film.node.transcode.has_done_marker(&f.film.cache_dir, VIDEO));

    // Back again, further on than anything that was written.
    let later = (f.segment_count - 2).min(reached + 20);
    assert!(f.film.video_size(later).await > 0);
    assert_eq!(Some(later), f.film.requested().pop().unwrap().start_segment);
    f.film.close().await;
}
