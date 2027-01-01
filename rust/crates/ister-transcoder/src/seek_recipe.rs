//! The FFmpeg arguments that make a pass starting at segment `k` write the very same segments a
//! pass from the beginning would have written.
//!
//! The rule every pass obeys: **segment `i` begins at the first packet whose time is at or
//! after `grid[i] - CUT_TOLERANCE`**, in the source's own timeline, and no pass shifts its
//! timestamps. With that, which pass produced a segment stops mattering — a viewer who resumes
//! at minute sixty and one who started at zero share the files on disk.
//!
//! Three properties of FFmpeg (verified against 9.0 on the real FFmpeg) shape the arguments:
//!
//! - `-segment_times` is measured from the *first packet the muxer is given*, not from zero.
//!   Every time list is therefore `grid[i] - firstWritten`.
//! - With `-ss` before the input FFmpeg rebases timestamps to the seek point; `-initial_offset`
//!   puts them back. For a stream copy `-copypriorss 0` drops what the demuxer returns before
//!   the seek point (it lands on a keyframe earlier).
//! - An audio encoder starts its first packet earlier than the first sample it was given (AAC
//!   by a whole frame, AC-3 by 256 samples), and its frames sit on a grid (1024 samples for
//!   AAC, 1536 for AC-3) counted from where decoding began. A pass that starts halfway
//!   therefore begins decoding *on that grid*, a few frames early, and lets the priming packet
//!   and the warm-up frames fall into a throwaway segment `k-1`.

use crate::{SegmentGrid, java_fmt};

/// How far before a grid time a packet may sit and still open that segment.
pub const CUT_TOLERANCE: f64 = 0.05;

/// Sample rate every audio re-encode produces.
pub const AAC_SAMPLE_RATE: f64 = 48000.0;

/// One AAC frame.
pub const AAC_FRAME: f64 = 1024.0 / AAC_SAMPLE_RATE;

/// One AC-3 frame.
pub const AC3_FRAME: f64 = 1536.0 / AAC_SAMPLE_RATE;

/// How much earlier than its first sample FFmpeg's AC-3 encoder starts its first packet.
pub const AC3_PRIMING: f64 = 256.0 / AAC_SAMPLE_RATE;

/// Frames encoded and discarded before the first one that is kept. AAC frames overlap their
/// neighbour, so the first frame after a cold start is built on silence that was never in the
/// source; two frames of real audio in front of it is what makes the kept one sound like the
/// continuous encode.
pub const AAC_WARM_UP_FRAMES: i32 = 2;

/// FFmpeg's MPEG-TS muxer delays every timestamp by this much (its `muxdelay`, twice).
pub const MPEGTS_OFFSET: f64 = 1.4;

#[derive(Debug, Clone, PartialEq)]
pub struct SeekRecipe {
    /// Input `-ss`; `None` to read from the start.
    pub seek_to: Option<f64>,
    /// Stream copy only: discard packets before the seek point.
    pub drop_prior_packets: bool,
    /// `-initial_offset` restoring the source timeline.
    pub initial_offset: Option<f64>,
    /// `-segment_times`, relative to the first written packet.
    pub segment_times: Vec<f64>,
    /// `-force_key_frames` in the pass's own output time; `None` for copies and audio.
    pub force_key_frames: Option<Vec<f64>>,
    /// `-segment_start_number`.
    pub start_number: i32,
    /// The first index this pass really produces; a lower index it writes is the AAC throwaway.
    pub first_valid_index: i32,
    /// Time of the first packet of segment `first_valid_index` — what the pass is checked
    /// against once that segment is written.
    pub expected_first_pts: f64,
}

impl SeekRecipe {
    pub fn seeks(&self) -> bool {
        self.seek_to.is_some()
    }

