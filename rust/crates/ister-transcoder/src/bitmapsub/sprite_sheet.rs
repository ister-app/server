//! Packs the cues of one subtitle stream into a few PNG sprite sheets plus a JSON index, the
//! form the player's overlay consumes:
//!
//! ```json
//! {"version":1,"width":1920,"height":1080,
//!  "sheets":["bsub_<id>_00.png", ...],
//!  "cues":[{"s":9593,"e":11094,"x":728,"y":915,"w":465,"h":61,"sheet":0,"sx":0,"sy":0,"forced":false}, ...]}
//! ```
//!
//! `s`/`e` are milliseconds on the source timeline, `x`/`y` the position on the
//! `width`x`height` canvas, `sx`/`sy` the sprite's corner inside its sheet. Sheets rather than
//! a file per cue: an episode has hundreds of cues, and that many tiny files is what hurts on
//! S3 and over HTTP; sheets also stay in display order, so a player only ever needs the one
//! around the playhead.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use super::png;
use super::{BitmapCue, BitmapSubtitle};

pub const FORMAT_VERSION: i32 = 1;
/// Sheet height cap: keeps a sheet a few hundred KB and well inside every GPU's texture limit.
pub const MAX_SHEET_HEIGHT: i32 = 2048;
/// Transparent gap between sprites, so scaled sampling never bleeds a neighbour in.
pub const GAP: i32 = 2;

/// Where one cue ended up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub sheet: usize,
    pub sx: i32,
    pub sy: i32,
}

/// Writes `<baseName>_NN.png` and `<baseName>.json` into `dir` and returns the written files,
/// index last.
pub fn write(subtitle: &BitmapSubtitle, dir: &Path, base_name: &str) -> io::Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let widest = subtitle.cues.iter().map(|cue| cue.w).max().unwrap_or(0);
    let sheet_width = widest.max(subtitle.width.max(1));

    let (sheet_heights, placements) = pack(&subtitle.cues, sheet_width);

    let mut written = Vec::new();
    let mut sheet_names = Vec::new();
    for (sheet, height) in sheet_heights.iter().enumerate() {
        let invalid = |message: String| io::Error::new(io::ErrorKind::InvalidInput, message);
        let size = usize::try_from(i64::from(sheet_width) * i64::from(*height))
            .map_err(|_| invalid(format!("Bad sheet dimensions {sheet_width}x{height}")))?;
        let width = sheet_width as usize;
        let mut pixels = vec![0u32; size];
        for (cue, placement) in subtitle.cues.iter().zip(&placements) {
            if placement.sheet != sheet {
                continue;
            }
            let rows = cue.argb.chunks_exact(cue.w.max(1) as usize).take(cue.h.max(0) as usize);
            for (row, cue_row) in rows.enumerate() {
                let from = (placement.sy as usize + row) * width + placement.sx as usize;
                pixels[from..from + cue_row.len()].copy_from_slice(cue_row);
            }
        }
        let name = format!("{base_name}_{sheet:02}.png");
        let file = dir.join(&name);
        std::fs::write(&file, png::encode_rgba(sheet_width, *height, &pixels).map_err(|e| invalid(e.to_string()))?)?;
        written.push(file);
        sheet_names.push(name);
    }

    let index = dir.join(format!("{base_name}.json"));
    std::fs::write(&index, index_json(subtitle, &sheet_names, &placements))?;
    written.push(index);
    Ok(written)
}

/// Shelf packing in display order; returns the height of every sheet and where each cue lies.
pub fn pack(cues: &[BitmapCue], sheet_width: i32) -> (Vec<i32>, Vec<Placement>) {
    let mut heights = Vec::new();
    let mut placements = Vec::with_capacity(cues.len());
    let mut sheet = 0;
    let mut x = 0;
    let mut y = 0;
    let mut shelf = 0;
    for cue in cues {
        if x > 0 && x + cue.w > sheet_width {
            // next shelf
            x = 0;
            y += shelf + GAP;
            shelf = 0;
        }
        if y > 0 && y + cue.h > MAX_SHEET_HEIGHT {
            // next sheet
            heights.push(if shelf > 0 { y + shelf } else { y - GAP });
            sheet += 1;
            x = 0;
            y = 0;
            shelf = 0;
        }
        placements.push(Placement { sheet, sx: x, sy: y });
        x += cue.w + GAP;
        shelf = shelf.max(cue.h);
    }
    if !cues.is_empty() {
        heights.push(y + shelf);
    }
    (heights, placements)
}

