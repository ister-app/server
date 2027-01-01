//! Text subtitles: reading SRT, writing the WebVTT segments of a subtitle playlist, and getting
//! a subtitle stream out of a media file with FFmpeg.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock};

use ister_core::ffmpeg::Ffmpeg;
use ister_node::ffmpeg_input_arguments;
use regex::Regex;
use tracing::debug;
use uuid::Uuid;

use crate::playback_subtitles::SUBTITLE_GENERATION;
use crate::{SegmentGrid, Stream, StreamCodecType};

/// What the MPEG-TS muxer puts in front of the first packet (133 200 ticks at 90 000 Hz,
/// 1480 ms); baked into subtitle timestamps for both VTT and SRT so they share the clock of
/// the video segments.
pub const SUBTITLE_OFFSET_MS: i64 = 133_200 * 1000 / 90_000;

/// A cue longer than this has a bogus end time. FFmpeg extracts subtitle streams without
/// per-event durations (EIA-608 closed captions are the common case) as SRT cues ending
/// exactly 655,350 ms (0xFFFF x 10 ms) after their start. Such a cue stays on screen for
/// eleven minutes.
pub const MAX_CUE_DURATION_MS: i64 = 30_000;

/// Display duration for a sanitized cue. Also the cap when the next cue is far away: without
/// it a broken cue before a long dialogue pause lingers on screen for the whole gap.
pub const DEFAULT_CUE_DURATION_MS: i64 = 6_000;

#[derive(Debug, thiserror::Error)]
pub enum SubtitleError {
    #[error(transparent)]
    Io(#[from] io::Error),
    /// FFmpeg could not be started, or ended with something other than success.
    #[error("ffmpeg {0}")]
    Ffmpeg(String),
    /// An external subtitle was asked for without the SRT the caller has to find for it.
    #[error("No readable SRT was given for external subtitle stream {0}")]
    NoExternalSrt(Uuid),
}

/// One cue of an SRT file, in milliseconds from the start of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrtCue {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

impl SrtCue {
    pub fn new(start_ms: i64, end_ms: i64, text: impl Into<String>) -> Self {
        Self { start_ms, end_ms, text: text.into() }
    }
}

/// All subtitle work on text: SRT parsing, WebVTT segment generation and the extraction of
/// subtitle streams inside a media file.
#[derive(Debug, Clone)]
pub struct HlsSubtitleService {
    ffmpeg: Arc<Ffmpeg>,
}

impl HlsSubtitleService {
    pub fn new(ffmpeg: Arc<Ffmpeg>) -> Self {
        Self { ffmpeg }
    }

    /// Whether the cached segment set of this subtitle was written by the current
    /// [`SUBTITLE_GENERATION`]; false when there is none.
    pub fn is_generation_current(&self, cache_dir: &Path, subtitle_id: Uuid) -> bool {
        match std::fs::read_to_string(generation_marker(cache_dir, subtitle_id)) {
            Ok(written) => jvm_trim(&written) == SUBTITLE_GENERATION.to_string(),
            Err(_) => false,
        }
    }

    /// Writes all WebVTT segment files of the stream into `cache_dir`, as
    /// `seg_sub_{subtitleId}_{%05d}.vtt`, and the generation marker after them.
    ///
    /// `external_srt_path` is the readable SRT of an external subtitle on this node: the row's
    /// own path is only good on the node that owns the file. A stream inside the file is
    /// extracted from `media_file_path` first.
    ///
    /// The grid comes from the caller so the segments land on exactly the boundaries the
    /// subtitle playlist advertises; probing separately here is how the two drift apart.
    pub async fn generate_subtitle_segments(
        &self,
        stream: &Stream,
        media_file_path: &str,
        external_srt_path: Option<&Path>,
        media_file_id: Uuid,
        cache_dir: &Path,
        grid: &SegmentGrid,
    ) -> Result<(), SubtitleError> {
        let srt_path = if stream.codec_type == StreamCodecType::ExternalSubtitle {
            external_srt_path.ok_or(SubtitleError::NoExternalSrt(stream.id))?.to_path_buf()
        } else {
            self.extract_embedded_subtitle_to_srt(stream, media_file_path, cache_dir).await?
        };

        debug!("Generating subtitle segments from SRT: mediaFileId={media_file_id} subtitleId={}", stream.id);
        let cues = parse_srt(&srt_path)?;
        write_vtt_segments(&cues, &grid.starts, grid.end, cache_dir, stream.id)?;
        std::fs::write(generation_marker(cache_dir, stream.id), SUBTITLE_GENERATION.to_string())?;
        Ok(())
    }