    /// Video, re-encoded or copied.
    ///
    /// `video_start` is where the video stream starts — the first packet a from-zero pass writes.
    /// `k` is a segment of the grid: asking for one past its end is a mistake of the caller and
    /// panics.
    pub fn video(grid: &SegmentGrid, k: i32, copy: bool, video_start: f64) -> Self {
        let starts = &grid.starts;
        if k <= 0 {
            return Self {
                seek_to: None,
                drop_prior_packets: false,
                initial_offset: None,
                segment_times: relative(starts, 0, video_start),
                force_key_frames: if copy { None } else { Some(relative(starts, 0, 0.0)) },
                start_number: 0,
                first_valid_index: 0,
                expected_first_pts: video_start,
            };
        }
        let seek = starts[k as usize];
        Self {
            seek_to: Some(seek),
            drop_prior_packets: copy,
            initial_offset: Some(seek),
            segment_times: relative(starts, k, seek),
            force_key_frames: if copy { None } else { Some(relative(starts, k, seek)) },
            start_number: k,
            first_valid_index: k,
            expected_first_pts: seek,
        }
    }

    /// Audio, stream-copied.
    ///
    /// `first_packet` is the packet the pass begins on: the stream's first one for `k == 0`,
    /// otherwise the first at or after `grid[k] - CUT_TOLERANCE`.
    pub fn audio_copy(grid: &SegmentGrid, k: i32, first_packet: f64) -> Self {
        let starts = &grid.starts;
        let seeks = k > 0;
        Self {
            seek_to: seeks.then_some(first_packet),
            drop_prior_packets: seeks,
            initial_offset: seeks.then_some(first_packet),
            segment_times: relative(starts, k.max(0), first_packet),
            force_key_frames: None,
            start_number: k.max(0),
            first_valid_index: k.max(0),
            expected_first_pts: first_packet,
        }
    }

    /// Audio, re-encoded to AAC.
    ///
    /// `origin` is where decoding of this stream starts in a from-zero pass (the stream's start
    /// time) — the zero point of the encoder's frame grid.
    pub fn aac_encode(grid: &SegmentGrid, k: i32, origin: f64) -> Self {
        audio_encode(grid, k, origin, AAC_FRAME, AAC_FRAME)
    }

    /// Audio, re-encoded to AC-3; `origin` as in [`Self::aac_encode`].
    pub fn ac3_encode(grid: &SegmentGrid, k: i32, origin: f64) -> Self {
        audio_encode(grid, k, origin, AC3_FRAME, AC3_PRIMING)
    }
}

/// `frame` is the duration of one frame of the encoder, `priming` how much earlier than the
/// first sample its first packet starts. `k` is a segment of the grid, as for
/// [`SeekRecipe::video`].
fn audio_encode(grid: &SegmentGrid, k: i32, origin: f64, frame: f64, priming: f64) -> SeekRecipe {
    let starts = &grid.starts;
    if k <= 0 {
        let first_written = origin - priming;
        return SeekRecipe {
            seek_to: None,
            drop_prior_packets: false,
            initial_offset: None,
            segment_times: relative(starts, 0, first_written),
            force_key_frames: None,
            start_number: 0,
            first_valid_index: 0,
            expected_first_pts: first_written,
        };
    }
    let first_kept = first_frame(starts[k as usize], origin - priming, frame);
    let warm_up = AAC_WARM_UP_FRAMES + if priming < frame { 0 } else { 1 };
    let first_written = first_kept - f64::from(warm_up) * frame;
    let decode_from = first_written + priming;
    // The throwaway segment ends where the first kept frame begins. Half a frame of slack
    // either side: the muxer cuts on "at or after", and the frame times are not exact in
    // floating point.
    let mut times = vec![first_kept - frame / 2.0 + CUT_TOLERANCE - first_written];
    times.extend(relative(starts, k, first_written));
    SeekRecipe {
        seek_to: Some(decode_from),
        drop_prior_packets: false,
        initial_offset: Some(decode_from),
        segment_times: times,
        force_key_frames: None,
        start_number: k - 1,
        first_valid_index: k,
        expected_first_pts: first_kept,
    }
}

/// The first frame on the encoder's grid that a from-zero pass puts in the segment at `grid_time`.
pub fn first_aac_frame(grid_time: f64, origin: f64) -> f64 {
    first_frame(grid_time, origin, AAC_FRAME)
}

