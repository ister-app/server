//! Parses a DVD VobSub pair (`.idx` + `.sub`, what `mkvextract` writes for a `dvd_subtitle`
//! track) into bitmap cues.
//!
//! The `.idx` is text: canvas size, the 16-colour disc palette, and per cue a timestamp plus
//! byte offset into the `.sub`. The `.sub` is an MPEG program stream whose private-stream-1
//! packets carry subpicture units (SPU): a 2-bit run-length picture in two interlaced fields,
//! followed by control sequences that pick 4 of the 16 colours, their alpha, the position and
//! the start/stop delays.
//!
//! A cue that cannot be decoded is skipped; the rest still comes out. An index with a number
//! no number can hold is refused as a whole.

use std::io;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use tracing::debug;

use super::{BitmapCue, BitmapSubtitle};

static SIZE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^size:\s*([0-9]+)x([0-9]+)").expect("the pattern is a constant"));
static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^timestamp:\s*([0-9]+):([0-9]+):([0-9]+):([0-9]+),\s*filepos:\s*([0-9a-fA-F]+)")
        .expect("the pattern is a constant")
});
/// A cue without a stop command ends when the next one starts, but not later than this.
const MAX_OPEN_CUE_MS: i64 = 10_000;

/// Why a cue is skipped.
#[derive(Debug, thiserror::Error)]
enum Undecodable {
    #[error("it reads byte {0}, outside its data")]
    OutOfBounds(i64),
    #[error("its control sequences do not end")]
    EndlessControl,
}

#[derive(Debug, thiserror::Error)]
pub enum VobSubError {
    #[error(transparent)]
    Io(#[from] io::Error),
    /// A size, time or position in the index that is too large to be one.
    #[error("Unreadable VobSub index line: {0}")]
    UnreadableIndex(String),
}

/// The `.idx` is read as ISO 8859-1: whatever a disc's authoring tool wrote into its comments,
/// every byte is a character.
pub fn parse_files(idx: &Path, sub: &Path) -> Result<BitmapSubtitle, VobSubError> {
    let text: String = std::fs::read(idx)?.into_iter().map(char::from).collect();
    parse(text.lines(), &std::fs::read(sub)?)
}

pub fn parse<'a>(idx_lines: impl IntoIterator<Item = &'a str>, sub: &[u8]) -> Result<BitmapSubtitle, VobSubError> {
    let index = Index::read(idx_lines)?;
    let mut cues = Vec::with_capacity(index.entries.len());
    for entry in &index.entries {
        let decoded = read_spu(sub, entry.file_pos).and_then(|spu| match spu {
            Some(spu) => decode(&spu, entry.timestamp_ms, &index.palette),
            None => Ok(None),
        });
        match decoded {
            Ok(Some(cue)) => cues.push(cue),
            Ok(None) => {}
            Err(e) => debug!("Skipping undecodable VobSub cue at {} ms: {e}", entry.timestamp_ms),
        }
    }
    Ok(BitmapSubtitle { width: index.width, height: index.height, cues: close_open_cues(cues) })
}

/// One `timestamp: …, filepos: …` line of the index.
struct Entry {
    timestamp_ms: i64,
    file_pos: i64,
}

/// What the `.idx` says: canvas, disc palette (empty when absent) and the cue entries.
struct Index {
    width: i32,
    height: i32,
    palette: Vec<u32>,
    entries: Vec<Entry>,
}

impl Index {
    fn read<'a>(lines: impl IntoIterator<Item = &'a str>) -> Result<Self, VobSubError> {
        let mut index = Self { width: 720, height: 576, palette: Vec::new(), entries: Vec::new() };
        for raw in lines {
            let line = raw.trim();
            index.read_line(line).ok_or_else(|| VobSubError::UnreadableIndex(line.to_string()))?;
        }
        Ok(index)
    }

    /// `None` for a line with a number in it that is too large to be one.
    fn read_line(&mut self, line: &str) -> Option<()> {
        if let Some(timestamp) = TIMESTAMP.captures(line) {
            let number = |group: usize| timestamp[group].parse::<i64>().ok();
            let minutes = number(1)?.wrapping_mul(60).wrapping_add(number(2)?);
            let seconds = minutes.wrapping_mul(60).wrapping_add(number(3)?);
            let timestamp_ms = seconds.wrapping_mul(1000).wrapping_add(number(4)?);
            // A position is kept in four bytes, as a file of this kind is addressed.
            let file_pos = i64::from(i64::from_str_radix(&timestamp[5], 16).ok()? as i32);
            self.entries.push(Entry { timestamp_ms, file_pos });
        } else if let Some(size) = SIZE.captures(line) {
            self.width = size[1].parse().ok()?;
            self.height = size[2].parse().ok()?;
        } else if let Some(palette) = line.strip_prefix("palette:") {
            self.palette = parse_palette(palette);
        }
        Some(())
    }
}

