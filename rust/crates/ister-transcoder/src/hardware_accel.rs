//! A hardware acceleration backend for FFmpeg video transcoding.

const SCALE: &str = "scale=";
const NV12: &str = ",format=nv12";

/// Each backend differs in four things: the arguments before `-i` ([`Self::input_args`]), the
/// `-c:v` value ([`Self::encoder`]), the `-vf` expression ([`Self::scale_filter`]) and the
/// `-preset` value ([`Self::preset`]).
///
/// VAAPI uses *software decode + hardware encode*: `-vaapi_device` is placed before `-i` so
/// FFmpeg initialises the VAAPI device context before reading the input. Decoding always
/// happens in software, which supports any input codec (H.264, HEVC, MPEG-2, …). The
/// `scale=…,format=nv12,hwupload` filter then uploads CPU frames to a VAAPI surface for
/// hardware encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HardwareAccel {
    None,
    /// Intel/AMD VAAPI: software decode, VAAPI encode.
    Vaapi,
    Nvdec,
}

impl HardwareAccel {
    /// The backend `app.ister.transcoder.hls.hwaccel` names; anything unknown is software.
    pub fn from_string(value: &str) -> Self {
        match value.to_lowercase().as_str() {
            "vaapi" => Self::Vaapi,
            "nvdec" => Self::Nvdec,
            _ => Self::None,
        }
    }

    /// Arguments that go immediately before the input path.
    pub fn input_args(self, device: &str) -> Vec<String> {
        match self {
            Self::None => Vec::new(),
            Self::Vaapi => vec!["-vaapi_device".to_string(), device.to_string()],
            Self::Nvdec => ["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"].map(str::to_string).to_vec(),
        }
    }

