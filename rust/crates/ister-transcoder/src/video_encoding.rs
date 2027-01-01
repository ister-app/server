//! The FFmpeg arguments that say how the picture is scaled and encoded, for a quality on the
//! hardware backend this node is set to (`app.ister.transcoder.hls.hwaccel`).

use crate::{HardwareAccel, VideoQuality};

/// Appends the output arguments of the video of a pass.
///
/// `video_filter` is the `-vf` chain, or `None` when the pass brings a filter graph of its own.
pub fn add_to(output: &mut Vec<String>, quality: VideoQuality, hwaccel: &str, video_filter: Option<&str>) {
    let (Some(codec), Some(bitrate), Some(max_rate)) = (quality.codec(), quality.bitrate(), quality.max_rate()) else {
        push(output, &["-c:v", "copy"]);
        return;
    };
    let hw = HardwareAccel::from_string(hwaccel);
    push(output, &["-c:v", hw.encoder().unwrap_or(codec)]);
    if let Some(filter) = video_filter {
        push(output, &["-vf", filter]);
    }
    push(output, &["-b:v", bitrate, "-maxrate", max_rate, "-bufsize", max_rate]);
    if let Some(preset) = hw.preset() {
        push(output, &["-preset", preset]);
    }
}

/// The scale filter of a quality; `tone_map` as [`crate::tone_map::filter_for`] gives it,
/// `None` for a picture that is not HDR. `None` for the copy quality, which is not scaled.
pub fn scale_filter(quality: VideoQuality, hwaccel: &str, tone_map: Option<&str>) -> Option<String> {
    let hw = HardwareAccel::from_string(hwaccel);
    let scale = quality.scale()?;
    Some(match tone_map {
        None => hw.scale_filter(scale),
        Some(tone_map) => hw.tone_mapped_scale_filter(scale, tone_map),
    })
}

/// [`scale_filter`] for frames that are in system memory when they reach it.
pub fn software_scale_filter(quality: VideoQuality, hwaccel: &str, tone_map: Option<&str>) -> Option<String> {
    let hw = HardwareAccel::from_string(hwaccel);
    let scale = quality.scale()?;
    Some(match tone_map {
        None => hw.software_scale_filter(scale),
        Some(tone_map) => hw.tone_mapped_software_scale_filter(scale, tone_map),
    })
}

fn push(output: &mut Vec<String>, arguments: &[&str]) {
    output.extend(arguments.iter().map(|argument| argument.to_string()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(quality: VideoQuality, hwaccel: &str, filter: Option<&str>) -> String {
        let mut output = Vec::new();
        add_to(&mut output, quality, hwaccel, filter);
        output.join(" ")
    }

    #[test]
    fn a_copy_is_neither_filtered_nor_given_a_rate() {
        assert_eq!("-c:v copy", arguments(VideoQuality::Copy, "vaapi", Some("scale=1:1")));
    }

    #[test]
    fn the_software_encoder_gets_its_filter_rate_ceiling_and_preset() {
        assert_eq!(
            "-c:v libx264 -vf scale=1280:720,format=yuv420p -b:v 2000k -maxrate 4000k -bufsize 4000k -preset ultrafast",
            arguments(VideoQuality::Q720p, "none", scale_filter(VideoQuality::Q720p, "none", None).as_deref())
        );
    }

    #[test]
    fn a_hardware_encoder_takes_the_place_of_the_software_one() {
        assert_eq!(
            "-c:v h264_vaapi -b:v 1000k -maxrate 2000k -bufsize 2000k",
            arguments(VideoQuality::Q480p, "VAAPI", None)
        );
        assert_eq!(
            "-c:v h264_nvenc -vf scale=1920:1080,format=nv12 -b:v 5000k -maxrate 10000k -bufsize 10000k -preset fast",
            arguments(VideoQuality::Q1080p, "nvdec", software_scale_filter(VideoQuality::Q1080p, "nvdec", None).as_deref())
        );
    }

    #[test]
    fn hdr_is_tone_mapped_behind_the_scaling() {
        assert_eq!(
            Some("scale=854:480,MAP,format=yuv420p".to_string()),
            scale_filter(VideoQuality::Q480p, "none", Some("MAP"))
        );
        assert_eq!(
            Some("scale=854:480,MAP,format=nv12".to_string()),
            software_scale_filter(VideoQuality::Q480p, "nvdec", Some("MAP"))
        );
        assert_eq!(None, scale_filter(VideoQuality::Copy, "none", None));
    }
}
