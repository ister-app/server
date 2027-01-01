//! What a video rendition is served as.

use crate::AudioQuality;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoQuality {
    Copy,
    Q720p,
    Q480p,
    /// Only made for a player that asks for it: see [`crate::MasterRequest::full_hd`].
    Q1080p,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("Unknown video quality: {0}")]
pub struct UnknownVideoQuality(pub String);

impl VideoQuality {
    pub const VALUES: [VideoQuality; 4] = [Self::Copy, Self::Q720p, Self::Q480p, Self::Q1080p];

    /// The qualities every player is offered, in the order of [`AudioQuality::BESIDE_VIDEO`].
    pub const ORDINARY: [VideoQuality; 3] = [Self::Copy, Self::Q720p, Self::Q480p];

    pub fn label(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Q720p => "720p",
            Self::Q480p => "480p",
            Self::Q1080p => "1080p",
        }
    }

    pub fn scale(self) -> Option<&'static str> {
        match self {
            Self::Copy => None,
            Self::Q720p => Some("1280:720"),
            Self::Q480p => Some("854:480"),
            Self::Q1080p => Some("1920:1080"),
        }
    }

    /// The software encoder; `None` for [`VideoQuality::Copy`], which does not encode.
    pub fn codec(self) -> Option<&'static str> {
        self.bitrate().map(|_| "libx264")
    }

    pub fn bitrate(self) -> Option<&'static str> {
        match self {
            Self::Copy => None,
            Self::Q720p => Some("2000k"),
            Self::Q480p => Some("1000k"),
            Self::Q1080p => Some("5000k"),
        }
    }

    /// Output height, used to honour a user's quality cap. `None` for [`VideoQuality::Copy`]:
    /// it keeps the source height.
    pub fn height(self) -> Option<i32> {
        match self {
            Self::Copy => None,
            Self::Q720p => Some(720),
            Self::Q480p => Some(480),
            Self::Q1080p => Some(1080),
        }
    }

    /// The VBV ceiling (`-maxrate` and `-bufsize`): twice the target. Without one, `-b:v` is
    /// only an average — x264 spent 16 Mbit/s on the opening seconds of a "2000k" stream, eight
    /// times what the master playlist advertises, and a browser on a modest link stalls on
    /// exactly such a segment while hls.js' bandwidth estimate said the rendition would fit.
    /// `None` for [`VideoQuality::Copy`].
    pub fn max_rate(self) -> Option<&'static str> {
        match self {
            Self::Copy => None,
            Self::Q720p => Some("4000k"),
            Self::Q480p => Some("2000k"),
            Self::Q1080p => Some("10000k"),
        }
    }

    pub fn from_label(label: &str) -> Result<Self, UnknownVideoQuality> {
        Self::VALUES
            .into_iter()
            .find(|quality| quality.label() == label)
            .ok_or_else(|| UnknownVideoQuality(label.to_string()))
    }

    pub fn audio_quality(self) -> AudioQuality {
        match self {
            Self::Q1080p | Self::Q720p => AudioQuality::Q192k,
            Self::Q480p => AudioQuality::Q64k,
            Self::Copy => AudioQuality::Copy,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_label_copy() {
        assert_eq!(Ok(VideoQuality::Copy), VideoQuality::from_label("copy"));
    }

    #[test]
    fn from_label_720p() {
        assert_eq!(Ok(VideoQuality::Q720p), VideoQuality::from_label("720p"));
    }

    #[test]
    fn from_label_480p() {
        assert_eq!(Ok(VideoQuality::Q480p), VideoQuality::from_label("480p"));
    }

    #[test]
    fn from_label_1080p() {
        assert_eq!(Ok(VideoQuality::Q1080p), VideoQuality::from_label("1080p"));
        assert_eq!(Some("10000k"), VideoQuality::Q1080p.max_rate());
    }

    #[test]
    fn the_ceiling_is_twice_the_target() {
        for quality in VideoQuality::VALUES {
            let doubled = quality
                .bitrate()
                .map(|rate| format!("{}k", rate.trim_end_matches('k').parse::<i32>().unwrap() * 2));
            assert_eq!(doubled.as_deref(), quality.max_rate());
        }
    }

    #[test]
    fn from_label_unknown_throws() {
        let error = VideoQuality::from_label("2160p").unwrap_err();
        assert_eq!("Unknown video quality: 2160p", error.to_string());
    }

    #[test]
    fn copy_has_null_scale_codec_and_bitrate() {
        assert_eq!(None, VideoQuality::Copy.scale());
        assert_eq!(None, VideoQuality::Copy.codec());
        assert_eq!(None, VideoQuality::Copy.bitrate());
    }

    #[test]
    fn q720p_has_correct_values() {
        assert_eq!(Some("1280:720"), VideoQuality::Q720p.scale());
        assert_eq!(Some("libx264"), VideoQuality::Q720p.codec());
        assert_eq!(Some("2000k"), VideoQuality::Q720p.bitrate());
    }

    #[test]
    fn q480p_has_correct_values() {
        assert_eq!(Some("854:480"), VideoQuality::Q480p.scale());
        assert_eq!(Some("libx264"), VideoQuality::Q480p.codec());
        assert_eq!(Some("1000k"), VideoQuality::Q480p.bitrate());
    }

    #[test]
    fn copy_audio_quality_is_copy() {
        assert_eq!(AudioQuality::Copy, VideoQuality::Copy.audio_quality());
    }

    #[test]
    fn q720p_audio_quality_is_192k() {
        assert_eq!(AudioQuality::Q192k, VideoQuality::Q720p.audio_quality());
    }

    #[test]
    fn q480p_audio_quality_is_64k() {
        assert_eq!(AudioQuality::Q64k, VideoQuality::Q480p.audio_quality());
    }
}
