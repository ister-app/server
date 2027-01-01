//! The colours of an HDR file in the re-encoded variants, on the real FFmpeg.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use ister_core::ffmpeg::Ffmpeg;
use regex::Regex;
use tempfile::TempDir;

use super::test_support::{real_settings, service, stop_copy_passes};
use super::{HlsTranscodeService, PassRange};
use crate::ffprobe::FfprobeService;
use crate::{VideoQuality, test_media, tone_map};

struct Fixture {
    temp_dir: TempDir,
    ffmpeg: Arc<Ffmpeg>,
    service: Arc<HlsTranscodeService>,
}

/// The fixture, or `None` when these tests cannot run here.
fn set_up() -> Option<Fixture> {
    if !test_media::ffmpeg_installed() {
        eprintln!("skipped: ffmpeg not installed");
        return None;
    }
    let ffmpeg = Arc::new(test_media::ffmpeg());
    for filter in tone_map::NEEDED_FILTERS {
        if !ffmpeg.has_filter(filter) {
            eprintln!("skipped: this FFmpeg has no {filter}");
            return None;
        }
    }
    let temp_dir = tempfile::tempdir().unwrap();
    let service = service(&ffmpeg, temp_dir.path());
    Some(Fixture { temp_dir, ffmpeg, service })
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl Fixture {
    fn dir(&self) -> &Path {
        self.temp_dir.path()
    }

    fn probes(&self) -> FfprobeService {
        FfprobeService::new(&self.ffmpeg, &real_settings(self.dir()))
    }

    /// Four seconds of about the red of 100 nits, by the numbers HDR10 keeps it as: a dull
    /// brown to who reads it as BT.709.
    async fn hdr(&self) -> PathBuf {
        let file = self.dir().join("hdr.mkv");
        test_media::run_ffmpeg(
            &self.ffmpeg,
            &[test_media::lavfi("color=c=0x734A2B:size=640x360:rate=24:duration=4")],
            &[
                "-vf",
                "scale=out_color_matrix=bt2020:out_range=tv,format=yuv420p10le,\
                 setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc:range=tv",
                "-c:v", "libx264", "-preset", "ultrafast", "-g", "48", "-keyint_min", "48",
            ],
            &file,
        )
        .await;
        file
    }

    /// The mean saturation of the first picture of `video`.
    async fn saturation(&self, video: &Path) -> f64 {
        let output = self
            .ffmpeg
            .ffmpeg()
            .args(["-v", "error", "-i"])
            .arg(video)
            .args(["-frames:v", "1", "-vf", "signalstats,metadata=print:file=-", "-f", "null", "-"])
            .stdin(Stdio::null())
            .output()
            .await
            .expect("ffmpeg starts");
        let told = format!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        let found = Regex::new(r"SATAVG=([0-9.]+)").unwrap().captures(&told).map(|found| found[1].parse::<f64>().unwrap());
        found.unwrap_or_else(|| panic!("{told}"))
    }

    async fn tear_down(self) {
        stop_copy_passes(&self.service).await;
    }
}

#[tokio::test]
async fn hdr_is_found_where_only_the_picture_says_it() {
    let Some(f) = set_up() else { return };
    let file = f.dir().join("picture.mkv");
    test_media::run_ffmpeg(
        &f.ffmpeg,
        &[test_media::lavfi("color=c=red:size=320x180:rate=24:duration=1")],
        &[
            "-pix_fmt", "yuv420p10le", "-c:v", "libx265", "-x265-params",
            "log-level=error:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc", "-colorspace", "bt2020nc",
        ],
        &file,
    )
    .await;

    assert_eq!(Some("smpte2084".to_string()), f.probes().get_color_transfer(&text(&file)).await.unwrap());
    f.tear_down().await;
}

#[tokio::test]
async fn hdr_keeps_its_colours_when_it_is_re_encoded() {
    let Some(f) = set_up() else { return };
    let source = f.hdr().await;
    assert_eq!(Some("smpte2084".to_string()), f.probes().get_color_transfer(&text(&source)).await.unwrap());
    let cache_dir = f.dir().join("cache");

    f.service.start_video_pass(&text(&source), &cache_dir, VideoQuality::Q480p, false, PassRange::whole()).await.unwrap();

    let segment = cache_dir.join("seg_video_480p_00000.ts");
    assert!(segment.exists());
    let shown = f.saturation(&segment).await;
    let untouched = f.saturation(&source).await / 4.0; // the source counts in 10 bits
    assert!(shown > untouched * 1.3, "saturation {shown}, without tone mapping {untouched}");
    f.tear_down().await;
}
