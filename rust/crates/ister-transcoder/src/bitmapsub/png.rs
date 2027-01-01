//! Minimal 8-bit RGBA PNG writer: a PNG is a zlib stream between a handful of CRC'd chunks, and
//! a sprite sheet needs nothing more of an image library than that.

use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("Bad PNG dimensions {w}x{h} for {pixels} pixels")]
pub(crate) struct BadDimensions {
    w: i32,
    h: i32,
    pixels: usize,
}

/// Encodes `w * h` non-premultiplied ARGB pixels (row-major).
pub(crate) fn encode_rgba(w: i32, h: i32, argb: &[u32]) -> Result<Vec<u8>, BadDimensions> {
    let bad = BadDimensions { w, h, pixels: argb.len() };
    let (Ok(width), Ok(height)) = (usize::try_from(w), usize::try_from(h)) else { return Err(bad) };
    if width == 0 || height == 0 || width.checked_mul(height).is_none_or(|pixels| argb.len() < pixels) {
        return Err(bad);
    }
    let mut raw = Vec::with_capacity(height * (1 + width * 4));
    for row in argb.chunks_exact(width).take(height) {
        raw.push(0); // filter type "none"
        for pixel in row {
            raw.extend_from_slice(&[(pixel >> 16) as u8, (pixel >> 8) as u8, *pixel as u8, (pixel >> 24) as u8]);
        }
    }

    let mut out = Vec::with_capacity(raw.len() / 8 + 64);
    out.extend_from_slice(&SIGNATURE);
    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&(width as u32).to_be_bytes());
    header.extend_from_slice(&(height as u32).to_be_bytes());
    // 8 bits a channel, colour type RGBA, and the only compression, filter and interlace methods.
    header.extend_from_slice(&[8, 6, 0, 0, 0]);
    write_chunk(&mut out, b"IHDR", &header);

    let mut deflater = ZlibEncoder::new(Vec::with_capacity(raw.len() / 8 + 64), Compression::default());
    // Writing into memory does not fail.
    let compressed = deflater.write_all(&raw).and_then(|()| deflater.finish()).unwrap_or_default();
    write_chunk(&mut out, b"IDAT", &compressed);
    write_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    let mut crc = crc32fast::Hasher::new();
    crc.update(kind);
    crc.update(data);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc.finalize().to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_without_a_size_or_without_its_pixels_is_refused() {
        assert_eq!("Bad PNG dimensions 0x1 for 4 pixels", encode_rgba(0, 1, &[0; 4]).unwrap_err().to_string());
        assert!(encode_rgba(2, -1, &[0; 4]).is_err());
        assert!(encode_rgba(2, 3, &[0; 5]).is_err());
        assert!(encode_rgba(2, 2, &[0; 5]).is_ok());
    }

    #[test]
    fn another_decoder_reads_the_pixels_back() {
        let pixels = [0xFFFF0000, 0x8000FF00, 0x000000FF, 0x7F123456, 0xFFFFFFFF, 0];
        let encoded = encode_rgba(3, 2, &pixels).unwrap();
        assert_eq!(SIGNATURE, encoded[..8]);

        let mut reader = ::png::Decoder::new(std::io::Cursor::new(encoded)).read_info().unwrap();
        let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut rgba).unwrap();
        assert_eq!((3, 2), (info.width, info.height));
        assert_eq!((::png::ColorType::Rgba, ::png::BitDepth::Eight), (info.color_type, info.bit_depth));
        let decoded: Vec<u32> = rgba.chunks_exact(4).map(|p| u32::from_be_bytes([p[3], p[0], p[1], p[2]])).collect();
        assert_eq!(pixels.to_vec(), decoded);
    }
}
