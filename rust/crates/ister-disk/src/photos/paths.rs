//! The path grammar of a PHOTO library, string-based so it works for local paths and `s3://`
//! uris alike. There is hardly any: every folder is scanned, the first folder level is the
//! photo root that decides ownership (`albums/<name>` counts as one level), and what a file is
//! follows from its extension.

use std::sync::LazyLock;

use chrono::{NaiveDate, NaiveDateTime};
use regex::Regex;

use crate::text;
use crate::types::PhotoKind;

/// Top-level folder that holds one sub-folder per album with uploads of its own.
pub const ALBUMS_FOLDER: &str = "albums";

const JPEG: &str = "image/jpeg";

const IMAGE_TYPES: [(&str, &str); 19] = [
    ("jpg", JPEG),
    ("jpeg", JPEG),
    ("jpe", JPEG),
    ("png", "image/png"),
    ("webp", "image/webp"),
    ("gif", "image/gif"),
    ("heic", "image/heic"),
    ("heif", "image/heif"),
    ("avif", "image/avif"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
    ("dng", "image/x-adobe-dng"),
    ("cr2", "image/x-canon-cr2"),
    ("cr3", "image/x-canon-cr3"),
    ("nef", "image/x-nikon-nef"),
    ("arw", "image/x-sony-arw"),
    ("raf", "image/x-fuji-raf"),
    ("orf", "image/x-olympus-orf"),
    ("rw2", "image/x-panasonic-rw2"),
];

const VIDEO_TYPES: [(&str, &str); 8] = [
    ("mov", "video/quicktime"),
    ("mp4", "video/mp4"),
    ("m4v", "video/x-m4v"),
    ("mkv", "video/x-matroska"),
    ("webm", "video/webm"),
    ("avi", "video/x-msvideo"),
    ("3gp", "video/3gpp"),
    ("mts", "video/mp2t"),
];

/// What a browser (and Flutter) decodes itself; everything else is only shown through a derived JPEG.
const WEB_IMAGE_TYPES: [&str; 6] = ["jpg", "jpeg", "jpe", "png", "webp", "gif"];

// Year (19xx/20xx), month, day, each optionally separated. That no digit comes directly before
// it (and for a date alone: none after) is checked in `find_date`.
static DATE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"((?:19|20)[0-9]{2})[-_.]?([01][0-9])[-_.]?([0-3][0-9])"));
// 20240501_120000, IMG_20240501_120000, PXL_20240501_120000123, 2024-05-01 12.00.00,
// 2024-05-01_12-00-00: a date directly followed by a time.
static TIME: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[-_. T]?([0-2][0-9])[-_.:]?([0-5][0-9])[-_.:]?([0-5][0-9])"));
static UNSAFE_NAME_CHARACTERS: LazyLock<Regex> = LazyLock::new(|| pattern(r#"[\\/:*?"<>|\x00-\x1F\x7F]"#));
static BLANKS: LazyLock<Regex> = LazyLock::new(|| pattern(&format!("{}+", text::WS)));

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("the photo path patterns are constants and compile")
}

/// The lowercase extension of the file a path names; "" without one (a leading dot is none).
pub fn extension_of(path: &str) -> String {
    let name_start = path.rfind('/').map_or(0, |slash| slash + 1);
    match path.rfind('.') {
        Some(dot) if dot > name_start => path[dot + 1..].to_lowercase(),
        _ => String::new(),
    }
}

/// IMAGE or VIDEO by extension; `None` for anything that is not a photo library file.
pub fn kind_of(path: &str) -> Option<PhotoKind> {
    if file_name_of(path).starts_with('.') {
        return None;
    }
    let extension = extension_of(path);
    if IMAGE_TYPES.iter().any(|(ext, _)| *ext == extension) {
        Some(PhotoKind::Image)
    } else if VIDEO_TYPES.iter().any(|(ext, _)| *ext == extension) {
        Some(PhotoKind::Video)
    } else {
        None
    }
}

pub fn mime_type_of(path: &str) -> &'static str {
    let extension = extension_of(path);
    IMAGE_TYPES
        .iter()
        .chain(VIDEO_TYPES.iter())
        .find(|(ext, _)| *ext == extension)
        .map_or("application/octet-stream", |(_, mime)| mime)
}

pub fn browser_decodable(path: &str) -> bool {
    WEB_IMAGE_TYPES.contains(&extension_of(path).as_str())
}

pub fn file_name_of(path: &str) -> &str {
    path.rfind('/').map_or(path, |slash| &path[slash + 1..])
}

