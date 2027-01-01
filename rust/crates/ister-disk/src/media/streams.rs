//! The streams of a media file, as ffprobe reports them.

use ister_core::ffmpeg::Ffmpeg;
use serde_json::Value;
use uuid::Uuid;

use super::crop::CropRect;
use super::tools;

pub const VIDEO: &str = "VIDEO";
pub const AUDIO: &str = "AUDIO";
pub const SUBTITLE: &str = "SUBTITLE";
pub const EXTERNAL_SUBTITLE: &str = "EXTERNAL_SUBTITLE";

/// What `codec_name` and `pix_fmt` hold when ffprobe cannot tell. For `pix_fmt` it also means
/// "this stream was looked at", so that the backfill of the video format does not return.
pub const UNKNOWN: &str = "unknown";

/// The name of the side data ffprobe reports a Dolby Vision configuration under.
pub const DOVI_SIDE_DATA: &str = "DOVI configuration record";

/// The tags a container writes the duration of a stream in.
pub(super) const DURATION_TAGS: [&str; 2] = ["DURATION", "DURATION-eng"];

/// Blu-ray rips carry PGS subtitle streams whose first packet sits well past the default 5 MB
/// probe window; without a wider look ffprobe reports them without codec parameters.
const ARGUMENTS: [&str; 5] = ["-show_streams", "-probesize", "50000000", "-analyzeduration", "20000000"];

/// The subtitle codecs that are text, and so can become an SRT.
const TEXT_SUBTITLE_CODECS: [&str; 6] = ["subrip", "ass", "ssa", "mov_text", "webvtt", "text"];

/// What a video stream is made of.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VideoFormat {
    pub profile: Option<String>,
    pub level: Option<i32>,
    pub pix_fmt: Option<String>,
    pub color_transfer: Option<String>,
    pub color_primaries: Option<String>,
    pub frame_rate: Option<f64>,
    pub dv_profile: Option<i32>,
    pub dv_level: Option<i32>,
    pub dv_compatibility: Option<i32>,
}

/// A stream of a file, ready to become a row.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbedStream {
    /// The id its row gets: the events about the stream name it.
    pub id: Uuid,
    pub stream_index: i32,
    pub codec_name: String,
    pub codec_type: &'static str,
    pub width: i32,
    pub height: i32,
    pub language: Option<String>,
    pub title: Option<String>,
    /// The picture inside the black bars; `None` as long as it was not detected.
    pub crop: Option<CropRect>,
    /// Only a video stream has one.
    pub format: VideoFormat,
}

