//! Bitmap subtitle streams (Blu-ray PGS, DVD VobSub) as sprite sheets plus a JSON cue index
//! that the player draws over the video itself: the pictures the disc shipped, not an OCR
//! guess at their text.
//!
//! Nothing is decoded by FFmpeg: it only copies the subtitle packets out (seconds, even for a
//! 30 GB file, and one run for all streams), and the parsers of [`crate::bitmapsub`] do the
//! rest. That is cheap enough to happen when playback is set up, so the files live in the
//! transcode tmp dir next to the WebVTT segments rather than in the database and the cache.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ister_core::ffmpeg::Ffmpeg;
use tokio::process::Command;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::bitmapsub::{BitmapSubtitle, pgs, sprite_sheet, vobsub};
use crate::settings::TranscoderSettings;
use crate::subtitle_service::{SubtitleError, ffmpeg_arguments_up_to_the_outputs, run_ffmpeg};
use crate::{Stream, StreamCodecType};

/// Bump when the parsers or the index format change: older files are then regenerated.
pub const BITMAP_GENERATION: i32 = 1;

/// What every file of a bitmap subtitle begins with.
pub const FILE_PREFIX: &str = "bsub_";

/// The names FFmpeg has for Blu-ray PGS.
pub const PGS_CODECS: [&str; 2] = ["hdmv_pgs_subtitle", "pgssub"];
/// The names FFmpeg has for DVD VobSub.
pub const VOBSUB_CODECS: [&str; 2] = ["dvd_subtitle", "dvdsub"];

const MKVEXTRACT_TIMEOUT: Duration = Duration::from_secs(120);

/// A file name that is not one of a bitmap subtitle.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("Not a bitmap subtitle file name: {0}")]
pub struct NotABitmapSubtitleFile(pub String);

/// Whether the stream can be served as sprite sheets. DVB bitmaps are not covered.
pub fn is_supported(stream: &Stream) -> bool {
    stream.codec_type == StreamCodecType::Subtitle && (is_pgs(stream) || is_vobsub(stream))
}

/// `bsub_<streamId>`: what the index, the sheets and the marker of a stream are named after.
pub fn base_name(stream_id: Uuid) -> String {
    format!("{FILE_PREFIX}{stream_id}")
}

/// The stream id inside `bsub_<uuid>.json` / `bsub_<uuid>_NN.png` / `bsub_<uuid>.gen`.
pub fn stream_id_of(file_name: &str) -> Result<Uuid, NotABitmapSubtitleFile> {
    file_name
        .strip_prefix(FILE_PREFIX)
        .and_then(|rest| rest.get(..36))
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| NotABitmapSubtitleFile(file_name.to_string()))
}

/// The marker recording the generation the files of a stream were written by.
pub fn generation_marker(cache_dir: &Path, stream_id: Uuid) -> PathBuf {
    cache_dir.join(format!("{}.gen", base_name(stream_id)))
}

fn is_pgs(stream: &Stream) -> bool {
    stream.codec_name.as_deref().is_some_and(|codec| PGS_CODECS.contains(&codec.to_lowercase().as_str()))
}

fn is_vobsub(stream: &Stream) -> bool {
    stream.codec_name.as_deref().is_some_and(|codec| VOBSUB_CODECS.contains(&codec.to_lowercase().as_str()))
}

/// Where FFmpeg copies the packets of a stream to: a `.sup` for PGS, which is the stream as it
/// is; a Matroska file for VobSub, which mkvextract turns into `.idx` + `.sub`.
fn raw_file(cache_dir: &Path, stream: &Stream) -> PathBuf {
    cache_dir.join(format!("{}{}", base_name(stream.id), if is_pgs(stream) { "_raw.sup" } else { "_raw.mks" }))
}

/// The base mkvextract names its output after: `<base>.idx` + `<base>.sub`.
fn vobsub_base(cache_dir: &Path, stream: &Stream) -> PathBuf {
    cache_dir.join(format!("{}_vobsub", base_name(stream.id)))
}

