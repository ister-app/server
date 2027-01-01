//! What ffprobe tells about an audio file: its streams, how long it plays, whether a picture is
//! attached, and the tags of the container.

use std::collections::BTreeMap;
use std::process::Stdio;

use ister_core::ffmpeg::Ffmpeg;
use serde_json::Value;

/// The per-stream duration tags Matroska writes ("00:03:00.000000000").
const DURATION_TAGS: [&str; 2] = ["DURATION", "DURATION-eng"];

/// The codec name of a stream ffprobe cannot name; the column does not take null.
const UNKNOWN_CODEC: &str = "unknown";

/// One stream of the file, as its row records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInfo {
    pub index: i32,
    pub codec_name: String,
    /// `AUDIO`, `VIDEO`, `SUBTITLE`, `DATA`, `ATTACHMENT` or `UNKNOWN`.
    pub codec_type: &'static str,
    pub language: Option<String>,
    pub title: Option<String>,
    pub width: i32,
    pub height: i32,
}

/// The tags of the container, by the exact name the file gives them. Formats disagree on the
/// case of a name (`title` in an MP3, `TITLE` in some Vorbis comments), so readers ask for
/// every spelling they accept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioTags(BTreeMap<String, String>);

impl AudioTags {
    pub fn new<K: Into<String>, V: Into<String>>(tags: impl IntoIterator<Item = (K, V)>) -> Self {
        Self(tags.into_iter().map(|(name, value)| (name.into(), value.into())).collect())
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    /// The first of these names the file has a tag for.
    pub fn first(&self, names: &[&str]) -> Option<&str> {
        names.iter().find_map(|name| self.get(name))
    }

    fn of_document(document: &Value) -> Self {
        let tags = document.get("format").and_then(|format| format.get("tags")).and_then(Value::as_object);
        Self::new(
            tags.into_iter()
                .flatten()
                .filter_map(|(name, value)| value.as_str().map(|value| (name.clone(), value.to_owned()))),
        )
    }
}

/// Everything the handler needs from the file itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Analysis {
    /// The streams that get a row: an attached picture is not one of them.
    pub streams: Vec<StreamInfo>,
    /// Whether the file carries a cover as an attached picture.
    pub attached_picture: bool,
    /// The longest duration any stream reports; 0 when none does.
    pub duration_ms: i64,
    /// `None` when the tags were not read.
    pub tags: Option<AudioTags>,
}

impl Analysis {
    /// Reads the document of an `ffprobe -show_streams -show_format` run.
    pub fn of_document(document: &Value) -> Self {
        let mut analysis = Self { tags: Some(AudioTags::of_document(document)), ..Self::default() };
        let streams = document.get("streams").and_then(Value::as_array);
        for stream in streams.into_iter().flatten() {
            analysis.duration_ms = analysis.duration_ms.max(longest_duration(stream));
            if is_attached_picture(stream) {
                analysis.attached_picture = true;
            } else {
                analysis.streams.push(stream_info(stream));
            }
        }
        analysis
    }
}

/// One ffprobe run for the streams and the tags. Never call this inside a database transaction.
pub async fn analyze(ffmpeg: &Ffmpeg, input: &str) -> anyhow::Result<Analysis> {
    // A rip can carry streams whose first packet sits well past the default 5 MB probe window;
    // without a wider look ffprobe reports them without codec parameters.
    let arguments =
        ["-show_streams", "-show_format", "-probesize", "50000000", "-analyzeduration", "20000000"];
    let document = crate::ffprobe::probe(ffmpeg, &arguments, input).await?;
    Ok(Analysis::of_document(&document))
}

/// How long the file plays according to a full decode of it: the slow way, for a file whose
/// streams report no duration. Never call this inside a database transaction.
pub async fn duration_by_decoding(ffmpeg: &Ffmpeg, input: &str) -> anyhow::Result<i64> {
    let output = tokio::process::Command::new(ffmpeg.ffmpeg_path())
        .args(["-nostdin", "-v", "error", "-progress", "pipe:1"])
        .args(ister_node::ffmpeg_input_arguments(input))
        .arg("-i")
        .arg(input)
        .args(["-f", "null", "-"])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("ffmpeg could not decode {}: {}", ister_node::strip_token(input), stderr.trim());
    }
    Ok(last_progress_time_ms(&String::from_utf8_lossy(&output.stdout)))
}

/// The last position ffmpeg's progress report names, in milliseconds; 0 without one.
fn last_progress_time_ms(progress: &str) -> i64 {
    progress
        .lines()
        .filter_map(|line| line.strip_prefix("out_time_us="))
        .filter_map(|micros| micros.trim().parse::<i64>().ok())
        .next_back()
        .map_or(0, |micros| micros.max(0) / 1000)
}

fn stream_info(stream: &Value) -> StreamInfo {
    let dimension = |name: &str| stream.get(name).and_then(Value::as_i64).and_then(|value| i32::try_from(value).ok());
    // A stream has a size only when ffprobe reports both sides of it.
    let (width, height) = match (dimension("width"), dimension("height")) {
        (Some(width), Some(height)) => (width, height),
        _ => (0, 0),
    };
    StreamInfo {
        index: dimension("index").unwrap_or(0),
        codec_name: stream.get("codec_name").and_then(Value::as_str).unwrap_or(UNKNOWN_CODEC).to_owned(),
        codec_type: codec_type(stream.get("codec_type").and_then(Value::as_str).unwrap_or_default()),
        language: stream_tag(stream, "language").map(str::to_owned),
        title: stream_tag(stream, "title").map(str::to_owned),
        width,
        height,
    }
}