    /// Extracts a subtitle stream inside the file to one SRT file in `cache_dir`
    /// (`sub_{streamId}.srt`) and answers its path. A file that is already there is answered
    /// without running FFmpeg.
    pub async fn extract_embedded_subtitle_to_srt(
        &self,
        stream: &Stream,
        media_file_path: &str,
        cache_dir: &Path,
    ) -> Result<PathBuf, SubtitleError> {
        let srt_file = cache_dir.join(format!("sub_{}.srt", stream.id));
        if srt_file.exists() {
            return Ok(srt_file);
        }
        std::fs::create_dir_all(cache_dir)?;
        debug!("Extracting embedded subtitle to SRT: streamIndex={}", stream.stream_index);
        run_ffmpeg(&self.ffmpeg, extract_arguments(media_file_path, stream.stream_index, &srt_file)).await?;
        Ok(srt_file)
    }

    /// Writes an SRT file with all timestamps shifted by [`SUBTITLE_OFFSET_MS`] and the cues
    /// numbered from 1. Does nothing when the output file already exists.
    pub fn write_srt_with_offset(&self, source_srt_path: &Path, output_path: &Path) -> Result<(), SubtitleError> {
        if output_path.exists() {
            return Ok(());
        }
        let mut srt = String::new();
        for (i, cue) in parse_srt(source_srt_path)?.iter().enumerate() {
            srt.push_str(&format!(
                "{}\n{} --> {}\n{}\n\n",
                i + 1,
                format_time(cue.start_ms + SUBTITLE_OFFSET_MS, ','),
                format_time(cue.end_ms + SUBTITLE_OFFSET_MS, ','),
                cue.text
            ));
        }
        std::fs::write(output_path, srt)?;
        Ok(())
    }
}

/// The FFmpeg arguments that write stream `stream_index` of `input` as SRT to `srt_file`.
pub fn extract_arguments(input: &str, stream_index: i32, srt_file: &Path) -> Vec<String> {
    let mut arguments = ffmpeg_arguments_up_to_the_outputs(input);
    arguments.extend(["-map".to_string(), format!("0:{stream_index}"), "-c:s".to_string(), "srt".to_string()]);
    arguments.push(srt_file.to_string_lossy().into_owned());
    arguments
}

/// The head of an FFmpeg command line that reads one input, says nothing but errors and may
/// overwrite its outputs. For a URL the input gets the reconnect options of
/// [`ffmpeg_input_arguments`].
pub(crate) fn ffmpeg_arguments_up_to_the_outputs(input: &str) -> Vec<String> {
    let mut arguments = vec!["-loglevel".to_string(), "level+error".to_string()];
    arguments.extend(ffmpeg_input_arguments(input).into_iter().map(str::to_string));
    arguments.extend(["-i".to_string(), input.to_string(), "-y".to_string()]);
    arguments
}

/// Runs FFmpeg to its end; anything but exit code 0 is an error carrying what it wrote to
/// stderr. A run whose caller goes away is killed.
pub(crate) async fn run_ffmpeg(ffmpeg: &Ffmpeg, arguments: Vec<String>) -> Result<(), SubtitleError> {
    let output = ffmpeg
        .ffmpeg()
        .args(&arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| SubtitleError::Ffmpeg(format!("could not be started: {e}")))?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(SubtitleError::Ffmpeg(format!("ended with {}: {}", output.status, said.trim())))
}

/// The marker recording the generation the cached segment set was written by.
fn generation_marker(cache_dir: &Path, subtitle_id: Uuid) -> PathBuf {
    cache_dir.join(format!("seg_sub_{subtitle_id}.gen"))
}

/// Without the characters up to and including the space at both ends. Narrower than
/// [`str::trim`], which also takes a no-break space or a byte order mark away.
fn jvm_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c <= ' ')
}

/// Reads an SRT file into cues. Tolerates Windows line endings and missing cue numbers.
fn parse_srt(srt_path: &Path) -> io::Result<Vec<SrtCue>> {
    let text = std::fs::read_to_string(srt_path)?.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    let mut cues = Vec::new();

    let mut i = 0;
    while i < lines.len() {
        let line = jvm_trim(lines[i]);
        i += 1;
        if line.is_empty() || is_cue_number(line) || !line.contains("-->") {
            continue;
        }
        i = parse_srt_cue(line, &lines, i, &mut cues);
    }
    Ok(sanitize_cue_durations(&cues))
}

/// An SRT cue number: a line holding nothing but digits.
fn is_cue_number(line: &str) -> bool {
    !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit())
}

/// Reads one cue whose timestamp line is already read; `i` is the line after it. Answers the
/// line to go on with: for an unreadable timestamp line that is `i` itself, so its text lines
/// are looked at as any other line.
fn parse_srt_cue(timestamp_line: &str, lines: &[&str], mut i: usize, cues: &mut Vec<SrtCue>) -> usize {
    let Some((start_ms, end_ms)) = parse_srt_timestamp_line(timestamp_line) else {
        return i;
    };
    let mut text = String::new();
    while i < lines.len() && !jvm_trim(lines[i]).is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(lines[i]);
        i += 1;
    }
    let cleaned = clean_cue_text(&text);
    if !cleaned.is_empty() {
        cues.push(SrtCue { start_ms, end_ms, text: cleaned });
    }
    i
}