fn with_extension_appended(base: &Path, extension: &str) -> PathBuf {
    let mut name = base.as_os_str().to_os_string();
    name.push(extension);
    PathBuf::from(name)
}

/// The FFmpeg arguments of the one run that copies the packets of every given stream out of
/// `input_path`, each to its [`raw_file`].
pub fn copy_arguments(input_path: &str, streams: &[&Stream], cache_dir: &Path) -> Vec<String> {
    let mut arguments = ffmpeg_arguments_up_to_the_outputs(input_path);
    for stream in streams {
        arguments.extend(["-map".to_string(), format!("0:{}", stream.stream_index)]);
        arguments.extend(["-c:s", "copy", "-f", if is_pgs(stream) { "sup" } else { "matroska" }].map(str::to_string));
        arguments.push(raw_file(cache_dir, stream).to_string_lossy().into_owned());
    }
    arguments
}

/// Makes the sprite sheets, cue index and generation marker of bitmap subtitle streams.
#[derive(Debug, Clone)]
pub struct HlsBitmapSubtitleService {
    ffmpeg: Arc<Ffmpeg>,
    mkvextract_path: String,
}

impl HlsBitmapSubtitleService {
    pub fn new(ffmpeg: Arc<Ffmpeg>, mkvextract_path: impl Into<String>) -> Self {
        Self { ffmpeg, mkvextract_path: mkvextract_path.into() }
    }

    /// With the mkvextract of the node's settings (`app.ister.server.mkvextract`).
    pub fn from_settings(ffmpeg: Arc<Ffmpeg>, settings: &TranscoderSettings) -> Self {
        Self::new(ffmpeg, settings.mkvextract_path.clone())
    }

    /// Whether the files of this stream were written by the current [`BITMAP_GENERATION`];
    /// false when there are none.
    pub fn is_generation_current(&self, cache_dir: &Path, stream_id: Uuid) -> bool {
        match std::fs::read_to_string(generation_marker(cache_dir, stream_id)) {
            Ok(written) => written.trim_matches(|c: char| c <= ' ') == BITMAP_GENERATION.to_string(),
            Err(_) => false,
        }
    }

    /// Writes index + sheets + generation marker for every supported stream among `streams`
    /// into `cache_dir` and answers the written files, each stream's marker after its other
    /// files. One FFmpeg run covers all streams: the cost is reading the container once, not
    /// once per stream. A stream that cannot be parsed gets an empty index rather than failing
    /// its siblings. What FFmpeg and mkvextract leave in `cache_dir` is removed again,
    /// whatever the outcome.
    pub async fn generate(
        &self,
        input_path: &str,
        streams: &[Stream],
        cache_dir: &Path,
    ) -> Result<Vec<PathBuf>, SubtitleError> {
        let supported: Vec<&Stream> = streams.iter().filter(|stream| is_supported(stream)).collect();
        if supported.is_empty() {
            return Ok(Vec::new());
        }
        std::fs::create_dir_all(cache_dir)?;

        let mut scratch: Vec<PathBuf> = Vec::new();
        for stream in &supported {
            scratch.push(raw_file(cache_dir, stream));
            if !is_pgs(stream) {
                let base = vobsub_base(cache_dir, stream);
                scratch.push(with_extension_appended(&base, ".idx"));
                scratch.push(with_extension_appended(&base, ".sub"));
            }
        }

        let outcome = self.generate_with_scratch(input_path, &supported, cache_dir).await;
        let removed = remove_all(&scratch);
        let written = outcome?;
        removed?;
        Ok(written)
    }

