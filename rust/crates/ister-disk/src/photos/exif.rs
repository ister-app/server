//! What exiftool says about a photo or video, read from its JSON output (`-j -n`: numeric
//! values, signed decimal coordinates, seconds, orientation as a number).

use std::sync::LazyLock;

use chrono::{NaiveDate, NaiveDateTime};
use regex::Regex;
use serde_json::Value;

use crate::text;

/// The arguments exiftool is run with, in front of the file name. The parser below reads
/// exactly the tags asked for here.
pub const EXIFTOOL_ARGUMENTS: [&str; 34] = [
    "-j",
    "-n",
    "-q",
    "-api",
    "QuickTimeUTC=1",
    "-api",
    "LargeFileSupport=1",
    "-DateTimeOriginal",
    "-CreationDate",
    "-CreateDate",
    "-MediaCreateDate",
    "-OffsetTimeOriginal",
    "-OffsetTime",
    "-ImageWidth",
    "-ImageHeight",
    "-Orientation",
    "-Rotation",
    "-Make",
    "-Model",
    "-LensModel",
    "-FNumber",
    "-ExposureTime",
    "-ISO",
    "-FocalLength",
    "-GPSLatitude",
    "-GPSLongitude",
    "-GPSAltitude",
    "-Duration",
    "-ContentIdentifier",
    "-MotionPhoto",
    "-MicroVideo",
    "-MicroVideoOffset",
    "-DirectoryItemSemantic",
    "-DirectoryItemLength",
];

// "2024:05:01 12:00:00"; what may follow it (".123", "+02:00" / "Z") is read by `offset_after`
static DATE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^([0-9]{4}):([0-9]{2}):([0-9]{2}) ([0-9]{2}):([0-9]{2}):([0-9]{2})")
});
static OFFSET: LazyLock<Regex> = LazyLock::new(|| pattern(r"^([+-])([0-9]{2}):?([0-9]{2})$"));
static OFFSET_OR_UTC: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(?:Z|[+-][0-9]{2}:?[0-9]{2})"));

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("the exiftool patterns are constants and compile")
}

/// What a photo or video says about itself. Every field is optional: a screenshot has no
/// camera, a scan has no date, and a file exiftool cannot read yields the default.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PhotoMetadata {
    /// Local wall-clock time of the shot.
    pub taken_at: Option<NaiveDateTime>,
    /// UTC offset of `taken_at`, when the file records one.
    pub offset_minutes: Option<i32>,
    /// Pixel width as displayed (orientation applied).
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub duration_ms: Option<i64>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub f_number: Option<f64>,
    pub exposure_time: Option<String>,
    pub iso: Option<i32>,
    pub focal_length: Option<f64>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub altitude: Option<f64>,
    /// Google motion photo: length of the mp4 embedded at the end of the file.
    pub motion_length: Option<i64>,
    /// Apple live photo: the id the still and its clip share.
    pub content_identifier: Option<String>,
}

/// A date with the offset written behind it, when there is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken {
    pub local: NaiveDateTime,
    pub offset_minutes: Option<i32>,
}

/// Reads exiftool's JSON; output that is not what exiftool writes yields the empty metadata.
pub fn parse(json: &str) -> PhotoMetadata {
    let root: Value = match serde_json::from_str(json) {
        Ok(root) => root,
        Err(e) => {
            tracing::debug!("Unreadable exiftool output: {e}");
            return PhotoMetadata::default();
        }
    };
    let Some(tags) = root.as_array().and_then(|files| files.first()) else {
        return PhotoMetadata::default();
    };

    // CreationDate (Apple, with the real offset) beats the UTC-based QuickTime dates.
    let taken = ["DateTimeOriginal", "CreationDate", "CreateDate", "MediaCreateDate"]
        .iter()
        .find_map(|name| parse_date(text_of(tags, name).as_deref()));
    let offset = taken
        .as_ref()
        .and_then(|t| t.offset_minutes)
        .or_else(|| parse_offset(text_of(tags, "OffsetTimeOriginal").as_deref()))
        .or_else(|| parse_offset(text_of(tags, "OffsetTime").as_deref()));

    let mut width = integer(tags, "ImageWidth");
    let mut height = integer(tags, "ImageHeight");
    let orientation = integer(tags, "Orientation");
    let rotation = integer(tags, "Rotation");
    let sideways = orientation.is_some_and(|o| (5..=8).contains(&o))
        || rotation.is_some_and(|r| r.unsigned_abs() % 180 == 90);
    if sideways && width.is_some() && height.is_some() {
        std::mem::swap(&mut width, &mut height);
    }

    let (latitude, longitude) = match (number(tags, "GPSLatitude"), number(tags, "GPSLongitude")) {
        (Some(latitude), Some(longitude)) if valid_coordinates(latitude, longitude) => (Some(latitude), Some(longitude)),
        _ => (None, None),
    };
    PhotoMetadata {
        taken_at: taken.map(|t| t.local),
        offset_minutes: offset,
        width,
        height,
        duration_ms: number(tags, "Duration").map(|seconds| round(seconds * 1000.0)),
        make: trimmed(tags, "Make", 128),
        model: trimmed(tags, "Model", 128),
        lens: trimmed(tags, "LensModel", 255),
        f_number: number(tags, "FNumber"),
        exposure_time: exposure(number(tags, "ExposureTime")),
        iso: integer(tags, "ISO"),
        focal_length: number(tags, "FocalLength"),
        latitude,
        longitude,
        altitude: number(tags, "GPSAltitude"),
        motion_length: motion_length(tags),
        content_identifier: trimmed(tags, "ContentIdentifier", 64),
    }
}

