//! Subtitles drawn into the picture by the encoder: the last resort for a player that can show
//! neither the WebVTT/SRT renditions nor the bitmap sprite sheets.
//!
//! It is the most expensive way to show a subtitle there is. The video is encoded once per
//! subtitle and quality, the copied video cannot take part (a stream copy is never filtered), a
//! viewer who picks another subtitle starts a new encode, and nothing of it is made ahead of
//! time. A player that can draw subtitles itself must do that.
//!
//! A burned-in rendition is an ordinary re-encoded video rendition under a label of its own,
//! `720p-burn-<streamId>` — so playlists, passes, segment requests and the tmp cleanup treat it
//! like any other. The label holds no underscore: the segment names are split on those.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use uuid::Uuid;

use crate::{Stream, StreamCodecType, VideoQuality, seek_recipe};

const INFIX: &str = "-burn-";

const STYLED_TEXT_CODECS: [&str; 2] = ["ass", "ssa"];

/// One lock per subtitle file being prepared: the 720p and the 480p pass start side by side.
static PREPARE_LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Mutex::default);

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum BurnLabelError {
    #[error("Unknown video quality: {0}")]
    UnknownQuality(String),
    #[error("A copied video cannot carry burned-in subtitles: {0}")]
    CopiedVideo(String),
    #[error("No subtitle stream in label: {0}")]
    NoStreamId(String),
}

/// What a burned-in pass has to know about its subtitle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// The subtitle stream as the player named it; it is what the label carries.
    pub stream_id: Uuid,
    /// Pictures (PGS, VobSub, DVB), overlaid straight from the source; otherwise text, rendered
    /// by libass from a small file of its own.
    pub bitmap: bool,
    /// Index of the embedded stream in the source; unused for an external SRT.
    pub stream_index: i32,
    /// Width of the video, to fit the canvas of a bitmap subtitle to; `None` when unknown.
    pub video_width: Option<i32>,
}

/// `720p` + stream → `720p-burn-<streamId>`.
pub fn label(quality: VideoQuality, stream_id: Uuid) -> String {
    format!("{}{INFIX}{stream_id}", quality.label())
}

pub fn is_burn_label(label: Option<&str>) -> bool {
    label.is_some_and(|label| label.contains(INFIX))
}

/// The quality a video label stands for, burned-in or not.
pub fn quality_of(label: &str) -> Result<VideoQuality, BurnLabelError> {
    let (name, burned) = match label.split_once(INFIX) {
        Some((name, _)) => (name, true),
        None => (label, false),
    };
    let quality = VideoQuality::from_label(name).map_err(|unknown| BurnLabelError::UnknownQuality(unknown.0))?;
    if burned && quality == VideoQuality::Copy {
        return Err(BurnLabelError::CopiedVideo(label.to_string()));
    }
    Ok(quality)
}

/// The subtitle stream of a burned-in label; `None` for an ordinary one.
pub fn stream_id_of(label: &str) -> Result<Option<Uuid>, BurnLabelError> {
    let Some((_, id)) = label.split_once(INFIX) else { return Ok(None) };
    Uuid::parse_str(id).map(Some).map_err(|_| BurnLabelError::NoStreamId(label.to_string()))
}

/// The stream to burn in for the stream a player asked for, or `None` when it is not a subtitle
/// of this file.
///
/// An SRT that was extracted from an embedded ASS/SSA stream stands for that stream: the player
/// only knows the SRT (the master playlist leaves the embedded one out), while the embedded one
/// has the styling, the positions and the fonts worth burning in.
pub fn resolve(streams: &[Stream], stream_id: Uuid) -> Option<&Stream> {
    let asked = streams.iter().find(|s| {
        s.id == stream_id && matches!(s.codec_type, StreamCodecType::Subtitle | StreamCodecType::ExternalSubtitle)
    })?;
    if asked.codec_type != StreamCodecType::ExternalSubtitle {
        return Some(asked);
    }
    streams
        .iter()
        .find(|s| {
            s.codec_type == StreamCodecType::Subtitle
                && s.stream_index == asked.stream_index
                && s.codec_name.is_some()
                && STYLED_TEXT_CODECS.contains(&s.codec().as_str())
        })
        .or(Some(asked))
}