    async fn generate_with_scratch(
        &self,
        input_path: &str,
        supported: &[&Stream],
        cache_dir: &Path,
    ) -> Result<Vec<PathBuf>, SubtitleError> {
        let started = Instant::now();
        run_ffmpeg(&self.ffmpeg, copy_arguments(input_path, supported, cache_dir)).await?;

        // mkvextract first, for every VobSub stream: what follows is reading and drawing,
        // work for a thread that may block.
        let mut extractions: Vec<Option<io::Result<()>>> = Vec::with_capacity(supported.len());
        for stream in supported {
            extractions.push(if is_pgs(stream) {
                None
            } else {
                Some(self.run_mkvextract(&raw_file(cache_dir, stream), &vobsub_base(cache_dir, stream)).await)
            });
        }

        let streams: Vec<Stream> = supported.iter().map(|stream| (*stream).clone()).collect();
        let dir = cache_dir.to_path_buf();
        let written = tokio::task::spawn_blocking(move || write_all(&streams, extractions, &dir))
            .await
            .map_err(io::Error::other)??;
        info!("Generated bitmap subtitles for {} stream(s) in {} ms", supported.len(), started.elapsed().as_millis());
        Ok(written)
    }

    /// Splits the Matroska file FFmpeg wrote into `<base>.idx` + `<base>.sub`.
    async fn run_mkvextract(&self, mks: &Path, base: &Path) -> io::Result<()> {
        let mut track = std::ffi::OsString::from("0:");
        track.push(base);
        let mut process = Command::new(&self.mkvextract_path)
            .arg(mks)
            .arg("tracks")
            .arg(track)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let status = match tokio::time::timeout(MKVEXTRACT_TIMEOUT, process.wait()).await {
            Ok(status) => status?,
            Err(_) => {
                process.start_kill()?;
                return Err(io::Error::other("mkvextract timed out"));
            }
        };
        // mkvextract exits 1 on warnings, which still leaves usable output
        match status.code() {
            Some(0 | 1) => Ok(()),
            Some(code) => Err(io::Error::other(format!("mkvextract failed with exit code {code}"))),
            None => Err(io::Error::other(format!("mkvextract was stopped: {status}"))),
        }
    }
}

/// Parses each stream and writes its sheets, index and marker. `extractions` holds, per
/// stream, how its mkvextract run went; `None` for a stream that needs none.
fn write_all(streams: &[Stream], extractions: Vec<Option<io::Result<()>>>, cache_dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut written = Vec::new();
    for (stream, extraction) in streams.iter().zip(extractions) {
        let subtitle = parse(stream, extraction, cache_dir).unwrap_or_else(|problem| {
            warn!(
                "Could not parse bitmap subtitle stream {} ({}): {problem}",
                stream.stream_index,
                stream.codec_name.as_deref().unwrap_or("")
            );
            BitmapSubtitle { width: 0, height: 0, cues: Vec::new() }
        });
        written.extend(sprite_sheet::write(&subtitle, cache_dir, &base_name(stream.id))?);
        let marker = generation_marker(cache_dir, stream.id);
        std::fs::write(&marker, BITMAP_GENERATION.to_string())?;
        written.push(marker);
        debug!(
            "Bitmap subtitle stream {} ({}): {} cues",
            stream.stream_index,
            stream.codec_name.as_deref().unwrap_or(""),
            subtitle.cues.len()
        );
    }
    Ok(written)
}

fn parse(stream: &Stream, extraction: Option<io::Result<()>>, cache_dir: &Path) -> Result<BitmapSubtitle, String> {
    let Some(extraction) = extraction else {
        return pgs::parse_file(&raw_file(cache_dir, stream)).map_err(|e| e.to_string());
    };
    extraction.map_err(|e| e.to_string())?;
    let base = vobsub_base(cache_dir, stream);
    vobsub::parse_files(&with_extension_appended(&base, ".idx"), &with_extension_appended(&base, ".sub"))
        .map_err(|e| e.to_string())
}