pub fn parse_date(value: Option<&str>) -> Option<Taken> {
    let text = text::strip(value?);
    let captures = DATE.captures(text)?;
    let field = |index: usize| captures[index].parse::<u32>().ok();
    let year: i32 = captures[1].parse().ok()?;
    if year < 1900 {
        return None; // "0000:00:00 00:00:00": a camera whose clock was never set
    }
    let local = NaiveDate::from_ymd_opt(year, field(2)?, field(3)?)?.and_hms_opt(field(4)?, field(5)?, field(6)?)?;
    Some(Taken { local, offset_minutes: offset_after(text, captures.get(0)?.end()) })
}

/// The UTC offset behind a date: after optional fractional seconds and blanks, or `None`.
fn offset_after(text: &str, from: usize) -> Option<i32> {
    let mut rest = &text[from..];
    if let Some(fraction) = rest.strip_prefix('.')
        && fraction.starts_with(is_digit)
    {
        rest = fraction.trim_start_matches(is_digit);
    }
    let rest = rest.trim_start_matches(text::is_whitespace);
    parse_offset(OFFSET_OR_UTC.find(rest).map(|m| m.as_str()))
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit() || (!c.is_ascii() && c.is_numeric())
}

pub fn parse_offset(value: Option<&str>) -> Option<i32> {
    let v = text::strip(value?);
    if v.is_empty() {
        return None;
    }
    if v == "Z" {
        return Some(0);
    }
    let captures = OFFSET.captures(v)?;
    let minutes = captures[2].parse::<i32>().ok()? * 60 + captures[3].parse::<i32>().ok()?;
    Some(if &captures[1] == "-" { -minutes } else { minutes })
}

/// The embedded clip of a Google motion photo sits at the end of the file. Older phones say how
/// far from the end it starts (MicroVideoOffset); newer ones list the file's parts in an XMP
/// container directory, where the length of the "MotionPhoto" item is the same number.
fn motion_length(tags: &Value) -> Option<i64> {
    if let Some(micro_offset) = number(tags, "MicroVideoOffset")
        && micro_offset > 0.0
    {
        return Some(micro_offset as i64);
    }
    let semantics = tags.get("DirectoryItemSemantic")?.as_array()?;
    let lengths = tags.get("DirectoryItemLength")?.as_array()?;
    semantics.iter().zip(lengths).find_map(|(semantic, length)| {
        let is_motion_photo = scalar_text(semantic).is_some_and(|s| s.eq_ignore_ascii_case("MotionPhoto"));
        let length = as_long(length);
        (is_motion_photo && length > 0).then_some(length)
    })
}

fn as_long(node: &Value) -> i64 {
    match node {
        Value::Number(n) => n.as_i64().unwrap_or_else(|| n.as_f64().map_or(0, |f| f as i64)),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn valid_coordinates(latitude: f64, longitude: f64) -> bool {
    // 0,0 is what a GPS without a fix writes; nobody photographs the Gulf of Guinea.
    latitude.abs() <= 90.0 && longitude.abs() <= 180.0 && !(latitude == 0.0 && longitude == 0.0)
}

/// 0.005 → "1/200", 2.5 → "2.5".
pub fn exposure(seconds: Option<f64>) -> Option<String> {
    let seconds = seconds.filter(|s| *s > 0.0)?;
    if seconds >= 0.4 {
        return Some(if seconds == seconds.round_ties_even() {
            format!("{}", seconds as i64)
        } else {
            one_decimal_half_up(seconds)
        });
    }
    Some(format!("1/{}", round(1.0 / seconds)))
}

/// One decimal, rounded half up on the shortest decimal form of the number: 1.25 → "1.3",
/// 1.15 → "1.2".
fn one_decimal_half_up(value: f64) -> String {
    let shortest = format!("{value}");
    let Some((whole, fraction)) = shortest.split_once('.') else {
        return format!("{shortest}.0");
    };
    let digits = fraction.as_bytes();
    if !whole.bytes().all(|b| b.is_ascii_digit()) || !digits.iter().all(u8::is_ascii_digit) {
        // not a plain decimal (an exponent): no exposure time is that long
        return format!("{value:.1}");
    }
    let mut tenths = u64::from(digits[0] - b'0');
    let mut whole: u64 = whole.parse().unwrap_or(0);
    if digits.get(1).is_some_and(|d| *d >= b'5') {
        tenths += 1;
        if tenths == 10 {
            tenths = 0;
            whole += 1;
        }
    }
    format!("{whole}.{tenths}")
}

/// The nearest whole number, halves up.
fn round(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

/// A scalar as text: a string as it is, a number or boolean as it is written.
fn scalar_text(node: &Value) -> Option<String> {
    match node {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn text_of(tags: &Value, name: &str) -> Option<String> {
    scalar_text(tags.get(name)?).filter(|value| !text::is_blank(value))
}

fn trimmed(tags: &Value, name: &str, max: usize) -> Option<String> {
    let value = text_of(tags, name)?;
    Some(text::strip(&value).chars().take(max).collect())
}

fn number(tags: &Value, name: &str) -> Option<f64> {
    match tags.get(name)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => text::parse_double(text::strip(s)),
        _ => None,
    }
}

fn integer(tags: &Value, name: &str) -> Option<i32> {
    number(tags, name).map(|value| round(value) as i32)
}