fn first_frame(grid_time: f64, origin: f64, frame: f64) -> f64 {
    let threshold = grid_time - CUT_TOLERANCE;
    let frames = ((threshold - origin) / frame - 1e-9).ceil() as i64;
    origin + frames as f64 * frame
}

/// `grid[i] - reference` for every `i > from`.
fn relative(starts: &[f64], from: i32, reference: f64) -> Vec<f64> {
    starts.iter().skip(from as usize + 1).map(|start| start - reference).collect()
}

/// A list of times as FFmpeg takes it: microseconds, a dot, commas between.
pub fn format_times(times: &[f64]) -> String {
    times.iter().map(|time| format(*time)).collect::<Vec<_>>().join(",")
}

pub fn format(seconds: f64) -> String {
    java_fmt::fixed(seconds, 6)
}

/// The arithmetic of the recipes. That FFmpeg really does what they assume is established on
/// the real FFmpeg; here the numbers themselves are pinned.
#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f64 = 1e-9;
    const FRAME: f64 = 1024.0 / 48000.0;

    fn grid() -> SegmentGrid {
        SegmentGrid::new(vec![0.0, 2.0, 4.0, 6.0, 8.0], 10.0)
    }

    fn close(expected: f64, actual: f64) {
        assert!((expected - actual).abs() <= EPS, "expected {expected}, got {actual}");
    }

    #[test]
    fn video_from_zero_reads_from_the_start_and_cuts_relative_to_its_first_packet() {
        let recipe = SeekRecipe::video(&grid(), 0, false, 0.0);
        assert!(!recipe.seeks());
        assert_eq!(None, recipe.initial_offset);
        assert_eq!(vec![2.0, 4.0, 6.0, 8.0], recipe.segment_times);
        assert_eq!(Some(vec![2.0, 4.0, 6.0, 8.0]), recipe.force_key_frames);
        assert_eq!(0, recipe.start_number);
        assert_eq!(0, recipe.first_valid_index);
    }

    #[test]
    fn video_from_halfway_seeks_to_the_grid_time_and_puts_the_timeline_back() {
        let recipe = SeekRecipe::video(&grid(), 2, false, 0.0);
        close(4.0, recipe.seek_to.unwrap());
        // -ss rebases to zero; the offset restores source time
        close(4.0, recipe.initial_offset.unwrap());
        assert_eq!(vec![2.0, 4.0], recipe.segment_times, "measured from the first packet written");
        assert_eq!(Some(vec![2.0, 4.0]), recipe.force_key_frames);
        assert_eq!(2, recipe.start_number);
        assert_eq!(2, recipe.first_valid_index);
        close(4.0, recipe.expected_first_pts);
        assert!(!recipe.drop_prior_packets, "a decoder drops what precedes the seek point by itself");
    }

    #[test]
    fn copied_video_drops_the_packets_before_the_seek_point_and_forces_no_keyframes() {
        let recipe = SeekRecipe::video(&grid(), 3, true, 0.0);
        assert!(recipe.drop_prior_packets);
        assert_eq!(None, recipe.force_key_frames);
        assert_eq!(vec![2.0], recipe.segment_times);
    }

    #[test]
    fn the_last_segment_needs_no_cut_at_all() {
        let recipe = SeekRecipe::video(&grid(), 4, false, 0.0);
        assert!(recipe.segment_times.is_empty());
        assert_eq!(4, recipe.start_number);
    }

    #[test]
    fn copied_audio_cuts_relative_to_the_packet_it_starts_on() {
        // The first packet at or after 4.0 - 0.05 happens to sit at 3.968.
        let recipe = SeekRecipe::audio_copy(&grid(), 2, 3.968);
        close(3.968, recipe.seek_to.unwrap());
        close(3.968, recipe.initial_offset.unwrap());
        assert!(recipe.drop_prior_packets);
        close(6.0 - 3.968, recipe.segment_times[0]);
        close(8.0 - 3.968, recipe.segment_times[1]);
        close(3.968, recipe.expected_first_pts);
    }

    #[test]
    fn copied_audio_from_zero_cuts_relative_to_the_streams_first_packet() {
        let recipe = SeekRecipe::audio_copy(&grid(), 0, -0.005);
        assert!(!recipe.seeks());
        close(2.005, recipe.segment_times[0]);
    }

    #[test]
    fn encoded_audio_from_zero_counts_the_priming_packet_as_the_first_one_written() {
        let recipe = SeekRecipe::aac_encode(&grid(), 0, 0.0);
        assert!(!recipe.seeks());
        close(2.0 + FRAME, recipe.segment_times[0]);
        close(-FRAME, recipe.expected_first_pts);
    }

    #[test]
    fn the_first_kept_aac_frame_is_the_first_on_the_encoders_grid_at_or_after_the_cut_threshold() {
        // Threshold 3.95 s = frame 185.16 → frame 186.
        close(186.0 * FRAME, first_aac_frame(4.0, 0.0));
        // The grid is counted from where the stream starts, not from zero.
        let origin = 0.337;
        let frames = ((3.95 - origin) / FRAME).ceil();
        close(origin + frames * FRAME, first_aac_frame(4.0, origin));
    }

    #[test]
    fn a_frame_exactly_on_the_threshold_is_kept() {
        let threshold = 100.0 * FRAME;
        close(threshold, first_aac_frame(threshold + CUT_TOLERANCE, 0.0));
    }

    #[test]
    fn encoded_audio_from_halfway_decodes_a_few_frames_early_into_a_throwaway_segment() {
        let recipe = SeekRecipe::aac_encode(&grid(), 2, 0.0);
        let first_kept = 186.0 * FRAME;
        let decode_from = first_kept - f64::from(AAC_WARM_UP_FRAMES) * FRAME;
        let first_written = decode_from - FRAME; // the priming packet
        close(decode_from, recipe.seek_to.unwrap());
        close(decode_from, recipe.initial_offset.unwrap());
        assert_eq!(1, recipe.start_number, "the warm-up lands in segment k-1");
        assert_eq!(2, recipe.first_valid_index, "which is not this pass's to deliver");
        close(first_kept, recipe.expected_first_pts);
        assert_eq!(None, recipe.force_key_frames);

        // First cut: the muxer starts segment 2 at the first packet at or after (time -
        // tolerance), which must be the first kept frame and not the warm-up frame before it.
        let first_cut = first_written + recipe.segment_times[0] - CUT_TOLERANCE;
        assert!(
            first_cut > first_kept - FRAME && first_cut <= first_kept,
            "cut at {first_cut} must fall between the last warm-up frame and {first_kept}"
        );
        // The cuts after it are the grid's own.
        close(6.0 - first_written, recipe.segment_times[1]);
        close(8.0 - first_written, recipe.segment_times[2]);
        assert_eq!(3, recipe.segment_times.len());
    }

    #[test]
    fn ac3_from_halfway_needs_no_frame_for_its_priming() {
        let recipe = SeekRecipe::ac3_encode(&grid(), 2, 0.0);
        let first_kept = first_frame(4.0, -AC3_PRIMING, AC3_FRAME);
        close(first_kept, recipe.expected_first_pts);
        let first_written = first_kept - f64::from(AAC_WARM_UP_FRAMES) * AC3_FRAME;
        close(first_written + AC3_PRIMING, recipe.seek_to.unwrap());
        close(6.0 - first_written, recipe.segment_times[1]);
        assert_eq!(1, recipe.start_number);
        close(-AC3_PRIMING, SeekRecipe::ac3_encode(&grid(), 0, 0.0).expected_first_pts);
    }

    #[test]
    fn times_are_formatted_with_microseconds_and_a_dot_whatever_the_locale() {
        assert_eq!("2.000000,4.123457", format_times(&[2.0, 4.1234567]));
        assert_eq!("-0.021333", format(-FRAME));
    }
}
