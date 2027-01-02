//! Everything around the vipsthumbnail and exiftool calls, without either: a shell script stands
//! in for the binary, records its arguments and "decodes" by copying the source to the target.
//! What libvips itself makes of a file is not this test's business. The frame of a video comes
//! from the real ffmpeg.

// The stand-ins are shell scripts.
#![cfg(unix)]


mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use common::world;
use ister_disk::photo_library::{ChildProcessTools, ExifTool, PhotoPreviews, PhotoSettings, PhotoTools, delete_quietly};
use tempfile::TempDir;

const FAKE_VIPSTHUMBNAIL: &str = r#"#!/bin/sh
here=$(dirname "$0")
printf '%s\n' "$@" > "$here/args.txt"
target="${7%%\[*}"
case "$(cat "$here/mode")" in
  fail) echo "no known loader for this file" >&2; exit 1 ;;
  nothing) exit 0 ;;
  *) cp "$1" "$target" ;;
esac
"#;

struct Fixture {
    dir: TempDir,
    tmp_dir: PathBuf,
    source: PathBuf,
    tool: PathBuf,
    /// One test at a time writes and runs scripts: a script that is still open for writing in
    /// a child another test forked at that moment cannot be executed ("Text file busy").
    _alone: std::sync::MutexGuard<'static, ()>,
}

static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl Fixture {
    fn new() -> Option<Self> {
        if !Path::new("/bin/sh").is_file() {
            return None;
        }
        let alone = ALONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let tool = script(dir.path(), "fake-vipsthumbnail", FAKE_VIPSTHUMBNAIL);
        let source = dir.path().join("IMG_1.heic");
        std::fs::write(&source, "decoded picture").unwrap();
        // created on first use
        let tmp_dir = dir.path().join("tmp/nested");
        let fixture = Self { dir, tmp_dir, source, tool, _alone: alone };
        fixture.mode("copy");
        Some(fixture)
    }

    fn previews(&self, preview_size: u32) -> PhotoPreviews {
        let ffmpeg = world::ffmpeg_dir().join("ffmpeg");
        PhotoPreviews::new(self.tool.to_str().unwrap(), preview_size, ffmpeg, &self.tmp_dir)
    }

    fn mode(&self, mode: &str) {
        std::fs::write(self.dir.path().join("mode"), mode).unwrap();
    }

    fn tool_arguments(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("args.txt")).unwrap().lines().map(str::to_string).collect()
    }

    fn files_in_tmp_dir(&self) -> Vec<String> {
        match std::fs::read_dir(&self.tmp_dir) {
            Ok(entries) => entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Two seconds of test picture.
    fn video(&self) -> PathBuf {
        let video = self.dir.path().join("clip.mp4");
        let made = std::process::Command::new(world::ffmpeg_dir().join("ffmpeg"))
            .args(["-loglevel", "error", "-f", "lavfi", "-i", "testsrc=duration=2:size=160x120:rate=10", "-y"])
            .arg(&video)
            .status()
            .unwrap();
        assert!(made.success());
        video
    }
}

fn script(dir: &Path, name: &str, content: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, content).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[tokio::test]
async fn the_preview_of_an_image_is_shrunk_to_the_preview_size_and_stripped_of_metadata() {
    let Some(fixture) = Fixture::new() else { return };

    let preview = fixture.previews(1024).preview_of_image(&fixture.source).await.unwrap();

    assert_eq!(std::fs::read_to_string(&preview).unwrap(), "decoded picture");
    assert_eq!(preview.parent().unwrap(), fixture.tmp_dir);
    let name = preview.file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with("photo-preview-") && name.ends_with(".jpg"), "{name}");
    // ">" = only ever shrink; strip = no EXIF (and no location) in a derivative
    assert_eq!(
        fixture.tool_arguments(),
        [
            fixture.source.to_str().unwrap(),
            "--size",
            "1024x1024>",
            "--export-profile",
            "srgb",
            "-o",
            &format!("{}[Q=85,strip,optimize_coding]", preview.display()),
        ]
    );
}

