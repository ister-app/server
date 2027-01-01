//! The segment boundaries of one stream: where every segment starts, and where the last one ends.

use tracing::debug;

/// The grid comes from the video keyframes, but each stream ends somewhere else, and a cut near
/// or past the end of a stream can produce no file at all — the segment muxer cuts at the first
/// keyframe at or after the requested time, and where there is none left it simply never opens
/// that segment. The playlist would then advertise a segment that can never be served, which is
/// a permanent failure dressed up as a temporary one.
///
/// Dropping such a boundary costs nothing: the grid feeds the pass as well as the playlist, so
/// the segment is not orphaned — the previous one runs to the end of the stream instead.
/// Verified by packet count: a trimmed grid carries every packet the source has.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentGrid {
    pub starts: Vec<f64>,
    pub end: f64,
}

/// A boundary this close to the end of a stream is not worth advertising: whether the muxer
/// still opens a segment there depends on the cut tolerance (`-segment_time_delta 0.05`) and on
/// timestamp rounding, and a boundary that turns out not to split leaves the playlist promising
/// a file that will never exist.
///
/// This is an epsilon against a *measured* stream end, not a guess at how long a tail "should"
/// be — in the observed failures the remaining tail is 0.0001s (a copy cut landing on the last
/// keyframe) or negative (audio cut past its own end), while healthy files leave one to three
/// seconds. Three orders of magnitude of margin, and erring on the side of trimming only makes
/// the previous segment longer.
pub const MIN_TAIL_SECONDS: f64 = 0.25;

/// Interval of the synthetic grid used for files without a video stream.
pub const SYNTHETIC_INTERVAL_SECONDS: f64 = 10.0;

impl SegmentGrid {
    pub fn new(starts: Vec<f64>, end: f64) -> Self {
        Self { starts, end }
    }

    /// Trims `cut_candidates` to what a pass over a stream ending at `stream_end` can actually
    /// produce.
    ///
    /// `stream_end` is the measured end of this stream, or NaN when it could not be measured —
    /// then the container duration is used and nothing is trimmed. A probe that fails must
    /// never shorten a playlist.
    pub fn trim(cut_candidates: &[f64], stream_end: f64, total_duration: f64) -> Self {
        Self::trim_to(cut_candidates, stream_end, stream_end, total_duration)
    }

    /// `trim_end` is the last position a cut can still land a segment on, `playlist_end` where
    /// the stream really ends — the last segment plays to there. For a video copy the two
    /// differ: a cut on the last keyframe may not split, while the segment itself does run on
    /// to the final packet.
    pub fn trim_to(cut_candidates: &[f64], trim_end: f64, playlist_end: f64, total_duration: f64) -> Self {
        let end = usable_end(trim_end, total_duration);
        let candidates = if cut_candidates.is_empty() { synthetic(end) } else { cut_candidates.to_vec() };

        // Nothing usable to trim against (both the probe and the duration are unknown, so end
        // is zero or NaN): keep every boundary. Guessing here would drop real segments.
        if end.is_nan() || end <= 0.0 {
            return Self::new(candidates, usable_end(playlist_end, total_duration));
        }

        // Keep the first start no matter what: a stream always has one segment.
        let starts: Vec<f64> = candidates
            .iter()
            .enumerate()
            .filter(|(index, start)| *index == 0 || end - **start >= MIN_TAIL_SECONDS)
            .map(|(_, start)| *start)
            .collect();
        let dropped = candidates.len() - starts.len();
        if dropped > 0 {
            debug!("Trimmed {dropped} segment boundaries past the end of the stream ({end}s)");
        }
        Self::new(starts, usable_end(playlist_end, total_duration))
    }

    /// The boundaries FFmpeg cuts at: every start except the implicit 0.0.
    pub fn cut_times(&self) -> &[f64] {
        self.starts.get(1..).unwrap_or_default()
    }

    pub fn segment_count(&self) -> usize {
        self.starts.len()
    }
}

fn usable_end(stream_end: f64, total_duration: f64) -> f64 {
    if stream_end.is_nan() || stream_end <= 0.0 {
        return total_duration;
    }
    // A probe reporting past the container is measuring something we do not understand; trust
    // the container rather than extend beyond it. A duration that is no number stays that.
    if total_duration.is_nan() { f64::NAN } else { stream_end.min(total_duration) }
}

/// The grid for a file whose keyframes are unknown (audio-only files never get a video probe).
/// The pass and the playlist must agree on it, so it is built here rather than in either of them.
fn synthetic(total_duration: f64) -> Vec<f64> {
    let mut starts = Vec::new();
    let mut t = 0.0;
    while t < total_duration {
        starts.push(t);
        t += SYNTHETIC_INTERVAL_SECONDS;
    }
    if starts.is_empty() {
        starts.push(0.0);
    }
    starts
}

