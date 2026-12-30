package app.ister.transcoder;

import com.github.kokorin.jaffree.ffmpeg.UrlOutput;

/**
 * The FFmpeg arguments that say how the picture is scaled and encoded, for a quality on the
 * hardware backend this node is set to ({@code app.ister.transcoder.hls.hwaccel}).
 */
final class VideoEncoding {

    private VideoEncoding() {
    }

    /** @param videoFilter the {@code -vf} chain, or null when the pass brings a filter graph of its own */
    static void addTo(UrlOutput output, VideoQuality quality, String hwaccel, String videoFilter) {
        if (quality == VideoQuality.COPY) {
            output.addArguments("-c:v", "copy");
            return;
        }
        HardwareAccel hw = HardwareAccel.fromString(hwaccel);
        output.addArguments("-c:v", hw.encoder() != null ? hw.encoder() : quality.getCodec());
        if (videoFilter != null) {
            output.addArguments("-vf", videoFilter);
        }
        output.addArguments("-b:v", quality.getBitrate())
                .addArguments("-maxrate", quality.getMaxRate())
                .addArguments("-bufsize", quality.getMaxRate());
        if (hw.preset() != null) {
            output.addArguments("-preset", hw.preset());
        }
    }

    /** @param toneMap see {@link ToneMap}; null for a picture that is not HDR */
    static String scaleFilter(VideoQuality quality, String hwaccel, String toneMap) {
        HardwareAccel hw = HardwareAccel.fromString(hwaccel);
        return toneMap == null ? hw.scaleFilter(quality.getScale())
                : hw.toneMappedScaleFilter(quality.getScale(), toneMap);
    }

    /** {@link #scaleFilter} for frames that are in system memory when they reach it. */
    static String softwareScaleFilter(VideoQuality quality, String hwaccel, String toneMap) {
        HardwareAccel hw = HardwareAccel.fromString(hwaccel);
        return toneMap == null ? hw.softwareScaleFilter(quality.getScale())
                : hw.toneMappedSoftwareScaleFilter(quality.getScale(), toneMap);
    }
}