fn parse_palette(value: &str) -> Vec<u32> {
    let parts: Vec<&str> = value.split(',').collect();
    // Empty entries at the end do not count as entries.
    let given = parts.iter().rposition(|part| !part.is_empty()).map_or(0, |last| last + 1);
    if given < 16 {
        return Vec::new();
    }
    parts[..16]
        .iter()
        .map(|part| i32::from_str_radix(part.trim(), 16).map(|color| color as u32 & 0xFFFFFF))
        .collect::<Result<_, _>>()
        .unwrap_or_default()
}

fn close_open_cues(cues: Vec<BitmapCue>) -> Vec<BitmapCue> {
    let starts: Vec<i64> = cues.iter().map(|cue| cue.start_ms).collect();
    cues.into_iter()
        .enumerate()
        .map(|(i, cue)| {
            let next = starts.get(i + 1).copied().unwrap_or(i64::MAX);
            let end = if cue.end_ms > cue.start_ms { cue.end_ms } else { cue.start_ms + MAX_OPEN_CUE_MS };
            let latest = next.max(cue.start_ms + 1);
            cue.with_end(end.min(latest))
        })
        .collect()
}

/// The byte at `pos`, which may lie anywhere a damaged stream points.
fn byte(buf: &[u8], pos: i64) -> Result<u8, Undecodable> {
    usize::try_from(pos).ok().and_then(|at| buf.get(at)).copied().ok_or(Undecodable::OutOfBounds(pos))
}

fn u16_at(buf: &[u8], pos: i64) -> Result<i64, Undecodable> {
    Ok((i64::from(byte(buf, pos)?) << 8) | i64::from(byte(buf, pos + 1)?))
}

/// Collects one SPU starting at a pack header. An SPU larger than one PES packet continues in
/// the packs that follow; its first two bytes say how long it is in total. `None` when the
/// stream ran out before it was complete.
fn read_spu(buf: &[u8], start: i64) -> Result<Option<Vec<u8>>, Undecodable> {
    let mut spu = SpuAssembler { data: None, filled: 0 };
    let mut pos = Some(start).filter(|start| *start >= 0);
    while let Some(at) = pos
        && !spu.complete()
    {
        pos = spu.consume(buf, at)?;
    }
    Ok(if spu.complete() { spu.data } else { None })
}

struct SpuAssembler {
    data: Option<Vec<u8>>,
    filled: usize,
}

impl SpuAssembler {
    fn complete(&self) -> bool {
        self.data.as_ref().is_some_and(|data| self.filled >= data.len())
    }

    /// Handles the pack header or PES packet at `pos`; returns the next position, or `None` to stop.
    fn consume(&mut self, buf: &[u8], pos: i64) -> Result<Option<i64>, Undecodable> {
        let length = buf.len() as i64;
        if pos + 6 > length {
            return Ok(None);
        }
        let Some(code) = start_code(buf, pos)? else { return Ok(None) };
        if code == 0xBA {
            // pack header: 14 bytes + stuffing
            if pos + 14 > length {
                return Ok(None);
            }
            return Ok(Some(pos + 14 + i64::from(byte(buf, pos + 13)? & 0x07)));
        }
        let next = pos + 6 + u16_at(buf, pos + 4)?;
        let subpicture = code == 0xBD && next <= length; // private stream 1
        // payload starts after the PES header data and the substream id
        if subpicture && !self.append(buf, pos + 9 + i64::from(byte(buf, pos + 8)?) + 1, next)? {
            return Ok(None);
        }
        Ok(Some(next))
    }

    fn append(&mut self, buf: &[u8], payload: i64, end: i64) -> Result<bool, Undecodable> {
        let data = match &mut self.data {
            Some(data) => data,
            None => {
                let total = u16_at(buf, payload)?;
                if total < 4 {
                    return Ok(false);
                }
                self.data.insert(vec![0; total as usize])
            }
        };
        let n = (end - payload).min((data.len() - self.filled) as i64);
        // A packet whose header says it is longer than the packet has no payload to give.
        let n = usize::try_from(n).map_err(|_| Undecodable::OutOfBounds(end))?;
        let from = usize::try_from(payload).map_err(|_| Undecodable::OutOfBounds(payload))?;
        let source = buf.get(from..from + n).ok_or(Undecodable::OutOfBounds(end))?;
        data[self.filled..self.filled + n].copy_from_slice(source);
        self.filled += n;
        Ok(true)
    }
}

