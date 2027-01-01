//! The FFmpeg command line of every kind of pass, as values: nothing here runs anything.
//!
//! The order of the arguments is part of what other nodes and the tests know a pass by: the
//! global options, the options of the input before `-i`, `-y`, the options of the output in the
//! order they are decided, and the output last.

use std::path::Path;

use ister_node::ffmpeg_input_arguments;

use crate::burn_in;
use crate::java_fmt::fixed;
use crate::renditions::MPEGTS_NATIVE_AUDIO_CODECS;
use crate::seek_recipe::{self, CUT_TOLERANCE, MPEGTS_OFFSET};
use crate::{AudioQuality, HardwareAccel, SeekRecipe, SegmentGrid, VideoQuality, video_encoding};

const FORMAT_MPEGTS: &str = "mpegts";
const FORMAT_SEGMENT: &str = "segment";
const FORMAT_MP4: &str = "mp4";
const ARG_SEGMENT_FORMAT: &str = "-segment_format";
const ARG_SEGMENT_TIMES: &str = "-segment_times";
const ARG_FORCE_KEY_FRAMES: &str = "-force_key_frames";
const ARG_SEGMENT_TIME_DELTA: &str = "-segment_time_delta";
const ARG_SEGMENT_FORMAT_OPTIONS: &str = "-segment_format_options";
const FIRST_VIDEO: &str = "0:v:0";

/// Audio filter for every audio re-encode. The encoder copies the source's timestamps onto its
/// output packets, so a source with jittery audio timestamps (an AC-3 track whose frames sit
/// 32 ms off for a few frames at a time is common) yields AAC packets whose PTS deltas jump
/// around 21.3 ms. Native players run on a sample clock and never notice, but hls.js trusts
/// every PTS: it injects silent frames on each "gap", the segment grows past its slot, and
/// Firefox keeps the surplus — the audio then falls further behind the picture every segment.
/// `aresample=async=1` derives the timestamps from the sample count instead and only pads/trims
/// when the discrepancy reaches 0.1 s, so genuine gaps still keep the timeline.
pub const AUDIO_TIMESTAMP_FILTER: &str = "aresample=async=1";
const AUDIO_SAMPLE_RATE: &str = "48000";
/// The codec the AAC transcode qualities re-encode to; a source already in this codec is copied
/// instead.
const AAC_CODEC: &str = "aac";
const AC3_CODEC: &str = "ac3";

/// By default the MPEG-TS muxer writes video PES packets with length 0 (unbounded); the final
/// PES of every segment then has no terminator, and a client reading segments back to back
/// flags it as a corrupt packet on each boundary — a decode hiccup every few seconds. Explicit
/// PES lengths let the demuxer see the packet end cleanly. (Packets over 64k fall back to
/// unbounded, but boundary-final packets are small delta frames in practice.)
pub const VIDEO_PES_LENGTH_OPTION: &str = "omit_video_pes_length=0";

/// The options of the MP4 muxer inside the segment muxer. Every segment is one fragment that
/// says where on the timeline it lies (`frag_discont`: without it each file starts at zero
/// again), no edit list moves the pictures (it would shift every segment after the first by the
/// reorder delay), and `strict=unofficial` lets the Dolby Vision configuration through.
pub const FMP4_OPTIONS: &str =
    "movflags=+frag_keyframe+empty_moov+default_base_moof+frag_discont:use_editlist=0:strict=unofficial";

/// As [`FMP4_OPTIONS`], for Dolby Digital Plus: the MP4 muxer cannot describe it in the header
/// before it has seen a packet, so the header waits for the first one.
pub const FMP4_AUDIO_OPTIONS: &str =
    "movflags=+delay_moov+frag_keyframe+empty_moov+default_base_moof+frag_discont:use_editlist=0:strict=unofficial";

/// One FFmpeg run over one input into one output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegCommand {
    /// The options of the input, before `-i`.
    pub input_arguments: Vec<String>,
    pub input: String,
    /// The options of the output, `-f <format>` first.
    pub output_arguments: Vec<String>,
    pub output: String,
}

impl FfmpegCommand {
    /// A command that reads `input` (with the reconnect options a URL needs) and writes
    /// `output` in `format`.
    pub fn new(input: &str, format: &str, output: &str) -> Self {
        Self {
            input_arguments: ffmpeg_input_arguments(input).into_iter().map(str::to_string).collect(),
            input: input.to_string(),
            output_arguments: vec!["-f".to_string(), format.to_string()],
            output: output.to_string(),
        }
    }

