//! Decides, for one rendition, what a request for a segment that does not exist yet should do:
//! wait for a pass that is on its way there, or ask for a pass that begins at that segment.
//!
//! It knows nothing about FFmpeg or nodes. All it sees is which segments are in the cache
//! directory right now and which passes this node asked for, and it measures how fast those are
//! advancing by watching the segments arrive. That is the same evidence whether the pass runs
//! in this process, on a helper, or on another node of an S3 directory — which is why the
//! decision is made here, where the viewer is, and not where the encoder is.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Bound;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// A pass this node cannot see running is given up on after this long without a new segment.
pub const STALL_MS: i64 = 20_000;

/// Without a measured speed yet, a request this close behind the head of a pass just waits.
pub const BLIND_WAIT_SEGMENTS: i32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    /// true: ask for a pass over `[start, end_exclusive)`; false: wait for the pass that
    /// started at `start`.
    pub request: bool,
    pub start: i32,
    /// The next segment that already exists, or `None` to run to the end.
    pub end_exclusive: Option<i32>,
}

struct Tracked {
    start: i32,
    requested_at: i64,
    head: i32,
    advanced_at: i64,
    seen_locally: bool,
}

impl Tracked {
    fn new(start: i32, now: i64) -> Self {
        Self { start, requested_at: now, head: start, advanced_at: now, seen_locally: false }
    }
}

#[derive(Default)]
pub struct RangePlanner {
    tracked: Mutex<BTreeMap<i32, Tracked>>,
}

impl RangePlanner {
    pub fn new() -> Self {
        Self::default()
    }

    /// - `index`: the segment a viewer asked for, which is not there
    /// - `existing`: the segments that are
    /// - `now`: milliseconds on the clock the earlier calls were made with
    /// - `seekable`: whether a pass may begin halfway; if not, the only pass is the one from zero
    /// - `seek_wait_ms`: how long a viewer may wait for a running pass before one is started at `index`
    /// - `local_starts`: start segments of the passes on this rendition that are queued or
    ///   running in this process — whoever asked for them (a pre-transcode did not ask here)
    pub fn decide(
        &self,
        index: i32,
        existing: &BTreeSet<i32>,
        now: i64,
        seekable: bool,
        seek_wait_ms: i64,
        local_starts: &HashSet<i32>,
    ) -> Decision {
        let mut tracked = self.lock();
        for start in local_starts {
            tracked.entry(*start).or_insert_with(|| Tracked::new(*start, now));
        }
        refresh(&mut tracked, existing, now, local_starts);
        let wanted = if seekable { index } else { 0 };
        if let Some((start, covering)) = tracked.range(..=wanted).next_back()
            && reaches_in_time(covering, index, now, seekable, seek_wait_ms)
        {
            return Decision { request: false, start: *start, end_exclusive: None };
        }
        tracked.insert(wanted, Tracked::new(wanted, now));
        let next_existing = existing.range((Bound::Excluded(index), Bound::Unbounded)).next().copied();
        Decision { request: true, start: wanted, end_exclusive: if seekable { next_existing } else { None } }
    }

    pub fn is_idle(&self) -> bool {
        self.lock().is_empty()
    }