/// The stream id of the `00 00 01 xx` start code at `pos`, or `None`.
fn start_code(buf: &[u8], pos: i64) -> Result<Option<u8>, Undecodable> {
    if byte(buf, pos)? == 0 && byte(buf, pos + 1)? == 0 && byte(buf, pos + 2)? == 1 {
        return Ok(Some(byte(buf, pos + 3)?));
    }
    Ok(None)
}

fn decode(spu: &[u8], timestamp_ms: i64, disc_palette: &[u32]) -> Result<Option<BitmapCue>, Undecodable> {
    let control = SpuControl::read(spu)?;
    let w = control.x2 - control.x1 + 1;
    let h = control.y2 - control.y1 + 1;
    if w <= 0 || h <= 0 || w > 4096 || h > 4096 {
        return Ok(None);
    }
    let lut = lookup_table(&control.colors, &control.alpha, disc_palette);
    let (width, height) = (w as usize, h as usize);
    let mut argb = vec![0u32; width * height];
    decode_field(spu, control.even_offset, 0, width, height, &lut, &mut argb);
    decode_field(spu, control.odd_offset, 1, width, height, &lut, &mut argb);

    let start = timestamp_ms + delay_ms(control.start_delay.unwrap_or(0));
    let stop = match control.stop_delay {
        Some(delay) if delay > 0 => timestamp_ms + delay_ms(delay),
        _ => start,
    };
    Ok(BitmapCue::cropped(start, stop, control.x1, control.y1, w, h, control.forced, argb))
}

/// What an SPU's control sequences say: colours, alpha, position, field offsets and delays.
struct SpuControl {
    colors: [usize; 4],
    alpha: [u32; 4],
    x1: i32,
    x2: i32,
    y1: i32,
    y2: i32,
    even_offset: usize,
    odd_offset: usize,
    start_delay: Option<i64>,
    stop_delay: Option<i64>,
    forced: bool,
}

impl SpuControl {
    /// Walks the chain of control sequences; the last one points at itself.
    fn read(spu: &[u8]) -> Result<Self, Undecodable> {
        let mut control = Self {
            colors: [0, 1, 2, 3],
            alpha: [0, 15, 15, 15],
            x1: 0,
            x2: 0,
            y1: 0,
            y2: 0,
            even_offset: 4,
            odd_offset: 4,
            start_delay: None,
            stop_delay: None,
            forced: false,
        };
        let length = spu.len() as i64;
        let mut sequence = u16_at(spu, 2)?;
        // A chain that ends visits no sequence twice, so it is no longer than the SPU itself.
        for _ in 0..=spu.len() {
            let delay = u16_at(spu, sequence)?;
            let next = u16_at(spu, sequence + 2)?;
            let mut p = Some(sequence + 4);
            while let Some(at) = p.filter(|at| *at < length) {
                p = control.apply(spu, at, delay)?;
            }
            if next == sequence || next + 4 > length {
                return Ok(control);
            }
            sequence = next;
        }
        Err(Undecodable::EndlessControl)
    }

    /// Applies the command at `p`; returns the position after it, or `None` at the end of the sequence.
    fn apply(&mut self, spu: &[u8], p: i64, delay: i64) -> Result<Option<i64>, Undecodable> {
        let args = p + 1;
        let arg = |offset: i64| byte(spu, args + offset).map(i32::from);
        Ok(match byte(spu, p)? {
            0x00 => {
                self.forced = true;
                self.start_delay = Some(delay);
                Some(args)
            }
            0x01 => {
                self.start_delay = Some(delay);
                Some(args)
            }
            0x02 => {
                self.stop_delay = Some(delay);
                Some(args)
            }
            0x03 => {
                self.colors = nibbles(spu, args)?.map(usize::from);
                Some(args + 2)
            }
            0x04 => {
                self.alpha = nibbles(spu, args)?.map(u32::from);
                Some(args + 2)
            }
            0x05 => {
                self.x1 = (arg(0)? << 4) | (arg(1)? >> 4);
                self.x2 = ((arg(1)? & 0x0F) << 8) | arg(2)?;
                self.y1 = (arg(3)? << 4) | (arg(4)? >> 4);
                self.y2 = ((arg(4)? & 0x0F) << 8) | arg(5)?;
                Some(args + 6)
            }
            0x06 => {
                self.even_offset = u16_at(spu, args)? as usize;
                self.odd_offset = u16_at(spu, args + 2)? as usize;
                Some(args + 4)
            }
            _ => None, // 0xFF, or something we don't know the length of
        })
    }
}

