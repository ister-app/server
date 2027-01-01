//! Parses a Blu-ray PGS stream in `.sup` form (what `ffmpeg -c:s copy -f sup` writes) into
//! bitmap cues.
//!
//! A `.sup` is a flat list of segments, each behind a 13-byte header (`"PG"`, 90 kHz PTS, DTS,
//! type, size). A *display set* runs from a presentation composition (PCS) to an END segment
//! and carries the palette (PDS) and RLE-compressed objects (ODS) it needs. A display set has
//! no duration: the picture stays until the next display set replaces or clears it, so a cue's
//! end is the PTS of the display set that follows.
//!
//! Damaged input degrades to "the cues up to there" rather than failing.

use std::collections::HashMap;
use std::io;
use std::path::Path;

use tracing::warn;

use super::{BitmapCue, BitmapSubtitle};

const SEGMENT_PALETTE: u8 = 0x14;
const SEGMENT_OBJECT: u8 = 0x15;
const SEGMENT_COMPOSITION: u8 = 0x16;
const SEGMENT_END: u8 = 0x80;

const HEADER_SIZE: usize = 13;
/// A cue the stream never closes (truncated file) still ends at some point.
const DANGLING_CUE_MS: i64 = 5000;

/// What makes a stream malformed: a segment that ends before what it says it holds, or a
/// picture larger than a picture can be.
#[derive(Debug, thiserror::Error)]
enum Malformed {
    #[error("a segment ends {0} bytes short")]
    Underflow(usize),
    #[error("a picture of {0}x{1}")]
    Oversized(usize, usize),
}

pub fn parse_file(sup: &Path) -> io::Result<BitmapSubtitle> {
    Ok(parse(&std::fs::read(sup)?))
}

pub fn parse(data: &[u8]) -> BitmapSubtitle {
    let mut state = State::default();
    let mut buf = Reader { data, pos: 0 };
    loop {
        if buf.remaining() < HEADER_SIZE {
            break;
        }
        match read_segment(&mut buf, &mut state) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                warn!("PGS stream is malformed, keeping {} cues: {e}", state.cues.len());
                break;
            }
        }
    }
    state.close_open_cues(None);
    BitmapSubtitle { width: state.width, height: state.height, cues: state.cues }
}

/// Feeds the next segment to `state`; false when the stream ends here (lost sync, truncated tail).
fn read_segment(buf: &mut Reader<'_>, state: &mut State) -> Result<bool, Malformed> {
    if buf.u8()? != b'P' || buf.u8()? != b'G' {
        warn!("PGS stream lost sync at byte {}, keeping {} cues", buf.pos.saturating_sub(2), state.cues.len());
        return Ok(false);
    }
    let pts = i64::from(buf.u32()?);
    buf.u32()?; // DTS
    let kind = buf.u8()?;
    let size = usize::from(buf.u16()?);
    if size > buf.remaining() {
        return Ok(false);
    }
    let segment = Reader { data: &buf.data[buf.pos..buf.pos + size], pos: 0 };
    buf.pos += size;
    state.accept(kind, pts / 90, segment)?;
    Ok(true)
}

/// A cursor over big-endian bytes; reading past the end is what makes a stream malformed.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn take(&mut self, count: usize) -> Result<&[u8], Malformed> {
        if count > self.remaining() {
            return Err(Malformed::Underflow(count - self.remaining()));
        }
        let bytes = &self.data[self.pos..self.pos + count];
        self.pos += count;
        Ok(bytes)
    }

    fn u8(&mut self) -> Result<u8, Malformed> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, Malformed> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, Malformed> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn coordinate(&mut self) -> Result<i32, Malformed> {
        Ok(i32::from(self.u16()?))
    }
}

struct ObjectRef {
    object_id: u16,
    x: i32,
    y: i32,
    forced: bool,
    cropped: bool,
    crop_x: usize,
    crop_y: usize,
    crop_w: usize,
    crop_h: usize,
}

struct Composition {
    pts_ms: i64,
    palette_id: u8,
    refs: Vec<ObjectRef>,
}

struct PgsObject {
    w: usize,
    h: usize,
    rle: Vec<u8>,
    filled: usize,
}

