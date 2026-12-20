package app.ister.transcoder;

import app.ister.core.utils.Jaffree;
import com.github.kokorin.jaffree.LogLevel;
import com.github.kokorin.jaffree.StreamType;
import com.github.kokorin.jaffree.ffprobe.FFprobeResult;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.stereotype.Service;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Wraps ffprobe operations needed for on-demand HLS segmentation.
 * The keyframe detection logic mirrors test/make_hls.sh.
 */
@Service
@Slf4j
@RequiredArgsConstructor
public class FfprobeService {

    private final Jaffree jaffree;

    /**
     * What one scan of the video packets tells us: the cut grid, and where the
     * stream really ends.
     *
     * @param cutCandidates keyframe pts_time values at least 2 seconds apart —
     *                      the grid segments are cut on
     * @param lastKeyframe  the last keyframe of the stream, <b>unfiltered</b>. An
     *                      MPEG-TS stream copy ends here: it drops the final GOP,
     *                      so a cut at or past this point yields no segment at all.
     *                      Taking this from the filtered list would put it too
     *                      early whenever the final keyframe sits less than two
     *                      seconds after the previous one.
     * @param lastPacketEnd end of the last video packet — where a re-encode ends
     */
    public record VideoTiming(List<Double> cutCandidates, double lastKeyframe, double lastPacketEnd) {
    }

    /**
     * Returns keyframe pts_time values (seconds) for the first video stream,
     * filtered so consecutive keyframes are at least 2 seconds apart.
     * This mirrors the awk filter in test/make_hls.sh.
     */
    public List<Double> getKeyframes(String filePath) {
        return getVideoTiming(filePath).cutCandidates();
    }

    /**
     * Scans the video packets once and reports both the cut grid and the two end
     * timestamps a segment pass can reach. One scan, three answers — the packets
     * were being read anyway.
     */
    public VideoTiming getVideoTiming(String filePath) {
        // Only the three fields the scan uses: a two-hour film has ~170k video packets, and
        // every extra field is parsed and held for each of them. The stream entry carries the
        // time base, so timestamps can be taken from the integer pts instead of the rounded
        // float ffprobe prints (see exactSeconds).
        FFprobeResult result = jaffree.getFFPROBE()
                .setShowEntries("packet=pts,pts_time,duration,duration_time,flags:stream=index,time_base")
                .setSelectStreams("v:0")
                .setInput(filePath)
                .setLogLevel(LogLevel.ERROR)
                .execute();

        TimeBase timeBase = timeBaseOf(result);
        List<Double> keyframes = new ArrayList<>();
        double lastPts = Double.NEGATIVE_INFINITY;
        double lastKeyframe = Double.NaN;
        double lastPacketEnd = Double.NaN;

        for (var packet : result.getPackets()) {
            String flags = packet.getFlags();
            double pts = exactSeconds(packet.getPts(), packet.getPtsTime(), timeBase);
            if (Double.isNaN(pts)) continue;
            double duration = exactSeconds(packet.getDuration(), packet.getDurationTime(), timeBase);
            double end = Double.isNaN(duration) ? pts : pts + duration;
            if (Double.isNaN(lastPacketEnd) || end > lastPacketEnd) lastPacketEnd = end;
            if (flags != null && flags.contains("K")) {
                lastKeyframe = pts;
                if (keyframes.isEmpty() || pts - lastPts >= 2.0) {
                    keyframes.add(pts);
                    lastPts = pts;
                }
            }
        }

        log.debug("Found {} keyframes in {} (last keyframe {}, last packet ends {})",
                keyframes.size(), filePath, lastKeyframe, lastPacketEnd);
        return new VideoTiming(keyframes, lastKeyframe, lastPacketEnd);
    }

    /**
     * A timestamp in seconds, rounded to the microsecond the way FFmpeg itself rounds it.
     * <p>
     * ffprobe's {@code pts_time} comes back from Jaffree as a {@code float}, which at one hour
     * into a file is only good to a quarter of a millisecond. That never mattered while a cut
     * had 50 ms of tolerance, but a pass that <i>starts</i> on a keyframe seeks to exactly this
     * value: rounded up by a fraction of a frame, the seek lands past the keyframe and the pass
     * begins a whole GOP late. The integer {@code pts} times the stream's time base is exact.
     *
     * @return NaN when the packet carries no timestamp
     */
    static double exactSeconds(Long ticks, Float printedSeconds, TimeBase timeBase) {
        if (ticks != null && timeBase != null) {
            long micros = Math.round(ticks * (double) timeBase.num() * 1_000_000.0 / timeBase.den());
            return micros / 1_000_000.0;
        }
        return printedSeconds == null ? Double.NaN : printedSeconds;
    }

