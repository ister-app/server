//! The fingerprinter and the matcher, on their own.

mod common;
mod segments_support;

use ister_disk::segments::fingerprint::{self, FFT_SIZE, Fingerprint, HOP_SIZE};
use ister_disk::segments::matcher::{self, Segment};
use ister_disk::segments::pcm::SAMPLE_RATE;
use segments_support::{Lcg, concat, melody};

const RATE: usize = SAMPLE_RATE as usize;

fn hop_ms() -> i64 {
    fingerprint::hop_millis(SAMPLE_RATE)
}

/// A hash sequence in which every frame is loud enough to count.
fn voiced(hashes: Vec<i32>) -> Fingerprint {
    let voiced = vec![true; hashes.len()];
    Fingerprint { hashes, voiced }
}

fn random_hashes(length: usize, seed: i64) -> Vec<i32> {
    let mut random = Lcg::new(seed);
    (0..length).map(|_| random.next_int()).collect()
}

#[test]
fn the_generator_is_the_reference_one() {
    // The first values of seed 42, as every implementation of this generator gives them.
    let mut random = Lcg::new(42);
    assert_eq!(random.next_int(), -1170105035);
    assert_eq!(random.next_int(), 234785527);
    let mut random = Lcg::new(42);
    assert!((random.next_double() - 0.7275636800328681).abs() < 1e-16);
    assert_eq!(hop_ms(), 128);
}

#[test]
fn fft_finds_the_peak_at_the_sine_frequency() {
    let n = FFT_SIZE;
    let freq = 440.0f64;
    let mut re: Vec<f64> =
        (0..n).map(|i| (2.0 * std::f64::consts::PI * freq * i as f64 / RATE as f64).sin()).collect();
    let mut im = vec![0.0f64; n];
    fingerprint::fft(&mut re, &mut im);
    let mut peak_bin = 0;
    let mut peak = 0.0;
    for bin in 1..n / 2 {
        let magnitude = re[bin].hypot(im[bin]);
        if magnitude > peak {
            peak = magnitude;
            peak_bin = bin;
        }
    }
    assert_eq!(peak_bin, (freq * n as f64 / RATE as f64).round() as usize);
}

#[test]
fn fingerprint_is_robust_under_gain_change() {
    let loud = melody(20_000, 10);
    let soft: Vec<i16> = loud.iter().map(|sample| sample / 4).collect();
    let loud_print = fingerprint::fingerprint(&loud, SAMPLE_RATE).hashes;
    let soft_print = fingerprint::fingerprint(&soft, SAMPLE_RATE).hashes;
    // Quantization flips gradient bits that are near a tie, so not bit for bit, but well within
    // what the matcher tolerates on average.
    let total: u32 = loud_print.iter().zip(&soft_print).map(|(a, b)| (a ^ b).count_ones()).sum();
    let average = f64::from(total) / loud_print.len() as f64;
    assert!(average < 4.0, "average Hamming distance under gain change was {average}");
}

#[test]
fn fingerprint_varies_over_a_changing_melody() {
    let hashes = fingerprint::fingerprint(&melody(30_000, 20), SAMPLE_RATE).hashes;
    let distinct: std::collections::HashSet<_> = hashes.iter().collect();
    assert!(distinct.len() > hashes.len() / 4, "{} distinct of {}", distinct.len(), hashes.len());
}

#[test]
fn short_input_gives_an_empty_fingerprint() {
    assert_eq!(fingerprint::fingerprint(&[0i16; 100], SAMPLE_RATE).len(), 0);
}

#[test]
fn silence_is_unvoiced_and_music_is_voiced() {
    let silent = fingerprint::fingerprint(&vec![0i16; RATE * 10], SAMPLE_RATE);
    assert!(!silent.is_empty());
    assert!(silent.voiced.iter().all(|voiced| !voiced), "silent frames must be unvoiced");
    let loud = fingerprint::fingerprint(&melody(10_000, 3), SAMPLE_RATE);
    assert!(loud.voiced.iter().all(|voiced| *voiced), "melody frames must be voiced");
}

#[test]
fn voiced_flips_at_the_melody_to_silence_boundary() {
    let mut audio = vec![0i16; RATE * 20];
    audio[..RATE * 10].copy_from_slice(&melody(10_000, 3));
    let print = fingerprint::fingerprint(&audio, SAMPLE_RATE);
    let boundary_frame = (RATE * 10 - FFT_SIZE) / HOP_SIZE;
    assert!(print.voiced[boundary_frame - 1], "just before the boundary: voiced");
    assert!(!print.voiced[boundary_frame + 3], "after the boundary: unvoiced");
}

/// The hashes are a format two nodes compare: the first frame has no "got louder" bits, and
/// the same samples give the same hashes however the input was cut.
#[test]
fn the_first_frame_compares_with_itself_and_a_hop_shift_moves_the_frames() {
    let audio = melody(10_000, 4);
    let whole = fingerprint::fingerprint(&audio, SAMPLE_RATE);
    assert_eq!(whole.len(), 1 + (audio.len() - FFT_SIZE) / HOP_SIZE);
    assert_eq!(whole.hashes[0] as u32 >> 12, 0);
    let shifted = fingerprint::fingerprint(&audio[HOP_SIZE..], SAMPLE_RATE);
    // Bits 0–11 look at one frame only, so they are those of the next frame of the whole.
    for (frame, hash) in shifted.hashes.iter().enumerate() {
        assert_eq!(hash & 0xFFF, whole.hashes[frame + 1] & 0xFFF);
    }
    assert_eq!(shifted.hashes[1..], whole.hashes[2..]);
}

