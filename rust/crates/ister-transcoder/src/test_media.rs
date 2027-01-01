//! Shared plumbing of the tests that run the real FFmpeg (it must be on PATH, as in CI):
//! synthetic sources, and readers for what a pass wrote.

// Every helper here is for the test modules of the crate; which of them a build uses depends on
// the tests that exist, and none is to be dropped for not being called yet.
#![allow(dead_code)]

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use ister_core::ffmpeg::{Ffmpeg, MIN_MAJOR_VERSION};

use crate::ffprobe::{probe_with, Probe, ProbeOutput};
use crate::keyframe_grid_store::shortest_decimal;

/// Where the FFmpeg of the tests is.
pub(crate) const FFMPEG_DIR: &str = "/usr/bin";

/// The oldest FFmpeg that can run passes that begin halfway.
pub(crate) const MIN_SEEK_FFMPEG_MAJOR: i32 = MIN_MAJOR_VERSION;

pub(crate) fn ffmpeg_installed() -> bool {
    Path::new(FFMPEG_DIR).join("ffmpeg").exists()
}

/// Whether the installed FFmpeg can run passes that begin halfway. The tests of those skip on
/// an older one, unless `ISTER_REQUIRE_SEEK_TESTS` is set, as it is in the CI job that runs on
/// the FFmpeg the released image ships: there a skip would mean nothing was tested.
pub(crate) fn supports_seek_passes(ffmpeg: &Ffmpeg) -> bool {
    let supported = ffmpeg.major_version() >= MIN_SEEK_FFMPEG_MAJOR;
    if !supported && std::env::var_os("ISTER_REQUIRE_SEEK_TESTS").is_some() {
        panic!("FFmpeg {} cannot run the seek tests this job exists for", ffmpeg.major_version());
    }
    supported
}

/// The FFmpeg installation the tests run.
pub(crate) fn ffmpeg() -> Ffmpeg {
    Ffmpeg::new(FFMPEG_DIR)
}

/// A number the way it is written into a filter graph or an argument: `20.0`, never `20`.
pub(crate) fn number(value: f64) -> String {
    shortest_decimal(value)
}

/// A duration in milliseconds as the value of `-t`: `20.000`.
fn duration(milliseconds: i64) -> String {
    format!("{}.{:03}", milliseconds / 1000, milliseconds % 1000)
}

fn strings(arguments: &[&str]) -> Vec<String> {
    arguments.iter().map(|argument| argument.to_string()).collect()
}

/// The arguments of a lavfi source as an input.
pub(crate) fn lavfi(graph: &str) -> Vec<String> {
    strings(&["-f", "lavfi", "-i", graph])
}

/// The arguments of a lavfi source that is read for `milliseconds`.
pub(crate) fn lavfi_for(graph: &str, milliseconds: i64) -> Vec<String> {
    strings(&["-f", "lavfi", "-t", &duration(milliseconds), "-i", graph])
}

/// The arguments of a file as an input.
pub(crate) fn file(path: &Path) -> Vec<String> {
    strings(&["-i", &path.to_string_lossy()])
}