/// Clamps absurdly long cues (see [`MAX_CUE_DURATION_MS`]) to the start of the next cue, the
/// natural display window for caption streams whose source carried no durations, or to a
/// short default for the last cue and for a next cue that is far away.
pub fn sanitize_cue_durations(cues: &[SrtCue]) -> Vec<SrtCue> {
    let mut result = Vec::with_capacity(cues.len());
    for (i, cue) in cues.iter().enumerate() {
        let mut cue = cue.clone();
        if cue.end_ms - cue.start_ms > MAX_CUE_DURATION_MS {
            let default_end = cue.start_ms + DEFAULT_CUE_DURATION_MS;
            let clamped = match cues.get(i + 1) {
                Some(next) if next.start_ms > cue.start_ms => next.start_ms.min(default_end),
                _ => default_end,
            };
            cue.end_ms = cue.end_ms.min(clamped);
        }
        result.push(cue);
    }
    result
}

// Letters are matched in ASCII only: under Unicode case folding "ſ" would pass for the "s" of
// "Monospace".
static FONT_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"</?(?i-u:font)[^>]*>").expect("the pattern is a constant and valid"));
static MONOSPACE_FONT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<(?i-u:font)[^>]*(?i-u:face)="(?i-u:Monospace)""#).expect("the pattern is a constant and valid")
});
/// An ASS override block: `{\an8}`, `{\pos(10,20)\b1}`.
static ASS_OVERRIDE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\\[^}]*\}").expect("the pattern is a constant and valid"));

/// Removes what FFmpeg's ASS-to-SRT conversion leaves behind and no player renders. EIA-608
/// closed captions (every iTunes purchase carries them) are the worst case: each cue arrives
/// as `<font face="Monospace">{\an7}TEXT\h\h\hMORE</font>`, a font wrapper, the caption
/// grid's top-left anchor, and `\h` hard spaces that pad a line to its column. A browser
/// printed all of it literally.
///
/// The `{\an7}` goes only for such a caption cue: the grid position is meaningless once the
/// padding is gone, while a real `{\an8}` in a subtitle file ("sign at the top") is something
/// mpv honours. WebVTT has no such syntax, so the segments are written without what is left.
pub fn clean_cue_text(text: &str) -> String {
    let closed_caption = MONOSPACE_FONT.is_match(text);
    let mut cleaned = FONT_TAG.replace_all(text, "").into_owned();
    if closed_caption {
        cleaned = ASS_OVERRIDE.replace_all(&cleaned, "").into_owned();
    }
    let cleaned = cleaned.replace("\\h", " ").replace("\\N", "\n");
    without_spaces_around_lines(&cleaned)
}

/// Each line without the spaces and no-break spaces at its start and end. A line ends at any
/// of the characters that end one in a text, not only at `\n`.
fn without_spaces_around_lines(text: &str) -> String {
    const PADDING: [char; 2] = [' ', '\u{A0}'];
    let mut result = String::with_capacity(text.len());
    let mut line_start = 0;
    for (at, c) in text.char_indices() {
        if matches!(c, '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            result.push_str(text[line_start..at].trim_matches(PADDING));
            result.push(c);
            line_start = at + c.len_utf8();
        }
    }
    result.push_str(text[line_start..].trim_matches(PADDING));
    result
}

/// Reads an SRT timestamp line `HH:MM:SS,mmm --> HH:MM:SS,mmm` into start and end.
fn parse_srt_timestamp_line(line: &str) -> Option<(i64, i64)> {
    let parts = split_without_trailing_empties(line, "-->");
    if parts.len() != 2 {
        return None;
    }
    let start = parse_srt_time(jvm_trim(parts[0]))?;
    let end = parse_srt_time(jvm_trim(parts[1]))?;
    (start >= 0 && end >= 0).then_some((start, end))
}

/// The parts between the separators, without the empty ones at the end: `"a -->"` is one part.
fn split_without_trailing_empties<'a>(text: &'a str, separator: &str) -> Vec<&'a str> {
    let mut parts: Vec<&str> = text.split(separator).collect();
    while parts.last().is_some_and(|part| part.is_empty()) {
        parts.pop();
    }
    parts
}

/// Reads `HH:MM:SS,mmm` or `HH:MM:SS.mmm` into milliseconds. Milliseconds of fewer than three
/// digits are a fraction (`.5` is 500 ms); whatever follows the seconds after another colon
/// (the coordinates some SRT files carry) is not looked at.
fn parse_srt_time(time: &str) -> Option<i64> {
    let time = time.replace(',', ".");
    let parts = split_without_trailing_empties(&time, ":");
    let hours: i32 = jvm_trim(parts.first()?).parse().ok()?;
    let minutes: i32 = jvm_trim(parts.get(1)?).parse().ok()?;
    let seconds_part = jvm_trim(parts.get(2)?);
    let (seconds, millis): (i32, i32) = match seconds_part.split_once('.') {
        Some((seconds, fraction)) => {
            let millis: String = fraction.chars().chain("000".chars()).take(3).collect();
            (seconds.parse().ok()?, millis.parse().ok()?)
        }
        None => (seconds_part.parse().ok()?, 0),
    };
    // The minutes are multiplied in 32 bits, as every node does it: two nodes must agree on
    // where a cue with an absurd timestamp ends up.
    let total_seconds = i64::from(hours) * 3600 + i64::from(minutes.wrapping_mul(60)) + i64::from(seconds);
    Some(total_seconds * 1000 + i64::from(millis))
}

