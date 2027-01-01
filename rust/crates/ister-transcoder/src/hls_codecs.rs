//! What a master playlist says a variant is made of: the `CODECS`, `SUPPLEMENTAL-CODECS`,
//! `VIDEO-RANGE` and `FRAME-RATE` of a stream as the analysis stored it.
//!
//! A player decides from these whether it can play a variant before it asks for a single
//! segment, so they have to be true: a variant that names H.264 while it holds MPEG-2 is tried
//! by a player that cannot decode it, where one that names MPEG-2 is passed over for the next
//! variant. What cannot be named with certainty is left out — a player then finds out from the
//! stream itself, which is slower but never wrong.

use crate::java_fmt;
use crate::renditions::MPEGTS_NATIVE_AUDIO_CODECS;
use crate::{AudioQuality, Stream};

/// What the 720p and 480p variants are encoded as.
pub const ENCODED_VIDEO: &str = "avc1.640028";
pub const AAC: &str = "mp4a.40.2";

const PQ: &str = "smpte2084";
const HLG: &str = "arib-std-b67";

const FULL_HD: i64 = 2_228_224;

fn audio_name(codec: &str) -> Option<&'static str> {
    Some(match codec {
        "aac" => AAC,
        "mp3" => "mp4a.40.34",
        "ac3" => "ac-3",
        "eac3" => "ec-3",
        "dts" => "dtsc",
        "truehd" => "mlpa",
        _ => return None,
    })
}

/// The `CODECS` entry of a video stream that is passed on as it is, or `None` when it has no
/// known name.
pub fn video(stream: &Stream) -> Option<String> {
    match stream.codec().as_str() {
        "h264" => Some(avc(stream)),
        "hevc" => Some(if is_dolby_only(stream) { dolby(stream) } else { hevc(stream) }),
        "av1" => Some(av1(stream)),
        "vp9" => Some(vp9(stream)),
        // RFC 6381: mp4v with the object type of the codec; 0x61 is MPEG-2 video, 0x20 MPEG-4 Visual.
        "mpeg2video" => Some("mp4v.61".to_string()),
        "mpeg4" => Some("mp4v.20.9".to_string()),
        "vc1" => Some("vc-1".to_string()),
        _ => None,
    }
}

/// The `CODECS` entry of an audio stream served as `quality`: passed on as it is, where MPEG-TS
/// can carry it, or converted.
pub fn audio(stream: &Stream, quality: AudioQuality) -> Option<&'static str> {
    let codec = stream.codec();
    match quality {
        AudioQuality::Ac3 => audio_name("ac3"),
        AudioQuality::Copy | AudioQuality::CopyFmp4 => {
            if MPEGTS_NATIVE_AUDIO_CODECS.contains(&codec.as_str()) {
                audio_name(&codec)
            } else {
                Some(AAC)
            }
        }
        AudioQuality::Q192k | AudioQuality::Q64k => Some(AAC),
    }
}

/// Whether a player of a television or a browser reads this sound out of MPEG-TS as it is.
pub fn read_from_mpeg_ts(stream: &Stream) -> bool {
    matches!(stream.codec().as_str(), "aac" | "mp3" | "ac3")
}

/// Whether the sound is served in fragmented MP4 to a player that asks for it. Only Dolby
/// Digital Plus: what else such a player takes as it is, it reads out of MPEG-TS.
pub fn fmp4_audio(stream: &Stream) -> bool {
    stream.codec() == "eac3"
}

/// The `SUPPLEMENTAL-CODECS` of a video stream: the Dolby Vision that lies over a picture every
/// player can show without it (profile 8). `None` without such a layer.
pub fn supplemental(stream: &Stream) -> Option<String> {
    if !is_hevc(stream) || stream.dv_profile != Some(8) {
        return None;
    }
    let brand = match stream.dv_compatibility? {
        1 => "db1p",
        2 => "db2g",
        4 => "db4h",
        _ => return None,
    };
    Some(format!("{}/{brand}", dolby(stream)))
}