    /** A stream's time base: one tick lasts {@code num/den} seconds. */
    record TimeBase(long num, long den) {
    }

    /** {@code num/den} of the (single selected) stream in a probe result, or null when absent. */
    private static TimeBase timeBaseOf(FFprobeResult result) {
        if (result.getStreams() == null || result.getStreams().isEmpty()) return null;
        return parseTimeBase(result.getStreams().getFirst().getTimeBase());
    }

    static TimeBase parseTimeBase(String timeBase) {
        if (timeBase == null) return null;
        int slash = timeBase.indexOf('/');
        if (slash <= 0) return null;
        try {
            long num = Long.parseLong(timeBase.substring(0, slash).trim());
            long den = Long.parseLong(timeBase.substring(slash + 1).trim());
            return num > 0 && den > 0 ? new TimeBase(num, den) : null;
        } catch (NumberFormatException _) {
            return null;
        }
    }

    /**
     * Where a file and each of its streams start — what decides whether a pass may begin
     * halfway (see {@link SeekRecipe}) and where the AAC encoder's frame grid sits.
     *
     * @param formatName   ffprobe's {@code format_name}, e.g. {@code matroska,webm}
     * @param formatStart  the container's start time; NaN when unknown
     * @param streamStarts start time per absolute stream index; streams without one are absent
     */
    public record SourceTiming(String formatName, double formatStart, Map<Integer, Double> streamStarts,
                               double videoStart, List<Double> audioStarts) {

        /** Start times closer to zero than this are zero: one millisecond is the Matroska time base. */
        private static final double ZERO_TOLERANCE = 0.0015;

        public double streamStart(int streamIndex) {
            return streamStarts.getOrDefault(streamIndex, Double.NaN);
        }

        /** The container and its video start at zero, so source time is also FFmpeg's output time. */
        public boolean startsAtZero() {
            return Math.abs(formatStart) < ZERO_TOLERANCE && Math.abs(videoStart) < ZERO_TOLERANCE;
        }

        /** Matroska/WebM and the MP4 family: the containers the seek recipes were verified on. */
        public boolean isSeekableContainer() {
            if (formatName == null) return false;
            String name = formatName.toLowerCase(Locale.ROOT);
            return name.contains("matroska") || name.contains("webm") || name.contains("mp4") || name.contains("mov");
        }
    }

    /** One cheap probe (headers only): the container's and every stream's start time. */
    public SourceTiming getSourceTiming(String filePath) {
        FFprobeResult result = jaffree.getFFPROBE()
                .setShowFormat(true)
                .setShowStreams(true)
                .setInput(filePath)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        Map<Integer, Double> starts = new HashMap<>();
        double videoStart = Double.NaN;
        List<Double> audioStarts = new ArrayList<>();
        if (result.getStreams() != null) {
            for (var stream : result.getStreams()) {
                double start = exactSeconds(stream.getStartPts(), stream.getStartTime(),
                        parseTimeBase(stream.getTimeBase()));
                if (stream.getIndex() != null && !Double.isNaN(start)) {
                    starts.put(stream.getIndex(), start);
                }
                if (stream.getCodecType() == StreamType.VIDEO && Double.isNaN(videoStart)) {
                    videoStart = start;
                } else if (stream.getCodecType() == StreamType.AUDIO) {
                    // An audio stream without a start time cannot be placed on the frame grid;
                    // NaN here makes the caller's "every track starts early" check fail.
                    audioStarts.add(start);
                }
            }
        }
        Float formatStart = result.getFormat() == null ? null : result.getFormat().getStartTime();
        return new SourceTiming(result.getFormat() == null ? null : result.getFormat().getFormatName(),
                formatStart == null ? Double.NaN : formatStart, Map.copyOf(starts), videoStart,
                List.copyOf(audioStarts));
    }

