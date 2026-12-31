package app.ister.transcoder;

import app.ister.core.entity.MediaFileStreamEntity;

import java.util.List;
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
            case "av1" -> av1(stream);
            case "vp9" -> vp9(stream);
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
            case "av1" -> isDolbyWithoutPicture(stream) ? null : "av01";
            case "vp9" -> "vp09";
            default -> null;
        };
    }

    /**
     * Whether the video can be passed on in fragmented MP4 only: MPEG-TS has no agreed way to
     * hold AV1 or VP9, and no player reads what FFmpeg makes of them there.
     */
    static boolean fmp4Only(MediaFileStreamEntity stream) {
        return Set.of("av1", "vp9").contains(codecOf(stream));
    }

    private static boolean isHevc(MediaFileStreamEntity stream) {
        return "hevc".equalsIgnoreCase(stream.getCodecName());
    }

    /** Dolby Vision profile 5: a picture that means nothing to a player without Dolby Vision. */
    private static boolean isDolbyOnly(MediaFileStreamEntity stream) {
        return isHevc(stream) && stream.getDvProfile() != null && stream.getDvProfile() == 5;
    }

    /**
     * AV1 with Dolby Vision (profile 10) that does not say which ordinary picture lies under it:
     * without Dolby Vision its colours mean nothing.
     */
    private static boolean isDolbyWithoutPicture(MediaFileStreamEntity stream) {
        return stream.getDvProfile() != null
                && (stream.getDvCompatibility() == null || stream.getDvCompatibility() == 0);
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

    /** {@code av01.<profile>.<level><tier>.<depth>}; the level is stored as the index AV1 itself uses. */
    private static String av1(MediaFileStreamEntity stream) {
        int profile = switch (stream.getProfile() == null ? "" : stream.getProfile()) {
            case "High" -> 1;
            case "Professional" -> 2;
            default -> 0;
        };
        Integer level = stream.getLevel();
        if (level == null || level < 0 || level > 31) {
            // 5.1 or 4.1, which hold what is common in either size.
            level = pixels(stream) > FULL_HD ? 13 : 9;
        }
        return String.format(Locale.ROOT, "av01.%d.%02dM.%02d", profile, level, depth(stream));
    }

    /** {@code vp09.<profile>.<level>.<depth>}. */
    private static String vp9(MediaFileStreamEntity stream) {
        int depth = depth(stream);
        int profile = switch (stream.getProfile() == null ? "" : stream.getProfile()) {
            case "Profile 0" -> 0;
            case "Profile 1" -> 1;
            case "Profile 2" -> 2;
            case "Profile 3" -> 3;
            default -> depth > 8 ? 2 : 0;
        };
        Integer level = stream.getLevel();
        // The video itself does not tell its level, so ffprobe seldom knows it.
        int named = level != null && level >= 10 && level <= 62 ? level : vp9Level(stream);
        return String.format(Locale.ROOT, "vp09.%02d.%d.%02d", profile, named, depth);
    }

    private static final long FULL_HD = 2_228_224;

    /** A level of VP9 and the most it allows: pixels a second, and pixels a picture. */
    private record Vp9Level(int level, long rate, long picture) {
    }

    private static final List<Vp9Level> VP9_LEVELS = List.of(
            new Vp9Level(30, 20_736_000, 552_960),
            new Vp9Level(31, 36_864_000, 983_040),
            new Vp9Level(40, 83_558_400, FULL_HD),
            new Vp9Level(41, 160_432_128, FULL_HD),
            new Vp9Level(50, 311_951_360, 8_912_896),
            new Vp9Level(51, 588_251_136, 8_912_896),
            new Vp9Level(52, 1_176_502_272, 8_912_896),
            new Vp9Level(60, 1_176_502_272, 35_651_584),
            new Vp9Level(61, 2_353_004_544L, 35_651_584));

    /** The lowest level that holds the size and the frame rate of the video. */
    private static int vp9Level(MediaFileStreamEntity stream) {
        long picture = pixels(stream);
        double rate = picture * (stream.getFrameRate() == null || stream.getFrameRate() <= 0 ? 30 : stream.getFrameRate());
        return VP9_LEVELS.stream()
                .filter(level -> picture <= level.picture() && rate <= level.rate())
                .findFirst()
                .map(Vp9Level::level)
                .orElse(62);
    }

    private static long pixels(MediaFileStreamEntity stream) {
        return (long) stream.getWidth() * stream.getHeight();
    }

    /** The bits a colour, by the name of the pixel format: {@code yuv420p10le}. */
    private static int depth(MediaFileStreamEntity stream) {
        String format = stream.getPixFmt() == null ? "" : stream.getPixFmt();
        if (format.contains("p12")) return 12;
        return format.contains("p10") ? 10 : 8;
    }
}
