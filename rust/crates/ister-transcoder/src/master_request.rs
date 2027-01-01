//! What a player asked of a master playlist.

use ister_wire::enums::SubtitleFormat;
use ister_wire::messages::TranscodeRequestedData;
use uuid::Uuid;

use crate::VideoQuality;

/// The one value `convertAudioTo` has; anything else is AAC, as without it.
pub const AC3: &str = "ac3";

/// A request to generate a master playlist that does not say what every sender says.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("A transcode request without {0}")]
pub struct IncompleteRequest(pub &'static str);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasterRequest {
    /// Include the stream-copy (direct) quality variant.
    pub direct: bool,
    /// Include the re-encoded (720p + 480p) quality variants.
    pub transcode: bool,
    pub subtitle_format: SubtitleFormat,
    /// Give the re-encoded video variants the audio as it is in the file (the copy group)
    /// instead of AAC. For a player that hands Dolby or DTS sound to a receiver, which only
    /// decodes it when it arrives untouched. Has no effect on a file without video.
    pub copy_audio: bool,
    /// Give the stream-copy (direct) video variant AAC audio instead of the audio as it is in
    /// the file. For a player that plays the video untouched but cannot decode the sound of the
    /// file, like DTS on an Apple device. Has no effect without `direct` or on a file without
    /// video.
    pub convert_audio: bool,
    /// With `convert_audio`: converted sound becomes Dolby Digital with the channels it has, up
    /// to 5.1, instead of AAC stereo.
    pub convert_to_ac3: bool,
    /// Give the stream-copy (direct) video variant in fragmented MP4 instead of MPEG-TS, where
    /// the video can be held that way. The sound and the re-encoded variants stay MPEG-TS.
    pub fmp4: bool,
    /// Dolby Digital Plus that is passed on as it is comes in fragmented MP4.
    pub fmp4_audio: bool,
    /// A 1080p variant above the re-encoded 720p, for a file that is larger than that.
    pub full_hd: bool,
    /// The subtitle stream to draw into the picture; see [`crate::burn_in`].
    pub burn_subtitle: Option<Uuid>,
    /// The audio stream a player is to start with; without one, the first.
    pub default_audio: Option<Uuid>,
}

impl MasterRequest {
    /// A request for the variants named, with nothing else asked.
    pub fn new(direct: bool, transcode: bool, subtitle_format: SubtitleFormat) -> Self {
        Self {
            direct,
            transcode,
            subtitle_format,
            copy_audio: false,
            convert_audio: false,
            convert_to_ac3: false,
            fmp4: false,
            fmp4_audio: false,
            full_hd: false,
            burn_subtitle: None,
            default_audio: None,
        }
    }

    pub fn is_ac3(convert_audio_to: Option<&str>) -> bool {
        convert_audio_to.is_some_and(|value| value.eq_ignore_ascii_case(AC3))
    }

    /// Whether a player that takes up to `max_height` lines is given more than the 720 of the rule.
    pub fn is_full_hd(max_height: Option<i32>) -> bool {
        max_height.zip(VideoQuality::Q1080p.height()).is_some_and(|(height, full_hd)| height >= full_hd)
    }

    /// What a node was asked to generate; whatever an older node leaves out of the message is
    /// not asked for.
    pub fn of(data: &TranscodeRequestedData) -> Result<Self, IncompleteRequest> {
        Ok(Self {
            direct: data.direct.ok_or(IncompleteRequest("direct"))?,
            transcode: data.transcode.ok_or(IncompleteRequest("transcode"))?,
            subtitle_format: data.subtitle_format.ok_or(IncompleteRequest("subtitleFormat"))?,
            copy_audio: data.copy_audio == Some(true),
            convert_audio: data.convert_audio == Some(true),
            convert_to_ac3: Self::is_ac3(data.convert_audio_to.as_deref()),
            fmp4: data.fmp4 == Some(true),
            fmp4_audio: data.fmp4_audio == Some(true),
            full_hd: Self::is_full_hd(data.max_height),
            burn_subtitle: data.burn_subtitle_stream_id,
            default_audio: data.default_audio_stream_id,
        })
    }

    /// The request without what has no meaning in it. With a subtitle burned in only the
    /// re-encoded variants are left, whatever was asked beside it: a copied video cannot be
    /// drawn on.
    pub fn effective(&self) -> Self {
        if self.burn_subtitle.is_some() {
            return Self {
                direct: false,
                transcode: true,
                convert_audio: false,
                convert_to_ac3: false,
                fmp4: false,
                full_hd: false,
                ..self.clone()
            };
        }
        Self { convert_to_ac3: self.convert_audio && self.convert_to_ac3, ..self.clone() }
    }

    /// The name the master playlist is cached under: whoever waits for it polls for the very
    /// file the generating node writes. With a subtitle burned in only the choice of sound is
    /// left of the request.
    pub fn cache_filename(&self) -> String {
        let flag = |set: bool, text: &'static str| if set { text } else { "" };
        let burning = self.burn_subtitle.is_some();
        let sound = format!(
            "{}{}{}{}.m3u8",
            flag(self.full_hd && !burning, "_h1080"),
            flag(self.convert_audio && self.convert_to_ac3 && !burning, "_ac3"),
            flag(self.fmp4_audio, "_afmp4"),
            self.default_audio.map(|id| format!("_a-{id}")).unwrap_or_default(),
        );
        if let Some(burn_subtitle) = self.burn_subtitle {
            return format!("master_burn-{burn_subtitle}{}{sound}", flag(self.copy_audio, "_acopy"));
        }
        format!(
            "master_d{}_t{}_s{}{}{}{}{sound}",
            u8::from(self.direct),
            u8::from(self.transcode),
            subtitle_format_name(self.subtitle_format),
            flag(self.copy_audio, "_acopy"),
            flag(self.convert_audio, "_aconv"),
            flag(self.fmp4, "_fmp4"),
        )
    }
}

