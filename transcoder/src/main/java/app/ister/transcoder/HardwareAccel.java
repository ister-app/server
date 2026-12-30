package app.ister.transcoder;

/**
 * Describes a hardware acceleration backend for FFmpeg video transcoding.
 * <p>
 * Each constant encapsulates the four things that differ per backend:
 * <ol>
 *   <li>{@link #inputArgs(String)}  — arguments added to the UrlInput <em>before</em> {@code -i}
 *   <li>{@link #encoder()}          — {@code -c:v} value (null = keep quality's software codec)
 *   <li>{@link #scaleFilter(String)} — {@code -vf} expression
 *   <li>{@link #preset()}           — {@code -preset} value (null = omit -preset entirely)
 * </ol>
 * <p>
 * VAAPI uses <em>software decode + hardware encode</em>: {@code -vaapi_device} is placed
 * before {@code -i} (via {@link #inputArgs}) so FFmpeg initialises the VAAPI device context
 * before reading the input. Decoding always happens in software, which supports any input
 * codec (H.264, HEVC, MPEG-2, …). The {@code scale=…,format=nv12,hwupload} filter then
 * uploads CPU frames to a VAAPI surface for hardware encoding.
 */
public enum HardwareAccel {

    NONE {
        @Override public String[] inputArgs(String device) { return new String[0]; }
        @Override public String encoder()                  { return null; }
        // format=yuv420p: a 10-bit source would otherwise be encoded as High 10, which the
        // master playlist does not announce (avc1.64…) and most hardware decoders cannot play.
        @Override public String scaleFilter(String wh)     { return SCALE + wh + ",format=yuv420p"; }
        @Override public String preset()                   { return "ultrafast"; }
    },

    /**
     * Intel/AMD VAAPI: software decode, VAAPI encode.
     * {@code -vaapi_device} must appear before {@code -i}; placing it in {@link #inputArgs}
     * ensures Jaffree inserts it in the correct position.
     */
    VAAPI {
        @Override
        public String[] inputArgs(String device) {
            return new String[]{"-vaapi_device", device};
        }
        @Override public String encoder()              { return "h264_vaapi"; }
        @Override public String scaleFilter(String wh) { return SCALE + wh + ",format=nv12,hwupload"; }
        @Override public String preset()               { return null; } // h264_vaapi ondersteunt geen -preset
    },

    NVDEC {
        @Override
        public String[] inputArgs(String device) {
            return new String[]{"-hwaccel", "cuda", "-hwaccel_output_format", "cuda"};
        }
        @Override public String encoder()              { return "h264_nvenc"; }
        @Override public String scaleFilter(String wh) { return "scale_cuda=" + wh + ":format=nv12"; }
        @Override public String preset()               { return "fast"; }
        // Burned-in subtitles are drawn on frames in system memory: no CUDA decode, and the
        // encoder takes the scaled nv12 frames as they are.
        @Override public String[] softwareInputArgs(String device) { return new String[0]; }
        @Override public String softwareScaleFilter(String wh)     { return SCALE + wh + NV12; }
    };

    private static final String SCALE = "scale=";
    private static final String NV12 = ",format=nv12";

    /**
     * {@link #scaleFilter} for a picture in HDR: {@code toneMap} (see {@link ToneMap}) is worked out
     * on the scaled frames, in system memory whatever the backend is.
     */
    public String toneMappedScaleFilter(String wh, String toneMap) {
        return switch (this) {
            case NVDEC -> "scale_cuda=" + wh + ":format=p010le,hwdownload,format=p010le," + toneMap + NV12;
            default -> toneMappedSoftwareScaleFilter(wh, toneMap);
        };
    }

    /** {@link #softwareScaleFilter} for a picture in HDR. */
    public String toneMappedSoftwareScaleFilter(String wh, String toneMap) {
        String scale = SCALE + wh + "," + toneMap;
        return switch (this) {
            case VAAPI -> scale + ",format=nv12,hwupload";
            case NVDEC -> scale + NV12;
            case NONE -> scale + ",format=yuv420p";
        };
    }

    /**
     * {@link #inputArgs} for a pass whose filters need the decoded frames in system memory
     * (burned-in subtitles): the same, unless the backend decodes onto the GPU.
     */
    public String[] softwareInputArgs(String device) {
        return inputArgs(device);
    }

    /**
     * {@link #scaleFilter} for frames that are in system memory when they reach it, ending in
     * whatever the encoder of this backend takes.
     */
    public String softwareScaleFilter(String wh) {
        return scaleFilter(wh);
    }

    /**
     * Arguments to add to the UrlInput before {@code -i}.
     * Jaffree places these immediately before the input path, so they are positioned
     * correctly as FFmpeg input/global options.
     */
    public abstract String[] inputArgs(String device);

    /**
     * Hardware encoder name, or {@code null} to use the quality's default software codec.
     * COPY quality always ignores this.
     */
    public abstract String encoder();

    /** Scale filter expression for the given {@code W:H} scale string. */
    public abstract String scaleFilter(String wh);

    /**
     * The {@code -preset} value, or {@code null} if {@code -preset} should be omitted
     * (VAAPI does not support it).
     */
    public abstract String preset();

    public static HardwareAccel fromString(String value) {
        return switch (value.toLowerCase()) {
            case "vaapi" -> VAAPI;
            case "nvdec" -> NVDEC;
            default      -> NONE;
        };
    }
}