/// The rule this enforces: a playlist may only advertise segments FFmpeg will actually write. A
/// cut at or past the end of a stream produces no file, and the resulting entry is unservable
/// forever.
#[cfg(test)]
mod tests {
    use super::SegmentGrid;

    #[test]
    fn healthy_tail_keeps_every_boundary() {
        let grid = SegmentGrid::trim(&[0.0, 2.0, 4.0], 7.15, 7.2);
        assert_eq!(vec![0.0, 2.0, 4.0], grid.starts);
        assert_eq!(7.15, grid.end);
        assert_eq!([2.0, 4.0], grid.cut_times());
    }

    #[test]
    fn a_cut_on_the_very_end_of_the_stream_is_dropped() {
        // The video-copy case: the cut lands on the last keyframe, and the muxer has nothing
        // after it to cut at.
        let grid = SegmentGrid::trim(&[0.0, 2616.73, 2619.15], 2619.15, 2619.65);
        assert_eq!(vec![0.0, 2616.73], grid.starts);
        assert_eq!([2616.73], grid.cut_times());
    }

    #[test]
    fn the_last_segment_plays_to_the_end_of_the_stream_even_when_trimmed_earlier() {
        // A copy is trimmed at the last keyframe but the segment itself runs on to the final
        // packet, so the playlist duration follows that, not the cut.
        let grid = SegmentGrid::trim_to(&[0.0, 2616.73, 2619.15], 2619.15, 2619.617, 2619.65);
        assert_eq!(vec![0.0, 2616.73], grid.starts);
        assert_eq!(2619.617, grid.end);
    }

    #[test]
    fn cuts_past_the_end_of_a_shorter_stream_are_dropped() {
        // The audio case: the grid comes from the video keyframes, but this track stopped
        // seconds earlier.
        let grid = SegmentGrid::trim(&[0.0, 2.0, 4.0, 6.0, 8.0], 5.0, 10.0);
        assert_eq!(vec![0.0, 2.0, 4.0], grid.starts);
        assert_eq!(5.0, grid.end);
    }

    #[test]
    fn a_tail_just_over_the_minimum_is_kept() {
        let grid = SegmentGrid::trim(&[0.0, 2.0], 2.30, 3.0);
        assert_eq!(vec![0.0, 2.0], grid.starts);
    }

    #[test]
    fn a_tail_under_the_minimum_is_dropped() {
        let grid = SegmentGrid::trim(&[0.0, 2.0], 2.10, 3.0);
        assert_eq!(vec![0.0], grid.starts);
        assert!(grid.cut_times().is_empty());
    }

    #[test]
    fn a_stream_always_keeps_one_segment() {
        let grid = SegmentGrid::trim(&[0.0, 2.0, 4.0], 0.01, 10.0);
        assert_eq!(vec![0.0], grid.starts);
        assert_eq!(1, grid.segment_count());
    }

    #[test]
    fn an_unmeasurable_stream_end_falls_back_to_the_container_duration() {
        // A probe that failed must never shorten a playlist — that is the whole reason it is
        // allowed to fail.
        let grid = SegmentGrid::trim(&[0.0, 2.0, 4.0], f64::NAN, 6.0);
        assert_eq!(vec![0.0, 2.0, 4.0], grid.starts);
        assert_eq!(6.0, grid.end);
    }

    #[test]
    fn a_stream_end_past_the_container_is_clamped() {
        let grid = SegmentGrid::trim(&[0.0, 2.0], 99.0, 4.0);
        assert_eq!(4.0, grid.end);
        assert_eq!(vec![0.0, 2.0], grid.starts);
    }

    #[test]
    fn without_any_usable_end_nothing_is_trimmed() {
        let grid = SegmentGrid::trim(&[0.0, 2.0, 4.0], f64::NAN, 0.0);
        assert_eq!(vec![0.0, 2.0, 4.0], grid.starts);
    }

    #[test]
    fn a_file_without_keyframes_gets_the_synthetic_grid_the_pass_also_uses() {
        let grid = SegmentGrid::trim(&[], f64::NAN, 30.0);
        assert_eq!(vec![0.0, 10.0, 20.0], grid.starts);
        assert_eq!([10.0, 20.0], grid.cut_times());
    }

    #[test]
    fn a_file_shorter_than_one_synthetic_segment_still_gets_one() {
        let grid = SegmentGrid::trim(&[], f64::NAN, 4.0);
        assert_eq!(vec![0.0], grid.starts);
        assert!(grid.cut_times().is_empty());
    }
}