#[tokio::test]
async fn the_full_size_jpeg_keeps_the_size_at_a_higher_quality() {
    let Some(fixture) = Fixture::new() else { return };

    let full = fixture.previews(2048).full_size_jpeg(&fixture.source).await.unwrap();

    assert_eq!(std::fs::read_to_string(&full).unwrap(), "decoded picture");
    let arguments = fixture.tool_arguments();
    assert!(arguments.contains(&"100000x100000>".to_string()));
    assert!(arguments.contains(&format!("{}[Q=90,strip,optimize_coding]", full.display())));
}

#[tokio::test]
async fn a_file_the_tool_cannot_decode_fails_and_leaves_no_temp_file() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.mode("fail");

    let error = fixture.previews(2048).preview_of_image(&fixture.source).await.unwrap_err();

    let message = error.to_string();
    assert!(message.contains("exited with 1") && message.contains("no known loader for this file"), "{message}");
    assert!(!error.tool_missing());
    assert!(fixture.files_in_tmp_dir().is_empty());
}

#[tokio::test]
async fn a_tool_that_writes_nothing_counts_as_a_failure() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.mode("nothing");

    let error = fixture.previews(2048).preview_of_image(&fixture.source).await.unwrap_err();

    assert_eq!(error.to_string(), format!("vipsthumbnail wrote nothing for {}", fixture.source.display()));
    assert!(fixture.files_in_tmp_dir().is_empty());
}

#[tokio::test]
async fn a_missing_tool_is_recognisable_as_such_and_leaves_no_temp_file() {
    let Some(fixture) = Fixture::new() else { return };
    let not_installed = fixture.dir.path().join("not-installed");
    let previews = PhotoPreviews::new(not_installed.to_str().unwrap(), 2048, "/usr/bin/ffmpeg", &fixture.tmp_dir);

    // what the photo handler fails the event on, instead of marking the photo undecodable
    let error = previews.full_size_jpeg(&fixture.source).await.unwrap_err();

    assert!(error.tool_missing());
    assert!(error.to_string().starts_with("Cannot run program"), "{error}");
    assert!(fixture.files_in_tmp_dir().is_empty());
}

#[tokio::test]
async fn the_preview_of_a_video_is_a_grabbed_frame_scaled_like_a_photo() {
    let Some(fixture) = Fixture::new() else { return };
    if !world::has_ffmpeg() {
        return;
    }
    let video = fixture.video();

    let preview = fixture.previews(2048).preview_of_video(video.to_str().unwrap(), 1_500).await.unwrap();

    // the fake thumbnailer copies what it was given: the frame ffmpeg wrote, a JPEG
    assert_eq!(std::fs::read(&preview).unwrap()[..3], [0xFF, 0xD8, 0xFF]);
    let arguments = fixture.tool_arguments();
    assert!(arguments.contains(&"2048x2048>".to_string()));
    // the grabbed frame itself is gone, only the preview is left for the caller
    assert_eq!(fixture.files_in_tmp_dir(), [preview.file_name().unwrap().to_str().unwrap()]);
    assert!(arguments[0].contains("photo-frame-"), "{}", arguments[0]);
}

#[tokio::test]
async fn a_video_ffmpeg_gets_no_frame_out_of_fails() {
    let Some(fixture) = Fixture::new() else { return };
    // an ffmpeg that "succeeds" without writing anything
    let ffmpeg = script(fixture.dir.path(), "fake-ffmpeg", "#!/bin/sh\nexit 0\n");
    let previews = PhotoPreviews::new(fixture.tool.to_str().unwrap(), 2048, ffmpeg, &fixture.tmp_dir);

    let error = previews.preview_of_video("/photos/anna/clip.mov", 1_000).await.unwrap_err();

    assert_eq!(error.to_string(), "ffmpeg produced no frame for /photos/anna/clip.mov");
    assert!(!error.tool_missing());
    assert!(fixture.files_in_tmp_dir().is_empty());
}