/// `path` relative to the directory root, without a leading slash.
pub fn relative<'a>(directory_root: &str, path: &'a str) -> &'a str {
    let rest = path.strip_prefix(directory_root);
    let rest = if directory_root.ends_with('/') { rest } else { rest.and_then(|r| r.strip_prefix('/')) };
    rest.unwrap_or(path)
}

/// The folder of a relative file path (`anna/2024/a.jpg` → `anna/2024`); "" at the root.
pub fn folder_of(relative_path: &str) -> &str {
    relative_path.rfind('/').map_or("", |slash| &relative_path[..slash])
}

/// The photo root a relative file path belongs to: its first folder, `albums/<name>` for a file
/// below the albums folder, and "" for a file loose in the directory root (or loose in `albums/`).
pub fn root_name_of(relative_path: &str) -> String {
    let segments = text::split_dropping_trailing_empty(relative_path, "/");
    if segments.len() < 2 {
        return String::new();
    }
    if segments[0] == ALBUMS_FOLDER {
        return if segments.len() < 3 { String::new() } else { format!("{ALBUMS_FOLDER}/{}", segments[1]) };
    }
    segments[0].to_owned()
}

/// File name without extension, lower-cased: what the still and the clip of a live photo share.
pub fn base_name_of(path: &str) -> String {
    let name = file_name_of(path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[..dot].to_lowercase(),
        _ => name.to_lowercase(),
    }
}

/// A name that is safe as one folder or file name on every filesystem the library may live on:
/// no separators, no control characters, no leading dot (hidden, and skipped by the scan), no
/// trailing dot or space (Windows shares).
pub fn safe_name(name: Option<&str>, fallback: &str) -> String {
    let Some(name) = name else {
        return fallback.to_owned();
    };
    let spaced = UNSAFE_NAME_CHARACTERS.replace_all(name, " ");
    let collapsed = BLANKS.replace_all(&spaced, " ");
    let mut cleaned = text::strip(&collapsed);
    while let Some(rest) = cleaned.strip_prefix('.') {
        cleaned = text::strip(rest);
    }
    while let Some(rest) = cleaned.strip_suffix('.') {
        cleaned = text::strip(rest);
    }
    if cleaned.chars().count() > 120 {
        let end = cleaned.char_indices().nth(120).map_or(cleaned.len(), |(index, _)| index);
        cleaned = text::strip(&cleaned[..end]);
    }
    if cleaned.is_empty() { fallback.to_owned() } else { cleaned.to_owned() }
}

struct DateMatch {
    start: usize,
    end: usize,
    year: i32,
    month: u32,
    day: u32,
}

/// The first date at or after `from` that no digit precedes, and for `alone` none follows.
fn find_date(name: &str, from: usize, alone: bool) -> Option<DateMatch> {
    let mut from = from;
    while from <= name.len() {
        let captures = DATE.captures_at(name, from)?;
        let whole = captures.get(0)?;
        let digit_before = name.as_bytes()[..whole.start()].last().is_some_and(u8::is_ascii_digit);
        let digit_after = alone && name.as_bytes()[whole.end()..].first().is_some_and(u8::is_ascii_digit);
        if !digit_before && !digit_after {
            return Some(DateMatch {
                start: whole.start(),
                end: whole.end(),
                year: captures[1].parse().ok()?,
                month: captures[2].parse().ok()?,
                day: captures[3].parse().ok()?,
            });
        }
        // A date starts with an ASCII digit, so the next position is a character boundary.
        from = whole.start() + 1;
    }
    None
}

/// The date a camera or messenger wrote into the file name, when there is one.
pub fn taken_at_from_file_name(path: &str) -> Option<NaiveDateTime> {
    let name = file_name_of(path);
    // The first date that has a time behind it, from any start position.
    let mut from = 0;
    while let Some(date) = find_date(name, from, false) {
        if let Some(time) = TIME.captures(&name[date.end..]) {
            let parsed = date_time(&date, time[1].parse().ok(), time[2].parse().ok(), time[3].parse().ok());
            if parsed.is_some() {
                return parsed;
            }
            break;
        }
        from = date.start + 1;
    }
    // A date alone is noon.
    find_date(name, 0, true).and_then(|date| date_time(&date, Some(12), Some(0), Some(0)))
}

fn date_time(date: &DateMatch, hour: Option<u32>, minute: Option<u32>, second: Option<u32>) -> Option<NaiveDateTime> {
    NaiveDate::from_ymd_opt(date.year, date.month, date.day)?.and_hms_opt(hour?, minute?, second?)
}