    /// Hardware encoder name, or `None` to use the quality's default software codec. COPY
    /// quality always ignores this.
    pub fn encoder(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Vaapi => Some("h264_vaapi"),
            Self::Nvdec => Some("h264_nvenc"),
        }
    }

    /// Scale filter expression for the given `W:H` scale string.
    pub fn scale_filter(self, wh: &str) -> String {
        match self {
            // format=yuv420p: a 10-bit source would otherwise be encoded as High 10, which the
            // master playlist does not announce (avc1.64…) and most hardware decoders cannot play.
            Self::None => format!("{SCALE}{wh},format=yuv420p"),
            Self::Vaapi => format!("{SCALE}{wh},format=nv12,hwupload"),
            Self::Nvdec => format!("scale_cuda={wh}:format=nv12"),
        }
    }

    /// The `-preset` value, or `None` if `-preset` should be omitted (h264_vaapi does not
    /// support it).
    pub fn preset(self) -> Option<&'static str> {
        match self {
            Self::None => Some("ultrafast"),
            Self::Vaapi => None,
            Self::Nvdec => Some("fast"),
        }
    }

    /// [`Self::scale_filter`] for a picture in HDR: `tone_map` (see [`crate::tone_map`]) is
    /// worked out on the scaled frames, in system memory whatever the backend is.
    pub fn tone_mapped_scale_filter(self, wh: &str, tone_map: &str) -> String {
        match self {
            Self::Nvdec => format!("scale_cuda={wh}:format=p010le,hwdownload,format=p010le,{tone_map}{NV12}"),
            _ => self.tone_mapped_software_scale_filter(wh, tone_map),
        }
    }

    /// [`Self::software_scale_filter`] for a picture in HDR.
    pub fn tone_mapped_software_scale_filter(self, wh: &str, tone_map: &str) -> String {
        let scale = format!("{SCALE}{wh},{tone_map}");
        match self {
            Self::Vaapi => format!("{scale},format=nv12,hwupload"),
            Self::Nvdec => format!("{scale}{NV12}"),
            Self::None => format!("{scale},format=yuv420p"),
        }
    }

    /// [`Self::input_args`] for a pass whose filters need the decoded frames in system memory
    /// (burned-in subtitles): the same, unless the backend decodes onto the GPU.
    pub fn software_input_args(self, device: &str) -> Vec<String> {
        match self {
            // Burned-in subtitles are drawn on frames in system memory: no CUDA decode.
            Self::Nvdec => Vec::new(),
            _ => self.input_args(device),
        }
    }

    /// [`Self::scale_filter`] for frames that are in system memory when they reach it, ending
    /// in whatever the encoder of this backend takes.
    pub fn software_scale_filter(self, wh: &str) -> String {
        match self {
            // The encoder takes the scaled nv12 frames as they are.
            Self::Nvdec => format!("{SCALE}{wh}{NV12}"),
            _ => self.scale_filter(wh),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::HardwareAccel;

    // ========== from_string ==========

    #[test]
    fn from_string_none_is_default() {
        assert_eq!(HardwareAccel::None, HardwareAccel::from_string("none"));
    }

    #[test]
    fn from_string_unknown_falls_back_to_none() {
        assert_eq!(HardwareAccel::None, HardwareAccel::from_string("unknown"));
    }

    #[test]
    fn from_string_vaapi() {
        assert_eq!(HardwareAccel::Vaapi, HardwareAccel::from_string("vaapi"));
    }

    #[test]
    fn from_string_nvdec() {
        assert_eq!(HardwareAccel::Nvdec, HardwareAccel::from_string("nvdec"));
    }

    #[test]
    fn from_string_case_insensitive() {
        assert_eq!(HardwareAccel::Vaapi, HardwareAccel::from_string("VAAPI"));
        assert_eq!(HardwareAccel::Nvdec, HardwareAccel::from_string("NVDEC"));
    }

    // ========== input_args ==========

    #[test]
    fn none_has_empty_input_args() {
        assert_eq!(0, HardwareAccel::None.input_args("/dev/dri/renderD128").len());
    }

    #[test]
    fn vaapi_input_args_contain_vaapi_device() {
        // -vaapi_device must appear before -i, so it is an input argument and not a global one.
        let device = "/dev/dri/renderD128";
        assert_eq!(vec!["-vaapi_device", device], HardwareAccel::Vaapi.input_args(device));
    }

    #[test]
    fn vaapi_input_args_use_given_device() {
        let device = "/dev/dri/renderD129";
        assert_eq!(device, HardwareAccel::Vaapi.input_args(device)[1]);
    }

    #[test]
    fn nvdec_input_args_contain_cuda() {
        assert_eq!(
            vec!["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"],
            HardwareAccel::Nvdec.input_args("/dev/dri/renderD128")
        );
    }

    // ========== encoder ==========

    #[test]
    fn none_encoder_is_null() {
        assert_eq!(None, HardwareAccel::None.encoder());
    }

    #[test]
    fn vaapi_encoder_is_h264_vaapi() {
        assert_eq!(Some("h264_vaapi"), HardwareAccel::Vaapi.encoder());
    }

    #[test]
    fn nvdec_encoder_is_h264_nvenc() {
        assert_eq!(Some("h264_nvenc"), HardwareAccel::Nvdec.encoder());
    }

    // ========== scale_filter ==========

    #[test]
    fn none_scale_filter_is_scale() {
        assert_eq!("scale=1280:720,format=yuv420p", HardwareAccel::None.scale_filter("1280:720"));
    }

    #[test]
    fn vaapi_scale_filter_uses_software_scale_with_hwupload() {
        // Software decode → scale on CPU → convert to nv12 → upload to VAAPI surface for encoding
        assert_eq!("scale=1280:720,format=nv12,hwupload", HardwareAccel::Vaapi.scale_filter("1280:720"));
    }

    #[test]
    fn nvdec_scale_filter_is_scale_cuda_with_nv12() {
        assert_eq!("scale_cuda=1280:720:format=nv12", HardwareAccel::Nvdec.scale_filter("1280:720"));
    }

    // ========== preset ==========

    #[test]
    fn none_preset_is_ultrafast() {
        assert_eq!(Some("ultrafast"), HardwareAccel::None.preset());
    }

    #[test]
    fn vaapi_preset_is_null() {
        assert_eq!(None, HardwareAccel::Vaapi.preset());
    }

    #[test]
    fn nvdec_preset_is_fast() {
        assert_eq!(Some("fast"), HardwareAccel::Nvdec.preset());
    }

    // ========== frames in system memory (burned-in subtitles) ==========

    #[test]
    fn software_and_vaapi_filter_frames_in_system_memory_anyway() {
        assert_eq!(HardwareAccel::None.scale_filter("1280:720"), HardwareAccel::None.software_scale_filter("1280:720"));
        assert_eq!(HardwareAccel::Vaapi.scale_filter("1280:720"), HardwareAccel::Vaapi.software_scale_filter("1280:720"));
        assert_eq!(
            HardwareAccel::Vaapi.input_args("/dev/dri/renderD128"),
            HardwareAccel::Vaapi.software_input_args("/dev/dri/renderD128")
        );
    }

    #[test]
    fn nvdec_decodes_in_software_when_a_filter_needs_the_frames() {
        assert_eq!(0, HardwareAccel::Nvdec.software_input_args("ignored").len());
        assert_eq!("scale=1280:720,format=nv12", HardwareAccel::Nvdec.software_scale_filter("1280:720"));
    }

    // ========== HDR ==========

    #[test]
    fn every_backend_ends_in_what_its_encoder_takes() {
        assert_eq!("scale=1280:720,MAP,format=yuv420p", HardwareAccel::None.tone_mapped_scale_filter("1280:720", "MAP"));
        assert!(HardwareAccel::Vaapi.tone_mapped_scale_filter("1280:720", "MAP").ends_with("MAP,format=nv12,hwupload"));
        let cuda = HardwareAccel::Nvdec.tone_mapped_scale_filter("1280:720", "MAP");
        assert!(cuda.starts_with("scale_cuda=1280:720:format=p010le,hwdownload") && cuda.ends_with("MAP,format=nv12"), "{cuda}");
        assert_eq!(
            "scale=1280:720,MAP,format=nv12",
            HardwareAccel::Nvdec.tone_mapped_software_scale_filter("1280:720", "MAP")
        );
    }
}
