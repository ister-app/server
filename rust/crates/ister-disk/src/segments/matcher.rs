//! Finding the audio two episodes share (the intro or the credits) by aligning their hash
//! sequences, and making one segment per episode out of the candidates of its pairings.

use super::fingerprint::Fingerprint;

/// A frame pair with at most this Hamming distance counts towards the score of an alignment.
pub const ALIGN_MAX_HAMMING: u32 = 6;
/// Within the best alignment, frames up to this distance still extend the common run.
pub const RUN_MAX_HAMMING: u32 = 6;
/// Mismatching gaps of up to this many frames (about 0.26 s) do not break a run.
pub const RUN_MAX_GAP: usize = 2;
/// An alignment that matches fewer frames than this is noise, not a shared segment.
pub const MIN_ALIGN_SCORE: usize = 40;
/// A run that starts within this many ms of 0 starts at 0 (jitter at a cold open).
pub const SNAP_TO_START_MS: i64 = 5_000;

/// A time range in the window of one episode, in ms from the start of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub start_ms: i64,
    pub end_ms: i64,
}

impl Segment {
    pub fn new(start_ms: i64, end_ms: i64) -> Self {
        Self { start_ms, end_ms }
    }

    pub fn length_ms(&self) -> i64 {
        self.end_ms - self.start_ms
    }
}

/// The longest run of audio that `a` shares with `b`, in the window time of `a`. Every
/// alignment offset is scored, then the best one is walked for its longest run, gaps allowed.
/// Unvoiced frames never score and never match: silence fingerprints alike everywhere, so
/// counting it would align any two quiet passages.
pub fn longest_common_run(a: &Fingerprint, b: &Fingerprint, hop_ms: i64) -> Option<Segment> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let (a_len, b_len) = (a.len() as isize, b.len() as isize);
    let mut best_offset = 0isize;
    let mut best_score = 0usize;
    for offset in -(b_len - 1)..a_len {
        let from = offset.max(0);
        let to = a_len.min(b_len + offset);
        let score = (from..to).filter(|&i| pair_matches(a, b, i, offset, ALIGN_MAX_HAMMING)).count();
        if score > best_score {
            best_score = score;
            best_offset = offset;
        }
    }
    if best_score < MIN_ALIGN_SCORE {
        return None;
    }
    longest_run_at_offset(a, b, best_offset, hop_ms)
}

/// Both frames voiced and their hashes within the Hamming budget.
fn pair_matches(a: &Fingerprint, b: &Fingerprint, i: isize, offset: isize, max_hamming: u32) -> bool {
    let (i, j) = (i as usize, (i - offset) as usize);
    a.voiced[i] && b.voiced[j] && (a.hashes[i] ^ b.hashes[j]).count_ones() <= max_hamming
}

fn longest_run_at_offset(a: &Fingerprint, b: &Fingerprint, offset: isize, hop_ms: i64) -> Option<Segment> {
    let from = offset.max(0);
    let to = (a.len() as isize).min(b.len() as isize + offset);
    let mut best: Option<(isize, isize)> = None;
    let mut run_start: Option<isize> = None;
    let mut last_match = -1isize;
    for i in from..to {
        // An unvoiced pair is a mismatch: it cannot start a run, and the gap that a run may
        // bridge bounds how much silence it can hold.
        if !pair_matches(a, b, i, offset, RUN_MAX_HAMMING) {
            continue;
        }
        let start = match run_start {
            Some(start) if i - last_match <= RUN_MAX_GAP as isize + 1 => start,
            _ => i,
        };
        run_start = Some(start);
        last_match = i;
        let length = last_match - start + 1;
        if best.is_none_or(|(_, best_length)| length > best_length) {
            best = Some((start, length));
        }
    }
    best.map(|(start, length)| Segment::new(start as i64 * hop_ms, (start + length) as i64 * hop_ms))
}

/// One segment out of the candidates that the pairings of an episode gave: at least
/// `min_support` candidates, and the median of their starts and ends, so that a single odd
/// pairing (a recap shared with one neighbour only) cannot set the bounds. A start within
/// [`SNAP_TO_START_MS`] becomes 0.
pub fn aggregate(candidates: &[Segment], min_support: usize) -> Option<Segment> {
    if candidates.len() < min_support || candidates.is_empty() {
        return None;
    }
    let mut start = median(candidates.iter().map(|segment| segment.start_ms).collect());
    let end = median(candidates.iter().map(|segment| segment.end_ms).collect());
    if start < SNAP_TO_START_MS {
        start = 0;
    }
    (end > start).then_some(Segment::new(start, end))
}

fn median(mut values: Vec<i64>) -> i64 {
    values.sort_unstable();
    let mid = values.len() / 2;
    if values.len() % 2 == 1 { values[mid] } else { (values[mid - 1] + values[mid]) / 2 }
}