/// The `VIDEO-RANGE` of a video stream, or `None` when the analysis did not store its colours yet.
pub fn range(stream: &Stream) -> Option<&'static str> {
    stream.pix_fmt.as_ref()?;
    let transfer = stream.color_transfer.as_deref();
    if is_dolby_only(stream) || transfer == Some(PQ) {
        return Some("PQ");
    }
    Some(if transfer == Some(HLG) { "HLG" } else { "SDR" })
}

/// The `FRAME-RATE` of a video stream, or `None` when it is not known.
pub fn frame_rate(stream: &Stream) -> Option<String> {
    stream.frame_rate.filter(|rate| rate.is_nan() || *rate > 0.0).map(|rate| java_fmt::fixed(rate, 3))
}

/// The sample entry a video stream gets in fragmented MP4, or `None` when it cannot be served
/// that way. `hvc1` and not FFmpeg's default `hev1`: the players of Apple take no other.
pub fn fmp4_tag(stream: &Stream) -> Option<&'static str> {
    match stream.codec().as_str() {
        "h264" => Some("avc1"),
        "hevc" => Some(if is_dolby_only(stream) { "dvh1" } else { "hvc1" }),
        "av1" => (!is_dolby_without_picture(stream)).then_some("av01"),
        "vp9" => Some("vp09"),
        _ => None,
    }
}

/// Whether the video can be passed on in fragmented MP4 only: MPEG-TS has no agreed way to hold
/// AV1 or VP9, and no player reads what FFmpeg makes of them there.
pub fn fmp4_only(stream: &Stream) -> bool {
    matches!(stream.codec().as_str(), "av1" | "vp9")
}

fn is_hevc(stream: &Stream) -> bool {
    stream.codec_name.as_deref().is_some_and(|codec| codec.eq_ignore_ascii_case("hevc"))
}

/// Dolby Vision profile 5: a picture that means nothing to a player without Dolby Vision.
fn is_dolby_only(stream: &Stream) -> bool {
    is_hevc(stream) && stream.dv_profile == Some(5)
}

/// AV1 with Dolby Vision (profile 10) that does not say which ordinary picture lies under it:
/// without Dolby Vision its colours mean nothing.
fn is_dolby_without_picture(stream: &Stream) -> bool {
    stream.dv_profile.is_some() && matches!(stream.dv_compatibility, None | Some(0))
}

fn dolby(stream: &Stream) -> String {
    format!("dvh1.{:02}.{:02}", stream.dv_profile.unwrap_or(0), stream.dv_level.unwrap_or(6))
}

fn avc(stream: &Stream) -> String {
    let idc = match stream.profile.as_deref().unwrap_or("") {
        "Baseline" => Some("4200"),
        "Constrained Baseline" => Some("42E0"),
        "Main" => Some("4D00"),
        "Extended" => Some("5800"),
        "High" => Some("6400"),
        "High 10" | "High 10 Intra" => Some("6E00"),
        "High 4:2:2" | "High 4:2:2 Intra" => Some("7A00"),
        "High 4:4:4 Predictive" | "High 4:4:4 Intra" => Some("F400"),
        _ => None,
    };
    match (idc, stream.level) {
        (Some(idc), Some(level)) if level > 0 && level <= 255 => format!("avc1.{idc}{level:02X}"),
        // Analysed before the profile was stored, or one ffprobe has no name for.
        _ => ENCODED_VIDEO.to_string(),
    }
}

fn hevc(stream: &Stream) -> String {
    let deep = stream.pix_fmt.as_deref().is_some_and(|format| format.contains("p10"));
    let general = match stream.profile.as_deref().unwrap_or("") {
        "Main" | "Main Still Picture" => "1.6",
        "Main 10" => "2.4",
        "Rext" => "4.10",
        _ if deep => "2.4",
        _ => "1.6",
    };
    let idc = match stream.level {
        Some(level) if level > 0 => level,
        _ if stream.height > 1088 => 153,
        _ => 123,
    };
    format!("hvc1.{general}.L{idc}.B0")
}

