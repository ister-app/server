//! Burned-in subtitles on the real FFmpeg: the subtitle is in the picture at the right time, also
//! in a pass that begins halfway, and such a pass still writes the segments a pass from zero does.
//!
//! The source is plain grey, so a picture with a subtitle in it is told from one without by its
//! brightest pixel. The first picture of segment `i` sits at `2 i` seconds.
//!
//! On an FFmpeg older than 9, or one without libass, these tests skip; where
//! `ISTER_REQUIRE_SEEK_TESTS` is set they do not.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use ister_core::ffmpeg::Ffmpeg;
use regex::Regex;
use tempfile::TempDir;
use uuid::Uuid;

use super::test_support::{service, stop_copy_passes};
use super::{BurnInRequest, HlsTranscodeService, PassRange};
use crate::bitmapsub::test_streams::PgsStreamBuilder;
use crate::{StreamRole, VideoQuality, burn_in, test_media};

const TICK: f64 = 2.0 / 90000.0;
const HALFWAY: i32 = 5;
const ASS_STREAM: i32 = 2;
const PGS_STREAM: i32 = 3;

/// Luma of the grey background is about 126; yellow text and a white rectangle are far above.
const SUBTITLE_LUMA: i32 = 180;

const CUES_ASS: &str = "\
[Script Info]
ScriptType: v4.00+
PlayResX: 640
PlayResY: 360

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Sans,60,&H0000FFFF,&H000000FF,&H00000000,&H00000000,1,0,0,0,100,100,0,0,1,2,0,8,10,10,10,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:09.00,0:00:13.00,Default,,0,0,0,,HELLO HELLO
Dialogue: 0,0:00:16.50,0:00:19.90,Default,,0,0,0,,AGAIN AGAIN
";

const CUES_SRT: &str = "\
1
00:00:09,000 --> 00:00:13,000
<font color=\"#ffff00\">HELLO HELLO</font>

2
00:00:16,500 --> 00:00:19,900
<font color=\"#ffff00\">AGAIN AGAIN</font>
";

struct Fixture {
    temp_dir: TempDir,
    ffmpeg: Arc<Ffmpeg>,
    service: Arc<HlsTranscodeService>,
    from_zero: PathBuf,
    from_halfway: PathBuf,
    stream_id: Uuid,
    prefix: String,
}

