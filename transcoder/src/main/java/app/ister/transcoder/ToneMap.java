package app.ister.transcoder;

/**
 * Brings the colours of an HDR picture back to what an ordinary screen shows. The re-encoded
 * variants are 8-bit H.264 that every player reads as BT.709: with nothing done to them the
 * colours of HDR10 and HLG come out grey and washed out.
 * <p>
 * The light is worked out in linear floating point, which is slow on the CPU, so it is done after
 * scaling down.
 */
final class ToneMap {

    private static final String PQ = "smpte2084";
    private static final String HLG = "arib-std-b67";

    /** The FFmpeg filters {@link #filterFor} is made of; the first needs a build with zimg. */
    static final String[] NEEDED_FILTERS = {"zscale", "tonemap"};

    private ToneMap() {
    }

    /**
     * The filters for a picture whose colours are read as {@code transfer}, or null for one that
     * is not HDR. What the picture is, is told and not left to the frames: a hardware decoder and
     * the scaler do not always pass it on.
     */
    static String filterFor(String transfer) {
        if (!PQ.equals(transfer) && !HLG.equals(transfer)) {
            return null;
        }
        return "zscale=tin=" + transfer + ":min=2020_ncl:pin=2020:rin=limited:t=linear:npl=100,format=gbrpf32le,"
                + "zscale=p=709,tonemap=tonemap=hable:desat=0,zscale=t=709:m=709:r=limited";
    }
}
