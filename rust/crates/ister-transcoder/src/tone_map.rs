//! Brings the colours of an HDR picture back to what an ordinary screen shows.
//!
//! The re-encoded variants are 8-bit H.264 that every player reads as BT.709: with nothing done
//! to them the colours of HDR10 and HLG come out grey and washed out. The light is worked out
//! in linear floating point, which is slow on the CPU, so it is done after scaling down.

const PQ: &str = "smpte2084";
const HLG: &str = "arib-std-b67";

/// The FFmpeg filters [`filter_for`] is made of; the first needs a build with zimg.
pub const NEEDED_FILTERS: [&str; 2] = ["zscale", "tonemap"];

/// The filters for a picture whose colours are read as `transfer`, or `None` for one that is
/// not HDR. What the picture is, is told and not left to the frames: a hardware decoder and the
/// scaler do not always pass it on.
pub fn filter_for(transfer: Option<&str>) -> Option<String> {
    let transfer = transfer.filter(|t| *t == PQ || *t == HLG)?;
    Some(format!(
        "zscale=tin={transfer}:min=2020_ncl:pin=2020:rin=limited:t=linear:npl=100,format=gbrpf32le,\
         zscale=p=709,tonemap=tonemap=hable:desat=0,zscale=t=709:m=709:r=limited"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hdr_is_tone_mapped() {
        assert_eq!(None, filter_for(None));
        assert_eq!(None, filter_for(Some("")));
        assert_eq!(None, filter_for(Some("bt709")));
        assert!(filter_for(Some("arib-std-b67")).unwrap().contains("tin=arib-std-b67"));
    }

    #[test]
    fn the_filters_are_spelled_as_ffmpeg_reads_them() {
        assert_eq!(
            "zscale=tin=smpte2084:min=2020_ncl:pin=2020:rin=limited:t=linear:npl=100,format=gbrpf32le,\
             zscale=p=709,tonemap=tonemap=hable:desat=0,zscale=t=709:m=709:r=limited",
            filter_for(Some("smpte2084")).unwrap()
        );
    }
}