#[test]
fn finds_the_planted_common_run_at_an_offset() {
    let shared = random_hashes(200, 1);
    let mut a = random_hashes(1000, 2);
    let mut b = random_hashes(1000, 3);
    a[100..300].copy_from_slice(&shared);
    b[400..600].copy_from_slice(&shared);
    let run = matcher::longest_common_run(&voiced(a), &voiced(b), hop_ms()).unwrap();
    assert_eq!(run.start_ms, 100 * hop_ms());
    assert_eq!(run.end_ms, 300 * hop_ms());
}

#[test]
fn tolerates_short_gaps_inside_the_run() {
    let shared = random_hashes(200, 1);
    let mut a = random_hashes(600, 2);
    let mut b = random_hashes(600, 3);
    a[50..250].copy_from_slice(&shared);
    b[50..250].copy_from_slice(&shared);
    // A few frames in the middle of the run differ in one episode (a line spoken over the theme).
    a[140] = !a[140];
    a[141] = !a[141];
    let run = matcher::longest_common_run(&voiced(a), &voiced(b), hop_ms()).unwrap();
    assert_eq!(run.length_ms(), 200 * hop_ms(), "the gap must not split the run");
}

#[test]
fn unrelated_episodes_share_nothing() {
    let run = matcher::longest_common_run(&voiced(random_hashes(1000, 4)), &voiced(random_hashes(1000, 5)), hop_ms());
    assert_eq!(run, None);
}

#[test]
fn empty_fingerprints_share_nothing() {
    assert_eq!(matcher::longest_common_run(&voiced(Vec::new()), &voiced(random_hashes(100, 1)), hop_ms()), None);
    assert_eq!(matcher::longest_common_run(&voiced(random_hashes(100, 1)), &voiced(Vec::new()), hop_ms()), None);
}

#[test]
fn matched_fingerprints_from_real_audio_find_the_shared_prefix() {
    // Two "episodes": the same intro melody of 20 s, then different content.
    let intro = melody(20_000, 1);
    let episode_a = concat(&[&intro, &melody(40_000, 2)]);
    let episode_b = concat(&[&intro, &melody(40_000, 3)]);
    let run = matcher::longest_common_run(
        &fingerprint::fingerprint(&episode_a, SAMPLE_RATE),
        &fingerprint::fingerprint(&episode_b, SAMPLE_RATE),
        hop_ms(),
    )
    .unwrap();
    assert!(run.start_ms <= 1_000, "run should start at the beginning, was {}", run.start_ms);
    assert!((run.end_ms - 20_000).abs() <= 2_000, "run should end near 20s, was {}", run.end_ms);
}

#[test]
fn aggregate_needs_enough_support() {
    assert_eq!(matcher::aggregate(&[Segment::new(10_000, 40_000)], 2), None);
    assert!(matcher::aggregate(&[Segment::new(10_000, 40_000)], 1).is_some());
    assert_eq!(matcher::aggregate(&[], 0), None);
}

#[test]
fn aggregate_takes_the_median_so_one_odd_pairing_cannot_set_the_bounds() {
    let segment = matcher::aggregate(
        &[Segment::new(10_000, 40_000), Segment::new(10_500, 40_500), Segment::new(90_000, 200_000)],
        2,
    );
    assert_eq!(segment, Some(Segment::new(10_500, 40_500)));
}

#[test]
fn aggregate_snaps_a_near_zero_start_to_zero() {
    let segment = matcher::aggregate(&[Segment::new(3_000, 40_000), Segment::new(4_000, 41_000)], 2).unwrap();
    assert_eq!(segment.start_ms, 0);
    assert_eq!(segment.end_ms, 40_500);
}

#[test]
fn all_silent_windows_share_nothing() {
    // Silence fingerprints the same everywhere, which once gave a "credits" segment as long as
    // the whole window on files with silent tracks.
    let silent_a = fingerprint::fingerprint(&vec![0i16; RATE * 60], SAMPLE_RATE);
    let silent_b = fingerprint::fingerprint(&vec![0i16; RATE * 60], SAMPLE_RATE);
    assert_eq!(matcher::longest_common_run(&silent_a, &silent_b, hop_ms()), None);
}

#[test]
fn a_run_does_not_extend_into_shared_silence() {
    // Both episodes: the same melody of 20 s, then 40 s of silence.
    let mut audio = vec![0i16; RATE * 60];
    audio[..RATE * 20].copy_from_slice(&melody(20_000, 5));
    let a = fingerprint::fingerprint(&audio, SAMPLE_RATE);
    let b = fingerprint::fingerprint(&audio.clone(), SAMPLE_RATE);
    let run = matcher::longest_common_run(&a, &b, hop_ms()).unwrap();
    assert!((run.end_ms - 20_000).abs() <= 2_000, "run must stop at the silence boundary, ended at {}", run.end_ms);
}
