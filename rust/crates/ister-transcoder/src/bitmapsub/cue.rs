use std::fmt;

/// One subtitle picture: when it is on screen, where it sits on the subtitle canvas, and its
/// pixels as non-premultiplied ARGB (`w * h` entries, row-major). Times are milliseconds on the
/// source file's own timeline.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct BitmapCue {
    pub start_ms: i64,
    pub end_ms: i64,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub forced: bool,
    pub argb: Vec<u32>,
}

/// A parsed bitmap subtitle stream: the canvas the cue coordinates refer to (the video frame
/// the disc was authored for) and the cues in display order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitmapSubtitle {
    pub width: i32,
    pub height: i32,
    pub cues: Vec<BitmapCue>,
}

/// Without the pixels: a cue is tens of thousands of them.
impl fmt::Display for BitmapCue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "BitmapCue[{}-{} ms, {}x{} @{},{}{}",
            self.start_ms,
            self.end_ms,
            self.w,
            self.h,
            self.x,
            self.y,
            if self.forced { ", forced]" } else { "]" }
        )
    }
}

impl fmt::Debug for BitmapCue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl BitmapCue {
    pub(crate) fn with_end(mut self, new_end_ms: i64) -> Self {
        self.end_ms = new_end_ms;
        self
    }

    /// Builds a cue trimmed to the bounding box of its visible pixels, so the sprite sheets
    /// carry no transparent padding (DVD pictures are often a full-width band around two short
    /// lines). Returns `None` when nothing is visible at all.
    ///
    /// `argb` holds at least `w * h` pixels.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn cropped(start_ms: i64, end_ms: i64, x: i32, y: i32, w: i32, h: i32, forced: bool, argb: Vec<u32>) -> Option<Self> {
        let (width, height) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
        let mut top = None;
        let mut bottom = 0;
        let mut left = width;
        let mut right = 0;
        for row in 0..height {
            for col in 0..width {
                if argb[row * width + col] >> 24 != 0 {
                    top.get_or_insert(row);
                    bottom = row;
                    left = left.min(col);
                    right = right.max(col);
                }
            }
        }
        let top = top?;
        let cw = right - left + 1;
        let ch = bottom - top + 1;
        if cw == width && ch == height {
            return Some(Self { start_ms, end_ms, x, y, w, h, forced, argb });
        }
        let mut trimmed = Vec::with_capacity(cw * ch);
        for row in 0..ch {
            let from = (top + row) * width + left;
            trimmed.extend_from_slice(&argb[from..from + cw]);
        }
        Some(Self { start_ms, end_ms, x: x + left as i32, y: y + top as i32, w: cw as i32, h: ch as i32, forced, argb: trimmed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    fn hash(cue: &BitmapCue) -> u64 {
        let mut hasher = DefaultHasher::new();
        cue.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn equality_looks_at_the_pixels_not_the_array_identity() {
        let cue = |argb: Vec<u32>| BitmapCue { start_ms: 1000, end_ms: 2000, x: 10, y: 20, w: 2, h: 1, forced: false, argb };
        let a = cue(vec![0xFFFFFFFF, 0]);
        let same = cue(vec![0xFFFFFFFF, 0]);
        let other_pixels = cue(vec![0xFF000000, 0]);
        let other_time = a.clone().with_end(3000);

        assert_eq!(a, same);
        assert_eq!(hash(&a), hash(&same));
        assert_ne!(a, other_pixels);
        assert_ne!(a, other_time);
    }

    #[test]
    fn to_string_leaves_the_pixels_out() {
        let cue = BitmapCue { start_ms: 1000, end_ms: 2000, x: 10, y: 20, w: 2, h: 1, forced: true, argb: vec![1, 2] };
        assert_eq!("BitmapCue[1000-2000 ms, 2x1 @10,20, forced]", cue.to_string());
        assert_eq!(cue.to_string(), format!("{cue:?}"));
        let plain = BitmapCue { start_ms: 0, end_ms: 1, x: 0, y: 0, w: 1, h: 1, forced: false, argb: vec![1] };
        assert!(!plain.to_string().contains("forced"));
    }

    #[test]
    fn cropped_trims_transparent_margins_and_moves_the_origin() {
        let o = 0xFF112233;
        #[rustfmt::skip]
        let pixels = vec![
            0, 0, 0, 0,
            0, o, o, 0,
            0, 0, 0, 0,
        ];
        let cue = BitmapCue::cropped(0, 1, 100, 200, 4, 3, false, pixels).unwrap();
        assert_eq!(101, cue.x);
        assert_eq!(201, cue.y);
        assert_eq!(2, cue.w);
        assert_eq!(1, cue.h);
        assert_eq!(vec![o, o], cue.argb);

        assert_eq!(None, BitmapCue::cropped(0, 1, 0, 0, 2, 1, false, vec![0, 0]));
    }
}