/// The name of the format as it is in a cache file name and on the wire.
pub(crate) fn subtitle_format_name(format: SubtitleFormat) -> &'static str {
    match format {
        SubtitleFormat::Webvtt => "WEBVTT",
        SubtitleFormat::Srt => "SRT",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn as_it_is() -> MasterRequest {
        MasterRequest::new(true, false, SubtitleFormat::Srt)
    }

    #[test]
    fn every_way_of_asking_has_its_own_cache_entry() {
        let track = Uuid::new_v4();
        // Known to nodes of an earlier version: these names may not change.
        assert_eq!("master_d1_t0_sSRT.m3u8", as_it_is().cache_filename());
        assert_eq!(
            "master_d1_t0_sSRT_aconv_fmp4.m3u8",
            MasterRequest { convert_audio: true, fmp4: true, ..as_it_is() }.cache_filename()
        );
        assert_eq!(
            format!("master_d1_t0_sSRT_aconv_ac3_afmp4_a-{track}.m3u8"),
            MasterRequest {
                convert_audio: true,
                convert_to_ac3: true,
                fmp4_audio: true,
                default_audio: Some(track),
                ..as_it_is()
            }
            .cache_filename()
        );
        assert_eq!(
            "master_d0_t1_sSRT_h1080.m3u8",
            MasterRequest { full_hd: true, ..MasterRequest::new(false, true, SubtitleFormat::Srt) }.cache_filename()
        );
    }

    #[test]
    fn with_a_subtitle_burned_in_only_the_choice_of_sound_is_left_in_the_name() {
        let subtitle = Uuid::new_v4();
        let track = Uuid::new_v4();
        let request = MasterRequest {
            burn_subtitle: Some(subtitle),
            copy_audio: true,
            convert_audio: true,
            convert_to_ac3: true,
            fmp4: true,
            fmp4_audio: true,
            full_hd: true,
            default_audio: Some(track),
            ..MasterRequest::new(true, true, SubtitleFormat::Webvtt)
        };
        assert_eq!(format!("master_burn-{subtitle}_acopy_afmp4_a-{track}.m3u8"), request.cache_filename());
        assert_eq!(
            "master_d1_t1_sWEBVTT_acopy.m3u8",
            MasterRequest { copy_audio: true, ..MasterRequest::new(true, true, SubtitleFormat::Webvtt) }.cache_filename()
        );
    }

    #[test]
    fn what_an_older_node_leaves_out_of_the_message_is_not_asked_for() {
        let data = TranscodeRequestedData {
            direct: Some(true),
            transcode: Some(false),
            subtitle_format: Some(SubtitleFormat::Srt),
            ..TranscodeRequestedData::default()
        };
        assert_eq!(Ok(as_it_is()), MasterRequest::of(&data));

        let subtitle = Uuid::new_v4();
        let track = Uuid::new_v4();
        let full = TranscodeRequestedData {
            copy_audio: Some(true),
            convert_audio: Some(true),
            convert_audio_to: Some("AC3".to_string()),
            fmp4: Some(true),
            fmp4_audio: Some(true),
            max_height: Some(1080),
            burn_subtitle_stream_id: Some(subtitle),
            default_audio_stream_id: Some(track),
            ..data.clone()
        };
        assert_eq!(
            Ok(MasterRequest {
                copy_audio: true,
                convert_audio: true,
                convert_to_ac3: true,
                fmp4: true,
                fmp4_audio: true,
                full_hd: true,
                burn_subtitle: Some(subtitle),
                default_audio: Some(track),
                ..as_it_is()
            }),
            MasterRequest::of(&full)
        );
        assert_eq!(
            Err(IncompleteRequest("direct")),
            MasterRequest::of(&TranscodeRequestedData { direct: None, ..data })
        );
    }

    #[test]
    fn full_hd_is_for_a_player_that_takes_1080_lines_or_more() {
        assert!(!MasterRequest::is_full_hd(None));
        assert!(!MasterRequest::is_full_hd(Some(720)));
        assert!(MasterRequest::is_full_hd(Some(1080)));
        assert!(MasterRequest::is_full_hd(Some(2160)));
        assert!(MasterRequest::is_ac3(Some("Ac3")));
        assert!(!MasterRequest::is_ac3(Some("aac")));
        assert!(!MasterRequest::is_ac3(None));
    }

    #[test]
    fn a_burned_in_subtitle_leaves_only_the_re_encoded_variants() {
        let request = MasterRequest {
            burn_subtitle: Some(Uuid::new_v4()),
            convert_audio: true,
            convert_to_ac3: true,
            fmp4: true,
            full_hd: true,
            copy_audio: true,
            ..as_it_is()
        };
        let effective = request.effective();
        assert!(!effective.direct && effective.transcode && effective.copy_audio);
        assert!(!effective.convert_audio && !effective.convert_to_ac3 && !effective.fmp4 && !effective.full_hd);
        // Converting to Dolby Digital needs converting at all.
        assert!(!MasterRequest { convert_to_ac3: true, ..as_it_is() }.effective().convert_to_ac3);
        assert!(MasterRequest { convert_audio: true, convert_to_ac3: true, ..as_it_is() }.effective().convert_to_ac3);
    }
}