    /**
     * Timestamp of the first packet of the stream with absolute index {@code streamIndex} at or
     * after {@code atOrAfter} seconds, or NaN when there is none. With a negative
     * {@code atOrAfter} that is simply the stream's first packet.
     * <p>
     * A stream copy that starts halfway has to begin on a packet, and which packet a from-zero
     * pass would have cut on is a property of the source: it is looked up, not computed.
     * <p>
     * Only packets a stream can be entered on count. For nearly every audio codec that is all
     * of them, but TrueHD has such a packet only every few milliseconds: FFmpeg begins a copy
     * and cuts a segment on those alone.
     */
    public double firstPacketAtOrAfter(String filePath, int streamIndex, double atOrAfter) {
        String interval = atOrAfter <= 0
                ? "%+#8"
                : String.format(Locale.ROOT, "%.6f%%%.6f", Math.max(0.0, atOrAfter - 0.5), atOrAfter + 2.0);
        FFprobeResult result = jaffree.getFFPROBE()
                .setShowEntries("packet=pts,pts_time,flags:stream=index,time_base")
                .setSelectStreams(String.valueOf(streamIndex))
                .setReadIntervals(interval)
                .setInput(filePath)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        TimeBase timeBase = timeBaseOf(result);
        double best = Double.NaN;
        for (var packet : result.getPackets()) {
            double pts = exactSeconds(packet.getPts(), packet.getPtsTime(), timeBase);
            if (Double.isNaN(pts) || pts < atOrAfter - 1e-7) continue;
            String flags = packet.getFlags();
            if (flags != null && !flags.contains("K")) continue;
            if (Double.isNaN(best) || pts < best) best = pts;
        }
        return best;
    }

    /** Timestamp of the first packet in a produced segment file, or NaN when it has none. */
    public double firstPacketOf(String segmentFile) {
        FFprobeResult result = jaffree.getFFPROBE()
                .setShowEntries("packet=pts,pts_time:stream=index,time_base")
                .setReadIntervals("%+#1")
                .setInput(segmentFile)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        TimeBase timeBase = timeBaseOf(result);
        return result.getPackets().isEmpty() ? Double.NaN
                : exactSeconds(result.getPackets().getFirst().getPts(), result.getPackets().getFirst().getPtsTime(), timeBase);
    }

    /**
     * End of the last packet of {@code selectStreams} (an ffprobe stream specifier
     * such as {@code a:0}), or {@link Double#NaN} when it cannot be determined.
     * <p>
     * Audio commonly ends before the container does, and the cut grid comes from
     * the <i>video</i> keyframes — so without this a playlist advertises an audio
     * segment past the end of its own stream, which FFmpeg never writes.
     * <p>
     * Only the last 30 seconds are read: {@code -read_intervals} seeks straight
     * there, which keeps this to a fraction of a second even on a 40-minute file.
     * <b>Never call this with an http(s) input</b> — the remote download endpoint
     * serves no ranges, so the seek would degrade into streaming the whole file.
     */
    public double getStreamEnd(String filePath, String selectStreams, double totalDuration) {
        double from = Math.max(0.0, totalDuration - 30.0);
        try {
            FFprobeResult result = jaffree.getFFPROBE()
                    .setShowEntries("packet=pts,pts_time,duration,duration_time:stream=index,time_base")
                    .setSelectStreams(selectStreams)
                    .setReadIntervals(String.format(Locale.ROOT, "%.3f%%+30", from))
                    .setInput(filePath)
                    .setLogLevel(LogLevel.ERROR)
                    .execute();
            TimeBase timeBase = timeBaseOf(result);
            double end = Double.NaN;
            for (var packet : result.getPackets()) {
                double pts = exactSeconds(packet.getPts(), packet.getPtsTime(), timeBase);
                if (Double.isNaN(pts)) continue;
                double duration = exactSeconds(packet.getDuration(), packet.getDurationTime(), timeBase);
                double packetEnd = Double.isNaN(duration) ? pts : pts + duration;
                if (Double.isNaN(end) || packetEnd > end) end = packetEnd;
            }
            log.debug("Stream {} of {} ends at {}", selectStreams, filePath, end);
            return end;
        } catch (Exception e) {
            // Falling back to the container duration only costs the accuracy this
            // probe was meant to add; failing the playlist would cost playback.
            log.warn("Could not probe the end of stream {} in {}: {}", selectStreams, filePath, e.toString());
            return Double.NaN;
        }
    }

    /**
     * Returns total duration of the media file in seconds.
     */
    public double getTotalDuration(String filePath) {
        FFprobeResult result = jaffree.getFFPROBE()
                .setShowFormat(true)
                .setInput(filePath)
                .setLogLevel(LogLevel.ERROR)
                .execute();

        Float duration = result.getFormat().getDuration();
        return duration != null ? duration : 0.0;
    }

}