/// The filter chain of a text subtitle, in front of the scaling. A pass that begins halfway
/// gets its pictures with the clock at zero, while the subtitle file counts from the start of
/// the film: the clock is put forward for libass and back again behind it, by a whole number of
/// ticks so that every picture leaves with the very timestamp it came in with.
///
/// `seek_to` is where the pass begins, in seconds; `None` or zero for a pass from the start.
pub fn text_filter(subtitle_file: &Path, seek_to: Option<f64>) -> String {
    // With slashes also where paths are written with backslashes: those would have to pass
    // three parsers unharmed, and the filter reads a path with slashes everywhere.
    let file = subtitle_file.to_string_lossy();
    let subtitles = format!("subtitles=filename={}", escape(&ister_storage::path_strings::portable(&file)));
    match seek_to {
        Some(seek_to) if seek_to > 0.0 => {
            let ticks = format!("round({}/TB)", seek_recipe::format(seek_to));
            format!("setpts=PTS+{ticks},{subtitles},setpts=PTS-{ticks}")
        }
        _ => subtitles,
    }
}

/// The filter graph of a bitmap subtitle: its pictures are laid over the video, then
/// `scale_chain` follows. The canvas of the subtitle is brought to the width of the video and
/// centred, which leaves a Blu-ray canvas where it belongs on a video whose black bars were cut
/// off. The graph ends in `[v]`.
pub fn bitmap_filter_graph(source: &Source, scale_chain: &str) -> String {
    let mut subtitle = format!("[0:{}]", source.stream_index);
    let mut canvas = String::new();
    if let Some(width) = source.video_width.filter(|width| *width > 0) {
        canvas = format!("{subtitle}scale={width}:-2[burn];");
        subtitle = "[burn]".to_string();
    }
    format!("{canvas}[0:v:0]{subtitle}overlay=x=(W-w)/2:y=(H-h)/2:eof_action=pass,{scale_chain}[v]")
}

/// A value of a filter option, safe from both parsers it passes: that of the option list (`:`
/// and `'`) and that of the filter graph (`, ; [ ]`).
pub fn escape(value: &str) -> String {
    let option = value.replace('\\', "\\\\").replace(':', "\\:").replace('\'', "\\'");
    let mut graph = String::with_capacity(option.len() + 8);
    for c in option.chars() {
        if "\\',;[]".contains(c) {
            graph.push('\\');
        }
        graph.push(c);
    }
    graph
}

/// The name of the file libass reads a text subtitle from: `burn_<streamId>.srt` for an
/// external SRT, `burn_<streamId>.mkv` for a stream copied out of the source.
pub fn text_file_name(source: &Source, external_srt: bool) -> String {
    format!("burn_{}{}", source.stream_id, if external_srt { ".srt" } else { ".mkv" })
}

/// What FFmpeg is told to write the file of an embedded text subtitle with: the stream and the
/// fonts an ASS subtitle was typeset with, when the file has them, and nothing decoded.
pub fn extract_arguments(source: &Source) -> Vec<String> {
    ["-f", "matroska", "-map", &format!("0:{}", source.stream_index), "-map", "0:t?", "-c", "copy"]
        .map(str::to_string)
        .to_vec()
}