/// The fixture, or `None` when these tests cannot run here.
fn set_up() -> Option<Fixture> {
    if !test_media::ffmpeg_installed() {
        eprintln!("skipped: ffmpeg not installed");
        return None;
    }
    let ffmpeg = Arc::new(test_media::ffmpeg());
    if !test_media::supports_seek_passes(&ffmpeg) {
        eprintln!("skipped: passes that begin halfway need FFmpeg 9 or newer");
        return None;
    }
    if !ffmpeg.has_filter("subtitles") {
        // Like the seek tests: where the released FFmpeg is tested, a skip would mean nothing was.
        assert!(
            std::env::var_os("ISTER_REQUIRE_SEEK_TESTS").is_none(),
            "The FFmpeg of the images must have libass (the subtitles filter)"
        );
        eprintln!("skipped: this FFmpeg was built without libass");
        return None;
    }
    let temp_dir = tempfile::tempdir().unwrap();
    let service = service(&ffmpeg, temp_dir.path());
    let from_zero = temp_dir.path().join("from-zero");
    // What a filter graph trips over when a path is not escaped for it.
    let from_halfway = temp_dir.path().join("from [halfway], it's: odd");
    std::fs::create_dir(&from_zero).unwrap();
    std::fs::create_dir(&from_halfway).unwrap();
    let stream_id = Uuid::new_v4();
    let prefix = format!("seg_video_{}_", burn_in::label(VideoQuality::Q480p, stream_id));
    Some(Fixture { temp_dir, ffmpeg, service, from_zero, from_halfway, stream_id, prefix })
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl Fixture {
    fn dir(&self) -> &Path {
        self.temp_dir.path()
    }

    /// 20 s of grey with 2 s GOPs, a tone, an ASS subtitle (stream 2) and a PGS subtitle
    /// (stream 3). Both show something from 9 to 13 s and from 16.5 s on.
    async fn source(&self) -> PathBuf {
        let ass = self.dir().join("cues.ass");
        std::fs::write(&ass, CUES_ASS).unwrap();
        let pgs = PgsStreamBuilder::new(640, 360)
            .clear(0) // so the stream starts at zero, like the film
            .show(9000, 100, 250, 300, 60, 235, 128, 128, 255)
            .clear(13000)
            .show(16500, 100, 40, 300, 60, 235, 128, 128, 255)
            .clear(19900)
            .build();
        let sup = self.dir().join("cues.sup");
        std::fs::write(&sup, pgs).unwrap();
        let src = self.dir().join("src.mkv");
        test_media::run_ffmpeg(
            &self.ffmpeg,
            &[
                test_media::lavfi("color=c=gray:size=640x360:rate=24:duration=20"),
                test_media::lavfi("sine=frequency=440:duration=20"),
                test_media::file(&ass),
                test_media::file(&sup),
            ],
            &[
                "-map", "0", "-map", "1", "-map", "2", "-map", "3", "-c:v", "libx264", "-preset", "ultrafast", "-g", "48",
                "-keyint_min", "48", "-c:a", "ac3", "-c:s:0", "ass", "-c:s:1", "copy",
            ],
            &src,
        )
        .await;
        src
    }

    fn text(&self, external_srt: Option<&Path>) -> BurnInRequest {
        BurnInRequest {
            source: burn_in::Source { stream_id: self.stream_id, bitmap: false, stream_index: ASS_STREAM, video_width: Some(640) },
            external_srt: external_srt.map(Path::to_path_buf),
        }
    }

    fn bitmap(&self) -> BurnInRequest {
        BurnInRequest {
            source: burn_in::Source { stream_id: self.stream_id, bitmap: true, stream_index: PGS_STREAM, video_width: Some(640) },
            external_srt: None,
        }
    }

    async fn segment_count(&self, src: &Path) -> usize {
        self.service.grid_for(&text(src), StreamRole::VideoEncode).await.unwrap().segment_count()
    }

    async fn burn(&self, src: &Path, dir: &Path, request: &BurnInRequest, range: PassRange) {
        self.service.start_burn_in_video_pass(&text(src), dir, VideoQuality::Q480p, request, false, range).await.unwrap();
    }

    /// Whether the first picture of a segment has something bright in it.
    async fn subtitle_in(&self, dir: &Path, segment: i32) -> bool {
        let file = dir.join(format!("{}{segment:05}.ts", self.prefix));
        let output = self
            .ffmpeg
            .ffmpeg()
            .args(["-v", "error", "-i"])
            .arg(&file)
            .args(["-frames:v", "1", "-vf", "signalstats,metadata=print:key=lavfi.signalstats.YMAX:file=-", "-f", "null", "-"])
            .stdin(Stdio::null())
            .output()
            .await
            .expect("ffmpeg starts");
        let told = format!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        let brightest = Regex::new(r"YMAX=(\d+)").unwrap().captures(&told).map(|found| found[1].parse::<i32>().unwrap());
        let Some(brightest) = brightest else { panic!("no brightness measured for {}: {told}", file.display()) };
        brightest > SUBTITLE_LUMA
    }

    async fn assert_same_times_from(&self, start: i32, segment_count: usize) {
        let halfway = test_media::segments(&self.from_halfway, &self.prefix).unwrap();
        assert_eq!(
            segment_count - start as usize,
            halfway.len(),
            "the pass from segment {start} must write exactly the segments from there: {halfway:?}"
        );
        for i in start as usize..segment_count {
            let name = format!("{}{i:05}.ts", self.prefix);
            let expected = test_media::packet_times(&self.ffmpeg, &self.from_zero.join(&name)).await;
            let actual = test_media::packet_times(&self.ffmpeg, &self.from_halfway.join(&name)).await;
            assert_eq!(expected.len(), actual.len(), "packet count of {name}");
            for (p, (expected, actual)) in expected.iter().zip(&actual).enumerate() {
                assert!((expected - actual).abs() <= TICK, "packet {p} of {name}: expected {expected}, got {actual}");
            }
        }
    }

    async fn tear_down(self) {
        stop_copy_passes(&self.service).await;
    }
}

#[tokio::test]
async fn embedded_text_is_in_the_picture_when_its_cue_is() {
    let Some(f) = set_up() else { return };
    let src = f.source().await;
    let count = f.segment_count(&src).await;
    assert_eq!(10, count);

    f.burn(&src, &f.from_zero, &f.text(None), PassRange::whole()).await;

    assert_eq!(count, test_media::segments(&f.from_zero, &f.prefix).unwrap().len());
    assert!(!f.subtitle_in(&f.from_zero, 0).await);
    assert!(!f.subtitle_in(&f.from_zero, 4).await);
    assert!(f.subtitle_in(&f.from_zero, 5).await, "10 s lies in the cue from 9 to 13 s");
    assert!(f.subtitle_in(&f.from_zero, 6).await);
    assert!(!f.subtitle_in(&f.from_zero, 7).await);
    assert!(f.subtitle_in(&f.from_zero, 9).await, "18 s lies in the cue from 16.5 s on");
    f.tear_down().await;
}

#[tokio::test]
async fn embedded_text_from_halfway_matches_the_pass_from_zero() {
    let Some(f) = set_up() else { return };
    let src = f.source().await;
    let count = f.segment_count(&src).await;

    f.burn(&src, &f.from_zero, &f.text(None), PassRange::whole()).await;
    f.burn(&src, &f.from_halfway, &f.text(None), PassRange::from(HALFWAY)).await;

    f.assert_same_times_from(HALFWAY, count).await;
    // The cue the pass begins in the middle of is there from its first picture on.
    assert!(f.subtitle_in(&f.from_halfway, 5).await);
    assert!(f.subtitle_in(&f.from_halfway, 6).await);
    assert!(!f.subtitle_in(&f.from_halfway, 7).await);
    assert!(f.subtitle_in(&f.from_halfway, 9).await);
    f.tear_down().await;
}

#[tokio::test]
async fn external_srt_is_burned_in_from_a_copy_in_the_cache_dir() {
    let Some(f) = set_up() else { return };
    let src = f.source().await;
    let srt_dir = f.dir().join("Show (2018), it's [here]");
    std::fs::create_dir(&srt_dir).unwrap();
    let srt = srt_dir.join("s01e01.nl.srt");
    std::fs::write(&srt, CUES_SRT).unwrap();

    f.burn(&src, &f.from_halfway, &f.text(Some(&srt)), PassRange::from(HALFWAY)).await;

    assert!(f.from_halfway.join(format!("burn_{}.srt", f.stream_id)).exists());
    assert!(f.subtitle_in(&f.from_halfway, 5).await);
    assert!(!f.subtitle_in(&f.from_halfway, 7).await);
    assert!(f.subtitle_in(&f.from_halfway, 9).await);
    f.tear_down().await;
}

#[tokio::test]
async fn bitmap_subtitle_is_in_the_picture_when_its_cue_is() {
    let Some(f) = set_up() else { return };
    let src = f.source().await;
    let count = f.segment_count(&src).await;

    f.burn(&src, &f.from_zero, &f.bitmap(), PassRange::whole()).await;

    assert_eq!(count, test_media::segments(&f.from_zero, &f.prefix).unwrap().len());
    assert!(!f.subtitle_in(&f.from_zero, 4).await);
    assert!(f.subtitle_in(&f.from_zero, 5).await);
    assert!(f.subtitle_in(&f.from_zero, 6).await);
    assert!(!f.subtitle_in(&f.from_zero, 7).await);
    assert!(f.subtitle_in(&f.from_zero, 9).await);
    f.tear_down().await;
}

#[tokio::test]
async fn bitmap_subtitle_from_halfway_matches_the_pass_from_zero() {
    let Some(f) = set_up() else { return };
    let src = f.source().await;
    let count = f.segment_count(&src).await;

    f.burn(&src, &f.from_zero, &f.bitmap(), PassRange::whole()).await;
    f.burn(&src, &f.from_halfway, &f.bitmap(), PassRange::from(HALFWAY)).await;

    f.assert_same_times_from(HALFWAY, count).await;
    // The picture that was already on screen where the pass begins is not known to it (the
    // same as in any player after a seek); every picture that begins after that is there.
    assert!(!f.subtitle_in(&f.from_halfway, 7).await);
    assert!(f.subtitle_in(&f.from_halfway, 9).await);
    f.tear_down().await;
}
