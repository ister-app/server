//! The names a rendition goes by on disk: `seg_video_720p_00012.ts` belongs to
//! `stream_video_720p.m3u8`.

const VIDEO_RENDITION: &str = "video_";
const AUDIO_RENDITION: &str = "audio_";
const EXT_M3U8: &str = ".m3u8";

/// The audio codecs MPEG-TS carries as they are; anything else is converted to AAC even in the
/// copy quality.
pub const MPEGTS_NATIVE_AUDIO_CODECS: [&str; 6] = ["aac", "mp3", "ac3", "eac3", "dts", "truehd"];

/// `seg_video_720p_` to `stream_video_720p.m3u8`, and the audio equivalent; `None` for a prefix
/// that is not one of a rendition.
pub fn playlist_name_for(segment_prefix: &str) -> Option<String> {
    let middle = segment_prefix.strip_prefix("seg_")?.strip_suffix('_')?;
    if !middle.starts_with(VIDEO_RENDITION) && !middle.starts_with(AUDIO_RENDITION) {
        return None;
    }
    Some(format!("stream_{middle}{EXT_M3U8}"))
}

#[cfg(test)]
mod tests {
    use super::playlist_name_for;

    #[test]
    fn a_segment_prefix_names_its_playlist() {
        assert_eq!(Some("stream_video_720p.m3u8".to_string()), playlist_name_for("seg_video_720p_"));
        assert_eq!(Some("stream_audio_1_copy.m3u8".to_string()), playlist_name_for("seg_audio_1_copy_"));
        assert_eq!(None, playlist_name_for("seg_sub_x_"));
        assert_eq!(None, playlist_name_for("seg_video_720p"));
        assert_eq!(None, playlist_name_for("video_720p_"));
        assert_eq!(None, playlist_name_for("seg_"));
    }
}
