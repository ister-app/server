package app.ister.transcoder;

import app.ister.core.entity.MediaFileStreamEntity;
import app.ister.core.enums.StreamCodecType;
import app.ister.core.node.MediaFileInputResolver;
import app.ister.core.utils.Jaffree;
import com.github.kokorin.jaffree.LogLevel;
import com.github.kokorin.jaffree.ffmpeg.UrlOutput;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;

/**
 * Subtitles drawn into the picture by the encoder: the last resort for a player that can show
 * neither the WebVTT/SRT renditions nor the bitmap sprite sheets.
 * <p>
 * It is the most expensive way to show a subtitle there is. The video is encoded once per
 * subtitle and quality, the copied video cannot take part (a stream copy is never filtered), a
 * viewer who picks another subtitle starts a new encode, and nothing of it is made ahead of
 * time. A player that can draw subtitles itself must do that.
 * <p>
 * A burned-in rendition is an ordinary re-encoded video rendition under a label of its own,
 * {@code 720p-burn-<streamId>} — so playlists, passes, segment requests and the tmp cleanup
 * treat it like any other. The label holds no underscore: the segment names are split on those.
 */
public final class BurnIn {

    private static final String INFIX = "-burn-";

    private static final Set<String> STYLED_TEXT_CODECS = Set.of("ass", "ssa");

    /** One lock per subtitle file being prepared: the 720p and the 480p pass start side by side. */
    private static final ConcurrentHashMap<Path, Object> PREPARE_LOCKS = new ConcurrentHashMap<>();

    private BurnIn() {
    }

    /**
     * What a burned-in pass has to know about its subtitle.
     *
     * @param streamId    the subtitle stream as the player named it; it is what the label carries
     * @param bitmap      pictures (PGS, VobSub, DVB), overlaid straight from the source; otherwise
     *                    text, rendered by libass from a small file of its own
     * @param streamIndex index of the embedded stream in the source; unused for an external SRT
     * @param videoWidth  width of the video, to fit the canvas of a bitmap subtitle to; null when unknown
     */
    public record Source(UUID streamId, boolean bitmap, int streamIndex, Integer videoWidth) {
    }

    /** {@code 720p} + stream → {@code 720p-burn-<streamId>}. */
    public static String label(VideoQuality quality, UUID streamId) {
        return quality.getLabel() + INFIX + streamId;
    }

    public static boolean isBurnLabel(String label) {
        return label != null && label.contains(INFIX);
    }

    /** The quality a video label stands for, burned-in or not. */
    public static VideoQuality qualityOf(String label) {
        int at = label.indexOf(INFIX);
        VideoQuality quality = VideoQuality.fromLabel(at < 0 ? label : label.substring(0, at));
        if (at >= 0 && quality == VideoQuality.COPY) {
            throw new IllegalArgumentException("A copied video cannot carry burned-in subtitles: " + label);
        }
        return quality;
    }

    /** The subtitle stream of a burned-in label; null for an ordinary one. */
    public static UUID streamIdOf(String label) {
        int at = label.indexOf(INFIX);
        return at < 0 ? null : UUID.fromString(label.substring(at + INFIX.length()));
    }

    /**
     * The stream to burn in for the stream a player asked for, or null when it is not a subtitle
     * of this file.
     * <p>
     * An SRT that was extracted from an embedded ASS/SSA stream stands for that stream: the
     * player only knows the SRT (the master playlist leaves the embedded one out), while the
     * embedded one has the styling, the positions and the fonts worth burning in.
     */
    public static MediaFileStreamEntity resolve(List<MediaFileStreamEntity> streams, UUID streamId) {
        MediaFileStreamEntity asked = streams.stream()
                .filter(s -> streamId.equals(s.getId()))
                .filter(s -> s.getCodecType() == StreamCodecType.SUBTITLE
                        || s.getCodecType() == StreamCodecType.EXTERNAL_SUBTITLE)
                .findFirst()
                .orElse(null);
        if (asked == null || asked.getCodecType() != StreamCodecType.EXTERNAL_SUBTITLE) {
            return asked;
        }
        return streams.stream()
                .filter(s -> s.getCodecType() == StreamCodecType.SUBTITLE
                        && s.getStreamIndex() == asked.getStreamIndex()
                        && s.getCodecName() != null
                        && STYLED_TEXT_CODECS.contains(s.getCodecName().toLowerCase(Locale.ROOT)))
                .findFirst()
                .orElse(asked);
    }