    /// Everything behind the name of the binary: only errors are logged, outputs are overwritten.
    pub fn arguments(&self) -> Vec<String> {
        let mut arguments = vec!["-loglevel".to_string(), "level+error".to_string()];
        arguments.extend(self.input_arguments.iter().cloned());
        arguments.extend(["-i".to_string(), self.input.clone(), "-y".to_string()]);
        arguments.extend(self.output());
        arguments
    }

    /// The part of the command line that describes the output: its options and where it goes.
    pub fn output(&self) -> Vec<String> {
        let mut arguments = self.output_arguments.clone();
        arguments.push(self.output.clone());
        arguments
    }

    fn input(&mut self, arguments: &[&str]) -> &mut Self {
        push(&mut self.input_arguments, arguments);
        self
    }

    fn out(&mut self, arguments: &[&str]) -> &mut Self {
        push(&mut self.output_arguments, arguments);
        self
    }
}

fn push(target: &mut Vec<String>, arguments: &[&str]) {
    target.extend(arguments.iter().map(|argument| argument.to_string()));
}

/// What a video pass puts in the picture.
#[derive(Debug, Clone, PartialEq)]
pub enum Picture<'a> {
    /// The video as it is, scaled for a re-encode.
    Plain,
    /// A text subtitle drawn by libass from `subtitle_file`.
    BurnedText { subtitle_file: &'a Path },
    /// A bitmap subtitle laid over the picture, straight from the source.
    BurnedBitmap { source: &'a burn_in::Source },
}

/// Everything that decides the command line of a video pass.
#[derive(Debug, Clone)]
pub struct VideoPass<'a> {
    pub input: &'a str,
    /// The `%05d` pattern of the pass's work directory.
    pub output_pattern: &'a str,
    pub quality: VideoQuality,
    /// `app.ister.transcoder.hls.hwaccel` and `-device`.
    pub hwaccel: &'a str,
    pub hwaccel_device: &'a str,
    /// The filter that brings HDR colours back to those of an ordinary screen, for a file that
    /// needs it.
    pub tone_map: Option<&'a str>,
    pub picture: Picture<'a>,
    /// The sample entry of a copy into fragmented MP4; `None` for MPEG-TS.
    pub fmp4_tag: Option<&'a str>,
    /// `None` for a pass that leaves the timing to FFmpeg and runs from the first segment.
    pub recipe: Option<&'a SeekRecipe>,
    pub grid: &'a SegmentGrid,
}

/// The command line of a video pass: a copy or a re-encode, into MPEG-TS or fragmented MP4,
/// with or without a subtitle in the picture.
pub fn video_pass_command(pass: &VideoPass<'_>) -> FfmpegCommand {
    let copy = pass.quality == VideoQuality::Copy;
    let fmp4 = pass.fmp4_tag.is_some();
    let hw = HardwareAccel::from_string(pass.hwaccel);
    let mut command = FfmpegCommand::new(pass.input, FORMAT_SEGMENT, pass.output_pattern);
    command.out(&[ARG_SEGMENT_FORMAT, if fmp4 { FORMAT_MP4 } else { FORMAT_MPEGTS }]);
    add_picture(&mut command.output_arguments, pass);
    if let Some(tag) = pass.fmp4_tag {
        command.out(&["-tag:v", tag]);
    }
    // The filters of a burned-in pass work on frames in system memory.
    let hardware = match pass.picture {
        Picture::Plain => hw.input_args(pass.hwaccel_device),
        _ => hw.software_input_args(pass.hwaccel_device),
    };
    command.input_arguments.extend(hardware);
    match pass.recipe {
        Some(recipe) if fmp4 => apply_recipe(&mut command, recipe, Some(FMP4_OPTIONS), MPEGTS_OFFSET),
        Some(recipe) => apply_recipe(&mut command, recipe, Some(VIDEO_PES_LENGTH_OPTION), 0.0),
        None => {
            command.out(&[ARG_SEGMENT_FORMAT_OPTIONS, VIDEO_PES_LENGTH_OPTION]);
            add_grid_cuts(&mut command.output_arguments, pass.grid, !copy);
        }
    }
    command
}