fn index_json(subtitle: &BitmapSubtitle, sheet_names: &[String], placements: &[Placement]) -> String {
    let mut json = String::with_capacity(64 + subtitle.cues.len() * 96);
    // Writing into a string does not fail.
    let _ = write!(json, "{{\"version\":{FORMAT_VERSION},\"width\":{},\"height\":{},\"sheets\":[", subtitle.width, subtitle.height);
    for (i, name) in sheet_names.iter().enumerate() {
        let _ = write!(json, "{}\"{name}\"", if i == 0 { "" } else { "," });
    }
    json.push_str("],\"cues\":[");
    for (i, (cue, placement)) in subtitle.cues.iter().zip(placements).enumerate() {
        let _ = write!(
            json,
            "{}{{\"s\":{},\"e\":{},\"x\":{},\"y\":{},\"w\":{},\"h\":{},\"sheet\":{},\"sx\":{},\"sy\":{},\"forced\":{}}}",
            if i == 0 { "" } else { "," },
            cue.start_ms,
            cue.end_ms,
            cue.x,
            cue.y,
            cue.w,
            cue.h,
            placement.sheet,
            placement.sx,
            placement.sy,
            cue.forced,
        );
    }
    json.push_str("]}");
    json
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(start: i64, w: i32, h: i32, color: u32) -> BitmapCue {
        BitmapCue { start_ms: start, end_ms: start + 1000, x: 10, y: 20, w, h, forced: false, argb: vec![color; (w * h) as usize] }
    }

    /// The picture as a decoder that is not ours reads it: width, height and ARGB pixels.
    fn decode(file: &Path) -> (u32, u32, Vec<u32>) {
        let mut reader = ::png::Decoder::new(io::BufReader::new(std::fs::File::open(file).unwrap())).read_info().unwrap();
        let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut rgba).unwrap();
        assert_eq!(::png::ColorType::Rgba, info.color_type);
        let argb = rgba.chunks_exact(4).map(|p| u32::from_be_bytes([p[3], p[0], p[1], p[2]])).collect();
        (info.width, info.height, argb)
    }

    #[test]
    fn writes_sheets_that_decode_back_to_the_cue_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let subtitle = BitmapSubtitle {
            width: 200,
            height: 100,
            cues: vec![cue(0, 120, 30, 0xFFFF0000), cue(2000, 120, 40, 0x8000FF00), cue(4000, 50, 10, 0xFF0000FF)],
        };

        let written = write(&subtitle, dir.path(), "bsub_x").unwrap();

        let names: Vec<String> = written.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(vec!["bsub_x_00.png", "bsub_x.json"], names);
        // Another decoder here, to prove the hand-written PNG is one other decoders accept
        let (width, _, sheet) = decode(&written[0]);
        let rgb = |x: usize, y: usize| sheet[y * width as usize + x];
        assert_eq!(200, width);
        assert_eq!(0xFFFF0000, rgb(0, 0));
        assert_eq!(0, rgb(121, 0) >> 24, "gap between sprites stays transparent");
        // the second cue does not fit next to the first: it starts a new shelf
        assert_eq!(0x8000FF00, rgb(0, 30 + GAP as usize));
        assert_eq!(0xFF0000FF, rgb(120 + GAP as usize, 30 + GAP as usize));

        let json = std::fs::read_to_string(written.last().unwrap()).unwrap();
        assert!(
            json.starts_with("{\"version\":1,\"width\":200,\"height\":100,\"sheets\":[\"bsub_x_00.png\"],\"cues\":["),
            "{json}"
        );
        assert!(
            json.contains("{\"s\":2000,\"e\":3000,\"x\":10,\"y\":20,\"w\":120,\"h\":40,\"sheet\":0,\"sx\":0,\"sy\":32,\"forced\":false}"),
            "{json}"
        );
    }

    #[test]
    fn starts_a_new_sheet_when_the_height_cap_is_reached() {
        let cues: Vec<BitmapCue> = (0..30).map(|i| cue(i * 1000, 150, 100, 0xFFFFFFFF)).collect();

        let (heights, placements) = pack(&cues, 200);

        assert_eq!(2, heights.len());
        assert!(heights.iter().all(|h| *h <= MAX_SHEET_HEIGHT));
        for (i, p) in placements.iter().enumerate() {
            assert!(p.sy + 100 <= heights[p.sheet], "cue {i} lies inside its sheet");
        }
        assert_eq!(0, placements[20].sy, "first cue of the second sheet starts at the top");
    }

    #[test]
    fn stream_without_cues_still_gets_an_index() {
        let dir = tempfile::tempdir().unwrap();
        let written = write(&BitmapSubtitle { width: 720, height: 576, cues: vec![] }, dir.path(), "bsub_empty").unwrap();

        assert_eq!(1, written.len());
        assert_eq!(
            "{\"version\":1,\"width\":720,\"height\":576,\"sheets\":[],\"cues\":[]}",
            std::fs::read_to_string(&written[0]).unwrap()
        );
    }

    #[test]
    fn the_whole_index_is_what_a_player_parses() {
        let dir = tempfile::tempdir().unwrap();
        let mut forced = cue(500, 4, 2, 0xFF010203);
        forced.forced = true;
        let subtitle = BitmapSubtitle { width: 8, height: 8, cues: vec![cue(0, 4, 2, 0xFFFFFFFF), forced] };
        let written = write(&subtitle, dir.path(), "bsub_y").unwrap();
        assert_eq!(
            "{\"version\":1,\"width\":8,\"height\":8,\"sheets\":[\"bsub_y_00.png\"],\"cues\":[\
             {\"s\":0,\"e\":1000,\"x\":10,\"y\":20,\"w\":4,\"h\":2,\"sheet\":0,\"sx\":0,\"sy\":0,\"forced\":false},\
             {\"s\":500,\"e\":1500,\"x\":10,\"y\":20,\"w\":4,\"h\":2,\"sheet\":0,\"sx\":0,\"sy\":4,\"forced\":true}]}",
            std::fs::read_to_string(&written[1]).unwrap()
        );
        assert_eq!((8, 6), { let (w, h, _) = decode(&written[0]); (w, h) });
    }
}