/// Runs FFmpeg over `inputs` (the arguments of each, see [`lavfi`] and [`file`]) into `target`,
/// overwriting it, and panics when FFmpeg fails.
pub(crate) async fn run_ffmpeg(ffmpeg: &Ffmpeg, inputs: &[Vec<String>], output_arguments: &[&str], target: &Path) {
    let mut arguments = strings(&["-loglevel", "level+error"]);
    arguments.extend(inputs.iter().flatten().cloned());
    arguments.push("-y".to_string());
    arguments.extend(strings(output_arguments));
    arguments.push(target.to_string_lossy().into_owned());
    let output = ffmpeg
        .ffmpeg()
        .args(&arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .await
        .expect("ffmpeg starts");
    assert!(
        output.status.success(),
        "ffmpeg {arguments:?} failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn probe(ffmpeg: &Ffmpeg, probe: Probe) -> ProbeOutput {
    probe_with(ffmpeg, &probe).await.expect("ffprobe reads the file")
}

/// h264 with a 2 s GOP and an AC-3 (MPEG-TS-native) track, video and audio of independent
/// length: mkv routinely carries an audio track that stops before the video does.
pub(crate) async fn source(ffmpeg: &Ffmpeg, dir: &Path, video_seconds: f64, audio_seconds: f64, name: &str) -> PathBuf {
    source_with(ffmpeg, dir, video_seconds, audio_seconds, name, "ac3", 0).await
}

/// As [`source`], with the audio encoder (`ac3`, `aac`) and the number of consecutive B-frames;
/// with any, decode order differs from display order.
pub(crate) async fn source_with(
    ffmpeg: &Ffmpeg,
    dir: &Path,
    video_seconds: f64,
    audio_seconds: f64,
    name: &str,
    audio_codec: &str,
    b_frames: i32,
) -> PathBuf {
    let src = dir.join(name);
    run_ffmpeg(
        ffmpeg,
        &[
            lavfi(&format!("testsrc2=size=640x360:rate=24:duration={}", number(video_seconds))),
            lavfi(&format!("sine=frequency=440:duration={}", number(audio_seconds))),
        ],
        &[
            "-c:v", "libx264", "-preset", "ultrafast", "-bf", &b_frames.to_string(), "-g", "48", "-keyint_min", "48",
            "-c:a", audio_codec, "-b:a", "192k",
        ],
        &src,
    )
    .await;
    src
}

fn streams_of(file: &Path, kind: &str, format: Option<&str>) -> Probe {
    let probe = Probe::of(file.to_string_lossy()).show_streams().select_streams(kind);
    match format {
        Some(format) => probe.format(format),
        None => probe,
    }
}

/// Pixel format of the first video stream, e.g. `yuv420p` or `yuv420p10le`.
pub(crate) async fn pixel_format(ffmpeg: &Ffmpeg, file: &Path, format: Option<&str>) -> Option<String> {
    probe(ffmpeg, streams_of(file, "v", format)).await.first_stream_string("pix_fmt")
}

/// Re-encodes the audio of `source` to Dolby TrueHD; the video is copied.
pub(crate) async fn true_hd(ffmpeg: &Ffmpeg, source: &Path, target: &Path) -> PathBuf {
    // FFmpeg still calls its TrueHD encoder experimental.
    run_ffmpeg(
        ffmpeg,
        &[file(source)],
        &["-c:v", "copy", "-c:a", "truehd", "-ac", "2", "-strict", "experimental"],
        target,
    )
    .await;
    target.to_path_buf()
}

/// The video of `source` beside made-up sound of the given codec and channel layout.
pub(crate) async fn with_sound(ffmpeg: &Ffmpeg, source: &Path, target: &Path, codec: &str, layout: &str) -> PathBuf {
    run_ffmpeg(
        ffmpeg,
        &[file(source), lavfi(&format!("anoisesrc=r=48000:d=20:a=0.1,aformat=channel_layouts={layout}"))],
        &["-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", codec, "-strict", "experimental"],
        target,
    )
    .await;
    target.to_path_buf()
}

/// Re-encodes the audio of `source`, whose start is kept; the video is copied.
pub(crate) async fn with_codec(ffmpeg: &Ffmpeg, source: &Path, target: &Path, codec: &str) -> PathBuf {
    run_ffmpeg(ffmpeg, &[file(source)], &["-c:v", "copy", "-c:a", codec], target).await;
    target.to_path_buf()
}

/// Number of channels of the first audio stream.
pub(crate) async fn channels(ffmpeg: &Ffmpeg, file: &Path) -> i64 {
    probe(ffmpeg, streams_of(file, "a", None)).await.first_stream_long("channels").expect("an audio stream with channels")
}

/// Codec of the first audio stream, e.g. `truehd`.
pub(crate) async fn audio_codec(ffmpeg: &Ffmpeg, file: &Path) -> Option<String> {
    probe(ffmpeg, streams_of(file, "a", None)).await.first_stream_string("codec_name")
}

/// 20 s of HDR10-coloured video in AV1 or VP9 with ten bits per sample and 2 s GOPs, beside
/// AC-3. VP9 looks ahead, by which it holds pictures that are never shown.
pub(crate) async fn modern(ffmpeg: &Ffmpeg, target: &Path, encoder: &str) -> PathBuf {
    let mut output = vec!["-c:v", encoder, "-pix_fmt", "yuv420p10le", "-g", "48", "-c:a", "ac3"];
    if encoder == "libvpx-vp9" {
        output.extend([
            "-b:v", "500k", "-cpu-used", "8", "-deadline", "realtime", "-lag-in-frames", "25", "-auto-alt-ref", "1",
        ]);
    } else {
        output.extend(["-preset", "12"]);
    }
    run_ffmpeg(
        ffmpeg,
        &[
            lavfi(
                "testsrc2=size=640x360:rate=24:duration=20,\
                 setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc",
            ),
            lavfi("sine=frequency=440:duration=20"),
        ],
        &output,
        target,
    )
    .await;
    target.to_path_buf()
}

/// Whether the FFmpeg of the tests has the encoder.
pub(crate) async fn has_encoder(name: &str) -> io::Result<bool> {
    let output = tokio::process::Command::new(Path::new(FFMPEG_DIR).join("ffmpeg"))
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await?;
    Ok(String::from_utf8_lossy(&output.stdout).contains(&format!(" {name} ")))
}

/// Re-encodes the video of `source` with ten bits per sample; the audio is copied.
pub(crate) async fn ten_bit(ffmpeg: &Ffmpeg, source: &Path, target: &Path) -> PathBuf {
    run_ffmpeg(
        ffmpeg,
        &[file(source)],
        &["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le", "-g", "48", "-c:a", "copy"],
        target,
    )
    .await;
    target.to_path_buf()
}

/// Remuxes `source` with its audio delayed, or into another container, without re-encoding.
pub(crate) async fn remux(ffmpeg: &Ffmpeg, source: &Path, target: &Path, audio_delay_seconds: f64) -> PathBuf {
    let mut inputs = vec![file(source)];
    let mut output = vec!["-c", "copy"];
    if audio_delay_seconds > 0.0 {
        inputs.push(strings(&["-itsoffset", &number(audio_delay_seconds), "-i", &source.to_string_lossy()]));
        output.extend(["-map", "0:v", "-map", "1:a"]);
    }
    run_ffmpeg(ffmpeg, &inputs, &output, target).await;
    target.to_path_buf()
}

/// Presentation timestamps (seconds, exact) of every packet in a file, in file order.
pub(crate) async fn packet_times(ffmpeg: &Ffmpeg, file: &Path) -> Vec<f64> {
    probe(ffmpeg, Probe::of(file.to_string_lossy()).show_entries("packet=pts,pts_time:stream=index,time_base"))
        .await
        .packet_times()
}

/// Names of the segments with `prefix` in `dir`, in index order.
pub(crate) fn segments(dir: &Path, prefix: &str) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.starts_with(prefix) && name.ends_with(".ts") {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// All segments with `prefix` glued together the way a player reads them.
pub(crate) fn concatenate(dir: &Path, prefix: &str) -> io::Result<PathBuf> {
    // The name must not match the prefix filter, or it would append itself forever.
    let all = dir.join(format!("concat_{prefix}result"));
    let mut out = std::fs::File::create(&all)?;
    for name in segments(dir, prefix)? {
        io::copy(&mut std::fs::File::open(dir.join(name))?, &mut out)?;
    }
    Ok(all)
}

/// Number of frames FFmpeg can decode from a file.
pub(crate) async fn decodable_frames(ffmpeg: &Ffmpeg, file: &Path, format: Option<&str>) -> i64 {
    let mut question = Probe::of(file.to_string_lossy()).count_frames().show_entries("stream=nb_read_frames");
    if let Some(format) = format {
        question = question.format(format);
    }
    probe(ffmpeg, question).await.first_stream_long("nb_read_frames").unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skip() -> bool {
        if !ffmpeg_installed() {
            eprintln!("skipped: no ffmpeg in {FFMPEG_DIR}");
        }
        !ffmpeg_installed()
    }

    #[test]
    fn inputs_are_written_as_ffmpeg_reads_them() {
        assert_eq!(strings(&["-f", "lavfi", "-t", "20.000", "-i", "sine=f=440"]), lavfi_for("sine=f=440", 20_000));
        assert_eq!(strings(&["-f", "lavfi", "-t", "0.050", "-i", "sine"]), lavfi_for("sine", 50));
        assert_eq!("20.0", number(20.0));
        assert_eq!("0.25", number(0.25));
    }

    #[tokio::test]
    async fn a_source_is_what_it_says() {
        if skip() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = ffmpeg();
        assert!(supports_seek_passes(&ffmpeg) || ffmpeg.major_version() < MIN_SEEK_FFMPEG_MAJOR);
        let src = source(&ffmpeg, dir.path(), 6.0, 4.0, "src.mkv").await;

        assert_eq!(Some("yuv420p".to_string()), pixel_format(&ffmpeg, &src, None).await);
        assert_eq!(Some("ac3".to_string()), audio_codec(&ffmpeg, &src).await);
        assert_eq!(1, channels(&ffmpeg, &src).await);
        assert_eq!(144, decodable_frames(&ffmpeg, &src, None).await);
        assert_eq!(Some("yuv420p".to_string()), pixel_format(&ffmpeg, &src, Some("matroska")).await);
        assert_eq!(144, decodable_frames(&ffmpeg, &src, Some("matroska")).await);
        let times = packet_times(&ffmpeg, &src).await;
        assert!(times.len() > 144 && times.contains(&0.0), "{times:?}");
        assert!(has_encoder("libx264").await.unwrap());
        assert!(!has_encoder("no-such-encoder").await.unwrap());

        let aac = with_codec(&ffmpeg, &src, &dir.path().join("aac.mkv"), "aac").await;
        assert_eq!(Some("aac".to_string()), audio_codec(&ffmpeg, &aac).await);
        let deep = ten_bit(&ffmpeg, &src, &dir.path().join("deep.mkv")).await;
        assert_eq!(Some("yuv420p10le".to_string()), pixel_format(&ffmpeg, &deep, None).await);
        let surround = with_sound(&ffmpeg, &src, &dir.path().join("surround.mkv"), "ac3", "5.1").await;
        assert_eq!(6, channels(&ffmpeg, &surround).await);
        let lossless = true_hd(&ffmpeg, &src, &dir.path().join("truehd.mkv")).await;
        assert_eq!(Some("truehd".to_string()), audio_codec(&ffmpeg, &lossless).await);
        let late = remux(&ffmpeg, &src, &dir.path().join("late.mkv"), 0.5).await;
        assert_eq!(144, decodable_frames(&ffmpeg, &late, None).await);
        let mp4 = remux(&ffmpeg, &src, &dir.path().join("same.mp4"), 0.0).await;
        assert_eq!(144, decodable_frames(&ffmpeg, &mp4, None).await);
    }

    #[tokio::test]
    async fn a_modern_source_has_ten_bits() {
        if skip() {
            return;
        }
        for (encoder, name) in [("libsvtav1", "av1.mkv"), ("libvpx-vp9", "vp9.mkv")] {
            if !has_encoder(encoder).await.unwrap() {
                eprintln!("skipped: this ffmpeg has no {encoder}");
                continue;
            }
            let dir = tempfile::tempdir().unwrap();
            let file = modern(&ffmpeg(), &dir.path().join(name), encoder).await;
            assert_eq!(Some("yuv420p10le".to_string()), pixel_format(&ffmpeg(), &file, None).await);
        }
    }

    #[test]
    fn segments_are_glued_in_index_order() {
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in [("seg_a_001.ts", "b"), ("seg_a_000.ts", "a"), ("seg_b_000.ts", "x"), ("seg_a_002.tmp", "y")] {
            std::fs::write(dir.path().join(name), content).unwrap();
        }
        assert_eq!(vec!["seg_a_000.ts", "seg_a_001.ts"], segments(dir.path(), "seg_a_").unwrap());
        let all = concatenate(dir.path(), "seg_a_").unwrap();
        assert_eq!(dir.path().join("concat_seg_a_result"), all);
        assert_eq!("ab", std::fs::read_to_string(all).unwrap());
    }
}
