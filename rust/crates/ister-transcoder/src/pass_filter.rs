//! Narrows the FFmpeg passes a pre-transcode produces down to what the interested users will
//! actually play.

use std::collections::BTreeSet;

/// Without it, an episode with seven audio streams costs sixteen passes — two video plus every
/// stream in two bitrates — while nobody ever selects five of those languages.
///
/// Interactive playback uses [`PassFilter::none`]: it must be able to serve any track the
/// player asks for, and it starts passes lazily anyway (one per requested segment).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassFilter {
    /// Audio languages to transcode; empty means every audio stream.
    pub audio_languages: BTreeSet<String>,
    /// Highest video variant to produce; `None` means every variant.
    pub max_video_height: Option<i32>,
    /// Background pre-transcode: skips the 64k audio bitrate, which no master playlist ever
    /// references (the builder folds that group into 192k).
    pub pre_transcode: bool,
}

impl PassFilter {
    /// No restrictions: every audio stream, every quality.
    pub fn none() -> Self {
        Self { audio_languages: BTreeSet::new(), max_video_height: None, pre_transcode: false }
    }

    /// The filter for a pre-transcode request; no or an empty language list means every stream.
    pub fn pre_transcode(audio_languages: Option<&[String]>, max_video_height: Option<i32>) -> Self {
        Self {
            audio_languages: audio_languages.unwrap_or_default().iter().cloned().collect(),
            max_video_height,
            pre_transcode: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_languages_means_every_stream() {
        assert_eq!(PassFilter { pre_transcode: true, ..PassFilter::none() }, PassFilter::pre_transcode(None, None));
        let filter = PassFilter::pre_transcode(Some(&["nld".to_string(), "eng".to_string(), "nld".to_string()]), Some(720));
        assert_eq!(2, filter.audio_languages.len());
        assert_eq!(Some(720), filter.max_video_height);
        assert!(!PassFilter::none().pre_transcode);
    }
}