/// `av01.<profile>.<level><tier>.<depth>`; the level is stored as the index AV1 itself uses.
fn av1(stream: &Stream) -> String {
    let profile = match stream.profile.as_deref().unwrap_or("") {
        "High" => 1,
        "Professional" => 2,
        _ => 0,
    };
    let level = match stream.level {
        Some(level) if (0..=31).contains(&level) => level,
        // 5.1 or 4.1, which hold what is common in either size.
        _ if pixels(stream) > FULL_HD => 13,
        _ => 9,
    };
    format!("av01.{profile}.{level:02}M.{:02}", depth(stream))
}

/// `vp09.<profile>.<level>.<depth>`.
fn vp9(stream: &Stream) -> String {
    let depth = depth(stream);
    let profile = match stream.profile.as_deref().unwrap_or("") {
        "Profile 0" => 0,
        "Profile 1" => 1,
        "Profile 2" => 2,
        "Profile 3" => 3,
        _ if depth > 8 => 2,
        _ => 0,
    };
    // The video itself does not tell its level, so ffprobe seldom knows it.
    let named = match stream.level {
        Some(level) if (10..=62).contains(&level) => level,
        _ => vp9_level(stream),
    };
    format!("vp09.{profile:02}.{named}.{depth:02}")
}

/// A level of VP9 and the most it allows: pixels a second, and pixels a picture.
const VP9_LEVELS: [(i32, i64, i64); 9] = [
    (30, 20_736_000, 552_960),
    (31, 36_864_000, 983_040),
    (40, 83_558_400, FULL_HD),
    (41, 160_432_128, FULL_HD),
    (50, 311_951_360, 8_912_896),
    (51, 588_251_136, 8_912_896),
    (52, 1_176_502_272, 8_912_896),
    (60, 1_176_502_272, 35_651_584),
    (61, 2_353_004_544, 35_651_584),
];

/// The lowest level that holds the size and the frame rate of the video.
fn vp9_level(stream: &Stream) -> i32 {
    let picture = pixels(stream);
    let frames = match stream.frame_rate {
        Some(rate) if rate.is_nan() || rate > 0.0 => rate,
        _ => 30.0,
    };
    let rate = picture as f64 * frames;
    VP9_LEVELS
        .iter()
        .find(|(_, most_rate, most_picture)| picture <= *most_picture && rate <= *most_rate as f64)
        .map_or(62, |(level, _, _)| *level)
}

fn pixels(stream: &Stream) -> i64 {
    i64::from(stream.width) * i64::from(stream.height)
}