/// Byte cursor over an object's RLE data; reads past the end yield 0, which ends the line.
struct RleReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl RleReader<'_> {
    fn has_next(&self) -> bool {
        self.pos < self.data.len()
    }

    fn next(&mut self) -> usize {
        let byte = self.data.get(self.pos).copied().unwrap_or(0);
        if self.pos < self.data.len() {
            self.pos += 1;
        }
        usize::from(byte)
    }

    /// 6-bit length, or 14-bit when flag 0x40 says a second length byte follows.
    fn run_length(&mut self, flags: usize) -> usize {
        let run = flags & 0x3F;
        if flags & 0x40 == 0 { run } else { (run << 8) | self.next() }
    }

    /// The colour byte when flag 0x80 says one follows; colour 0 otherwise.
    fn run_color(&mut self, flags: usize) -> usize {
        if flags & 0x80 == 0 { 0 } else { self.next() }
    }
}

#[derive(Default)]
struct State {
    palettes: HashMap<u8, [u32; 256]>,
    objects: HashMap<u16, PgsObject>,
    cues: Vec<BitmapCue>,
    /// Indexes into `cues` of the pictures currently on screen.
    open: Vec<usize>,
    composition: Option<Composition>,
    width: i32,
    height: i32,
}

impl State {
    fn accept(&mut self, kind: u8, pts_ms: i64, seg: Reader<'_>) -> Result<(), Malformed> {
        match kind {
            SEGMENT_COMPOSITION => self.read_composition(pts_ms, seg),
            SEGMENT_PALETTE => self.read_palette(seg),
            SEGMENT_OBJECT => self.read_object(seg),
            SEGMENT_END => self.end_display_set(),
            _ => Ok(()), // window definitions carry nothing we need
        }
    }

    fn read_composition(&mut self, pts_ms: i64, mut seg: Reader<'_>) -> Result<(), Malformed> {
        self.width = seg.coordinate()?;
        self.height = seg.coordinate()?;
        seg.u8()?; // frame rate
        seg.u16()?; // composition number
        let composition_state = seg.u8()?;
        seg.u8()?; // palette update flag: the objects stay cached, so a re-render picks the new palette up
        let palette_id = seg.u8()?;
        let count = usize::from(seg.u8()?);
        if composition_state & 0xC0 != 0 {
            self.objects.clear(); // epoch start / acquisition point: nothing carries over
        }
        let mut refs = Vec::with_capacity(count);
        for _ in 0..count {
            let object_id = seg.u16()?;
            seg.u8()?; // window id
            let flags = seg.u8()?;
            let x = seg.coordinate()?;
            let y = seg.coordinate()?;
            let cropped = flags & 0x80 != 0;
            let mut crop = [0usize; 4];
            if cropped {
                for side in &mut crop {
                    *side = usize::from(seg.u16()?);
                }
            }
            refs.push(ObjectRef {
                object_id,
                x,
                y,
                forced: flags & 0x40 != 0,
                cropped,
                crop_x: crop[0],
                crop_y: crop[1],
                crop_w: crop[2],
                crop_h: crop[3],
            });
        }
        self.composition = Some(Composition { pts_ms, palette_id, refs });
        Ok(())
    }

    fn read_palette(&mut self, mut seg: Reader<'_>) -> Result<(), Malformed> {
        let id = seg.u8()?;
        seg.u8()?; // version
        let hd = self.height >= 720;
        let palette = self.palettes.entry(id).or_insert([0; 256]);
        while seg.remaining() >= 5 {
            let entry = usize::from(seg.u8()?);
            let y = seg.u8()?;
            let cr = seg.u8()?;
            let cb = seg.u8()?;
            let alpha = seg.u8()?;
            palette[entry] = to_argb(y, cb, cr, alpha, hd);
        }
        Ok(())
    }

    fn read_object(&mut self, mut seg: Reader<'_>) -> Result<(), Malformed> {
        let id = seg.u16()?;
        seg.u8()?; // version
        let sequence = seg.u8()?;
        if sequence & 0x80 != 0 {
            // first fragment: length (3 bytes, includes w+h), then w, h
            let length = (usize::from(seg.u8()?) << 16) | usize::from(seg.u16()?);
            let w = usize::from(seg.u16()?);
            let h = usize::from(seg.u16()?);
            self.objects.insert(id, PgsObject { w, h, rle: vec![0; length.saturating_sub(4)], filled: 0 });
        }
        let Some(object) = self.objects.get_mut(&id) else {
            return Ok(()); // continuation of an object whose start we never saw
        };
        let n = seg.remaining().min(object.rle.len() - object.filled);
        object.rle[object.filled..object.filled + n].copy_from_slice(seg.take(n)?);
        object.filled += n;
        Ok(())
    }