fn codec_type(name: &str) -> &'static str {
    match name.to_ascii_uppercase().as_str() {
        "VIDEO" => "VIDEO",
        "AUDIO" => "AUDIO",
        "SUBTITLE" => "SUBTITLE",
        "VIDEO_NOT_PICTURE" => "VIDEO_NOT_PICTURE",
        "DATA" => "DATA",
        "ATTACHMENT" => "ATTACHMENT",
        _ => "UNKNOWN",
    }
}

fn stream_tag<'a>(stream: &'a Value, name: &str) -> Option<&'a str> {
    stream.get("tags")?.get(name)?.as_str()
}

fn is_attached_picture(stream: &Value) -> bool {
    stream.get("disposition").and_then(|disposition| disposition.get("attached_pic")).and_then(Value::as_i64) == Some(1)
}

/// A stream's own duration and the container's per-stream duration tags: the longest one.
fn longest_duration(stream: &Value) -> i64 {
    // Single precision on purpose: the stored milliseconds are those of a float of seconds.
    let own = stream
        .get("duration")
        .and_then(Value::as_str)
        .and_then(|seconds| seconds.parse::<f32>().ok())
        .map(|seconds| (f64::from(seconds) * 1000.0).round() as i64);
    let tagged = DURATION_TAGS.iter().filter_map(|tag| stream_tag(stream, tag)).filter_map(time_of_day_ms);
    own.into_iter().chain(tagged).max().unwrap_or(0)
}

/// "HH:MM:SS.fraction" as milliseconds, the fraction cut off below the millisecond. `None` for
/// anything else, and for a time of a day or more.
fn time_of_day_ms(text: &str) -> Option<i64> {
    let mut parts = text.split(':');
    let (hours, minutes, seconds) = (parts.next()?, parts.next()?, parts.next().unwrap_or("00"));
    if parts.next().is_some() {
        return None;
    }
    let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    let number = |digits: &str, below: i64| {
        let valid = digits.len() == 2 && digits.bytes().all(|b| b.is_ascii_digit());
        valid.then(|| digits.parse::<i64>().ok()).flatten().filter(|value| *value < below)
    };
    if fraction.len() > 9 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let millis = format!("{fraction:0<3}")[..3].parse::<i64>().ok()?;
    Some(((number(hours, 24)? * 60 + number(minutes, 60)?) * 60 + number(whole, 60)?) * 1000 + millis)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_longest_duration_wins_and_an_attached_picture_is_not_a_stream() {
        let document = json!({
            "streams": [
                {"index": 0, "codec_name": "flac", "codec_type": "audio", "duration": "180.000000",
                 "tags": {"language": "eng", "title": "Main", "DURATION": "00:03:01.500000000"},
                 "disposition": {"attached_pic": 0}},
                {"index": 1, "codec_name": "mjpeg", "codec_type": "video", "width": 600, "height": 600,
                 "disposition": {"attached_pic": 1}},
                {"index": 2, "codec_type": "data"},
                {"index": 3, "codec_name": "png", "codec_type": "video", "width": 10},
                {"index": 4, "codec_name": "x", "codec_type": "nonsense"}
            ],
            "format": {"tags": {"TITLE": "Song", "track": "3/12"}}
        });
        let analysis = Analysis::of_document(&document);
        assert!(analysis.attached_picture);
        assert_eq!(analysis.duration_ms, 181_500);
        assert_eq!(analysis.streams.len(), 4);
        assert_eq!(
            analysis.streams[0],
            StreamInfo {
                index: 0,
                codec_name: "flac".into(),
                codec_type: "AUDIO",
                language: Some("eng".into()),
                title: Some("Main".into()),
                width: 0,
                height: 0,
            }
        );
        assert_eq!((analysis.streams[1].codec_name.as_str(), analysis.streams[1].codec_type), ("unknown", "DATA"));
        assert_eq!((analysis.streams[2].width, analysis.streams[2].height), (0, 0));
        assert_eq!(analysis.streams[3].codec_type, "UNKNOWN");
        let tags = analysis.tags.unwrap();
        assert_eq!(tags.get("TITLE"), Some("Song"));
        assert_eq!(tags.get("title"), None);
        assert_eq!(tags.first(&["title", "TITLE"]), Some("Song"));
    }

    #[test]
    fn a_file_without_durations_reports_zero() {
        let analysis = Analysis::of_document(&json!({"streams": [{"index": 0, "codec_type": "audio"}]}));
        assert_eq!(analysis.duration_ms, 0);
        assert!(!analysis.attached_picture);
        assert_eq!(analysis.tags, Some(AudioTags::default()));
    }

    #[test]
    fn duration_tags_are_times_of_day() {
        assert_eq!(time_of_day_ms("00:03:00.000000000"), Some(180_000));
        assert_eq!(time_of_day_ms("01:00:00.1239"), Some(3_600_123));
        assert_eq!(time_of_day_ms("00:00:01"), Some(1_000));
        assert_eq!(time_of_day_ms("00:01"), Some(60_000));
        assert_eq!(time_of_day_ms("25:00:00"), None);
        assert_eq!(time_of_day_ms("soon"), None);
    }

    #[test]
    fn the_last_progress_line_is_the_duration() {
        assert_eq!(last_progress_time_ms("out_time_us=500000\nprogress=continue\nout_time_us=1000000\nprogress=end\n"), 1000);
        assert_eq!(last_progress_time_ms("out_time_us=N/A\n"), 0);
        assert_eq!(last_progress_time_ms(""), 0);
    }
}