/// The bits a colour, by the name of the pixel format: `yuv420p10le`.
fn depth(stream: &Stream) -> i32 {
    let format = stream.pix_fmt.as_deref().unwrap_or("");
    if format.contains("p12") {
        12
    } else if format.contains("p10") {
        10
    } else {
        8
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StreamCodecType;
    use uuid::Uuid;

    fn sized(codec: Option<&str>, width: i32, height: i32) -> Stream {
        Stream { width, height, ..Stream::new(Uuid::new_v4(), 0, StreamCodecType::Video, codec) }
    }

    fn stream(codec: &str) -> Stream {
        sized(Some(codec), 1920, 1080)
    }

    fn named(stream: &Stream) -> Option<String> {
        video(stream)
    }

    #[test]
    fn h264_is_named_by_its_profile_and_level() {
        let mut s = stream("h264");
        s.profile = Some("High".into());
        s.level = Some(41);
        assert_eq!(Some("avc1.640029".to_string()), named(&s));
        s.profile = Some("Main".into());
        s.level = Some(31);
        assert_eq!(Some("avc1.4D001F".to_string()), named(&s));
    }

    #[test]
    fn h264_without_a_known_profile_or_level_gets_the_name_of_what_the_server_encodes() {
        let mut s = stream("h264");
        assert_eq!(Some(ENCODED_VIDEO.to_string()), named(&s));
        s.profile = Some("Something New".into());
        s.level = Some(41);
        assert_eq!(Some(ENCODED_VIDEO.to_string()), named(&s));
        s.profile = Some("High".into());
        s.level = Some(0);
        assert_eq!(Some(ENCODED_VIDEO.to_string()), named(&s));
    }

    #[test]
    fn hevc_is_named_by_its_profile_and_level() {
        let mut s = stream("hevc");
        s.profile = Some("Main 10".into());
        s.level = Some(150);
        assert_eq!(Some("hvc1.2.4.L150.B0".to_string()), named(&s));
        s.profile = Some("Main".into());
        assert_eq!(Some("hvc1.1.6.L150.B0".to_string()), named(&s));
        s.profile = Some("Rext".into());
        assert_eq!(Some("hvc1.4.10.L150.B0".to_string()), named(&s));
    }

    #[test]
    fn hevc_without_a_stored_profile_or_level_is_named_by_its_depth_and_size() {
        let s = stream("hevc");
        assert_eq!(Some("hvc1.1.6.L123.B0".to_string()), named(&s));
        let mut large = sized(Some("hevc"), 3840, 2160);
        large.pix_fmt = Some("yuv420p10le".into());
        assert_eq!(Some("hvc1.2.4.L153.B0".to_string()), named(&large));
        large.level = Some(-1);
        assert_eq!(Some("hvc1.2.4.L153.B0".to_string()), named(&large));
    }

    #[test]
    fn a_picture_that_is_dolby_vision_only_is_named_as_dolby_vision() {
        let mut s = stream("hevc");
        s.dv_profile = Some(5);
        s.dv_level = Some(9);
        assert_eq!(Some("dvh1.05.09".to_string()), named(&s));
        assert_eq!(Some("dvh1"), fmp4_tag(&s));
        s.dv_level = None;
        assert_eq!(Some("dvh1.05.06".to_string()), named(&s));
        s.pix_fmt = Some("yuv420p10le".into());
        assert_eq!(Some("PQ"), range(&s));
    }

    #[test]
    fn the_other_video_codecs_have_a_fixed_name_or_none() {
        assert_eq!(Some("mp4v.61".to_string()), named(&stream("mpeg2video")));
        assert_eq!(Some("mp4v.20.9".to_string()), named(&stream("MPEG4")));
        assert_eq!(Some("vc-1".to_string()), named(&stream("vc1")));
        assert_eq!(None, named(&stream("theora")));
        assert_eq!(None, named(&sized(None, 1920, 1080)));
    }

    #[test]
    fn audio_that_is_passed_on_keeps_its_name_and_everything_else_is_aac() {
        assert_eq!(Some("ac-3"), audio(&stream("ac3"), AudioQuality::Copy));
        assert_eq!(Some("ec-3"), audio(&stream("EAC3"), AudioQuality::CopyFmp4));
        assert_eq!(Some(AAC), audio(&stream("ac3"), AudioQuality::Q192k));
        assert_eq!(Some("ac-3"), audio(&stream("dts"), AudioQuality::Ac3));
        assert_eq!(Some(AAC), audio(&stream("flac"), AudioQuality::Copy));
        assert_eq!(Some(AAC), audio(&sized(None, 1920, 1080), AudioQuality::Copy));
    }

    #[test]
    fn dolby_vision_over_a_picture_every_player_shows_is_supplemental() {
        let mut s = stream("hevc");
        assert_eq!(None, supplemental(&s));
        s.dv_profile = Some(8);
        assert_eq!(None, supplemental(&s), "which picture lies under it is not known");
        s.dv_level = Some(6);
        s.dv_compatibility = Some(1);
        assert_eq!(Some("dvh1.08.06/db1p".to_string()), supplemental(&s));
        s.dv_compatibility = Some(2);
        assert_eq!(Some("dvh1.08.06/db2g".to_string()), supplemental(&s));
        s.dv_compatibility = Some(4);
        assert_eq!(Some("dvh1.08.06/db4h".to_string()), supplemental(&s));
        s.dv_compatibility = Some(6);
        assert_eq!(None, supplemental(&s));

        let mut h264 = stream("h264");
        h264.dv_profile = Some(8);
        h264.dv_compatibility = Some(1);
        assert_eq!(None, supplemental(&h264));
    }

    #[test]
    fn the_range_follows_the_transfer_of_the_colours() {
        let mut s = stream("hevc");
        assert_eq!(None, range(&s), "not analysed yet");
        s.pix_fmt = Some("yuv420p10le".into());
        assert_eq!(Some("SDR"), range(&s));
        s.color_transfer = Some("smpte2084".into());
        assert_eq!(Some("PQ"), range(&s));
        s.color_transfer = Some("arib-std-b67".into());
        assert_eq!(Some("HLG"), range(&s));
    }

    #[test]
    fn the_frame_rate_is_given_when_it_is_known() {
        let mut s = stream("h264");
        assert_eq!(None, frame_rate(&s));
        s.frame_rate = Some(0.0);
        assert_eq!(None, frame_rate(&s));
        s.frame_rate = Some(23.976);
        assert_eq!(Some("23.976".to_string()), frame_rate(&s));
    }

    #[test]
    fn av1_is_named_by_its_profile_level_and_depth() {
        let mut s = stream("av1");
        assert_eq!(Some("av01.0.09M.08".to_string()), named(&s), "not analysed yet");
        s.profile = Some("Main".into());
        s.level = Some(12);
        s.pix_fmt = Some("yuv420p10le".into());
        assert_eq!(Some("av01.0.12M.10".to_string()), named(&s));
        s.level = Some(0);
        assert_eq!(Some("av01.0.00M.10".to_string()), named(&s), "level 2.0 is index 0");
        s.profile = Some("High".into());
        s.level = Some(-99);
        assert_eq!(Some("av01.1.09M.10".to_string()), named(&s));
    }

    #[test]
    fn vp9_is_named_by_the_level_its_size_and_rate_ask_for() {
        let mut s = stream("vp9");
        assert_eq!(Some("vp09.00.40.08".to_string()), named(&s), "not analysed yet");
        s.profile = Some("Profile 0".into());
        s.level = Some(-99);
        s.frame_rate = Some(60.0);
        assert_eq!(Some("vp09.00.41.08".to_string()), named(&s));

        let mut large = sized(Some("vp9"), 3840, 2160);
        large.profile = Some("Profile 2".into());
        large.pix_fmt = Some("yuv420p10le".into());
        large.frame_rate = Some(23.976);
        assert_eq!(Some("vp09.02.50.10".to_string()), named(&large));
        large.frame_rate = Some(60.0);
        assert_eq!(Some("vp09.02.51.10".to_string()), named(&large));
        large.level = Some(52);
        assert_eq!(Some("vp09.02.52.10".to_string()), named(&large));
    }

    #[test]
    fn av1_in_dolby_vision_is_only_passed_on_with_an_ordinary_picture_under_it() {
        let mut s = stream("av1");
        assert_eq!(Some("av01"), fmp4_tag(&s));
        s.dv_profile = Some(10);
        assert_eq!(None, fmp4_tag(&s));
        s.dv_compatibility = Some(0);
        assert_eq!(None, fmp4_tag(&s));
        s.dv_compatibility = Some(1);
        assert_eq!(Some("av01"), fmp4_tag(&s));
    }

    #[test]
    fn fragmented_mp4_takes_what_players_read_out_of_it() {
        assert_eq!(Some("vp09"), fmp4_tag(&stream("VP9")));
        assert_eq!(Some("avc1"), fmp4_tag(&stream("h264")));
        assert_eq!(Some("hvc1"), fmp4_tag(&stream("hevc")));
        assert_eq!(None, fmp4_tag(&stream("mpeg2video")));
        assert_eq!(None, fmp4_tag(&sized(None, 1920, 1080)));
    }
}
