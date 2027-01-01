//! One stream to one SRT: which codecs are tried, what a failure looks like, how a language is
//! written, and the real ffmpeg on a small Matroska file.

mod common;

use std::path::Path;

use common::world::{ffmpeg_dir, has_ffmpeg};
use ister_db::rows::MediaFileStream;
use ister_disk::subtitle_extract::extractor::{self, ExtractedSubtitle, Extraction, SubtitleExtractor};
use uuid::Uuid;

const NO_FFMPEG: &str = "/nonexistent/ffmpeg/dir";

fn stream(codec_type: &str, codec_name: &str, index: i32, language: Option<&str>) -> MediaFileStream {
    MediaFileStream {
        id: Uuid::new_v4(),
        date_created: Default::default(),
        date_updated: Default::default(),
        media_file_entity_id: Uuid::new_v4(),
        stream_index: Some(index),
        codec_name: codec_name.to_string(),
        codec_type: codec_type.to_string(),
        width: 0,
        height: 0,
        path: String::new(),
        language: language.map(str::to_string),
        title: None,
        crop_x: None,
        crop_y: None,
        crop_width: None,
        crop_height: None,
        extraction_failed: None,
        profile: None,
        level: None,
        pix_fmt: None,
        color_transfer: None,
        color_primaries: None,
        frame_rate: None,
        dv_profile: None,
        dv_level: None,
        dv_compatibility: None,
    }
}

fn subtitle(codec_name: &str, index: i32, language: Option<&str>) -> MediaFileStream {
    stream("SUBTITLE", codec_name, index, language)
}

/// All streams of one local file, the way a file used to be done in one go: the subtitle
/// streams in order, each with its rank among them.
async fn extract_all(
    media_file_id: Uuid,
    streams: &[MediaFileStream],
    dir: &Path,
    ffmpeg: &str,
) -> Vec<(i32, Extraction)> {
    let extractor = SubtitleExtractor::new(Path::new(ffmpeg));
    let mut result = Vec::new();
    let subtitles = streams.iter().filter(|stream| stream.codec_type == "SUBTITLE");
    for (sub_idx, stream) in subtitles.enumerate() {
        let outcome = extractor.extract_one("/test/video.mkv", media_file_id, stream, sub_idx, dir).await;
        result.push((stream.stream_index.unwrap(), outcome));
    }
    result
}

fn extracted(outcomes: &[(i32, Extraction)]) -> Vec<ExtractedSubtitle> {
    outcomes.iter().filter_map(|(_, outcome)| outcome.clone().extracted()).collect()
}

#[tokio::test]
async fn no_streams_and_streams_that_are_no_subtitles_give_nothing() {
    let dir = tempfile::tempdir().unwrap();
    assert!(extract_all(Uuid::new_v4(), &[], dir.path(), "/usr/bin").await.is_empty());
    let video = stream("VIDEO", "h264", 0, None);
    assert!(extract_all(Uuid::new_v4(), &[video], dir.path(), "/usr/bin").await.is_empty());
}

#[tokio::test]
async fn an_srt_that_is_already_there_is_the_result() {
    let dir = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    let srt = dir.path().join(format!("{id}_5_eng.srt"));
    std::fs::write(&srt, "1\n00:00:01,000 --> 00:00:03,000\nHello\n\n").unwrap();

    let result = extract_all(id, &[subtitle("subrip", 5, Some("eng"))], dir.path(), "/usr/bin").await;

    assert_eq!(extracted(&result), [ExtractedSubtitle { srt_file: srt, language: "eng".to_string() }]);
    assert_eq!(extractor::srt_filename(id, 5, "eng"), format!("{id}_5_eng.srt"));
}

#[tokio::test]
async fn a_codec_that_cannot_be_processed_gives_nothing() {
    let dir = tempfile::tempdir().unwrap();
    for codec in ["", "unknown_codec", "subrip", "dvd_subtitle"] {
        let result = extract_all(Uuid::new_v4(), &[subtitle(codec, 0, Some("eng"))], dir.path(), NO_FFMPEG).await;
        assert!(extracted(&result).is_empty(), "{codec}");
    }
}

