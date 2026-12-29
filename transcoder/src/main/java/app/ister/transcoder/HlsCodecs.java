package app.ister.transcoder;

import app.ister.core.entity.MediaFileStreamEntity;

import java.util.Locale;
import java.util.Map;
import java.util.Set;

/**
 * What a master playlist says a variant is made of: the {@code CODECS}, {@code SUPPLEMENTAL-CODECS},
 * {@code VIDEO-RANGE} and {@code FRAME-RATE} of a stream as the analysis stored it.
 * <p>
 * A player decides from these whether it can play a variant before it asks for a single segment,
 * so they have to be true: a variant that names H.264 while it holds MPEG-2 is tried by a player
 * that cannot decode it, where one that names MPEG-2 is passed over for the next variant. What
 * cannot be named with certainty is left out — a player then finds out from the stream itself,
 * which is slower but never wrong.
 */
final class HlsCodecs {

    /** What the 720p and 480p variants are encoded as. */
    static final String ENCODED_VIDEO = "avc1.640028";
    static final String AAC = "mp4a.40.2";

    private static final String PQ = "smpte2084";
    private static final String HLG = "arib-std-b67";

    private static final Map<String, String> AUDIO = Map.of(
            "aac", AAC,
            "mp3", "mp4a.40.34",
            "ac3", "ac-3",
            "eac3", "ec-3",
            "dts", "dtsc",
            "truehd", "mlpa");

    private HlsCodecs() {
    }

    /** The {@code CODECS} entry of a video stream that is passed on as it is, or null when it has no known name. */
    static String video(MediaFileStreamEntity stream) {
        String codec = stream.getCodecName() == null ? "" : stream.getCodecName().toLowerCase(Locale.ROOT);
        return switch (codec) {
            case "h264" -> avc(stream);
            case "hevc" -> isDolbyOnly(stream) ? dolby(stream) : hevc(stream);
            // RFC 6381: mp4v with the object type of the codec; 0x61 is MPEG-2 video, 0x20 MPEG-4 Visual.
            case "mpeg2video" -> "mp4v.61";
            case "mpeg4" -> "mp4v.20.9";
            case "vc1" -> "vc-1";
            default -> null;
        };
    }

    /**
     * The {@code CODECS} entry of an audio stream.
     *
     * @param quality what it is served as: passed on as it is, where MPEG-TS can carry it, or
     *                converted
     */
    static String audio(MediaFileStreamEntity stream, AudioQuality quality) {
        String codec = codecOf(stream);
        return switch (quality) {
            case AC3 -> AUDIO.get("ac3");
            case COPY, COPY_FMP4 -> HlsTranscodeService.MPEGTS_NATIVE_AUDIO_CODECS.contains(codec) ? AUDIO.get(codec) : AAC;
            case Q192K, Q64K -> AAC;
        };
    }

    /** Whether a player of a television or a browser reads this sound out of MPEG-TS as it is. */
    static boolean readFromMpegTs(MediaFileStreamEntity stream) {
        return Set.of("aac", "mp3", "ac3").contains(codecOf(stream));
    }

    /**
     * Whether the sound is served in fragmented MP4 to a player that asks for it. Only Dolby
     * Digital Plus: what else such a player takes as it is, it reads out of MPEG-TS.
     */
    static boolean fmp4Audio(MediaFileStreamEntity stream) {
        return "eac3".equals(codecOf(stream));
    }

    private static String codecOf(MediaFileStreamEntity stream) {
        return stream.getCodecName() == null ? "" : stream.getCodecName().toLowerCase(Locale.ROOT);
    }

    /**
     * The {@code SUPPLEMENTAL-CODECS} of a video stream: the Dolby Vision that lies over a picture
     * every player can show without it (profile 8). Null without such a layer.
     */
    static String supplemental(MediaFileStreamEntity stream) {
        if (!isHevc(stream) || stream.getDvProfile() == null || stream.getDvProfile() != 8
                || stream.getDvCompatibility() == null) {
            return null;
        }
        String brand = switch (stream.getDvCompatibility()) {
            case 1 -> "db1p";
            case 2 -> "db2g";
            case 4 -> "db4h";
            default -> null;
        };
        return brand == null ? null : dolby(stream) + "/" + brand;
    }