/// The video of a pass, with a subtitle drawn on it when that was asked.
///
/// A subtitle is drawn on the picture as it is in the file and scaled down with it, on frames
/// in system memory whatever the hardware backend is. Text goes through libass in the plain
/// filter chain; pictures are a second input of the graph, taken from the source the pass reads
/// anyway.
fn add_picture(output: &mut Vec<String>, pass: &VideoPass<'_>) {
    match &pass.picture {
        Picture::Plain => {
            push(output, &["-map", FIRST_VIDEO, "-an"]);
            add_scaled_video(output, pass.quality, pass.hwaccel, pass.tone_map);
        }
        Picture::BurnedBitmap { source } => {
            let scale = video_encoding::software_scale_filter(pass.quality, pass.hwaccel, pass.tone_map).unwrap_or_default();
            push(output, &["-filter_complex", &burn_in::bitmap_filter_graph(source, &scale), "-map", "[v]", "-an"]);
            video_encoding::add_to(output, pass.quality, pass.hwaccel, None);
        }
        Picture::BurnedText { subtitle_file } => {
            let scale = video_encoding::software_scale_filter(pass.quality, pass.hwaccel, pass.tone_map).unwrap_or_default();
            let seek_to = pass.recipe.and_then(|recipe| recipe.seek_to);
            push(output, &["-map", FIRST_VIDEO, "-an"]);
            let filter = format!("{},{scale}", burn_in::text_filter(subtitle_file, seek_to));
            video_encoding::add_to(output, pass.quality, pass.hwaccel, Some(&filter));
        }
    }
}

fn add_scaled_video(output: &mut Vec<String>, quality: VideoQuality, hwaccel: &str, tone_map: Option<&str>) {
    let scale = video_encoding::scale_filter(quality, hwaccel, tone_map);
    video_encoding::add_to(output, quality, hwaccel, scale.as_deref());
}

/// Whether an audio pass of this quality leaves the stream as it is.
///
/// The copy quality keeps any MPEG-TS-native codec (DTS, TrueHD, AC-3, MP3, AAC, …) untouched
/// and only falls back to AAC for codecs MPEG-TS cannot carry (FLAC, ALAC). The transcode
/// qualities target one codec, so there a copy is only possible when the source already is it.
pub fn copies_audio(quality: AudioQuality, source_codec_name: &str) -> bool {
    match quality {
        AudioQuality::Copy => MPEGTS_NATIVE_AUDIO_CODECS.contains(&source_codec_name.to_lowercase().as_str()),
        AudioQuality::CopyFmp4 => true,
        AudioQuality::Ac3 => AC3_CODEC.eq_ignore_ascii_case(source_codec_name),
        AudioQuality::Q192k | AudioQuality::Q64k => AAC_CODEC.eq_ignore_ascii_case(source_codec_name),
    }
}

/// Everything that decides the command line of an audio pass.
#[derive(Debug, Clone)]
pub struct AudioPass<'a> {
    pub input: &'a str,
    /// The `%05d` pattern of the pass's work directory.
    pub output_pattern: &'a str,
    /// Index of the stream in the file.
    pub stream_index: i32,
    pub quality: AudioQuality,
    /// Whether the stream is copied, see [`copies_audio`].
    pub copy_source: bool,
    /// `None` for a pass that leaves the timing to FFmpeg and runs from the first segment.
    pub recipe: Option<&'a SeekRecipe>,
    pub grid: &'a SegmentGrid,
}

/// The command line of an audio pass: a copy, AAC or AC-3, into MPEG-TS or fragmented MP4.
pub fn audio_pass_command(pass: &AudioPass<'_>) -> FfmpegCommand {
    let fmp4 = pass.quality == AudioQuality::CopyFmp4;
    let mut command = FfmpegCommand::new(pass.input, FORMAT_SEGMENT, pass.output_pattern);
    // -vn guarantees an attached cover-art picture can never pull FFmpeg into a video
    // encode/mux path; only the explicitly mapped audio stream is written.
    command.out(&[
        ARG_SEGMENT_FORMAT,
        if fmp4 { FORMAT_MP4 } else { FORMAT_MPEGTS },
        "-map",
        &format!("0:{}", pass.stream_index),
        "-vn",
    ]);
    add_audio_codec(&mut command.output_arguments, pass.quality, pass.copy_source);
    match pass.recipe {
        Some(recipe) if fmp4 => apply_recipe(&mut command, recipe, Some(FMP4_AUDIO_OPTIONS), MPEGTS_OFFSET),
        Some(recipe) => apply_recipe(&mut command, recipe, None, 0.0),
        None => add_grid_cuts(&mut command.output_arguments, pass.grid, !pass.copy_source),
    }
    command
}

