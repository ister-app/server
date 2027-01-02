//! Which subtitles this node's FFmpeg can burn in, asked of the FFmpeg that is installed.

use std::sync::Arc;

use ister_core::ffmpeg::Ffmpeg;

use crate::playback_subtitles::BurnInSupport;

/// The answer of the node's own FFmpeg build. Text needs the `subtitles` filter (libass),
/// pictures only the `overlay` filter every build has.
///
/// FFmpeg is asked for its filters once, on the first question; the binary does not change
/// under a running server. An FFmpeg that cannot be asked can burn in nothing.
#[derive(Debug, Clone)]
pub struct FfmpegBurnInSupport {
    ffmpeg: Arc<Ffmpeg>,
}

impl FfmpegBurnInSupport {
    pub fn new(ffmpeg: Arc<Ffmpeg>) -> Self {
        Self { ffmpeg }
    }
}

impl BurnInSupport for FfmpegBurnInSupport {
    fn text(&self) -> bool {
        self.ffmpeg.has_filter("subtitles")
    }

    fn bitmap(&self) -> bool {
        self.ffmpeg.has_filter("overlay")
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::path::Path;

    use super::*;

    #[cfg(unix)]
    const REAL_FFMPEG: &str = "/usr/bin/ffmpeg";

    #[test]
    fn an_ffmpeg_that_cannot_be_asked_burns_in_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let support = FfmpegBurnInSupport::new(Arc::new(Ffmpeg::new(dir.path())));

        assert!(!support.text());
        assert!(!support.bitmap());
    }

    #[cfg(unix)]
    #[test]
    fn asks_the_installed_ffmpeg_once() {
        if !Path::new(REAL_FFMPEG).exists() {
            eprintln!("skipped: no {REAL_FFMPEG}");
            return;
        }
        // A link and not a script: the link can be taken away to show nothing is asked twice.
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("ffmpeg");
        std::os::unix::fs::symlink(REAL_FFMPEG, &link).unwrap();
        let ffmpeg = Arc::new(Ffmpeg::new(dir.path()));
        let support = FfmpegBurnInSupport::new(ffmpeg.clone());

        assert!(support.bitmap(), "every build has the overlay filter");
        let text = support.text();
        assert_eq!(ffmpeg.has_filter("subtitles"), text);

        std::fs::remove_file(&link).unwrap();
        assert!(support.bitmap());
        assert_eq!(text, support.text());
    }
}