/// Removes the files that are there; the first failure is answered after all were tried.
fn remove_all(files: &[PathBuf]) -> io::Result<()> {
    let mut outcome = Ok(());
    for file in files {
        match std::fs::remove_file(file) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => outcome = outcome.and(Err(e)),
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const FFMPEG_DIR: &str = "/usr/bin";
    const MKVEXTRACT: &str = "/usr/bin/mkvextract";

    fn subject() -> HlsBitmapSubtitleService {
        HlsBitmapSubtitleService::new(Arc::new(Ffmpeg::new(FFMPEG_DIR)), MKVEXTRACT)
    }

    fn ffmpeg_is_missing() -> bool {
        let missing = !Ffmpeg::new(FFMPEG_DIR).ffmpeg_path().exists();
        if missing {
            eprintln!("skipped: no ffmpeg in {FFMPEG_DIR}");
        }
        missing
    }

    fn stream(codec_type: StreamCodecType, codec: &str, index: i32) -> Stream {
        Stream { path: "/x.mkv".to_string(), ..Stream::new(Uuid::new_v4(), index, codec_type, Some(codec)) }
    }

    fn file_names(paths: &[PathBuf]) -> Vec<String> {
        paths.iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn supports_pgs_and_vob_sub_only() {
        for (codec_type, codec, expected) in [
            (StreamCodecType::Subtitle, "hdmv_pgs_subtitle", true),
            (StreamCodecType::Subtitle, "dvd_subtitle", true),
            (StreamCodecType::Subtitle, "DVD_SUBTITLE", true),
            (StreamCodecType::Subtitle, "dvb_subtitle", false),
            (StreamCodecType::Subtitle, "subrip", false),
            (StreamCodecType::ExternalSubtitle, "hdmv_pgs_subtitle", false),
        ] {
            assert_eq!(expected, is_supported(&stream(codec_type, codec, 2)), "{codec_type:?} {codec}");
        }
        assert!(!is_supported(&Stream::new(Uuid::new_v4(), 2, StreamCodecType::Subtitle, None)));
    }

    #[test]
    fn stream_id_comes_out_of_index_and_sheet_names() {
        let id = Uuid::new_v4();
        assert_eq!(Ok(id), stream_id_of(&format!("bsub_{id}.json")));
        assert_eq!(Ok(id), stream_id_of(&format!("bsub_{id}_03.png")));
        assert_eq!(Err(NotABitmapSubtitleFile("bsub_x.json".to_string())), stream_id_of("bsub_x.json"));
        assert!(stream_id_of(&format!("sub_{id}.json")).is_err());
        assert_eq!(Ok(id), stream_id_of(&file_names(&[generation_marker(Path::new("/tmp"), id)])[0]));
    }

    #[test]
    fn one_run_copies_every_stream_out() {
        let pgs = stream(StreamCodecType::Subtitle, "hdmv_pgs_subtitle", 3);
        let vobsub = stream(StreamCodecType::Subtitle, "dvd_subtitle", 5);

        let arguments = copy_arguments("/x.mkv", &[&pgs, &vobsub], Path::new("/tmp/7"));

        assert_eq!(
            vec![
                "-loglevel".to_string(),
                "level+error".to_string(),
                "-i".to_string(),
                "/x.mkv".to_string(),
                "-y".to_string(),
                "-map".to_string(),
                "0:3".to_string(),
                "-c:s".to_string(),
                "copy".to_string(),
                "-f".to_string(),
                "sup".to_string(),
                format!("/tmp/7/bsub_{}_raw.sup", pgs.id),
                "-map".to_string(),
                "0:5".to_string(),
                "-c:s".to_string(),
                "copy".to_string(),
                "-f".to_string(),
                "matroska".to_string(),
                format!("/tmp/7/bsub_{}_raw.mks", vobsub.id),
            ],
            arguments
        );
    }

    #[tokio::test]
    async fn generates_index_sheets_and_marker_from_a_pgs_stream_in_a_container() {
        if ffmpeg_is_missing() {
            return;
        }
        // A real container with a PGS track, muxed by ffmpeg from a synthetic .sup: one 300x40
        // picture from 1.0 s to 3.0 s.
        let dir = TempDir::new().unwrap();
        let mkv = pgs_in_a_container(&dir).await;
        let pgs = stream(StreamCodecType::Subtitle, "hdmv_pgs_subtitle", 0);
        let cache_dir = dir.path().join("cache");
        let subject = subject();

        assert!(!subject.is_generation_current(&cache_dir, pgs.id));
        let written = subject.generate(&mkv.to_string_lossy(), std::slice::from_ref(&pgs), &cache_dir).await.unwrap();

        assert_eq!(
            vec![format!("bsub_{}_00.png", pgs.id), format!("bsub_{}.json", pgs.id), format!("bsub_{}.gen", pgs.id)],
            file_names(&written)
        );
        assert!(subject.is_generation_current(&cache_dir, pgs.id));
        let json = std::fs::read_to_string(cache_dir.join(format!("bsub_{}.json", pgs.id))).unwrap();
        assert!(json.contains("\"width\":1920,\"height\":1080"), "{json}");
        // ffmpeg rebases to the container's start time, exactly like the transcode passes do,
        // so cue times share the player's timeline. This container holds nothing but the
        // subtitle, so its start is the first cue.
        assert!(json.contains("{\"s\":0,\"e\":2000,\"x\":100,\"y\":900,\"w\":300,\"h\":40,"), "{json}");
        assert_eq!(
            3,
            std::fs::read_dir(&cache_dir).unwrap().count(),
            "the raw extraction is scratch and must not stay behind"
        );
    }

    #[tokio::test]
    async fn nothing_to_do_without_supported_streams() {
        let dir = TempDir::new().unwrap();
        let cache_dir = dir.path().join("cache");

        let written = subject()
            .generate("/does/not/exist.mkv", &[stream(StreamCodecType::Subtitle, "subrip", 2)], &cache_dir)
            .await
            .unwrap();

        assert!(written.is_empty());
        assert!(!cache_dir.exists());
    }

    #[tokio::test]
    async fn a_source_that_cannot_be_read_fails_and_leaves_nothing_behind() {
        if ffmpeg_is_missing() {
            return;
        }
        let dir = TempDir::new().unwrap();
        let cache_dir = dir.path().join("cache");

        let result = subject()
            .generate("/does/not/exist.mkv", &[stream(StreamCodecType::Subtitle, "dvd_subtitle", 2)], &cache_dir)
            .await;

        assert!(matches!(result, Err(SubtitleError::Ffmpeg(_))));
        assert_eq!(0, std::fs::read_dir(&cache_dir).unwrap().count());
    }

    #[tokio::test]
    async fn a_stream_that_cannot_be_parsed_gets_an_empty_index_beside_its_sibling() {
        if ffmpeg_is_missing() {
            return;
        }
        // The same PGS track under both names, on a node without mkvextract: the one that
        // passes for VobSub cannot be split into .idx + .sub, so it cannot be parsed.
        let dir = TempDir::new().unwrap();
        let mkv = pgs_in_a_container(&dir).await;
        let as_vobsub = stream(StreamCodecType::Subtitle, "dvd_subtitle", 0);
        let pgs = stream(StreamCodecType::Subtitle, "pgssub", 0);
        let cache_dir = dir.path().join("cache");

        let subject = HlsBitmapSubtitleService::new(Arc::new(Ffmpeg::new(FFMPEG_DIR)), "/nonexistent/mkvextract");

        let written =
            subject.generate(&mkv.to_string_lossy(), &[as_vobsub.clone(), pgs.clone()], &cache_dir).await.unwrap();

        assert_eq!(
            vec![
                format!("bsub_{}.json", as_vobsub.id),
                format!("bsub_{}.gen", as_vobsub.id),
                format!("bsub_{}_00.png", pgs.id),
                format!("bsub_{}.json", pgs.id),
                format!("bsub_{}.gen", pgs.id)
            ],
            file_names(&written)
        );
        let empty = std::fs::read_to_string(cache_dir.join(format!("bsub_{}.json", as_vobsub.id))).unwrap();
        assert!(empty.contains("\"width\":0,\"height\":0"), "{empty}");
        let mut left: Vec<String> =
            std::fs::read_dir(&cache_dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        let mut expected = file_names(&written);
        expected.sort();
        assert_eq!(expected, left, "scratch must not stay behind");
    }

    async fn pgs_in_a_container(dir: &TempDir) -> PathBuf {
        let sup = dir.path().join("in.sup");
        std::fs::write(&sup, synthetic_sup()).unwrap();
        let mkv = dir.path().join("in.mkv");
        let arguments = ["-loglevel", "level+info", "-i", &sup.to_string_lossy(), "-y", "-c:s", "copy", &mkv.to_string_lossy()]
            .map(str::to_string)
            .to_vec();
        run_ffmpeg(&Ffmpeg::new(FFMPEG_DIR), arguments).await.unwrap();
        mkv
    }

    /// Minimal PGS: a display set with one solid rectangle, then a clearing display set.
    fn synthetic_sup() -> Vec<u8> {
        let mut out = Vec::new();
        let (w, h): (u16, u16) = (300, 40);

        let mut pcs = Vec::new();
        pcs.extend(1920u16.to_be_bytes());
        pcs.extend(1080u16.to_be_bytes());
        pcs.push(0x10);
        pcs.extend(0u16.to_be_bytes());
        pcs.extend([0x80, 0, 0, 1]);
        pcs.extend(0u16.to_be_bytes());
        pcs.extend([0, 0]);
        pcs.extend(100u16.to_be_bytes());
        pcs.extend(900u16.to_be_bytes());
        assert_eq!(19, pcs.len());
        segment(&mut out, 0x16, 1000, &pcs);

        let mut wds = vec![1, 0];
        for value in [100, 900, w, h] {
            wds.extend(value.to_be_bytes());
        }
        segment(&mut out, 0x17, 1000, &wds);
        segment(&mut out, 0x14, 1000, &[0, 0, 1, 235, 128, 128, 255]);

        let mut rle = Vec::new();
        for _ in 0..h {
            rle.extend([0, 0xC0 | (w >> 8) as u8, w as u8, 1, 0, 0]);
        }
        let total = rle.len() as u32 + 4;
        let mut ods = Vec::new();
        ods.extend(0u16.to_be_bytes());
        ods.extend([0, 0xC0, (total >> 16) as u8]);
        ods.extend((total as u16).to_be_bytes());
        ods.extend(w.to_be_bytes());
        ods.extend(h.to_be_bytes());
        ods.extend(&rle);
        segment(&mut out, 0x15, 1000, &ods);
        segment(&mut out, 0x80, 1000, &[]);

        let mut clear = Vec::new();
        clear.extend(1920u16.to_be_bytes());
        clear.extend(1080u16.to_be_bytes());
        clear.push(0x10);
        clear.extend(1u16.to_be_bytes());
        clear.extend([0, 0, 0, 0]);
        assert_eq!(11, clear.len());
        segment(&mut out, 0x16, 3000, &clear);
        segment(&mut out, 0x17, 3000, &wds);
        segment(&mut out, 0x80, 3000, &[]);
        out
    }

    fn segment(out: &mut Vec<u8>, kind: u8, pts_ms: u32, payload: &[u8]) {
        out.extend(b"PG");
        out.extend((pts_ms * 90).to_be_bytes());
        out.extend(0u32.to_be_bytes());
        out.push(kind);
        out.extend((payload.len() as u16).to_be_bytes());
        out.extend(payload);
    }
}
