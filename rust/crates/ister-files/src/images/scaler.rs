//! Scales a picture down to a width: for the artwork and for the pages of a comic.
//!
//! Nothing here fails a request. A picture that cannot be read, or that is already narrow
//! enough, gives `None`, and the caller serves the bytes it has.
//!
//! What can be read is what the `image` crate reads with the formats this server builds it
//! with: JPEG (also in CMYK; a colour profile is not looked at, so one that does not fit the
//! channels is no obstacle), PNG, GIF and WebP (the first frame of a moving one) and BMP. Not read: TIFF,
//! AVIF, HEIC, JPEG 2000, SVG, and JPEGs in the lossless or arithmetic-coded variants. Those
//! are served as they are.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageError, ImageFormat, ImageReader, RgbImage};

/// What happens to a picture with transparency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alpha {
    /// Onto white, and JPEG. For the pages of a comic, which are scans: transparency in one is
    /// an accident of how it was exported.
    Flatten,
    /// Kept, and PNG. Artwork can be transparent for a reason (a logo), and white behind it
    /// ruins it on a dark screen.
    Preserve,
}

/// Small pictures: a lower quality saves little and shows.
const JPEG_QUALITY: u8 = 85;

pub const JPEG: &str = "image/jpeg";
pub const PNG: &str = "image/png";

/// A scaled picture and what it was encoded as, which is never a matter of what the source was.
#[derive(Clone, PartialEq, Eq)]
pub struct Scaled {
    pub bytes: Vec<u8>,
    pub content_type: &'static str,
}

impl std::fmt::Debug for Scaled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Scaled[{} bytes, {}]", self.bytes.len(), self.content_type)
    }
}

/// The picture in these bytes, whatever their name says they are.
pub fn decode(source: &[u8]) -> Result<DynamicImage, ImageError> {
    ImageReader::new(Cursor::new(source)).with_guessed_format()?.decode()
}

/// `source` at `target_width` pixels wide, or `None` when it is that narrow already or cannot
/// be read. `label` is for the log. Blocking: the work of a thread that may block.
pub fn scale(source: &[u8], target_width: u32, alpha: Alpha, label: &str) -> Option<Scaled> {
    let decoded = match decode(source) {
        Ok(decoded) => decoded,
        Err(error) => {
            tracing::warn!("Could not downscale {label}: {error}");
            return None;
        }
    };
    if decoded.width() <= target_width {
        return None;
    }
    let keep_alpha = alpha == Alpha::Preserve && decoded.color().has_alpha();
    let ratio = target_width as f32 / decoded.width() as f32;
    let target_height = ((decoded.height() as f32 * ratio).round() as u32).max(1);
    let encoded = if keep_alpha {
        let scaled = image::imageops::resize(&decoded.to_rgba8(), target_width, target_height, FilterType::Lanczos3);
        let mut bytes = Cursor::new(Vec::new());
        scaled.write_to(&mut bytes, ImageFormat::Png).map(|()| Scaled { bytes: bytes.into_inner(), content_type: PNG })
    } else {
        let scaled = image::imageops::resize(&on_white(decoded), target_width, target_height, FilterType::Lanczos3);
        let mut bytes = Vec::new();
        JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY)
            .encode_image(&scaled)
            .map(|()| Scaled { bytes, content_type: JPEG })
    };
    match encoded {
        Ok(scaled) => Some(scaled),
        Err(error) => {
            tracing::warn!("Could not downscale {label}: {error}");
            None
        }
    }
}

/// The picture without transparency: what shone through is white.
fn on_white(picture: DynamicImage) -> RgbImage {
    if !picture.color().has_alpha() {
        return picture.to_rgb8();
    }
    let rgba = picture.to_rgba8();
    let mut rgb = RgbImage::new(rgba.width(), rgba.height());
    for (from, to) in rgba.pixels().zip(rgb.pixels_mut()) {
        let alpha = u32::from(from.0[3]);
        for channel in 0..3 {
            to.0[channel] = ((u32::from(from.0[channel]) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
        }
    }
    rgb
}

#[cfg(test)]
mod tests {
    use image::{Rgb, Rgba, RgbaImage};

    use super::*;

    fn png(picture: impl Into<DynamicImage>) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        picture.into().write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn a_wide_picture_becomes_a_jpeg_of_the_width_asked_for() {
        let source = png(RgbImage::from_pixel(800, 1200, Rgb([200, 30, 30])));
        let scaled = scale(&source, 240, Alpha::Flatten, "t").unwrap();
        assert_eq!(scaled.content_type, JPEG);
        assert_eq!(&scaled.bytes[..2], b"\xff\xd8");
        let back = decode(&scaled.bytes).unwrap();
        assert_eq!((back.width(), back.height()), (240, 360));
    }

    #[test]
    fn a_picture_that_is_narrow_enough_is_left_alone() {
        let source = png(RgbImage::new(240, 100));
        assert_eq!(scale(&source, 240, Alpha::Flatten, "t"), None);
        assert_eq!(scale(&source, 480, Alpha::Preserve, "t"), None);
    }

    #[test]
    fn bytes_that_are_no_picture_give_nothing() {
        assert_eq!(scale(b"not a picture", 240, Alpha::Flatten, "t"), None);
        assert_eq!(scale(b"", 240, Alpha::Preserve, "t"), None);
    }

    #[test]
    fn transparency_is_kept_as_png_where_it_is_wanted() {
        let source = png(RgbaImage::from_pixel(400, 200, Rgba([10, 20, 30, 0])));
        let kept = scale(&source, 160, Alpha::Preserve, "t").unwrap();
        assert_eq!(kept.content_type, PNG);
        let back = decode(&kept.bytes).unwrap();
        assert!(back.color().has_alpha());
        assert_eq!((back.width(), back.height()), (160, 80));
        assert_eq!(back.to_rgba8().get_pixel(5, 5).0[3], 0);
    }

    #[test]
    fn transparency_becomes_white_where_it_is_not() {
        let source = png(RgbaImage::from_pixel(400, 200, Rgba([0, 0, 0, 0])));
        let flat = scale(&source, 160, Alpha::Flatten, "t").unwrap();
        assert_eq!(flat.content_type, JPEG);
        let pixel = decode(&flat.bytes).unwrap().to_rgb8().get_pixel(80, 40).0;
        assert!(pixel.iter().all(|channel| *channel > 250), "{pixel:?}");
    }

    #[test]
    fn a_picture_without_transparency_is_a_jpeg_either_way() {
        let source = png(RgbImage::new(400, 200));
        assert_eq!(scale(&source, 160, Alpha::Preserve, "t").unwrap().content_type, JPEG);
    }

    #[test]
    fn a_sliver_keeps_a_height() {
        let scaled = scale(&png(RgbImage::new(1000, 1)), 160, Alpha::Flatten, "t").unwrap();
        assert_eq!(decode(&scaled.bytes).unwrap().height(), 1);
    }
}