    /// The map is whole after every statement that touches it, so what a thread that panicked
    /// left behind is as good as any.
    fn lock(&self) -> MutexGuard<'_, BTreeMap<i32, Tracked>> {
        self.tracked.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn reaches_in_time(pass: &Tracked, index: i32, now: i64, seekable: bool, seek_wait_ms: i64) -> bool {
    let distance = index - pass.head;
    if !seekable || distance <= 0 {
        return true; // it is the only pass there can be, or this segment is the one it is writing
    }
    let produced = pass.head - pass.start;
    if produced == 0 {
        return distance <= BLIND_WAIT_SEGMENTS;
    }
    let elapsed = (now - pass.requested_at).max(1);
    i64::from(distance) * elapsed / i64::from(produced) <= seek_wait_ms
}

/// Moves every pass's head to where its segments have got to, and drops the ones that are gone.
fn refresh(tracked: &mut BTreeMap<i32, Tracked>, existing: &BTreeSet<i32>, now: i64, local_starts: &HashSet<i32>) {
    tracked.retain(|_, pass| {
        let head = first_missing(existing, pass.head);
        if head > pass.head {
            pass.head = head;
            pass.advanced_at = now;
        }
        let local = local_starts.contains(&pass.start);
        pass.seen_locally |= local;
        // A pass seen in this process is alive exactly as long as it is here. One that never
        // showed up runs elsewhere (or is still in the queue): its segments are the only sign.
        if pass.seen_locally { local } else { now - pass.advanced_at < STALL_MS }
    });
}

fn first_missing(existing: &BTreeSet<i32>, from: i32) -> i32 {
    let mut i = from;
    while existing.contains(&i) {
        i += 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEEK_WAIT: i64 = 8_000;

    fn none_local() -> HashSet<i32> {
        HashSet::new()
    }

    fn segments(from_inclusive: i32, to_exclusive: i32) -> BTreeSet<i32> {
        (from_inclusive..to_exclusive).collect()
    }

    fn nothing() -> BTreeSet<i32> {
        BTreeSet::new()
    }

    #[test]
    fn a_cold_rendition_gets_a_pass_that_begins_at_the_requested_segment() {
        let planner = RangePlanner::new();
        let decision = planner.decide(900, &nothing(), 0, true, SEEK_WAIT, &none_local());
        assert!(decision.request);
        assert_eq!(900, decision.start);
        assert_eq!(None, decision.end_exclusive, "nothing exists further on, so it runs to the end");
    }

    #[test]
    fn the_pass_ends_at_the_next_segment_that_is_already_there() {
        let planner = RangePlanner::new();
        let decision = planner.decide(10, &segments(40, 60), 0, true, SEEK_WAIT, &none_local());
        assert_eq!(10, decision.start);
        assert_eq!(Some(40), decision.end_exclusive);
    }

    #[test]
    fn the_segment_a_pass_is_writing_is_waited_for() {
        let planner = RangePlanner::new();
        planner.decide(100, &nothing(), 0, true, SEEK_WAIT, &none_local());
        let again = planner.decide(100, &nothing(), 500, true, SEEK_WAIT, &none_local());
        assert!(!again.request, "a second request for the same segment must not start a second pass");
        assert_eq!(100, again.start, "it waits on the pass that started there");
    }

    #[test]
    fn a_segment_just_ahead_of_a_fast_pass_is_waited_for() {
        let planner = RangePlanner::new();
        planner.decide(100, &nothing(), 0, true, SEEK_WAIT, &none_local());
        // 10 segments in 2 s; 20 more take ~4 s.
        let decision = planner.decide(130, &segments(100, 110), 2_000, true, SEEK_WAIT, &none_local());
        assert!(!decision.request);
    }

    #[test]
    fn a_segment_far_ahead_of_a_slow_pass_gets_its_own() {
        let planner = RangePlanner::new();
        planner.decide(100, &nothing(), 0, true, SEEK_WAIT, &none_local());
        // 2 segments in 4 s; 400 more would take a quarter of an hour.
        let decision = planner.decide(502, &segments(100, 102), 4_000, true, SEEK_WAIT, &none_local());
        assert!(decision.request);
        assert_eq!(502, decision.start);
    }

    #[test]
    fn before_any_speed_is_known_only_the_next_few_segments_wait() {
        let planner = RangePlanner::new();
        planner.decide(100, &nothing(), 0, true, SEEK_WAIT, &none_local());
        assert!(!planner.decide(102, &nothing(), 100, true, SEEK_WAIT, &none_local()).request);
        assert!(planner.decide(300, &nothing(), 100, true, SEEK_WAIT, &none_local()).request);
    }

    #[test]
    fn a_segment_before_every_running_pass_gets_its_own() {
        let planner = RangePlanner::new();
        planner.decide(100, &nothing(), 0, true, SEEK_WAIT, &none_local());
        let decision = planner.decide(20, &segments(100, 105), 1_000, true, SEEK_WAIT, &none_local());
        assert!(decision.request);
        assert_eq!(20, decision.start);
        assert_eq!(Some(100), decision.end_exclusive);
    }

    #[test]
    fn the_nearest_pass_below_the_segment_is_the_one_that_counts() {
        let planner = RangePlanner::new();
        planner.decide(0, &nothing(), 0, true, SEEK_WAIT, &none_local());
        planner.decide(500, &nothing(), 0, true, SEEK_WAIT, &none_local());
        let mut existing = segments(0, 3);
        existing.extend(segments(500, 520));
        // The pass from 0 is hopelessly far away, the one from 500 is almost there.
        assert!(!planner.decide(521, &existing, 2_000, true, SEEK_WAIT, &none_local()).request);
    }

    #[test]
    fn a_file_that_cannot_be_entered_halfway_only_ever_gets_the_pass_from_zero() {
        let planner = RangePlanner::new();
        let first = planner.decide(900, &nothing(), 0, false, SEEK_WAIT, &none_local());
        let second = planner.decide(950, &segments(0, 2), 5_000, false, SEEK_WAIT, &none_local());
        assert!(first.request);
        assert_eq!(0, first.start);
        assert_eq!(None, first.end_exclusive);
        assert!(!second.request, "however far away, the pass from zero is the only one there is");
    }

    #[test]
    fn a_pass_started_by_pre_transcode_is_recognised_without_having_been_asked_for_here() {
        let planner = RangePlanner::new();
        let decision = planner.decide(1, &segments(0, 1), 0, true, SEEK_WAIT, &HashSet::from([0]));
        assert!(!decision.request);
        assert_eq!(0, decision.start);
    }

    #[test]
    fn a_local_pass_that_is_gone_is_replaced_at_once() {
        let planner = RangePlanner::new();
        planner.decide(100, &nothing(), 0, true, SEEK_WAIT, &none_local());
        planner.decide(100, &nothing(), 100, true, SEEK_WAIT, &HashSet::from([100])); // seen running here
        // It stopped (its range ended, it failed, it was preempted) and the segment is still missing.
        let decision = planner.decide(104, &segments(100, 104), 200, true, SEEK_WAIT, &none_local());
        assert!(decision.request);
        assert_eq!(104, decision.start);
    }

    #[test]
    fn a_pass_on_another_node_is_given_up_on_when_its_segments_stop_coming() {
        let planner = RangePlanner::new();
        planner.decide(100, &nothing(), 0, true, SEEK_WAIT, &none_local());
        assert!(
            !planner.decide(100, &nothing(), STALL_MS - 1, true, SEEK_WAIT, &none_local()).request,
            "still in the queue, or seeking: it gets time"
        );
        assert!(planner.decide(100, &nothing(), STALL_MS + 1, true, SEEK_WAIT, &none_local()).request);
    }

    #[test]
    fn a_pass_on_another_node_stays_alive_while_its_segments_arrive() {
        let planner = RangePlanner::new();
        planner.decide(100, &nothing(), 0, true, SEEK_WAIT, &none_local());
        planner.decide(101, &segments(100, 101), 15_000, true, SEEK_WAIT, &none_local());
        assert!(!planner.decide(102, &segments(100, 102), 30_000, true, SEEK_WAIT, &none_local()).request);
    }

    #[test]
    fn a_planner_with_nothing_to_watch_is_idle() {
        let planner = RangePlanner::new();
        assert!(planner.is_idle());
        planner.decide(5, &nothing(), 0, true, SEEK_WAIT, &none_local());
        assert!(!planner.is_idle());
    }
}