fn add_audio_codec(output: &mut Vec<String>, quality: AudioQuality, copy_source: bool) {
    if copy_source {
        push(output, &["-c:a", "copy"]);
        return;
    }
    if quality == AudioQuality::Ac3 {
        // Without -ac the channels of the source are kept. AC-3 has no layout for 7.1, which
        // FFmpeg brings down to 5.1 by itself.
        let bitrate = quality.bitrate().unwrap_or("640k");
        push(output, &["-c:a", AC3_CODEC, "-af", AUDIO_TIMESTAMP_FILTER, "-ar", AUDIO_SAMPLE_RATE, "-b:a", bitrate]);
        return;
    }
    // The copy quality has no bitrate of its own; its AAC fallback mirrors the 192k quality.
    let bitrate = quality.bitrate().unwrap_or("192k");
    push(output, &["-c:a", AAC_CODEC, "-af", AUDIO_TIMESTAMP_FILTER, "-ar", AUDIO_SAMPLE_RATE, "-b:a", bitrate, "-ac", "2"]);
}

/// The cut points of a pass from zero (a range pass gets its own from [`SeekRecipe`]).
///
/// No `-segment_time` fallback: a grid with a single start means one segment for the whole
/// stream, and cutting it into ten-second pieces the playlist does not mention is exactly the
/// mismatch this grid exists to prevent. Files without keyframes get a synthetic grid from
/// [`SegmentGrid`] instead.
///
/// `force_key_frames` makes the encoder align its frames with the cut points; meaningless (and
/// rejected) when the stream is copied.
fn add_grid_cuts(output: &mut Vec<String>, grid: &SegmentGrid, force_key_frames: bool) {
    let segment_times = segment_times_of(grid);
    if segment_times.is_empty() {
        return;
    }
    if force_key_frames {
        push(output, &[ARG_FORCE_KEY_FRAMES, &segment_times]);
    }
    push(output, &[ARG_SEGMENT_TIMES, &segment_times, ARG_SEGMENT_TIME_DELTA, "0.05"]);
}

/// The cut times of a grid as FFmpeg takes them: `2.000000,4.000000`.
pub fn segment_times_of(grid: &SegmentGrid) -> String {
    grid.cut_times().iter().map(|time| fixed(*time, 6)).collect::<Vec<_>>().join(",")
}

/// Adds what makes a pass follow its recipe.
///
/// `delay` is what the muxer inside the segment muxer does not add to the timestamps by itself
/// while the renditions beside it have it: 1.4 seconds for MP4, see [`MPEGTS_OFFSET`].
fn apply_recipe(command: &mut FfmpegCommand, recipe: &SeekRecipe, format_options: Option<&str>, delay: f64) {
    if let Some(seek_to) = recipe.seek_to {
        command.input(&["-ss", &seek_recipe::format(seek_to)]);
    }
    if recipe.drop_prior_packets {
        command.out(&["-copypriorss", "0"]);
    }
    // No pass may shift its timestamps: FFmpeg would move each stream by a different amount
    // (the reorder delay of the video, the priming of the audio), which both breaks the match
    // between a pass from zero and one from halfway, and leaves a copied video with B-frames
    // ~80 ms behind its audio. Both muxers have to be told — the inner MPEG-TS one otherwise
    // shifts the first segment on its own.
    let inner = match format_options {
        Some(options) => format!("{options}:avoid_negative_ts=disabled"),
        None => "avoid_negative_ts=disabled".to_string(),
    };
    command.out(&["-avoid_negative_ts", "disabled", ARG_SEGMENT_FORMAT_OPTIONS, &inner]);
    if let Some(force_key_frames) = recipe.force_key_frames.as_ref().filter(|times| !times.is_empty()) {
        command.out(&[ARG_FORCE_KEY_FRAMES, &seek_recipe::format_times(force_key_frames)]);
    }
    if recipe.segment_times.is_empty() {
        // Without a list the muxer falls back to cutting every two seconds.
        command.out(&["-segment_time", "1000000"]);
    } else {
        command.out(&[ARG_SEGMENT_TIMES, &seek_recipe::format_times(&recipe.segment_times)]);
    }
    command.out(&[ARG_SEGMENT_TIME_DELTA, &seek_recipe::format(CUT_TOLERANCE)]);
    if recipe.initial_offset.is_some() || delay != 0.0 {
        let offset = recipe.initial_offset.unwrap_or(0.0) + delay;
        command.out(&["-initial_offset", &seek_recipe::format(offset)]);
    }
    if recipe.start_number != 0 {
        command.out(&["-segment_start_number", &recipe.start_number.to_string()]);
    }
}