/// The file libass reads a text subtitle from, in the transcode cache dir of the media file.
///
/// An external SRT is copied there (its own path may hold anything a filter graph chokes on).
/// An embedded stream is copied out of the source once, with the fonts the file carries, and
/// nothing is decoded: handing the source itself to the filter would make every pass read the
/// whole film before its first picture.
///
/// `external_srt` is the readable SRT of an external subtitle, or `None` for an embedded
/// stream; `extract` then runs FFmpeg with [`extract_arguments`] and the path it is given as
/// its output.
pub fn prepare_text_file(
    cache_dir: &Path,
    source: &Source,
    external_srt: Option<&Path>,
    extract: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    let name = text_file_name(source, external_srt.is_some());
    let target = cache_dir.join(&name);
    let lock = PREPARE_LOCKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(target.clone())
        .or_default()
        .clone();
    // The lock guards nothing but the file, which is only ever put in place whole.
    let _preparing = lock.lock().unwrap_or_else(PoisonError::into_inner);
    if target.exists() {
        return Ok(target);
    }
    std::fs::create_dir_all(cache_dir)?;
    let part = cache_dir.join(format!("{name}.part"));
    match external_srt {
        Some(external_srt) => {
            std::fs::copy(external_srt, &part)?;
        }
        None => extract(&part)?,
    }
    std::fs::rename(&part, &target)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HardwareAccel;

    fn stream_id() -> Uuid {
        Uuid::parse_str("0b6b0c57-6f5c-4c0e-9c56-3f2a1d0e9a11").unwrap()
    }

    fn stream(id: Uuid, index: i32, codec_type: StreamCodecType, codec: &str) -> Stream {
        Stream::new(id, index, codec_type, Some(codec))
    }

    #[test]
    fn the_label_carries_the_quality_and_the_stream() {
        let label = label(VideoQuality::Q720p, stream_id());
        assert_eq!(format!("720p-burn-{}", stream_id()), label);
        assert_eq!("720p-burn-0b6b0c57-6f5c-4c0e-9c56-3f2a1d0e9a11", label);
        assert!(is_burn_label(Some(&label)));
        assert_eq!(Ok(VideoQuality::Q720p), quality_of(&label));
        assert_eq!(Ok(Some(stream_id())), stream_id_of(&label));
        // Segment names are split on underscores, with the label as one part.
        assert!(!label.contains('_'));
        assert_eq!(label, format!("seg_video_{label}_00012").split('_').nth(2).unwrap());
    }

    #[test]
    fn an_ordinary_label_is_no_burn_label() {
        assert!(!is_burn_label(Some("720p")));
        assert!(!is_burn_label(None));
        assert_eq!(Ok(VideoQuality::Q480p), quality_of("480p"));
        assert_eq!(Ok(None), stream_id_of("480p"));
    }

    #[test]
    fn a_copied_video_cannot_carry_a_subtitle() {
        let label = format!("copy-burn-{}", stream_id());
        assert_eq!(Err(BurnLabelError::CopiedVideo(label.clone())), quality_of(&label));
    }

    #[test]
    fn a_stream_that_is_no_subtitle_of_the_file_resolves_to_nothing() {
        let audio = [stream(stream_id(), 1, StreamCodecType::Audio, "aac")];
        assert_eq!(None, resolve(&audio, stream_id()));
        assert_eq!(None, resolve(&audio, Uuid::new_v4()));
    }

    #[test]
    fn an_embedded_subtitle_resolves_to_itself() {
        let streams = [stream(stream_id(), 3, StreamCodecType::Subtitle, "hdmv_pgs_subtitle")];
        assert!(std::ptr::eq(&streams[0], resolve(&streams, stream_id()).unwrap()));
    }

    #[test]
    fn an_srt_extracted_from_a_styled_stream_stands_for_that_stream() {
        let streams = [
            stream(Uuid::new_v4(), 2, StreamCodecType::Subtitle, "ass"),
            stream(stream_id(), 2, StreamCodecType::ExternalSubtitle, "srt"),
        ];
        assert!(std::ptr::eq(&streams[0], resolve(&streams, stream_id()).unwrap()));
    }

    #[test]
    fn an_srt_beside_the_file_is_burned_in_as_it_is() {
        let streams = [
            stream(Uuid::new_v4(), 2, StreamCodecType::Subtitle, "subrip"),
            stream(stream_id(), 0, StreamCodecType::ExternalSubtitle, "srt"),
            stream(Uuid::new_v4(), 2, StreamCodecType::ExternalSubtitle, "srt"),
        ];
        assert!(std::ptr::eq(&streams[1], resolve(&streams, stream_id()).unwrap()));
        // Plain text has no styling to go back to the embedded stream for.
        assert!(std::ptr::eq(&streams[2], resolve(&streams, streams[2].id).unwrap()));
    }

    #[test]
    fn text_from_the_start_needs_no_clock_correction() {
        assert_eq!("subtitles=filename=/tmp/x/burn.mkv", text_filter(Path::new("/tmp/x/burn.mkv"), None));
        assert_eq!("subtitles=filename=/tmp/x/burn.mkv", text_filter(Path::new("/tmp/x/burn.mkv"), Some(0.0)));
    }

    #[test]
    fn text_from_halfway_puts_the_clock_forward_for_libass_and_back_behind_it() {
        assert_eq!(
            "setpts=PTS+round(120.500000/TB),subtitles=filename=/tmp/x/burn.mkv,setpts=PTS-round(120.500000/TB)",
            text_filter(Path::new("/tmp/x/burn.mkv"), Some(120.5))
        );
    }

    #[test]
    fn a_path_is_escaped_for_the_option_list_and_for_the_graph() {
        assert_eq!("/a\\\\:b/it\\\\\\'s \\[x\\]\\, y\\;z", escape("/a:b/it's [x], y;z"));
        assert_eq!("C\\\\\\\\tmp", escape("C\\tmp"));
    }

    #[test]
    fn a_bitmap_subtitle_is_fitted_to_the_width_of_the_video_and_centred() {
        let source = Source { stream_id: stream_id(), bitmap: true, stream_index: 3, video_width: Some(1920) };
        assert_eq!(
            "[0:3]scale=1920:-2[burn];[0:v:0][burn]overlay=x=(W-w)/2:y=(H-h)/2:eof_action=pass,\
             scale=1280:720,format=yuv420p[v]",
            bitmap_filter_graph(&source, &HardwareAccel::None.software_scale_filter("1280:720"))
        );
    }

    #[test]
    fn a_bitmap_subtitle_of_a_video_of_unknown_width_keeps_its_canvas() {
        let source = Source { stream_id: stream_id(), bitmap: true, stream_index: 4, video_width: None };
        assert_eq!(
            "[0:v:0][0:4]overlay=x=(W-w)/2:y=(H-h)/2:eof_action=pass,scale=854:480,format=nv12,hwupload[v]",
            bitmap_filter_graph(&source, &HardwareAccel::Vaapi.software_scale_filter("854:480"))
        );
    }

    #[test]
    fn an_external_srt_is_copied_into_the_cache_dir_once() {
        let dir = tempfile::tempdir().unwrap();
        let srt = dir.path().join("it's [here], really.srt");
        std::fs::write(&srt, "1\n00:00:01,000 --> 00:00:02,000\nHello\n").unwrap();
        let cache_dir = dir.path().join("cache");
        let source = Source { stream_id: stream_id(), bitmap: false, stream_index: 0, video_width: None };

        let prepared = prepare_text_file(&cache_dir, &source, Some(&srt), |_| panic!("nothing to extract")).unwrap();
        assert_eq!(cache_dir.join(format!("burn_{}.srt", stream_id())), prepared);
        assert_eq!(std::fs::read(&srt).unwrap(), std::fs::read(&prepared).unwrap());

        std::fs::remove_file(&srt).unwrap();
        assert_eq!(prepared, prepare_text_file(&cache_dir, &source, Some(&srt), |_| Ok(())).unwrap());
    }

    #[test]
    fn an_embedded_stream_is_copied_out_once_and_put_in_place_whole() {
        let dir = tempfile::tempdir().unwrap();
        let source = Source { stream_id: stream_id(), bitmap: false, stream_index: 5, video_width: None };
        assert_eq!(
            vec!["-f", "matroska", "-map", "0:5", "-map", "0:t?", "-c", "copy"],
            extract_arguments(&source)
        );

        let failed = prepare_text_file(dir.path(), &source, None, |_| Err(io::Error::other("ffmpeg failed")));
        assert!(failed.is_err());
        let target = dir.path().join(format!("burn_{}.mkv", stream_id()));
        assert!(!target.exists(), "a failed copy leaves no file a pass would read");

        let prepared = prepare_text_file(dir.path(), &source, None, |part| {
            assert_eq!(format!("burn_{}.mkv.part", stream_id()), part.file_name().unwrap().to_string_lossy());
            std::fs::write(part, "matroska")
        })
        .unwrap();
        assert_eq!(target, prepared);
        assert!(!dir.path().join(format!("burn_{}.mkv.part", stream_id())).exists());
        assert_eq!(prepared, prepare_text_file(dir.path(), &source, None, |_| panic!("already there")).unwrap());
    }
}