    /** The {@code VIDEO-RANGE} of a video stream, or null when the analysis did not store its colours yet. */
    static String range(MediaFileStreamEntity stream) {
        if (stream.getPixFmt() == null) return null;
        if (isDolbyOnly(stream) || PQ.equals(stream.getColorTransfer())) return "PQ";
        return HLG.equals(stream.getColorTransfer()) ? "HLG" : "SDR";
    }

    /** The {@code FRAME-RATE} of a video stream, or null when it is not known. */
    static String frameRate(MediaFileStreamEntity stream) {
        Double rate = stream.getFrameRate();
        return rate == null || rate <= 0 ? null : String.format(Locale.ROOT, "%.3f", rate);
    }

    /**
     * The sample entry a video stream gets in fragmented MP4, or null when it cannot be served
     * that way. {@code hvc1} and not FFmpeg's default {@code hev1}: the players of Apple take
     * no other.
     */
    static String fmp4Tag(MediaFileStreamEntity stream) {
        String codec = stream.getCodecName() == null ? "" : stream.getCodecName().toLowerCase(Locale.ROOT);
        return switch (codec) {
            case "h264" -> "avc1";
            case "hevc" -> isDolbyOnly(stream) ? "dvh1" : "hvc1";
            default -> null;
        };
    }

    private static boolean isHevc(MediaFileStreamEntity stream) {
        return "hevc".equalsIgnoreCase(stream.getCodecName());
    }

    /** Dolby Vision profile 5: a picture that means nothing to a player without Dolby Vision. */
    private static boolean isDolbyOnly(MediaFileStreamEntity stream) {
        return isHevc(stream) && stream.getDvProfile() != null && stream.getDvProfile() == 5;
    }

    private static String dolby(MediaFileStreamEntity stream) {
        int level = stream.getDvLevel() == null ? 6 : stream.getDvLevel();
        return String.format(Locale.ROOT, "dvh1.%02d.%02d", stream.getDvProfile(), level);
    }

    private static String avc(MediaFileStreamEntity stream) {
        String profile = stream.getProfile() == null ? "" : stream.getProfile();
        String idc = switch (profile) {
            case "Baseline" -> "4200";
            case "Constrained Baseline" -> "42E0";
            case "Main" -> "4D00";
            case "Extended" -> "5800";
            case "High" -> "6400";
            case "High 10", "High 10 Intra" -> "6E00";
            case "High 4:2:2", "High 4:2:2 Intra" -> "7A00";
            case "High 4:4:4 Predictive", "High 4:4:4 Intra" -> "F400";
            default -> null;
        };
        Integer level = stream.getLevel();
        if (idc == null || level == null || level <= 0 || level > 255) {
            // Analysed before the profile was stored, or one ffprobe has no name for.
            return ENCODED_VIDEO;
        }
        return String.format(Locale.ROOT, "avc1.%s%02X", idc, level);
    }

    private static String hevc(MediaFileStreamEntity stream) {
        String profile = stream.getProfile() == null ? "" : stream.getProfile();
        boolean deep = stream.getPixFmt() != null && stream.getPixFmt().contains("p10");
        String general = switch (profile) {
            case "Main", "Main Still Picture" -> "1.6";
            case "Main 10" -> "2.4";
            case "Rext" -> "4.10";
            default -> deep ? "2.4" : "1.6";
        };
        Integer level = stream.getLevel();
        int idc;
        if (level != null && level > 0) {
            idc = level;
        } else {
            idc = stream.getHeight() > 1088 ? 153 : 123;
        }
        return String.format(Locale.ROOT, "hvc1.%s.L%d.B0", general, idc);
    }
}