#[tokio::test]
async fn a_failed_extraction_is_reported_as_failed() {
    // No ffmpeg there: the attempt fails, and the caller has to record that, so that a message
    // that comes again does not try this stream once more.
    let dir = tempfile::tempdir().unwrap();
    for codec in ["subrip", "ass", "ssa", "mov_text", "webvtt", "text", "SubRip"] {
        let result = extract_all(Uuid::new_v4(), &[subtitle(codec, 0, Some("eng"))], dir.path(), NO_FFMPEG).await;
        assert_eq!(result, [(0, Extraction::Failed)], "{codec}");
    }
}

#[tokio::test]
async fn an_unsupported_codec_is_not_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    let result = extract_all(Uuid::new_v4(), &[subtitle("unknown_codec", 0, Some("eng"))], dir.path(), NO_FFMPEG).await;
    assert_eq!(result, [(0, Extraction::Unsupported)]);
}

#[tokio::test]
async fn an_srt_that_is_there_is_not_a_failure_whatever_the_codec() {
    let dir = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    std::fs::write(dir.path().join(format!("{id}_0_eng.srt")), "srt").unwrap();
    let result = extract_all(id, &[subtitle("dvd_subtitle", 0, Some("eng"))], dir.path(), NO_FFMPEG).await;
    assert_eq!(extracted(&result).len(), 1);
}

#[tokio::test]
async fn the_language_is_normalized() {
    assert_eq!(extractor::normalize_language(None), "und");
    assert_eq!(extractor::normalize_language(Some("fre")), "fra");
    assert_eq!(extractor::normalize_language(Some("dut")), "nld");
    assert_eq!(extractor::normalize_language(Some("nld")), "nld");
    for (input, expected) in [(None, "und"), (Some("   "), "und"), (Some("ger"), "deu"), (Some("xyz-invented"), "xyz-invented")] {
        let dir = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        std::fs::write(dir.path().join(format!("{id}_0_{expected}.srt")), "srt").unwrap();
        let result = extract_all(id, &[subtitle("subrip", 0, input)], dir.path(), "/usr/bin").await;
        let found = extracted(&result);
        assert_eq!(found.len(), 1, "{input:?}");
        assert_eq!(found[0].language, expected);
    }
}

#[tokio::test]
async fn picture_subtitles_are_neither_extracted_nor_failed() {
    // The transcoder serves those as pictures; there is nothing to do here.
    let dir = tempfile::tempdir().unwrap();
    for codec in ["dvd_subtitle", "dvdsub", "hdmv_pgs_subtitle", "pgssub", "dvb_subtitle"] {
        let stream = subtitle(codec, 0, Some("eng"));
        assert!(!extractor::is_extractable(&stream), "{codec}");
        let result = extract_all(Uuid::new_v4(), &[stream], dir.path(), NO_FFMPEG).await;
        assert_eq!(result, [(0, Extraction::Unsupported)], "{codec}");
    }
    assert!(extractor::is_extractable(&subtitle("ASS", 0, None)));
    assert!(!extractor::is_extractable(&stream("AUDIO", "subrip", 0, None)));
    assert!(!extractor::is_extractable(&subtitle("", 0, None)));
}

#[tokio::test]
async fn several_streams_each_get_their_own_outcome() {
    let dir = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    std::fs::write(dir.path().join(format!("{id}_1_jpn.srt")), "srt").unwrap();
    let streams = [
        stream("AUDIO", "aac", 0, None),
        subtitle("ass", 1, Some("jpn")),
        subtitle("unknown_format", 2, Some("fra")),
    ];
    let result = extract_all(id, &streams, dir.path(), "/usr/bin").await;
    let found = extracted(&result);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].language, "jpn");

    std::fs::write(dir.path().join(format!("{id}_1_eng.srt")), "srt1").unwrap();
    std::fs::write(dir.path().join(format!("{id}_2_fra.srt")), "srt2").unwrap();
    let streams = [stream("AUDIO", "aac", 0, None), subtitle("subrip", 1, Some("eng")), subtitle("subrip", 2, Some("fra"))];
    assert_eq!(extracted(&extract_all(id, &streams, dir.path(), "/usr/bin").await).len(), 2);
}

