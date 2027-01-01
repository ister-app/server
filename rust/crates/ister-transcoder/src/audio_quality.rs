//! What an audio rendition is served as.

use crate::playlist::FMP4_LABEL;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioQuality {
    Copy,
    Q192k,
    Q64k,
    /// Dolby Digital with the channels of the source, up to 5.1: for a player that hands it to a receiver.
    Ac3,
    /// The copy quality in fragmented MP4 instead of MPEG-TS, see [`FMP4_LABEL`].
    CopyFmp4,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("Unknown audio quality: {0}")]
pub struct UnknownAudioQuality(pub String);

impl AudioQuality {
    pub const VALUES: [AudioQuality; 5] = [Self::Copy, Self::Q192k, Self::Q64k, Self::Ac3, Self::CopyFmp4];

    /// The qualities that go with the video qualities, in the order of
    /// [`crate::VideoQuality::ORDINARY`]: copy, 720p, 480p. The others are only made for a
    /// player that asks for them.
    pub const BESIDE_VIDEO: [AudioQuality; 3] = [Self::Copy, Self::Q192k, Self::Q64k];

    pub fn label(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Q192k => "192k",
            Self::Q64k => "64k",
            Self::Ac3 => "ac3",
            Self::CopyFmp4 => FMP4_LABEL,
        }
    }

    /// Bitrate of the encoder, `None` for stream copy.
    pub fn bitrate(self) -> Option<&'static str> {
        match self {
            Self::Copy | Self::CopyFmp4 => None,
            Self::Q192k => Some("192k"),
            Self::Q64k => Some("64k"),
            Self::Ac3 => Some("640k"),
        }
    }

    pub fn from_label(label: &str) -> Result<Self, UnknownAudioQuality> {
        Self::VALUES
            .into_iter()
            .find(|quality| quality.label() == label)
            .ok_or_else(|| UnknownAudioQuality(label.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VideoQuality;

    #[test]
    fn from_label_copy() {
        assert_eq!(Ok(AudioQuality::Copy), AudioQuality::from_label("copy"));
    }

    #[test]
    fn from_label_192k() {
        assert_eq!(Ok(AudioQuality::Q192k), AudioQuality::from_label("192k"));
    }

    #[test]
    fn from_label_64k() {
        assert_eq!(Ok(AudioQuality::Q64k), AudioQuality::from_label("64k"));
    }

    #[test]
    fn what_is_made_beside_the_video_qualities_is_one_per_video_quality() {
        assert_eq!(VideoQuality::ORDINARY.len(), AudioQuality::BESIDE_VIDEO.len());
        assert_eq!(Ok(AudioQuality::Ac3), AudioQuality::from_label("ac3"));
        assert_eq!(Ok(AudioQuality::CopyFmp4), AudioQuality::from_label("fmp4"));
    }

    #[test]
    fn from_label_unknown_throws() {
        let error = AudioQuality::from_label("999k").unwrap_err();
        assert_eq!("Unknown audio quality: 999k", error.to_string());
    }

    #[test]
    fn copy_has_null_bitrate() {
        assert_eq!(None, AudioQuality::Copy.bitrate());
    }

    #[test]
    fn q192k_has_correct_bitrate() {
        assert_eq!(Some("192k"), AudioQuality::Q192k.bitrate());
    }

    #[test]
    fn q64k_has_correct_bitrate() {
        assert_eq!(Some("64k"), AudioQuality::Q64k.bitrate());
    }

    #[test]
    fn labels_match_bitrate_for_transcoded() {
        assert_eq!(AudioQuality::Q192k.bitrate(), Some(AudioQuality::Q192k.label()));
        assert_eq!(AudioQuality::Q64k.bitrate(), Some(AudioQuality::Q64k.label()));
    }
}
