//! The blur-hash of an image: the few bytes a client paints while the image itself loads.
//!
//! Four by four components, the size every client of the server decodes.

use std::f64::consts::PI;
use std::path::Path;

const COMPONENTS_X: usize = 4;
const COMPONENTS_Y: usize = 4;
const ALPHABET: &[u8; 83] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz#$%*+,-.:;=?@[]^_{|}~";

/// The hash of `width` x `height` pixels, three bytes (red, green, blue) each, row by row.
pub fn encode(rgb: &[u8], width: usize, height: usize) -> String {
    let mut factors = Vec::with_capacity(COMPONENTS_X * COMPONENTS_Y);
    for j in 0..COMPONENTS_Y {
        for i in 0..COMPONENTS_X {
            let normalisation = if i == 0 && j == 0 { 1.0 } else { 2.0 };
            factors.push(basis(rgb, width, height, normalisation, i, j));
        }
    }
    let mut hash = String::with_capacity(6 + 2 * (factors.len() - 1));
    base83((COMPONENTS_X - 1 + (COMPONENTS_Y - 1) * 9) as u64, 1, &mut hash);
    let actual_maximum = factors[1..].iter().flat_map(|factor| factor.iter()).fold(0.0_f64, |max, v| max.max(v.abs()));
    let quantised_maximum = (actual_maximum * 166.0 - 0.5).floor().clamp(0.0, 82.0);
    let maximum = (quantised_maximum + 1.0) / 166.0;
    base83(quantised_maximum as u64, 1, &mut hash);
    let dc = factors[0];
    base83((linear_to_srgb(dc[0]) << 16) + (linear_to_srgb(dc[1]) << 8) + linear_to_srgb(dc[2]), 4, &mut hash);
    for factor in &factors[1..] {
        let quantise = |value: f64| (sign_pow(value / maximum, 0.5) * 9.0 + 9.5).floor().clamp(0.0, 18.0);
        let ac = quantise(factor[0]) * 19.0 * 19.0 + quantise(factor[1]) * 19.0 + quantise(factor[2]);
        base83(ac.round() as u64, 2, &mut hash);
    }
    hash
}

fn basis(rgb: &[u8], width: usize, height: usize, normalisation: f64, i: usize, j: usize) -> [f64; 3] {
    let mut sum = [0.0_f64; 3];
    for x in 0..width {
        for y in 0..height {
            let basis = normalisation
                * ((PI * i as f64 * x as f64) / width as f64).cos()
                * ((PI * j as f64 * y as f64) / height as f64).cos();
            let pixel = &rgb[(y * width + x) * 3..(y * width + x) * 3 + 3];
            for (channel, value) in sum.iter_mut().zip(pixel) {
                *channel += basis * srgb_to_linear(*value);
            }
        }
    }
    let scale = 1.0 / (width * height) as f64;
    [sum[0] * scale, sum[1] * scale, sum[2] * scale]
}

fn srgb_to_linear(value: u8) -> f64 {
    let v = f64::from(value) / 255.0;
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(value: f64) -> u64 {
    let v = value.clamp(0.0, 1.0);
    if v <= 0.003_130_8 {
        (v * 12.92 * 255.0 + 0.5) as u64
    } else {
        ((1.055 * v.powf(1.0 / 2.4) - 0.055) * 255.0 + 0.5) as u64
    }
}

fn sign_pow(value: f64, exponent: f64) -> f64 {
    value.abs().powf(exponent).copysign(value)
}

fn base83(value: u64, length: u32, hash: &mut String) {
    for digit in 1..=length {
        let index = (value / 83_u64.pow(length - digit)) % 83;
        hash.push(ALPHABET[index as usize] as char);
    }
}

/// Decodes an image file and hashes it. An image whose long side is over `max_side` is sampled
/// down first, every n-th pixel: the hash keeps sixteen colour components, so more pixels only
/// cost time. Blocking: decode on a thread that may block.
pub fn of_file(path: &Path, max_side: Option<u32>) -> Result<String, image::ImageError> {
    let decoded = image::ImageReader::open(path)?.with_guessed_format()?.decode()?.to_rgb8();
    let (width, height) = decoded.dimensions();
    let step = match max_side {
        Some(max_side) if width.max(height) > max_side => width.max(height).div_ceil(max_side),
        _ => 1,
    };
    if step == 1 {
        return Ok(encode(decoded.as_raw(), width as usize, height as usize));
    }
    let (small_width, small_height) = ((width / step).max(1), (height / step).max(1));
    let mut rgb = Vec::with_capacity((small_width * small_height * 3) as usize);
    for y in 0..small_height {
        for x in 0..small_width {
            rgb.extend_from_slice(&decoded.get_pixel(x * step, y * step).0);
        }
    }
    Ok(encode(&rgb, small_width as usize, small_height as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hash_starts_with_its_size_and_the_average_colour() {
        let rgb: Vec<u8> = std::iter::repeat_n([255_u8, 0, 0], 16).flatten().collect();
        let hash = encode(&rgb, 4, 4);
        // one digit for 4x4 components, one for the maximum, four for the average, two per other component
        assert_eq!(hash.len(), 36);
        assert!(hash.starts_with('U'), "{hash}");
        // 0xFF0000 in base 83
        assert_eq!(&hash[2..6], "TI:j");
        assert!(hash.bytes().all(|c| ALPHABET.contains(&c)));
    }

    #[test]
    fn a_large_image_is_sampled_down_before_it_is_hashed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.png");
        let mut picture = image::RgbImage::new(400, 200);
        for (x, _, pixel) in picture.enumerate_pixels_mut() {
            *pixel = image::Rgb(if x < 200 { [255, 255, 255] } else { [0, 0, 0] });
        }
        picture.save(&path).unwrap();
        let sampled = of_file(&path, Some(96)).unwrap();
        // every fifth pixel: 80 x 40, the same picture
        let small: Vec<u8> =
            (0..40).flat_map(|_| (0..80).flat_map(|x| if x < 40 { [255_u8; 3] } else { [0_u8; 3] })).collect();
        assert_eq!(sampled, encode(&small, 80, 40));
        assert_ne!(sampled, of_file(&path, None).unwrap()[..2].to_string());
    }
}