    fn end_display_set(&mut self) -> Result<(), Malformed> {
        let Some(composition) = self.composition.take() else { return Ok(()) };
        self.close_open_cues(Some(composition.pts_ms));
        let palette = self.palettes.get(&composition.palette_id).copied().unwrap_or([0; 256]);
        for object_ref in &composition.refs {
            let Some(object) = self.objects.get(&object_ref.object_id).filter(|o| o.w != 0 && o.h != 0) else {
                continue;
            };
            if let Some(cue) = render(object, object_ref, &palette, composition.pts_ms)? {
                self.open.push(self.cues.len());
                self.cues.push(cue);
            }
        }
        Ok(())
    }

    /// Ends the pictures on screen at `pts_ms`; `None` means "the stream ran out".
    fn close_open_cues(&mut self, pts_ms: Option<i64>) {
        for index in self.open.drain(..) {
            let cue = &mut self.cues[index];
            cue.end_ms = pts_ms.unwrap_or(cue.start_ms + DANGLING_CUE_MS);
        }
    }
}

fn render(object: &PgsObject, object_ref: &ObjectRef, palette: &[u32; 256], pts_ms: i64) -> Result<Option<BitmapCue>, Malformed> {
    let (mut w, mut h) = (object.w, object.h);
    // More pixels than a picture is counted in is no picture.
    let pixels = w.checked_mul(h).filter(|pixels| i32::try_from(*pixels).is_ok()).ok_or(Malformed::Oversized(w, h))?;
    let mut argb = vec![0u32; pixels];
    decode_rle(&object.rle[..object.filled], w, h, palette, &mut argb);
    let r = object_ref;
    if r.cropped && r.crop_w > 0 && r.crop_h > 0 && r.crop_x + r.crop_w <= w && r.crop_y + r.crop_h <= h {
        let mut cropped = Vec::with_capacity(r.crop_w * r.crop_h);
        for row in 0..r.crop_h {
            let from = (r.crop_y + row) * w + r.crop_x;
            cropped.extend_from_slice(&argb[from..from + r.crop_w]);
        }
        argb = cropped;
        w = r.crop_w;
        h = r.crop_h;
    }
    Ok(BitmapCue::cropped(pts_ms, pts_ms, r.x, r.y, w as i32, h as i32, r.forced, argb))
}

/// PGS run-length coding: a non-zero byte is one pixel of that colour; a zero byte introduces a
/// run whose flag byte says whether the length is 6 or 14 bits and whether a colour follows (no
/// colour = colour 0). `00 00` ends the line.
fn decode_rle(rle: &[u8], w: usize, h: usize, palette: &[u32; 256], out: &mut [u32]) {
    let mut input = RleReader { data: rle, pos: 0 };
    let mut x = 0;
    let mut y = 0;
    while input.has_next() && y < h {
        let b = input.next();
        if b != 0 {
            x = fill(out, w, x, y, 1, palette[b]);
        } else {
            let flags = input.next();
            if flags == 0 {
                // end of line (or of the data)
                x = 0;
                y += 1;
            } else {
                let run = input.run_length(flags);
                x = fill(out, w, x, y, run, palette[input.run_color(flags)]);
            }
        }
    }
}

/// Paints `run` pixels of row `y` from `x`, clipped to the row; returns the new x.
fn fill(out: &mut [u32], w: usize, x: usize, y: usize, run: usize, pixel: u32) -> usize {
    if pixel != 0 {
        let end = w.min(x + run);
        if x < end {
            out[y * w + x..y * w + end].fill(pixel);
        }
    }
    x + run
}

/// Limited-range YCbCr to ARGB; BT.709 for HD canvases, BT.601 below that.
fn to_argb(y: u8, cb: u8, cr: u8, alpha: u8, hd: bool) -> u32 {
    if alpha == 0 {
        return 0;
    }
    let luma = 1.164383 * (f64::from(y) - 16.0);
    let pb = f64::from(cb) - 128.0;
    let pr = f64::from(cr) - 128.0;
    let (r, g, b) = if hd {
        (luma + 1.792741 * pr, luma - 0.213249 * pb - 0.532909 * pr, luma + 2.112402 * pb)
    } else {
        (luma + 1.596027 * pr, luma - 0.391762 * pb - 0.812968 * pr, luma + 2.017232 * pb)
    };
    (u32::from(alpha) << 24) | (clamp(r) << 16) | (clamp(g) << 8) | clamp(b)
}