/// Four 4-bit values packed high-to-low; index 0 is the background.
fn nibbles(spu: &[u8], p: i64) -> Result<[u8; 4], Undecodable> {
    let (second, first) = (byte(spu, p + 1)?, byte(spu, p)?);
    Ok([second & 0x0F, second >> 4, first & 0x0F, first >> 4])
}

/// Control-sequence delays count in units of 1024/90000 s.
fn delay_ms(delay: i64) -> i64 {
    delay * 1024 / 90
}

/// The 4 ARGB colours of this picture. Without a disc palette (a raw VOB has it in the IFO, not
/// in the stream) the visible colours become a white-to-black ramp in order of appearance,
/// which is what ffmpeg does too.
fn lookup_table(colors: &[usize; 4], alpha: &[u32; 4], disc_palette: &[u32]) -> [u32; 4] {
    let mut lut = [0u32; 4];
    let visible = alpha.iter().filter(|a| **a != 0).count() as u32;
    let mut level: u32 = 0xFF;
    let step = if visible > 1 { 0xFF / (visible - 1) } else { 0 };
    for i in 0..4 {
        if alpha[i] == 0 {
            continue;
        }
        let rgb = if disc_palette.len() == 16 {
            disc_palette[colors[i]]
        } else {
            let grey = level * 0x010101;
            level = level.saturating_sub(step);
            grey
        };
        lut[i] = ((alpha[i] * 17) << 24) | rgb;
    }
    lut
}

/// One interlaced field. Runs are nibble-coded: 1, 2, 3 or 4 nibbles hold `length << 2 |
/// colour`; a length of 0 means "to the end of the line". Every line starts byte-aligned.
fn decode_field(spu: &[u8], offset: usize, first_row: usize, w: usize, h: usize, lut: &[u32; 4], out: &mut [u32]) {
    let mut input = NibbleReader { data: spu, nibble: offset * 2 };
    for y in (first_row..h).step_by(2) {
        let mut x = 0;
        while x < w && input.has_next() {
            let v = input.next_run();
            let mut run = v >> 2;
            if run == 0 || run > w - x {
                run = w - x;
            }
            let pixel = lut[v & 3];
            if pixel != 0 {
                out[y * w + x..y * w + x + run].fill(pixel);
            }
            x += run;
        }
        input.align_to_byte();
    }
}

/// Nibble cursor over the picture data; reads past the end yield 0.
struct NibbleReader<'a> {
    data: &'a [u8],
    nibble: usize,
}

