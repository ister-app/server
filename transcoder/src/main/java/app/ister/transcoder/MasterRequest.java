package app.ister.transcoder;

import app.ister.core.enums.SubtitleFormat;
import app.ister.core.eventdata.TranscodeRequestedData;
import lombok.Builder;

import java.util.Locale;
import java.util.UUID;

/**
 * What a player asked of a master playlist. The parameters are described where they come in, on
 * {@link HlsController#getMasterPlaylist}.
 *
 * @param convertToAc3 with {@code convertAudio}: converted sound becomes Dolby Digital with the
 *                     channels it has, up to 5.1, instead of AAC stereo
 * @param fmp4Audio    Dolby Digital Plus that is passed on as it is comes in fragmented MP4
 * @param fullHd       a 1080p variant above the re-encoded 720p, for a file that is larger than that
 * @param burnSubtitle the subtitle stream to draw into the picture, or null; see {@link BurnIn}
 * @param defaultAudio the audio stream a player is to start with, or null for the first
 */
@Builder(toBuilder = true)
public record MasterRequest(boolean direct, boolean transcode, SubtitleFormat subtitleFormat, boolean copyAudio,
                            boolean convertAudio, boolean convertToAc3, boolean fmp4, boolean fmp4Audio,
                            boolean fullHd,
                            UUID burnSubtitle, UUID defaultAudio) {

    /** The one value {@code convertAudioTo} has; anything else is AAC, as without it. */
    static final String AC3 = "ac3";

    static boolean isAc3(String convertAudioTo) {
        return AC3.equalsIgnoreCase(convertAudioTo);
    }

    /** Whether a player that takes up to {@code maxHeight} lines is given more than the 720 of the rule. */
    static boolean isFullHd(Integer maxHeight) {
        return maxHeight != null && maxHeight >= VideoQuality.Q1080P.getHeight();
    }

    /** What a node was asked to generate; whatever an older node leaves out of the message is not asked for. */
    public static MasterRequest of(TranscodeRequestedData data) {
        return builder()
                .direct(data.getDirect())
                .transcode(data.getTranscode())
                .subtitleFormat(data.getSubtitleFormat())
                .copyAudio(Boolean.TRUE.equals(data.getCopyAudio()))
                .convertAudio(Boolean.TRUE.equals(data.getConvertAudio()))
                .convertToAc3(isAc3(data.getConvertAudioTo()))
                .fmp4(Boolean.TRUE.equals(data.getFmp4()))
                .fmp4Audio(Boolean.TRUE.equals(data.getFmp4Audio()))
                .fullHd(isFullHd(data.getMaxHeight()))
                .burnSubtitle(data.getBurnSubtitleStreamId())
                .defaultAudio(data.getDefaultAudioStreamId())
                .build();
    }

    /**
     * The request without what has no meaning in it. With a subtitle burned in only the re-encoded
     * variants are left, whatever was asked beside it: a copied video cannot be drawn on.
     */
    MasterRequest effective() {
        if (burnSubtitle != null) {
            return toBuilder().direct(false).transcode(true).convertAudio(false).convertToAc3(false).fmp4(false)
                    .fullHd(false).build();
        }
        return convertAudio ? this : toBuilder().convertToAc3(false).build();
    }

    /**
     * The name the master playlist is cached under: whoever waits for it polls for the very file
     * the generating node writes. With a subtitle burned in only the choice of sound is left of
     * the request.
     */
    String cacheFilename() {
        String size = fullHd && burnSubtitle == null ? "_h1080" : "";
        String sound = size + (convertAudio && convertToAc3 && burnSubtitle == null ? "_ac3" : "")
                + (fmp4Audio ? "_afmp4" : "")
                + (defaultAudio == null ? "" : "_a-" + defaultAudio) + ".m3u8";
        if (burnSubtitle != null) {
            return "master_burn-" + burnSubtitle + (copyAudio ? "_acopy" : "") + sound;
        }
        return String.format(Locale.ROOT, "master_d%d_t%d_s%s%s%s%s", direct ? 1 : 0, transcode ? 1 : 0,
                subtitleFormat.name(), copyAudio ? "_acopy" : "", convertAudio ? "_aconv" : "", fmp4 ? "_fmp4" : "")
                + sound;
    }
}