/// Writes one WebVTT segment file per window of the grid into `cache_dir`. A window without
/// cues gets a file with only the header: the playlist lists every segment.
fn write_vtt_segments(
    cues: &[SrtCue],
    starts: &[f64],
    total_duration: f64,
    cache_dir: &Path,
    subtitle_id: Uuid,
) -> io::Result<()> {
    for (i, start) in starts.iter().enumerate() {
        let segment_start_ms = (start * 1000.0) as i64;
        let segment_end_ms = (starts.get(i + 1).copied().unwrap_or(total_duration) * 1000.0) as i64;

        let mut vtt = String::from("WEBVTT\n");
        for cue in cues {
            // A cue goes into the segment where it STARTS, never into every window it
            // overlaps. hls.js keeps a cue on screen past its segment anyway (cue times rule),
            // while mpv's HLS demuxer feeds every copy to the renderer again, showing the same
            // line stacked two or three times.
            if cue.start_ms < segment_end_ms && (i == 0 || cue.start_ms >= segment_start_ms) {
                vtt.push_str(&format!(
                    "\n{} --> {}\n{}\n",
                    format_time(cue.start_ms + SUBTITLE_OFFSET_MS, '.'),
                    format_time(cue.end_ms + SUBTITLE_OFFSET_MS, '.'),
                    ASS_OVERRIDE.replace_all(&cue.text, "")
                ));
            }
        }
        std::fs::write(cache_dir.join(format!("seg_sub_{subtitle_id}_{i:05}.vtt")), vtt)?;
    }
    Ok(())
}