impl ProbedStream {
    /// Whether this is a text subtitle, which its own event turns into an SRT.
    pub fn is_extractable(&self) -> bool {
        self.codec_type == SUBTITLE && TEXT_SUBTITLE_CODECS.contains(&self.codec_name.to_lowercase().as_str())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckResult {
    pub streams: Vec<ProbedStream>,
    pub has_attached_pic: bool,
    /// The longest duration any stream or duration tag gives; 0 when none says.
    pub duration_in_milliseconds: i64,
}

/// Asks ffprobe for the streams of `input`: a local path, or a URL for a remote or S3 file.
pub async fn check_for_streams(ffmpeg: &Ffmpeg, input: &str) -> anyhow::Result<CheckResult> {
    let document = tools::probe(ffmpeg, &ARGUMENTS, input).await?;
    Ok(read_streams(&document))
}

/// The streams of an ffprobe document. Cover art (an attached picture) is no stream of the
/// film: it is only noted.
pub fn read_streams(document: &Value) -> CheckResult {
    let mut streams = Vec::new();
    let mut durations = Vec::new();
    let mut has_attached_pic = false;
    for stream in document.get("streams").and_then(Value::as_array).into_iter().flatten() {
        collect_durations(stream, &mut durations);
        if is_attached_picture(stream) {
            has_attached_pic = true;
        } else {
            streams.push(to_stream(stream));
        }
    }
    CheckResult { streams, has_attached_pic, duration_in_milliseconds: durations.into_iter().max().unwrap_or(0) }
}

/// A stream's own duration plus the container's per-stream duration tags; the longest one wins.
fn collect_durations(stream: &Value, durations: &mut Vec<i64>) {
    // Single precision on purpose: the same rounding every node gives the same file.
    if let Some(seconds) = tools::text(stream, "duration").and_then(|text| text.trim().parse::<f32>().ok()) {
        durations.push((f64::from(seconds) * 1000.0 + 0.5).floor() as i64);
    }
    durations.extend(tag_durations(stream));
}

/// The durations in the tags of a stream that can be read as a time of day.
pub(super) fn tag_durations(stream: &Value) -> Vec<i64> {
    DURATION_TAGS
        .iter()
        .filter_map(|name| tools::tag(stream, name))
        .filter_map(|value| {
            let milliseconds = tools::milliseconds_of_day(&value);
            if milliseconds.is_none() {
                tracing::debug!("Ignoring the duration tag '{value}': not a time of day");
            }
            milliseconds
        })
        .collect()
}

fn is_attached_picture(stream: &Value) -> bool {
    stream.get("disposition").and_then(|disposition| tools::integer(disposition, "attached_pic")) == Some(1)
}

fn codec_type(stream: &Value) -> &'static str {
    match tools::text(stream, "codec_type").unwrap_or_default().to_uppercase().as_str() {
        "VIDEO" => VIDEO,
        "AUDIO" => AUDIO,
        "SUBTITLE" => SUBTITLE,
        "VIDEO_NOT_PICTURE" => "VIDEO_NOT_PICTURE",
        "DATA" => "DATA",
        "ATTACHMENT" => "ATTACHMENT",
        _ => "UNKNOWN",
    }
}

fn to_stream(stream: &Value) -> ProbedStream {
    let size = |key: &str| tools::integer(stream, key).and_then(|value| i32::try_from(value).ok());
    let (width, height) = match (size("width"), size("height")) {
        (Some(width), Some(height)) => (width, height),
        _ => (0, 0),
    };
    let codec_type = codec_type(stream);
    ProbedStream {
        id: Uuid::new_v4(),
        stream_index: size("index").unwrap_or(0),
        // ffprobe has no name for e.g. the rtp hint tracks in an iTunes m4v or a QuickTime
        // timecode track, and the column is NOT NULL.
        codec_name: tools::text(stream, "codec_name").unwrap_or_else(|| UNKNOWN.to_string()),
        codec_type,
        width,
        height,
        language: tools::tag(stream, "language"),
        title: tools::tag(stream, "title"),
        crop: None,
        format: if codec_type == VIDEO { video_format(stream) } else { VideoFormat::default() },
    }
}

/// What a video stream is made of: what makes it HDR, and what a playlist names its codec by.
pub fn video_format(stream: &Value) -> VideoFormat {
    let number = |object: &Value, key: &str| tools::integer(object, key).map(|value| value as i32);
    let mut format = VideoFormat {
        profile: tools::text(stream, "profile"),
        level: number(stream, "level"),
        pix_fmt: Some(tools::text(stream, "pix_fmt").unwrap_or_else(|| UNKNOWN.to_string())),
        color_transfer: tools::text(stream, "color_transfer"),
        color_primaries: tools::text(stream, "color_primaries"),
        frame_rate: frame_rate(stream),
        ..VideoFormat::default()
    };
    for side_data in stream.get("side_data_list").and_then(Value::as_array).into_iter().flatten() {
        if tools::text(side_data, "side_data_type").as_deref() == Some(DOVI_SIDE_DATA) {
            format.dv_profile = number(side_data, "dv_profile");
            format.dv_level = number(side_data, "dv_level");
            format.dv_compatibility = number(side_data, "dv_bl_signal_compatibility_id");
        }
    }
    format
}

/// Frames per second: the average over the stream, or what the container says it is made at
/// when ffprobe could not count (0/0). `None` when neither is a real rate.
fn frame_rate(stream: &Value) -> Option<f64> {
    ["avg_frame_rate", "r_frame_rate"]
        .iter()
        .filter_map(|key| tools::text(stream, key))
        .filter_map(|rate| rational(&rate))
        .find(|value| *value > 0.0 && value.is_finite())
}

/// `24000/1001` or `25` as a number.
fn rational(text: &str) -> Option<f64> {
    match text.split_once(['/', ':']) {
        Some((numerator, denominator)) => {
            Some(numerator.trim().parse::<f64>().ok()? / denominator.trim().parse::<f64>().ok()?)
        }
        None => text.trim().parse().ok(),
    }
}