impl NibbleReader<'_> {
    fn has_next(&self) -> bool {
        self.nibble < self.data.len() * 2
    }

    fn align_to_byte(&mut self) {
        self.nibble += self.nibble & 1;
    }

    /// The next run value: it grows by a nibble while it is too small to hold a length.
    fn next_run(&mut self) -> usize {
        let mut v = self.next();
        let mut limit = 0x4;
        while limit <= 0x40 && v < limit {
            v = (v << 4) | self.next();
            limit <<= 2;
        }
        v
    }

    fn next(&mut self) -> usize {
        let value = match self.data.get(self.nibble >> 1) {
            Some(byte) if self.nibble & 1 == 0 => byte >> 4,
            Some(byte) => byte & 0x0F,
            None => 0,
        };
        self.nibble += 1;
        usize::from(value)
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_streams::VobSubStreamBuilder;
    use super::*;

    const PALETTE: &str = "000000, 111111, 222222, f0e010, 444444, 555555, 666666, 777777, \
                           888888, 999999, aaaaaa, bbbbbb, cccccc, dddddd, eeeeee, ffffff";

    fn parsed(builder: &VobSubStreamBuilder) -> BitmapSubtitle {
        parse(builder.idx_lines(), builder.sub_bytes()).unwrap()
    }

    #[test]
    fn cue_is_cropped_to_its_visible_pixels_and_coloured_from_the_disc_palette() {
        let builder = VobSubStreamBuilder::new(Some("720x576"), Some(PALETTE)).cue(8880, 100, 400, 120, 60, 20, 200, 1);

        let subtitle = parsed(&builder);

        assert_eq!(720, subtitle.width);
        assert_eq!(576, subtitle.height);
        assert_eq!(1, subtitle.cues.len());
        let cue = &subtitle.cues[0];
        assert_eq!(8880, cue.start_ms);
        assert_eq!(8880 + 200 * 1024 / 90, cue.end_ms);
        assert_eq!(120, cue.x);
        assert_eq!(420, cue.y);
        assert_eq!(80, cue.w);
        assert_eq!(20, cue.h);
        assert!(cue.argb.iter().all(|p| *p == 0xFFF0E010), "both fields, palette entry 3, opaque");
    }

    #[test]
    fn spu_spread_over_several_packets_is_reassembled() {
        let builder = VobSubStreamBuilder::new(Some("720x480"), Some(PALETTE))
            .cue(1000, 0, 0, 120, 60, 20, 100, 3)
            .cue(5000, 10, 10, 100, 50, 16, 100, 1);

        let subtitle = parsed(&builder);

        assert_eq!(2, subtitle.cues.len());
        assert_eq!(80, subtitle.cues[0].w);
        assert_eq!(5000, subtitle.cues[1].start_ms);
        assert_eq!(68, subtitle.cues[1].w);
    }

    #[test]
    fn cue_without_stop_command_ends_when_the_next_one_starts() {
        let builder = VobSubStreamBuilder::new(Some("720x576"), Some(PALETTE))
            .cue(1000, 0, 0, 120, 60, 20, 0, 1)
            .cue(4000, 0, 0, 120, 60, 20, 0, 1);

        let subtitle = parsed(&builder);

        assert_eq!(4000, subtitle.cues[0].end_ms);
        assert_eq!(14000, subtitle.cues[1].end_ms, "the last one is capped");
    }

    #[test]
    fn missing_palette_falls_back_to_white() {
        let builder = VobSubStreamBuilder::new(None, None).cue(0, 0, 0, 120, 60, 20, 100, 1);

        let subtitle = parsed(&builder);

        assert_eq!(720, subtitle.width);
        assert_eq!(0xFFFFFFFF, subtitle.cues[0].argb[0]);
    }

    #[test]
    fn cue_pointing_past_the_end_of_the_sub_file_is_skipped() {
        let builder = VobSubStreamBuilder::new(Some("720x576"), Some(PALETTE))
            .cue(1000, 0, 0, 120, 60, 20, 100, 1)
            .cue(4000, 0, 0, 120, 60, 20, 100, 1);
        let sub = builder.sub_bytes();

        let subtitle = parse(builder.idx_lines(), &sub[..sub.len() - 30]).unwrap();

        assert_eq!(1, subtitle.cues.len());
        assert_eq!(1000, subtitle.cues[0].start_ms);
    }

    #[test]
    fn control_sequences_that_point_at_each_other_cost_one_cue() {
        let builder = VobSubStreamBuilder::new(Some("720x576"), Some(PALETTE))
            .cue(1000, 0, 0, 120, 60, 20, 100, 1)
            .cue(4000, 0, 0, 120, 60, 20, 100, 1);
        let mut sub = builder.sub_bytes().to_vec();
        // The second control sequence of the first cue is made to point back at the first.
        let spu = 14 + 15;
        let first = usize::from(u16::from_be_bytes([sub[spu + 2], sub[spu + 3]]));
        let second = usize::from(u16::from_be_bytes([sub[spu + first + 2], sub[spu + first + 3]]));
        sub[spu + second + 2..spu + second + 4].copy_from_slice(&(first as u16).to_be_bytes());

        let subtitle = parse(builder.idx_lines(), &sub).unwrap();

        assert_eq!(1, subtitle.cues.len());
        assert_eq!(4000, subtitle.cues[0].start_ms);
    }

    #[test]
    fn an_index_line_that_says_nothing_is_passed_over() {
        let lines = ["size: 640x", "palette: 1, 2, 3", "timestamp: 00:00:01:000, filepos: zz", "  size: 640x480  "];
        let subtitle = parse(lines, &[]).unwrap();
        assert_eq!((640, 480), (subtitle.width, subtitle.height));
        assert!(subtitle.cues.is_empty());
        assert_eq!(vec![0xFFFFFF; 16], parse_palette(&["ffffff"; 16].join(",")));
        assert!(parse_palette(&["ffffffff"; 16].join(",")).is_empty(), "more than a colour holds");
        assert!(parse_palette(&format!("{},,,", ["0"; 15].join(","))).is_empty());
    }

    #[test]
    fn an_index_with_a_number_too_large_to_be_one_is_refused() {
        let refused = parse(["size: 99999999999x1"], &[]).unwrap_err();
        assert_eq!("Unreadable VobSub index line: size: 99999999999x1", refused.to_string());
        assert!(parse(["timestamp: 00:00:99999999999999999999:000, filepos: 0"], &[]).is_err());
        assert!(parse(["timestamp: 00:00:01:000, filepos: fffffffffffffffff"], &[]).is_err());
    }
}