/// Milliseconds as `HH:MM:SS.mmm` (WebVTT) or `HH:MM:SS,mmm` (SRT).
fn format_time(ms: i64, millis_separator: char) -> String {
    let hours = ms / 3_600_000;
    let minutes = (ms % 3_600_000) / 60_000;
    let seconds = (ms % 60_000) / 1000;
    let millis = ms % 1000;
    format!("{hours:02}:{minutes:02}:{seconds:02}{millis_separator}{millis:03}")
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const MEDIA_FILE_PATH: &str = "/test/video.mkv";
    const FFMPEG_DIR: &str = "/usr/bin";

    /// A service whose FFmpeg does not exist: a test that gets through with it ran none.
    fn subject() -> HlsSubtitleService {
        HlsSubtitleService::new(Arc::new(Ffmpeg::new("/nonexistent/ffmpeg-dir")))
    }

    fn subject_with_ffmpeg() -> Option<HlsSubtitleService> {
        let ffmpeg = Ffmpeg::new(FFMPEG_DIR);
        if !ffmpeg.ffmpeg_path().exists() {
            eprintln!("skipped: no ffmpeg in {FFMPEG_DIR}");
            return None;
        }
        Some(HlsSubtitleService::new(Arc::new(ffmpeg)))
    }

    fn external_subtitle_stream(id: Uuid, srt_path: &Path) -> Stream {
        Stream {
            path: srt_path.to_string_lossy().into_owned(),
            ..Stream::new(id, 0, StreamCodecType::ExternalSubtitle, Some("srt"))
        }
    }

    fn embedded_subtitle_stream(id: Uuid, stream_index: i32) -> Stream {
        Stream::new(id, stream_index, StreamCodecType::Subtitle, Some("subrip"))
    }

    fn create_srt_file(dir: &TempDir, content: &str) -> PathBuf {
        let srt_file = dir.path().join("sub.srt");
        std::fs::write(&srt_file, content).unwrap();
        srt_file
    }

    fn create_cache_dir(dir: &TempDir) -> PathBuf {
        let cache_dir = dir.path().join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();
        cache_dir
    }

    fn read(path: PathBuf) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    /// Generates the segments of an external SRT over the given grid and answers the cache dir.
    async fn generate_external(dir: &TempDir, subtitle_id: Uuid, srt: &str, grid: SegmentGrid) -> PathBuf {
        let srt_file = create_srt_file(dir, srt);
        let cache_dir = create_cache_dir(dir);
        subject()
            .generate_subtitle_segments(
                &external_subtitle_stream(subtitle_id, &srt_file),
                MEDIA_FILE_PATH,
                Some(&srt_file),
                Uuid::new_v4(),
                &cache_dir,
                &grid,
            )
            .await
            .unwrap();
        cache_dir
    }

    /// A Matroska file holding nothing but subtitle streams, one per given text: the stream
    /// with index n says `texts[n]` from 1 s to 3 s.
    async fn mkv_with_subtitles(dir: &TempDir, texts: &[&str]) -> PathBuf {
        let mkv = dir.path().join("video.mkv");
        let mut arguments = vec!["-loglevel".to_string(), "level+error".to_string()];
        for (n, text) in texts.iter().enumerate() {
            let srt = dir.path().join(format!("in{n}.srt"));
            std::fs::write(&srt, format!("1\n00:00:01,000 --> 00:00:03,000\n{text}\n\n")).unwrap();
            arguments.extend(["-i".to_string(), srt.to_string_lossy().into_owned()]);
        }
        arguments.push("-y".to_string());
        for n in 0..texts.len() {
            arguments.extend(["-map".to_string(), n.to_string()]);
        }
        arguments.extend(["-c:s".to_string(), "srt".to_string(), mkv.to_string_lossy().into_owned()]);
        run_ffmpeg(&Ffmpeg::new(FFMPEG_DIR), arguments).await.unwrap();
        mkv
    }

    // ========== generate_subtitle_segments ==========

    #[tokio::test]
    async fn generate_subtitle_segments_writes_vtt_file_for_each_keyframe_window() {
        let dir = TempDir::new().unwrap();
        let subtitle_id = Uuid::new_v4();
        let grid = SegmentGrid::trim(&[0.0, 10.0], f64::NAN, 30.0);

        let cache_dir =
            generate_external(&dir, subtitle_id, "1\n00:00:01,000 --> 00:00:03,000\nHello World\n\n", grid).await;

        let segment0 = cache_dir.join(format!("seg_sub_{subtitle_id}_00000.vtt"));
        let segment1 = cache_dir.join(format!("seg_sub_{subtitle_id}_00001.vtt"));
        assert!(segment0.exists());
        assert!(segment1.exists());
        assert!(read(segment0).contains("Hello World"));
    }

    #[tokio::test]
    async fn generate_subtitle_segments_shifts_timestamps_by_offset() {
        let dir = TempDir::new().unwrap();
        let subtitle_id = Uuid::new_v4();
        let grid = SegmentGrid::trim(&[0.0], f64::NAN, 10.0);

        let cache_dir =
            generate_external(&dir, subtitle_id, "1\n00:00:01,000 --> 00:00:03,000\nHello World\n\n", grid).await;

        let vtt = read(cache_dir.join(format!("seg_sub_{subtitle_id}_00000.vtt")));
        assert!(vtt.starts_with("WEBVTT"));
        // Timestamps are shifted by SUBTITLE_OFFSET_MS (1480 ms) and use the WebVTT dot format
        assert!(vtt.contains("00:00:02.480 --> 00:00:04.480"));
        assert_eq!("WEBVTT\n\n00:00:02.480 --> 00:00:04.480\nHello World\n", vtt);
    }

    #[tokio::test]
    async fn generate_subtitle_segments_writes_header_only_segment_when_no_cues_in_window() {
        let dir = TempDir::new().unwrap();
        let subtitle_id = Uuid::new_v4();
        let grid = SegmentGrid::trim(&[0.0, 10.0], f64::NAN, 30.0);

        let cache_dir = generate_external(
            &dir,
            subtitle_id,
            "1\n00:00:01,000 --> 00:00:03,000\nOnly in first segment\n\n",
            grid,
        )
        .await;

        assert_eq!("WEBVTT\n", read(cache_dir.join(format!("seg_sub_{subtitle_id}_00001.vtt"))));
    }

    #[tokio::test]
    async fn generate_subtitle_segments_writes_cue_only_into_its_start_segment() {
        let dir = TempDir::new().unwrap();
        let subtitle_id = Uuid::new_v4();
        // Cue from 8s to 12s spans the segment boundary at 10s. It must appear only in the
        // segment it starts in: repeating it into every overlapping segment makes mpv's HLS
        // demuxer feed the copy to the renderer again, stacking the same line on screen.
        let grid = SegmentGrid::trim(&[0.0, 10.0], f64::NAN, 20.0);

        let cache_dir =
            generate_external(&dir, subtitle_id, "1\n00:00:08,000 --> 00:00:12,000\nSpanning\n\n", grid).await;

        assert!(read(cache_dir.join(format!("seg_sub_{subtitle_id}_00000.vtt"))).contains("Spanning"));
        assert!(!read(cache_dir.join(format!("seg_sub_{subtitle_id}_00001.vtt"))).contains("Spanning"));
    }

    #[tokio::test]
    async fn generate_subtitle_segments_parses_windows_line_endings_and_missing_cue_numbers() {
        let dir = TempDir::new().unwrap();
        let subtitle_id = Uuid::new_v4();
        let grid = SegmentGrid::trim(&[0.0], f64::NAN, 10.0);

        let cache_dir = generate_external(
            &dir,
            subtitle_id,
            "00:00:01,000 --> 00:00:03,000\r\nFirst\r\n\r\n00:00:04,000 --> 00:00:05,000\r\nSecond\r\n",
            grid,
        )
        .await;

        let vtt = read(cache_dir.join(format!("seg_sub_{subtitle_id}_00000.vtt")));
        assert!(vtt.contains("First"));
        assert!(vtt.contains("Second"));
    }

    #[tokio::test]
    async fn generate_subtitle_segments_preserves_multi_line_cue_text() {
        let dir = TempDir::new().unwrap();
        let subtitle_id = Uuid::new_v4();
        let grid = SegmentGrid::trim(&[0.0], f64::NAN, 10.0);

        let cache_dir = generate_external(
            &dir,
            subtitle_id,
            "1\n00:00:01,000 --> 00:00:03,000\nLine one\nLine two\n\n",
            grid,
        )
        .await;

        assert!(read(cache_dir.join(format!("seg_sub_{subtitle_id}_00000.vtt"))).contains("Line one\nLine two"));
    }

    #[tokio::test]
    async fn generate_subtitle_segments_skips_cues_with_malformed_timestamps() {
        let dir = TempDir::new().unwrap();
        let subtitle_id = Uuid::new_v4();
        let grid = SegmentGrid::trim(&[0.0], f64::NAN, 10.0);

        let cache_dir = generate_external(
            &dir,
            subtitle_id,
            "1\ngarbage --> nonsense\nBad cue\n\n2\n00:00:02,000 --> 00:00:04,000\nGood cue\n\n",
            grid,
        )
        .await;

        let vtt = read(cache_dir.join(format!("seg_sub_{subtitle_id}_00000.vtt")));
        assert!(!vtt.contains("Bad cue"));
        assert!(vtt.contains("Good cue"));
    }

    #[tokio::test]
    async fn generate_subtitle_segments_extracts_embedded_subtitle_via_ffmpeg() {
        let Some(subject) = subject_with_ffmpeg() else { return };
        let dir = TempDir::new().unwrap();
        let subtitle_id = Uuid::new_v4();
        let cache_dir = dir.path().join("cache");
        let mkv = mkv_with_subtitles(&dir, &["Zero", "One", "Embedded text"]).await;
        let grid = SegmentGrid::trim(&[0.0], f64::NAN, 10.0);

        subject
            .generate_subtitle_segments(
                &embedded_subtitle_stream(subtitle_id, 2),
                &mkv.to_string_lossy(),
                None,
                Uuid::new_v4(),
                &cache_dir,
                &grid,
            )
            .await
            .unwrap();

        assert!(cache_dir.join(format!("sub_{subtitle_id}.srt")).exists());
        let vtt = read(cache_dir.join(format!("seg_sub_{subtitle_id}_00000.vtt")));
        assert!(vtt.contains("Embedded text"));
        assert!(!vtt.contains("One"));
        assert!(subject.is_generation_current(&cache_dir, subtitle_id));
    }

    #[tokio::test]
    async fn an_external_subtitle_without_its_srt_is_an_error() {
        let dir = TempDir::new().unwrap();
        let subtitle_id = Uuid::new_v4();
        let grid = SegmentGrid::trim(&[0.0], f64::NAN, 10.0);

        let result = subject()
            .generate_subtitle_segments(
                &external_subtitle_stream(subtitle_id, Path::new("/elsewhere/sub.srt")),
                MEDIA_FILE_PATH,
                None,
                Uuid::new_v4(),
                dir.path(),
                &grid,
            )
            .await;

        assert!(matches!(result, Err(SubtitleError::NoExternalSrt(id)) if id == subtitle_id));
    }

    // ========== extract_embedded_subtitle_to_srt ==========

    #[tokio::test]
    async fn extract_embedded_subtitle_to_srt_creates_cache_dir_when_missing() {
        let Some(subject) = subject_with_ffmpeg() else { return };
        let dir = TempDir::new().unwrap();
        let subtitle_id = Uuid::new_v4();
        let cache_dir = dir.path().join("does-not-exist-yet");
        let mkv = mkv_with_subtitles(&dir, &["Zero", "One", "Two", "Three"]).await;

        let result = subject
            .extract_embedded_subtitle_to_srt(&embedded_subtitle_stream(subtitle_id, 3), &mkv.to_string_lossy(), &cache_dir)
            .await
            .unwrap();

        assert!(cache_dir.is_dir());
        assert_eq!(cache_dir.join(format!("sub_{subtitle_id}.srt")), result);
        let srt = read(result);
        assert!(srt.contains("00:00:01,000 --> 00:00:03,000\nThree"), "{srt}");
    }

    #[tokio::test]
    async fn extract_embedded_subtitle_to_srt_returns_cached_file_without_running_ffmpeg() {
        let dir = TempDir::new().unwrap();
        let subtitle_id = Uuid::new_v4();
        let cache_dir = create_cache_dir(&dir);
        let existing_srt = cache_dir.join(format!("sub_{subtitle_id}.srt"));
        std::fs::write(&existing_srt, "1\n00:00:01,000 --> 00:00:03,000\nCached\n\n").unwrap();

        // The FFmpeg of this subject does not exist: running it would be an error.
        let result = subject()
            .extract_embedded_subtitle_to_srt(&embedded_subtitle_stream(subtitle_id, 3), MEDIA_FILE_PATH, &cache_dir)
            .await
            .unwrap();

        assert_eq!(existing_srt, result);
    }

    #[tokio::test]
    async fn a_failed_ffmpeg_run_is_an_error() {
        let dir = TempDir::new().unwrap();

        let without_binary = subject()
            .extract_embedded_subtitle_to_srt(&embedded_subtitle_stream(Uuid::new_v4(), 3), MEDIA_FILE_PATH, dir.path())
            .await;
        assert!(matches!(without_binary, Err(SubtitleError::Ffmpeg(_))));

        let Some(subject) = subject_with_ffmpeg() else { return };
        let without_input = subject
            .extract_embedded_subtitle_to_srt(
                &embedded_subtitle_stream(Uuid::new_v4(), 3),
                &dir.path().join("no-such.mkv").to_string_lossy(),
                dir.path(),
            )
            .await;
        assert!(matches!(without_input, Err(SubtitleError::Ffmpeg(_))));
    }

    #[test]
    fn extract_arguments_are_those_of_one_quiet_overwriting_run() {
        assert_eq!(
            vec!["-loglevel", "level+error", "-i", "/test/video.mkv", "-y", "-map", "0:2", "-c:s", "srt", "/cache/sub_x.srt"],
            extract_arguments(MEDIA_FILE_PATH, 2, Path::new("/cache/sub_x.srt"))
        );
        assert_eq!(
            vec![
                "-loglevel",
                "level+error",
                "-reconnect",
                "1",
                "-reconnect_on_network_error",
                "1",
                "-reconnect_streamed",
                "1",
                "-reconnect_delay_max",
                "30",
                "-i",
                "https://node/mediaFile/1/download?token=t",
                "-y",
                "-map",
                "0:4",
                "-c:s",
                "srt",
                "/cache/sub_x.srt"
            ],
            extract_arguments("https://node/mediaFile/1/download?token=t", 4, Path::new("/cache/sub_x.srt"))
        );
    }

    // ========== clean_cue_text ==========

    #[test]
    fn clean_cue_text_strips_closed_caption_markup() {
        // What FFmpeg makes of an EIA-608 caption (iTunes): font wrapper, grid anchor and \h
        // column padding. A browser showed all of it literally.
        assert_eq!(
            "[ MAN SPEAKING INDISTINCTLY\nOVER P.A. ]",
            clean_cue_text("<font face=\"Monospace\">{\\an7}[ MAN SPEAKING INDISTINCTLY\n\\h\\h\\h\\hOVER P.A. ]</font>")
        );
        assert_eq!(
            "♪<i> LEAN ON ME...</i> ♪",
            clean_cue_text("<font face=\"Monospace\">{\\an7}♪<i> LEAN ON ME...</i> ♪</font>")
        );
    }

    #[test]
    fn clean_cue_text_keeps_the_position_of_a_real_subtitle() {
        assert_eq!("{\\an8}Sign at the top", clean_cue_text("{\\an8}Sign at the top"));
    }

    #[test]
    fn clean_cue_text_trims_each_line_and_reads_tags_in_any_case() {
        assert_eq!("one\ntwo\r\nthree", clean_cue_text(" \u{A0}one \\Ntwo\u{A0}\r\n\\hthree  "));
        assert_eq!("{\\an8}a", clean_cue_text("<FONT color=\"red\">{\\an8}a</Font>"));
        assert_eq!("a", clean_cue_text("<FONT FACE=\"MONOSPACE\">{\\an7}a</FONT>"));
    }

    #[test]
    fn write_srt_with_offset_writes_cleaned_captions() {
        let dir = TempDir::new().unwrap();
        let source = create_srt_file(
            &dir,
            "1\n00:00:01,000 --> 00:00:03,000\n<font face=\"Monospace\">{\\an7}Guard: MOVE IT.</font>\n\n",
        );
        let output = dir.path().join("cc.srt");

        subject().write_srt_with_offset(&source, &output).unwrap();

        assert!(read(output).contains("\nGuard: MOVE IT.\n"));
    }

    // ========== write_srt_with_offset ==========

    #[test]
    fn write_srt_with_offset_shifts_all_timestamps_and_renumbers_cues() {
        let dir = TempDir::new().unwrap();
        // Source has non-sequential cue numbers; output must be renumbered 1..n
        let source = create_srt_file(
            &dir,
            "5\n00:00:01,000 --> 00:00:03,000\nFirst\n\n9\n00:01:00,500 --> 00:01:02,000\nSecond\n\n",
        );
        let output = dir.path().join("out.srt");

        subject().write_srt_with_offset(&source, &output).unwrap();

        let content = read(output);
        // Timestamps shifted by SUBTITLE_OFFSET_MS (1480 ms), SRT comma format
        assert!(content.contains("1\n00:00:02,480 --> 00:00:04,480\nFirst"));
        assert!(content.contains("2\n00:01:01,980 --> 00:01:03,480\nSecond"));
        assert_eq!(
            "1\n00:00:02,480 --> 00:00:04,480\nFirst\n\n2\n00:01:01,980 --> 00:01:03,480\nSecond\n\n",
            content
        );
    }

    #[test]
    fn write_srt_with_offset_is_no_op_when_output_exists() {
        let dir = TempDir::new().unwrap();
        let source = create_srt_file(&dir, "1\n00:00:01,000 --> 00:00:03,000\nNew content\n\n");
        let output = dir.path().join("out.srt");
        std::fs::write(&output, "sentinel").unwrap();

        subject().write_srt_with_offset(&source, &output).unwrap();

        assert_eq!("sentinel", read(output));
    }

    #[test]
    fn write_srt_with_offset_parses_dot_separator_and_pads_milliseconds() {
        let dir = TempDir::new().unwrap();
        // Dot instead of comma, short millisecond parts (".5" -> 500 ms, ".25" -> 250 ms)
        let source = create_srt_file(&dir, "1\n00:00:01.5 --> 00:00:02.25\nText\n\n");
        let output = dir.path().join("out.srt");

        subject().write_srt_with_offset(&source, &output).unwrap();

        // 1500 + 1480 = 2980 ms; 2250 + 1480 = 3730 ms
        assert!(read(output).contains("00:00:02,980 --> 00:00:03,730"));
    }

    #[test]
    fn timestamps_are_read_as_leniently_as_they_are_written_in_the_wild() {
        assert_eq!(Some(3_723_004), parse_srt_time("01:02:03,004"));
        assert_eq!(Some(3_000), parse_srt_time("00:00:03"));
        assert_eq!(Some(3_123), parse_srt_time("00:00:03.1239"));
        assert_eq!(Some(3_000), parse_srt_time("00:00:03,000 X1:100 X2:200"));
        assert_eq!(None, parse_srt_time("00:03"));
        assert_eq!(None, parse_srt_time("nonsense"));
        assert_eq!(Some((1_000, 2_000)), parse_srt_timestamp_line("00:00:01,000-->00:00:02,000"));
        assert_eq!(None, parse_srt_timestamp_line("00:00:01,000 -->"));
        assert_eq!(None, parse_srt_timestamp_line("00:00:01,000 --> 00:00:02,000 --> 00:00:03,000"));
        assert_eq!(None, parse_srt_timestamp_line("00:00:-5,000 --> 00:00:02,000"));
    }

    #[test]
    fn sanitize_clamps_sentinel_durations_to_next_cue_start() {
        // FFmpeg's "unknown duration" extraction: end = start + 655,350 ms.
        let cues = [
            SrtCue::new(3_565, 3_565 + 655_350, "one"),
            SrtCue::new(5_901, 5_901 + 655_350, "two"),
            SrtCue::new(9_363, 9_363 + 655_350, "three"),
        ];

        let result = sanitize_cue_durations(&cues);

        assert_eq!(5_901, result[0].end_ms);
        assert_eq!(9_363, result[1].end_ms);
        // Last cue has no follow-up: short default duration.
        assert_eq!(9_363 + DEFAULT_CUE_DURATION_MS, result[2].end_ms);
    }

    #[test]
    fn sanitize_caps_clamp_at_default_duration_when_next_cue_is_far_away() {
        let cues = [SrtCue::new(1_000, 1_000 + 655_350, "one"), SrtCue::new(120_000, 123_000, "two")];

        let result = sanitize_cue_durations(&cues);

        // A long dialogue pause must not keep the broken cue on screen.
        assert_eq!(1_000 + DEFAULT_CUE_DURATION_MS, result[0].end_ms);
        // Sane cues stay untouched.
        assert_eq!(123_000, result[1].end_ms);
    }

    #[test]
    fn sanitize_leaves_normal_cues_alone() {
        let cues = [SrtCue::new(1_000, 3_500, "one"), SrtCue::new(4_000, 29_000, "long but plausible")];

        let result = sanitize_cue_durations(&cues);

        assert_eq!(3_500, result[0].end_ms);
        assert_eq!(29_000, result[1].end_ms);
    }

    #[test]
    fn generation_marker_round_trip() {
        let dir = TempDir::new().unwrap();
        let subtitle_id = Uuid::new_v4();
        let subject = subject();
        assert!(!subject.is_generation_current(dir.path(), subtitle_id));

        std::fs::write(dir.path().join(format!("seg_sub_{subtitle_id}.gen")), "1").unwrap();
        assert!(!subject.is_generation_current(dir.path(), subtitle_id));

        std::fs::write(dir.path().join(format!("seg_sub_{subtitle_id}.gen")), SUBTITLE_GENERATION.to_string()).unwrap();
        assert!(subject.is_generation_current(dir.path(), subtitle_id));
    }

    #[test]
    fn the_offset_is_that_of_the_mpegts_muxer() {
        assert_eq!(1480, SUBTITLE_OFFSET_MS);
    }
}