#[tokio::test]
async fn a_position_past_the_end_of_a_video_gives_no_preview() {
    let Some(fixture) = Fixture::new() else { return };
    if !world::has_ffmpeg() {
        return;
    }
    let video = fixture.video();

    let error = fixture.previews(2048).preview_of_video(video.to_str().unwrap(), 60_000).await.unwrap_err();

    assert!(!error.tool_missing());
    assert!(fixture.files_in_tmp_dir().is_empty());
}

#[tokio::test]
async fn a_frame_grab_that_blows_up_is_a_failure_of_the_file() {
    let Some(fixture) = Fixture::new() else { return };
    if !world::has_ffmpeg() {
        return;
    }

    let error = fixture.previews(2048).preview_of_video("/photos/anna/clip.mov", 1_000).await.unwrap_err();

    let message = error.to_string();
    assert!(message.starts_with("Cannot grab a frame of /photos/anna/clip.mov: "), "{message}");
    assert!(message.contains("exited with"), "{message}");
    assert!(!error.tool_missing());
    assert!(fixture.files_in_tmp_dir().is_empty());
}

#[tokio::test]
async fn the_blur_hash_is_computed_from_a_tiny_copy_that_is_removed_again() {
    let Some(fixture) = Fixture::new() else { return };
    let mut picture = image::RgbImage::new(32, 24);
    for (x, _, pixel) in picture.enumerate_pixels_mut() {
        *pixel = image::Rgb(if x < 16 { [255, 200, 0] } else { [0, 0, 255] });
    }
    let preview = fixture.dir.path().join("preview.jpg");
    picture.save(&preview).unwrap();

    let blur_hash = fixture.previews(2048).blur_hash(&preview).await.unwrap();

    assert!(blur_hash.trim().len() >= 6, "{blur_hash}");
    assert!(fixture.tool_arguments().contains(&"32x32>".to_string()));
    assert!(fixture.files_in_tmp_dir().is_empty());
    assert!(preview.exists());
}

#[tokio::test]
async fn a_blur_hash_that_cannot_be_computed_is_none_never_an_error() {
    let Some(fixture) = Fixture::new() else { return };
    let previews = fixture.previews(2048);
    fixture.mode("fail");
    assert_eq!(previews.blur_hash(&fixture.source).await, None);

    // decodable by the tool, but what comes out is no image
    fixture.mode("copy");
    assert_eq!(previews.blur_hash(&fixture.source).await, None);
    assert!(fixture.files_in_tmp_dir().is_empty());
}

#[tokio::test]
async fn delete_quietly_removes_a_file_and_shrugs_at_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("leftover.jpg");
    std::fs::write(&file, "x").unwrap();

    delete_quietly(&file).await;
    delete_quietly(&file).await;

    assert!(!file.exists());
}

// ---- exiftool ------------------------------------------------------------------------------

const FAKE_EXIFTOOL: &str = r#"#!/bin/sh
here=$(dirname "$0")
printf '%s\n' "$@" > "$here/exif-args.txt"
case "$(cat "$here/mode")" in
  fail) echo "Error: File format error" >&2; exit 1 ;;
  *) printf '[{"SourceFile":"x","Make":"Apple","ImageWidth":4000,"ImageHeight":3000,"Orientation":6}]' ;;
esac
"#;

#[tokio::test]
async fn exiftool_is_asked_for_numeric_json_of_the_file_and_its_answer_is_parsed() {
    let Some(fixture) = Fixture::new() else { return };
    let tool = script(fixture.dir.path(), "fake-exiftool", FAKE_EXIFTOOL);

    let metadata = ExifTool::new(tool.to_str().unwrap()).read(&fixture.source).await.unwrap();

    assert_eq!(metadata.make.as_deref(), Some("Apple"));
    // orientation 6 = on its side: the size is the one it is displayed at
    assert_eq!((metadata.width, metadata.height), (Some(3000), Some(4000)));
    let arguments: Vec<String> =
        std::fs::read_to_string(fixture.dir.path().join("exif-args.txt")).unwrap().lines().map(str::to_string).collect();
    assert_eq!(arguments[..3], ["-j", "-n", "-q"]);
    assert_eq!(arguments.last().map(String::as_str), fixture.source.to_str());
    assert_eq!(arguments.len(), ister_disk::photos::exif::EXIFTOOL_ARGUMENTS.len() + 1);
}