    /**
     * The filter chain of a text subtitle, in front of the scaling. A pass that begins halfway
     * gets its pictures with the clock at zero, while the subtitle file counts from the start of
     * the film: the clock is put forward for libass and back again behind it, by a whole number
     * of ticks so that every picture leaves with the very timestamp it came in with.
     *
     * @param seekTo where the pass begins, in seconds; NaN or zero for a pass from the start
     */
    static String textFilter(Path subtitleFile, double seekTo) {
        String subtitles = "subtitles=filename=" + escape(subtitleFile.toString());
        if (Double.isNaN(seekTo) || seekTo <= 0) {
            return subtitles;
        }
        String ticks = "round(" + SeekRecipe.format(seekTo) + "/TB)";
        return "setpts=PTS+" + ticks + "," + subtitles + ",setpts=PTS-" + ticks;
    }

    /**
     * The filter graph of a bitmap subtitle: its pictures are laid over the video, then
     * {@code scaleChain} follows. The canvas of the subtitle is brought to the width of the video
     * and centred, which leaves a Blu-ray canvas where it belongs on a video whose black bars
     * were cut off.
     *
     * @return a graph that ends in {@code [v]}
     */
    static String bitmapFilterGraph(Source source, String scaleChain) {
        String subtitle = "[0:" + source.streamIndex() + "]";
        String canvas = "";
        if (source.videoWidth() != null && source.videoWidth() > 0) {
            canvas = subtitle + "scale=" + source.videoWidth() + ":-2[burn];";
            subtitle = "[burn]";
        }
        return canvas + "[0:v:0]" + subtitle + "overlay=x=(W-w)/2:y=(H-h)/2:eof_action=pass," + scaleChain + "[v]";
    }

    /**
     * A value of a filter option, safe from both parsers it passes: that of the option list
     * ({@code :} and {@code '}) and that of the filter graph ({@code , ; [ ]}).
     */
    static String escape(String value) {
        String option = value.replace("\\", "\\\\").replace(":", "\\:").replace("'", "\\'");
        StringBuilder graph = new StringBuilder(option.length() + 8);
        for (char c : option.toCharArray()) {
            if ("\\',;[]".indexOf(c) >= 0) {
                graph.append('\\');
            }
            graph.append(c);
        }
        return graph.toString();
    }

    /**
     * The file libass reads a text subtitle from, in the transcode cache dir of the media file.
     * <p>
     * An external SRT is copied there (its own path may hold anything a filter graph chokes on).
     * An embedded stream is copied out of the source once, with the fonts the file carries, and
     * nothing is decoded: handing the source itself to the filter would make every pass read
     * the whole film before its first picture.
     *
     * @param externalSrt the readable SRT of an external subtitle, or null for an embedded stream
     */
    static Path prepareTextFile(Jaffree jaffree, String inputPath, Path cacheDir, Source source, String externalSrt)
            throws IOException {
        Path target = cacheDir.resolve("burn_" + source.streamId() + (externalSrt != null ? ".srt" : ".mkv"));
        synchronized (PREPARE_LOCKS.computeIfAbsent(target, _ -> new Object())) {
            if (Files.exists(target)) {
                return target;
            }
            Files.createDirectories(cacheDir);
            Path part = target.resolveSibling(target.getFileName() + ".part");
            if (externalSrt != null) {
                Files.copy(Path.of(externalSrt), part, StandardCopyOption.REPLACE_EXISTING);
            } else {
                jaffree.getFFMPEG()
                        .addInput(MediaFileInputResolver.ffmpegInput(inputPath))
                        .addOutput(UrlOutput.toPath(part)
                                .setFormat("matroska")
                                .addArguments("-map", "0:" + source.streamIndex())
                                // the fonts an ASS subtitle was typeset with, when the file has them
                                .addArguments("-map", "0:t?")
                                .addArguments("-c", "copy"))
                        .setOverwriteOutput(true)
                        .setLogLevel(LogLevel.ERROR)
                        .execute();
            }
            Files.move(part, target, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
            return target;
        }
    }
}