/// The command line that writes one video segment by itself, `duration` seconds from `start`.
#[allow(clippy::too_many_arguments)] // one command, described once
pub fn video_segment_command(
    input: &str,
    output: &Path,
    start: f64,
    duration: f64,
    quality: VideoQuality,
    hwaccel: &str,
    hwaccel_device: &str,
    tone_map: Option<&str>,
) -> FfmpegCommand {
    let mut command = FfmpegCommand::new(input, FORMAT_MPEGTS, &output.to_string_lossy());
    command.out(&["-map", FIRST_VIDEO, "-an", "-t", &fixed(duration, 6)]);
    add_scaled_video(&mut command.output_arguments, quality, hwaccel, tone_map);
    command.input_arguments.extend(HardwareAccel::from_string(hwaccel).input_args(hwaccel_device));
    command.input(&["-ss", &fixed(start, 6)]);
    command
}

/// The command line that writes one audio segment by itself, `duration` seconds from `start`.
pub fn audio_segment_command(
    input: &str,
    output: &Path,
    start: f64,
    duration: f64,
    stream_index: i32,
    quality: AudioQuality,
    source_codec_name: &str,
) -> FfmpegCommand {
    let mut command = FfmpegCommand::new(input, FORMAT_MPEGTS, &output.to_string_lossy());
    command.out(&["-vn", "-map", &format!("0:{stream_index}")]);
    let duration = fixed(duration, 6);
    if quality == AudioQuality::Copy && MPEGTS_NATIVE_AUDIO_CODECS.contains(&source_codec_name.to_lowercase().as_str()) {
        command.out(&["-c:a", "copy", "-t", &duration]);
    } else {
        // The copy quality of a codec MPEG-TS cannot carry (FLAC, ALAC) becomes AAC at 192k.
        let bitrate = quality.bitrate().unwrap_or("192k");
        command.out(&["-t", &duration, "-c:a", AAC_CODEC, "-af", AUDIO_TIMESTAMP_FILTER, "-ar", AUDIO_SAMPLE_RATE]);
        command.out(&["-b:a", bitrate, "-ac", "2"]);
    }
    command.input(&["-ss", &fixed(start, 6)]);
    command
}

/// The command line that writes the first fragmented-MP4 segment of a stream, for the header in
/// front of it. `what` says which stream to write, how, and how little of it.
pub fn fmp4_header_command(input: &str, output_pattern: &str, options: &str, what: &[&str]) -> FfmpegCommand {
    let mut command = FfmpegCommand::new(input, FORMAT_SEGMENT, output_pattern);
    command.out(&[
        ARG_SEGMENT_FORMAT,
        FORMAT_MP4,
        "-avoid_negative_ts",
        "disabled",
        ARG_SEGMENT_FORMAT_OPTIONS,
        &format!("{options}:avoid_negative_ts=disabled"),
        "-segment_time",
        "1000000",
        "-initial_offset",
        &seek_recipe::format(MPEGTS_OFFSET),
    ]);
    command.out(what);
    command
}

/// What [`fmp4_header_command`] writes for the video: its first picture, copied under `tag`.
pub fn fmp4_video_header_arguments(tag: &str) -> Vec<String> {
    ["-map", FIRST_VIDEO, "-c:v", "copy", "-tag:v", tag, "-frames:v", "1"].map(str::to_string).to_vec()
}

/// What [`fmp4_header_command`] writes for an audio stream: its first packet, copied.
pub fn fmp4_audio_header_arguments(stream_index: i32) -> Vec<String> {
    vec!["-map".to_string(), format!("0:{stream_index}"), "-c:a".to_string(), "copy".to_string(), "-frames:a".to_string(), "1".to_string()]
}

/// The command line that copies an embedded text subtitle, with the fonts beside it, out of the
/// source into the file libass reads.
pub fn burn_in_extract_command(input: &str, source: &burn_in::Source, output: &Path) -> FfmpegCommand {
    let arguments = burn_in::extract_arguments(source);
    let mut command = FfmpegCommand::new(input, "matroska", &output.to_string_lossy());
    command.output_arguments = arguments;
    command
}