/// The nearest whole number from 0 to 255, a half going up.
fn clamp(v: f64) -> u32 {
    (v + 0.5).floor().clamp(0.0, 255.0) as u32
}

#[cfg(test)]
mod tests {
    use super::super::test_streams::PgsStreamBuilder;
    use super::*;

    #[test]
    fn cue_runs_until_the_next_display_set() {
        let sup = PgsStreamBuilder::new(1920, 1080)
            .show(1000, 700, 900, 400, 60, 235, 128, 128, 255)
            .clear(3500)
            .show(5000, 100, 50, 20, 10, 235, 128, 128, 255)
            .show(6000, 300, 60, 30, 12, 235, 128, 128, 255)
            .clear(8000)
            .build();

        let subtitle = parse(&sup);

        assert_eq!(1920, subtitle.width);
        assert_eq!(1080, subtitle.height);
        assert_eq!(3, subtitle.cues.len());
        let first = &subtitle.cues[0];
        assert_eq!(1000, first.start_ms);
        assert_eq!(3500, first.end_ms);
        assert_eq!(700, first.x);
        assert_eq!(900, first.y);
        assert_eq!(400, first.w);
        assert_eq!(60, first.h);
        assert!(!first.forced);
        // a display set replaces the previous picture even without a clear in between
        assert_eq!(6000, subtitle.cues[1].end_ms);
        assert_eq!(8000, subtitle.cues[2].end_ms);
    }

    #[test]
    fn palette_is_limited_range_ycbcr() {
        let sup = PgsStreamBuilder::new(1920, 1080).show(0, 0, 0, 4, 2, 235, 128, 128, 200).clear(1000).build();

        let argb = &parse(&sup).cues[0].argb;

        assert_eq!(8, argb.len());
        assert!(argb.iter().all(|p| *p == 0xC8FFFFFF), "Y=235 is white, alpha carried over");
    }

    #[test]
    fn object_split_over_two_segments_is_reassembled() {
        let sup = PgsStreamBuilder::new(1920, 1080)
            .show_fragmented(0, 10, 20, 300, 40, 235, 128, 128, 255, 0x80, 2)
            .clear(1000)
            .build();

        let subtitle = parse(&sup);
        let cue = &subtitle.cues[0];

        assert_eq!(300, cue.w);
        assert_eq!(40, cue.h);
        assert!(cue.argb.iter().all(|p| *p == 0xFFFFFFFF));
    }

    #[test]
    fn fully_transparent_picture_is_no_cue() {
        let sup = PgsStreamBuilder::new(1920, 1080).show(0, 10, 20, 30, 40, 235, 128, 128, 0).clear(1000).build();

        assert!(parse(&sup).cues.is_empty());
    }

    #[test]
    fn truncated_stream_keeps_the_cues_before_the_cut() {
        let full = PgsStreamBuilder::new(1920, 1080)
            .show(1000, 0, 0, 10, 10, 235, 128, 128, 255)
            .clear(2000)
            .show(3000, 0, 0, 10, 10, 235, 128, 128, 255)
            .clear(4000)
            .build();
        let cut = &full[..full.len() - 20]; // loses the last clear

        let subtitle = parse(cut);

        assert_eq!(2, subtitle.cues.len());
        assert_eq!(2000, subtitle.cues[0].end_ms);
        assert!(subtitle.cues[1].end_ms > 3000, "a cue the stream never closes still ends");
    }

    #[test]
    fn garbage_yields_no_cues() {
        assert!(parse(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14]).cues.is_empty());
        assert!(parse(&[]).cues.is_empty());
    }

    #[test]
    fn a_segment_that_ends_before_what_it_says_it_holds_ends_the_stream() {
        let mut sup = PgsStreamBuilder::new(1920, 1080).show(1000, 0, 0, 10, 10, 235, 128, 128, 255).build();
        // A composition that announces an object it has no bytes for.
        sup.extend_from_slice(&[b'P', b'G', 0, 0, 0, 0, 0, 0, 0, 0, 0x16, 0, 11]);
        sup.extend_from_slice(&[7, 128, 4, 56, 0x10, 0, 0, 0, 0, 0, 1]);
        sup.extend(PgsStreamBuilder::new(1920, 1080).clear(2000).build());

        let subtitle = parse(&sup);

        assert_eq!(1, subtitle.cues.len());
        assert_eq!(6000, subtitle.cues[0].end_ms, "what follows the damage is not read");
    }
}