#[tokio::test]
async fn a_file_exiftool_cannot_read_yields_nothing_and_a_missing_exiftool_is_an_error() {
    let Some(fixture) = Fixture::new() else { return };
    let tool = script(fixture.dir.path(), "fake-exiftool", FAKE_EXIFTOOL);
    fixture.mode("fail");

    let metadata = ExifTool::new(tool.to_str().unwrap()).read(&fixture.source).await.unwrap();
    assert_eq!(metadata, Default::default());

    let error = ExifTool::new("/nonexistent/exiftool").read(&fixture.source).await.unwrap_err();
    assert!(error.not_started());
}

#[tokio::test]
async fn the_child_process_tools_are_the_two_tools_behind_one_seam() {
    let Some(fixture) = Fixture::new() else { return };
    let exiftool = script(fixture.dir.path(), "fake-exiftool", FAKE_EXIFTOOL);
    let tools = ChildProcessTools::new(ExifTool::new(exiftool.to_str().unwrap()), fixture.previews(512));

    assert_eq!(tools.read_metadata(&fixture.source).await.unwrap().make.as_deref(), Some("Apple"));
    let preview = tools.preview_of_image(&fixture.source).await.unwrap();
    assert!(fixture.tool_arguments().contains(&"512x512>".to_string()));
    assert_eq!(tools.blur_hash(&preview).await, None);
    assert_eq!(tools.previews().full_size_jpeg(&fixture.source).await.unwrap().parent(), preview.parent());
    let error = tools.preview_of_video("/photos/anna/none.mov", 0).await.unwrap_err();
    assert!(!error.tool_missing());
}

#[tokio::test]
async fn the_real_tools_read_and_shrink_a_real_picture() {
    // Only where both are installed: what exiftool and libvips make of a file.
    if world::which("exiftool").is_none() || world::which("vipsthumbnail").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("picture.png");
    image::RgbImage::from_pixel(400, 200, image::Rgb([200, 30, 30])).save(&source).unwrap();
    let previews = PhotoPreviews::new("vipsthumbnail", 100, world::ffmpeg_dir().join("ffmpeg"), dir.path().join("tmp"));

    let metadata = ExifTool::new("exiftool").read(&source).await.unwrap();
    assert_eq!((metadata.width, metadata.height), (Some(400), Some(200)));
    let preview = previews.preview_of_image(&source).await.unwrap();
    assert_eq!(image::image_dimensions(&preview).unwrap(), (100, 50));
    assert!(previews.blur_hash(&preview).await.is_some());
}

#[test]
fn the_settings_are_those_of_the_photo_keys_with_their_defaults() {
    let mut config = ister_config::Config::with_defaults([]).unwrap();
    let defaults = PhotoSettings::from_config(&config).unwrap();
    assert_eq!(defaults, PhotoSettings::default());
    assert_eq!(defaults.trash_retention.as_secs(), 30 * 24 * 3600);
    assert_eq!(defaults.purge_interval.as_secs(), 600);
    assert!(!defaults.geocoder_enabled);

    config.set("app.ister.photos.exiftool", "/opt/exiftool");
    config.set("app.ister.photos.preview-size", "1024");
    config.set("app.ister.photos.trash-retention", "7d");
    config.set("app.ister.photos.scan-interval", "PT6H");
    config.set("app.ister.photos.upload-idle-timeout", "2h");
    config.set("app.ister.photos.geocoder.url", "http://photon/api");
    let settings = PhotoSettings::from_config(&config).unwrap();
    assert_eq!(settings.exiftool, "/opt/exiftool");
    assert_eq!(settings.preview_size, 1024);
    assert_eq!(settings.trash_retention.as_secs(), 7 * 24 * 3600);
    assert_eq!(settings.scan_interval.as_secs(), 6 * 3600);
    assert_eq!(settings.upload_idle_timeout.as_secs(), 2 * 3600);
    assert!(settings.geocoder_enabled);
}