#[test]
fn the_stream_is_mapped_by_its_rank_and_a_url_gets_the_reconnect_options() {
    assert_eq!(
        extractor::arguments("/tv/a.mkv", 2, Path::new("/tmp/x/a_3_eng.srt")),
        ["-loglevel", "error", "-i", "/tv/a.mkv", "-y", "-map", "0:s:2", "-c:s", "srt", "/tmp/x/a_3_eng.srt"]
    );
    let url = "http://owner:8080/mediaFile/1/download?token=t";
    let arguments = extractor::arguments(url, 0, Path::new("/tmp/a.srt"));
    assert_eq!(arguments[2..12], ["-reconnect", "1", "-reconnect_on_network_error", "1", "-reconnect_streamed", "1",
        "-reconnect_delay_max", "30", "-i", url]);
}

/// The real thing: a Matroska file with sound, a SubRip and an ASS stream.
#[tokio::test]
async fn ffmpeg_writes_the_stream_of_that_rank_as_srt() {
    if !has_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mkv = common_mkv(dir.path());
    let out = dir.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let extractor = SubtitleExtractor::new(&ffmpeg_dir());
    let id = Uuid::new_v4();

    let first = extractor.extract_one(mkv.to_str().unwrap(), id, &subtitle("subrip", 1, Some("eng")), 0, &out).await;
    let second = extractor.extract_one(mkv.to_str().unwrap(), id, &subtitle("ass", 2, Some("dut")), 1, &out).await;

    let first = first.extracted().unwrap();
    assert_eq!(first.srt_file, out.join(format!("{id}_1_eng.srt")));
    let text = std::fs::read_to_string(&first.srt_file).unwrap();
    assert!(text.contains("00:00:00,100 --> 00:00:00,900") && text.contains("Hello"), "{text}");
    let second = second.extracted().unwrap();
    assert_eq!(second.language, "nld");
    assert_eq!(second.srt_file, out.join(format!("{id}_2_nld.srt")));
    let text = std::fs::read_to_string(&second.srt_file).unwrap();
    assert!(text.contains("Hallo") && !text.contains("Hello"), "{text}");

    // A rank the file does not have: ffmpeg fails.
    let none = extractor.extract_one(mkv.to_str().unwrap(), id, &subtitle("subrip", 3, Some("fra")), 2, &out).await;
    assert_eq!(none, Extraction::Failed);
}

/// `a.mkv` with streams 0 = sound, 1 = SubRip "Hello" (eng), 2 = ASS "Hallo" (dut).
fn common_mkv(dir: &Path) -> std::path::PathBuf {
    let (english, dutch, mkv) = (dir.join("en.srt"), dir.join("nl.srt"), dir.join("a.mkv"));
    std::fs::write(&english, "1\n00:00:00,100 --> 00:00:00,900\nHello\n\n").unwrap();
    std::fs::write(&dutch, "1\n00:00:00,200 --> 00:00:00,800\nHallo\n\n").unwrap();
    let status = std::process::Command::new(ffmpeg_dir().join("ffmpeg"))
        .args(["-loglevel", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=1", "-i"])
        .arg(&english)
        .arg("-i")
        .arg(&dutch)
        .args(["-map", "0:a", "-map", "1:s", "-map", "2:s", "-c:a", "libopus", "-c:s:0", "subrip", "-c:s:1", "ass"])
        .args(["-metadata:s:s:0", "language=eng", "-metadata:s:s:1", "language=dut", "-y"])
        .arg(&mkv)
        .status()
        .unwrap();
    assert!(status.success());
    mkv
}
