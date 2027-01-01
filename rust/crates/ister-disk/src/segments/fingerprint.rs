//! Mono 16 kHz PCM as a sequence of 32-bit audio hashes, one per [`HOP_SIZE`] samples (128 ms).
//!
//! Each hash holds only the *signs of gradients*: which pitch class is louder than its
//! neighbour, whether a band got louder since the previous frame. The same recording therefore
//! matches across episodes even when it was mastered at another loudness. The idea is that of
//! chromaprint; it is written out here because FFmpeg's chromaprint muxer is a compile-time
//! option that cannot be assumed of the FFmpeg a deployment brings.
//!
//! Every node of a cluster must compute the same hashes for the same samples, whatever it is
//! written in: the order of the floating-point operations below is part of the format.

use std::f64::consts::PI;

pub const FFT_SIZE: usize = 4096;
pub const HOP_SIZE: usize = 2048;

/// The frequencies that are mapped to chroma and energy bands: a low male voice up to the
/// range of a melody.
pub const MIN_FREQ: f64 = 62.0;
pub const MAX_FREQ: f64 = 3500.0;

/// A frame whose raw RMS is below this (about -56 dBFS on 16 bits) is unvoiced: the gradient
/// hashes of near-silence compare the noise floor with itself, are alike for any two silent
/// passages and would "match" across episodes.
pub const SILENCE_RMS: f64 = 50.0;

const CHROMA_BINS: usize = 12;
const ENERGY_BANDS: usize = 8;

/// A hash sequence and, per frame, whether the audio was loud enough to mean something.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fingerprint {
    pub hashes: Vec<i32>,
    pub voiced: Vec<bool>,
}

impl Fingerprint {
    pub fn len(&self) -> usize {
        self.hashes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hashes.is_empty()
    }
}

pub fn hop_millis(sample_rate: u32) -> i64 {
    HOP_SIZE as i64 * 1000 / i64::from(sample_rate)
}

/// One hash per hop; input shorter than one frame gives an empty fingerprint.
pub fn fingerprint(pcm: &[i16], sample_rate: u32) -> Fingerprint {
    if pcm.len() < FFT_SIZE {
        return Fingerprint::default();
    }
    let frames = 1 + (pcm.len() - FFT_SIZE) / HOP_SIZE;
    let chroma_bin_of_fft_bin = bin_mapping(sample_rate, true);
    let band_of_fft_bin = bin_mapping(sample_rate, false);
    let window = hann_window();

    let mut hashes = Vec::with_capacity(frames);
    let mut voiced = Vec::with_capacity(frames);
    let mut previous: Option<([f64; CHROMA_BINS], [f64; ENERGY_BANDS])> = None;
    let mut re = vec![0.0f64; FFT_SIZE];
    let mut im = vec![0.0f64; FFT_SIZE];

    for frame in 0..frames {
        let samples = &pcm[frame * HOP_SIZE..frame * HOP_SIZE + FFT_SIZE];
        let mut energy = 0.0f64;
        for (i, &sample) in samples.iter().enumerate() {
            let sample = f64::from(sample);
            re[i] = sample * window[i];
            im[i] = 0.0;
            energy += sample * sample;
        }
        voiced.push((energy / FFT_SIZE as f64).sqrt() >= SILENCE_RMS);
        fft(&mut re, &mut im);

        let mut chroma = [0.0f64; CHROMA_BINS];
        let mut bands = [0.0f64; ENERGY_BANDS];
        for bin in 1..FFT_SIZE / 2 {
            let (Some(chroma_bin), Some(band)) = (chroma_bin_of_fft_bin[bin], band_of_fft_bin[bin]) else {
                continue;
            };
            let magnitude = re[bin].hypot(im[bin]);
            chroma[chroma_bin] += magnitude;
            bands[band] += magnitude;
        }
        // The first frame is compared with itself: its "got louder" bits are all zero.
        let (previous_chroma, previous_bands) = previous.unwrap_or((chroma, bands));
        hashes.push(hash(&chroma, &previous_chroma, &bands, &previous_bands));
        previous = Some((chroma, bands));
    }
    Fingerprint { hashes, voiced }
}

