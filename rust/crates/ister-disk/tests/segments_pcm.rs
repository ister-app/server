//! The real ffmpeg against a WAV written here: decode, fingerprint and match, end to end.

mod common;
mod segments_support;

use common::world::{ffmpeg_dir, has_ffmpeg};
use ister_disk::segments::fingerprint;
use ister_disk::segments::matcher;
use ister_disk::segments::pcm::{self, AudioPcmReader, PcmSource, SAMPLE_RATE};
use segments_support::{concat, melody, write_wav};

fn hop_ms() -> i64 {
    fingerprint::hop_millis(SAMPLE_RATE)
}

#[tokio::test]
async fn decoded_window_matches_the_original_audio() {
    if !has_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let original = melody(30_000, 7);
    let wav = dir.path().join("episode.wav");
    write_wav(&wav, &original);

    let decoded = AudioPcmReader::new(&ffmpeg_dir()).read_mono_pcm(wav.to_str().unwrap(), 0, 30_000).await;

    assert!(decoded.len() > 25 * SAMPLE_RATE as usize, "decoded window too short: {}", decoded.len());
    // Same rate, same layout: the samples come back as they went in.
    assert_eq!(decoded, original);
    let run = matcher::longest_common_run(
        &fingerprint::fingerprint(&original, SAMPLE_RATE),
        &fingerprint::fingerprint(&decoded, SAMPLE_RATE),
        hop_ms(),
    )
    .expect("decoded audio does not match the original");
    assert!(run.length_ms() >= 25_000, "matched only {}ms", run.length_ms());
}

#[tokio::test]
async fn offset_selects_the_requested_window() {
    if !has_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let second = melody(20_000, 2);
    let wav = dir.path().join("twopart.wav");
    write_wav(&wav, &concat(&[&melody(20_000, 1), &second]));

    let decoded_tail = AudioPcmReader::new(&ffmpeg_dir()).read_mono_pcm(wav.to_str().unwrap(), 20_000, 20_000).await;

    let run = matcher::longest_common_run(
        &fingerprint::fingerprint(&second, SAMPLE_RATE),
        &fingerprint::fingerprint(&decoded_tail, SAMPLE_RATE),
        hop_ms(),
    );
    assert!(run.is_some_and(|run| run.length_ms() >= 15_000), "the tail window should match the second melody");
}

#[tokio::test]
async fn a_decode_that_fails_gives_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.wav");
    if has_ffmpeg() {
        let reader = AudioPcmReader::new(&ffmpeg_dir());
        assert!(reader.read_mono_pcm(missing.to_str().unwrap(), 0, 1_000).await.is_empty());
        // Nothing is asked of ffmpeg for a window without a length.
        assert!(reader.read_mono_pcm(missing.to_str().unwrap(), 0, 0).await.is_empty());
    }
    let no_ffmpeg = AudioPcmReader::new(std::path::Path::new("/nonexistent/ffmpeg/dir"));
    assert!(no_ffmpeg.read_mono_pcm(missing.to_str().unwrap(), 0, 1_000).await.is_empty());
}

#[test]
fn the_window_is_sought_on_the_input_and_a_url_gets_the_reconnect_options() {
    assert_eq!(
        pcm::arguments("/tv/a.mkv", 1_500, 240_000),
        [
            "-loglevel", "error", "-ss", "1500ms", "-i", "/tv/a.mkv", "-f", "s16le", "-map", "0:a:0", "-ac", "1",
            "-ar", "16000", "-t", "240000ms", "pipe:1"
        ]
    );
    let url = "http://owner:8080/mediaFile/1/download?token=t";
    assert_eq!(
        pcm::arguments(url, 0, 1)[..13],
        [
            "-loglevel", "error", "-reconnect", "1", "-reconnect_on_network_error", "1", "-reconnect_streamed", "1",
            "-reconnect_delay_max", "30", "-ss", "0ms", "-i"
        ]
    );
}
