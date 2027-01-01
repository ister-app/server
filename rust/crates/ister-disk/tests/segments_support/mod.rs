//! Synthetic audio for the detection tests: the same generator, seed for seed, as the one the
//! expected values were established with.

#![allow(dead_code)]

use std::path::Path;

pub const SAMPLE_RATE: usize = 16_000;

/// The 48-bit linear congruential generator the reference melodies were made with.
pub struct Lcg(u64);

impl Lcg {
    const MULTIPLIER: u64 = 0x5_DEEC_E66D;
    const MASK: u64 = (1 << 48) - 1;

    pub fn new(seed: i64) -> Self {
        Self((seed as u64 ^ Self::MULTIPLIER) & Self::MASK)
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.0 = (self.0.wrapping_mul(Self::MULTIPLIER).wrapping_add(0xB)) & Self::MASK;
        (self.0 >> (48 - bits)) as i32
    }

    pub fn next_int(&mut self) -> i32 {
        self.next(32)
    }

    pub fn next_double(&mut self) -> f64 {
        let high = i64::from(self.next(26)) << 27;
        (high + i64::from(self.next(27))) as f64 * (1.0 / (1u64 << 53) as f64)
    }
}

/// A deterministic pseudo-random melody: a fresh chord of two tones (log-uniform 180–1000 Hz)
/// every 500 ms. Different seeds give melodies that have nothing in common, the same seed the
/// same audio.
pub fn melody(duration_ms: i64, seed: i64) -> Vec<i16> {
    let mut random = Lcg::new(seed);
    let samples = (duration_ms * SAMPLE_RATE as i64 / 1000) as usize;
    let step_samples = SAMPLE_RATE / 2;
    let rate = SAMPLE_RATE as f64;
    let (mut f1, mut f2) = (0.0f64, 0.0f64);
    let mut pcm = Vec::with_capacity(samples);
    for i in 0..samples {
        if i % step_samples == 0 {
            f1 = 180.0 * 2f64.powf(random.next_double() * 2.5);
            f2 = 180.0 * 2f64.powf(random.next_double() * 2.5);
        }
        // The broadband noise floor matters: without it the empty chroma bins hold only
        // spectral leakage, which looks alike for any chord and matches where nothing is shared.
        let t = i as f64;
        let value = (2.0 * std::f64::consts::PI * f1 * t / rate).sin()
            + 0.6 * (2.0 * std::f64::consts::PI * f2 * t / rate).sin()
            + 0.4 * (random.next_double() - 0.5);
        pcm.push((value * 9000.0) as i32 as i16);
    }
    pcm
}

pub fn concat(parts: &[&[i16]]) -> Vec<i16> {
    parts.iter().flat_map(|part| part.iter().copied()).collect()
}

/// A minimal mono 16-bit PCM WAV at the sample rate of the fingerprinter.
pub fn write_wav(path: &Path, pcm: &[i16]) {
    let data_size = (pcm.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + pcm.len() * 2);
    bytes.extend(b"RIFF");
    bytes.extend((36 + data_size).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend((SAMPLE_RATE as u32).to_le_bytes());
    bytes.extend((SAMPLE_RATE as u32 * 2).to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(data_size.to_le_bytes());
    for sample in pcm {
        bytes.extend(sample.to_le_bytes());
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}
