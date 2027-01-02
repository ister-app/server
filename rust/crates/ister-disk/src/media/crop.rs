//! Detecting baked-in black bars (letterbox or pillarbox inside the frame, common in DVD rips)
//! with ffmpeg's cropdetect filter.
//!
//! A handful of moments spread over the file are sampled and combined conservatively: the union
//! of the detected picture areas, so a dark scene that over-crops is discarded. The result is a
//! rectangle in source pixels; the player applies it when it renders, which also covers the
//! direct-play variant that the transcoder cannot filter.

use std::sync::LazyLock;

use ister_core::ffmpeg::{Ffmpeg, NULL_OUTPUT};
use regex::Regex;

use super::tools;

/// Sample positions as fractions of the file duration.
const SAMPLE_POSITIONS: [f64; 5] = [0.10, 0.30, 0.50, 0.70, 0.90];
/// Frames decoded per sample; cropdetect converges within a few dozen.
const FRAMES_PER_SAMPLE: u32 = 60;
/// Bars smaller than this fraction of a dimension are not worth cropping.
pub const MIN_BAR_FRACTION: f64 = 0.03;
/// A crop removing more than this fraction is a misdetection (dark file).
pub const MAX_BAR_FRACTION: f64 = 0.40;

static CROP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"crop=(\d+):(\d+):(\d+):(\d+)").expect("the crop pattern is a constant and compiles"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CropRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl CropRect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
}

/// The detected crop, the full frame when no (meaningful) bars were found, or `None` when
/// detection failed: the columns then stay empty and the scan's backfill tries again later.
pub async fn detect_crop(ffmpeg: &Ffmpeg, input: &str, duration_ms: i64, width: i32, height: i32) -> Option<CropRect> {
    if duration_ms <= 0 || width <= 0 || height <= 0 {
        return None;
    }
    let name = ister_node::strip_token(input);
    let mut samples = Vec::new();
    for position in SAMPLE_POSITIONS {
        let at_ms = (duration_ms as f64 * position) as i64;
        // cropdetect reports at info level. -nostats drops the per-frame progress lines, which
        // are the bulk of what ffmpeg prints. No "-c copy": ffmpeg refuses to combine a stream
        // copy with a filter.
        let mut arguments = vec!["-loglevel".to_string(), "level+info".to_string()];
        arguments.extend(tools::input_at(input, at_ms));
        arguments.extend(
            ["-n", "-nostats", "-f", "null", "-map", "0:v:0", "-vf", "cropdetect=limit=24:round=2:reset=0", "-frames:v"]
                .map(str::to_string),
        );
        arguments.extend([FRAMES_PER_SAMPLE.to_string(), NULL_OUTPUT.to_string()]);
        match tools::ffmpeg(ffmpeg, &arguments, input).await {
            // cropdetect converges: the last line of a sample is the best.
            Ok(printed) => samples.extend(
                printed.stderr.lines().filter(|line| line.contains("crop=")).next_back().and_then(parse_crop_line),
            ),
            Err(error) => tracing::warn!("cropdetect sample at {at_ms}ms failed for {name}: {error}"),
        }
    }
    if samples.len() < 2 {
        tracing::warn!("cropdetect produced {} usable sample(s) for {name}, leaving crop undetected", samples.len());
        return None;
    }
    let result = finalize_crop(union(&samples), width, height);
    tracing::info!("cropdetect for {name}: {result:?} (frame {width}x{height})");
    Some(result)
}

/// `… crop=720:428:0:74` → x 0, y 74, 720 wide, 428 high.
pub fn parse_crop_line(line: &str) -> Option<CropRect> {
    let captures = CROP.captures(line)?;
    let number = |group: usize| captures[group].parse::<i32>().ok();
    Some(CropRect { x: number(3)?, y: number(4)?, w: number(1)?, h: number(2)? })
}

/// Union of the picture areas: keeps everything any sample considered picture.
pub fn union(samples: &[CropRect]) -> CropRect {
    let mut x = i32::MAX;
    let mut y = i32::MAX;
    let mut right = 0;
    let mut bottom = 0;
    for sample in samples {
        x = x.min(sample.x);
        y = y.min(sample.y);
        right = right.max(sample.x + sample.w);
        bottom = bottom.max(sample.y + sample.h);
    }
    CropRect { x, y, w: right - x, h: bottom - y }
}

/// Clamps to the frame, rounds to even coordinates, and falls back to the full frame when the
/// bars are too small to matter or implausibly large.
pub fn finalize_crop(crop: CropRect, width: i32, height: i32) -> CropRect {
    let full_frame = CropRect { x: 0, y: 0, w: width, h: height };
    let x = (crop.x - crop.x % 2).max(0);
    let y = (crop.y - crop.y % 2).max(0);
    let w = (width - x).min(crop.w + crop.w % 2);
    let h = (height - y).min(crop.h + crop.h % 2);
    if w <= 0 || h <= 0 {
        return full_frame;
    }
    let meaningful_horizontal = f64::from(width - w) >= MIN_BAR_FRACTION * f64::from(width);
    let meaningful_vertical = f64::from(height - h) >= MIN_BAR_FRACTION * f64::from(height);
    if !meaningful_horizontal && !meaningful_vertical {
        return full_frame;
    }
    if f64::from(width - w) > MAX_BAR_FRACTION * f64::from(width)
        || f64::from(height - h) > MAX_BAR_FRACTION * f64::from(height)
    {
        return full_frame;
    }
    CropRect { x, y, w, h }
}
