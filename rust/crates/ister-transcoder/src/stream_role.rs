//! Which stream of a media file a segment grid is meant for.

/// The distinction matters because every role ends somewhere else: an MPEG-TS stream copy of
/// video stops at the last keyframe (it drops the final GOP), a re-encode runs to the last
/// video packet, and an audio stream ends wherever that particular track ends — commonly a
/// second or more before the container does. Advertising a segment past the end of its own
/// stream is what produces a playlist entry FFmpeg never writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamRole {
    /// Video, stream-copied into MPEG-TS.
    VideoCopy,
    /// Video, re-encoded (720p/480p).
    VideoEncode,
    /// One audio rendition, copied or re-encoded — both end with the source track. Holds the
    /// index of the stream in the file.
    Audio(i32),
    /// Subtitles; segments are written by the subtitle service, not by an FFmpeg pass.
    Subtitle,
}

impl StreamRole {
    /// The index of the audio stream, -1 for every other role.
    pub fn audio_stream_index(self) -> i32 {
        match self {
            Self::Audio(index) => index,
            _ => -1,
        }
    }
}