/// Bits 0–11: `chroma[c] > chroma[(c + 1) % 12]`, the gradient within the frame. Bits 12–23:
/// the chroma got louder than in the previous frame. Bits 24–31: the energy band got louder
/// than in the previous frame.
fn hash(
    chroma: &[f64; CHROMA_BINS],
    previous_chroma: &[f64; CHROMA_BINS],
    bands: &[f64; ENERGY_BANDS],
    previous_bands: &[f64; ENERGY_BANDS],
) -> i32 {
    let mut hash = 0u32;
    for c in 0..CHROMA_BINS {
        if chroma[c] > chroma[(c + 1) % CHROMA_BINS] {
            hash |= 1 << c;
        }
        if chroma[c] > previous_chroma[c] {
            hash |= 1 << (CHROMA_BINS + c);
        }
    }
    for b in 0..ENERGY_BANDS {
        if bands[b] > previous_bands[b] {
            hash |= 1 << (2 * CHROMA_BINS + b);
        }
    }
    hash as i32
}

/// For every FFT bin its chroma pitch class (`chroma`) or its log-spaced energy band; `None`
/// for a bin outside [`MIN_FREQ`]–[`MAX_FREQ`].
fn bin_mapping(sample_rate: u32, chroma: bool) -> Vec<Option<usize>> {
    let log_min = MIN_FREQ.ln();
    let log_max = MAX_FREQ.ln();
    (0..FFT_SIZE / 2)
        .map(|bin| {
            let freq = bin as f64 * f64::from(sample_rate) / FFT_SIZE as f64;
            if !(MIN_FREQ..=MAX_FREQ).contains(&freq) {
                None
            } else if chroma {
                // Half-way cases round towards positive infinity.
                let pitch = (CHROMA_BINS as f64 * log2(freq / 440.0) + 0.5).floor() as i64;
                Some(pitch.rem_euclid(CHROMA_BINS as i64) as usize)
            } else {
                let band = (ENERGY_BANDS as f64 * (freq.ln() - log_min) / (log_max - log_min)) as usize;
                Some(band.min(ENERGY_BANDS - 1))
            }
        })
        .collect()
}

/// The quotient of two natural logarithms, not the library's own base-2 logarithm: the two
/// differ in the last bit now and then, and a pitch on the edge of two classes would move.
fn log2(x: f64) -> f64 {
    x.ln() / 2.0f64.ln()
}

fn hann_window() -> Vec<f64> {
    (0..FFT_SIZE).map(|i| 0.5 * (1.0 - (2.0 * PI * i as f64 / (FFT_SIZE - 1) as f64).cos())).collect()
}

/// In-place iterative radix-2 FFT; the length must be a power of two.
pub fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    // Bit-reversal permutation; `reversed` is the running bit-reversed index of `i`.
    let mut reversed = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while reversed & bit != 0 {
            reversed ^= bit;
            bit >>= 1;
        }
        reversed |= bit;
        if i < reversed {
            re.swap(i, reversed);
            im.swap(i, reversed);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -2.0 * PI / len as f64;
        let (w_re, w_im) = (angle.cos(), angle.sin());
        let mut i = 0;
        while i < n {
            let (mut cur_re, mut cur_im) = (1.0f64, 0.0f64);
            for j in 0..len / 2 {
                let a = i + j;
                let b = i + j + len / 2;
                let t_re = re[b] * cur_re - im[b] * cur_im;
                let t_im = re[b] * cur_im + im[b] * cur_re;
                re[b] = re[a] - t_re;
                im[b] = im[a] - t_im;
                re[a] += t_re;
                im[a] += t_im;
                let next_re = cur_re * w_re - cur_im * w_im;
                cur_im = cur_re * w_im + cur_im * w_re;
                cur_re = next_re;
            }
            i += len;
        }
        len <<= 1;
    }
}
