package app.ister.transcoder;

import app.ister.core.utils.Jaffree;
import com.github.kokorin.jaffree.LogLevel;
import com.github.kokorin.jaffree.StreamType;
import com.github.kokorin.jaffree.ffprobe.FFprobe;
import com.github.kokorin.jaffree.ffprobe.FFprobeResult;
import com.github.kokorin.jaffree.ffprobe.Frame;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Service;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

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
     * How long a probe that seeks into a file may run. Such a probe reads a few seconds of
     * packets; one that is still busy after this long is reading the file end to end, and on a
     * 70 GB film that holds a listener thread for minutes.
     */
    @Value("${app.ister.transcoder.hls.seek-probe-timeout-ms:30000}")
    private long seekProbeTimeoutMs = 30_000;

    /** mkvextract reads the Cues of a Matroska file; without it every file gets the packet scan. */
    @Value("${app.ister.server.mkvextract:/usr/bin/mkvextract}")
    private String mkvextractPath = "/usr/bin/mkvextract";

    /**
     * Cues further apart than this make segments nobody wants to wait for or seek in: such a
     * file gets the packet scan, which finds every keyframe.
     */
    static final double MAX_CUE_GAP_SECONDS = 15.0;

    /** Cues that end this long before the file does are not an index of all of it. */
    static final double MAX_CUE_TAIL_SECONDS = 60.0;

    /** How much of the beginning of a file is read to find its first keyframe. */
    private static final double CUE_HEAD_SECONDS = 2.0;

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
     * The cut grid of a file and the two end timestamps a segment pass can reach: from the
     * file's own index when it has one that holds up ({@link #cueVideoTiming}), else from a
     * scan of every video packet ({@link #scanVideoTiming}).
     * <p>
     * The two need not give the same grid for a file, so whoever plays a part in one rendition
     * must go by the same answer: it is stored with the media file ({@link KeyframeGridStore}).
     */
    public VideoTiming getVideoTiming(String filePath) {
        VideoTiming fromCues = null;
        try {
            fromCues = cueVideoTiming(filePath);
        } catch (RuntimeException e) {
            log.debug("The cues of {} gave no grid: {}", filePath, e.toString());
        }
        return fromCues != null ? fromCues : scanVideoTiming(filePath);
    }

    /**
     * The grid of a Matroska file from its Cues, or null when it has to be scanned.
     * <p>
     * The Cues name keyframes of the video, not necessarily all of them, so a grid cut on them
     * is as good as one cut on every keyframe: a segment begins on a keyframe either way. That
     * they <i>are</i> keyframes of the first video stream, as FFmpeg numbers and times it, is
     * checked on the file itself: the last cue and three in between are looked up, in the same
     * probe that reads the beginning (for the first keyframe, which need not be a cue) and the
     * end (for the last keyframe and the last packet, which a cue does not tell). Whatever does
     * not hold up — no cues, cues far apart or ending early, a cue that is no keyframe — means
     * the scan.
     */
    VideoTiming cueVideoTiming(String filePath) {
        if (!MatroskaCues.isLocalMatroska(filePath)) return null;
        FFprobeResult header = jaffree.getFFPROBE()
                .setShowEntries("stream=index,codec_type,time_base:format=duration")
                .setInput(filePath)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        Integer video = header.getStreams() == null ? null : header.getStreams().stream()
                .filter(stream -> stream.getCodecType() == StreamType.VIDEO && stream.getIndex() != null)
                .map(com.github.kokorin.jaffree.ffprobe.Stream::getIndex)
                .findFirst().orElse(null);
        Float duration = header.getFormat() == null ? null : header.getFormat().getDuration();
        if (video == null || duration == null) return null;

        long[] cues = usableCues(filePath, video, duration);
        if (cues.length == 0) return null;
        long[] lookedUp = {cues[cues.length / 4], cues[cues.length / 2], cues[cues.length * 3 / 4], cues[cues.length - 1]};
        SeenVideo seen = lookUp(filePath, video, timeBasesOf(header).get(video), lookedUp);
        if (seen.keyframes().isEmpty() || seen.keyframes().first() > cues[0]
                || !java.util.Arrays.stream(lookedUp).allMatch(seen.keyframes()::contains)) {
            log.debug("The cues of {} are not the keyframes of its video", filePath);
            return null;
        }

        // Every keyframe that was seen is one a scan would have found too.
        java.util.TreeSet<Long> keyframes = seen.keyframes();
        for (long cue : cues) keyframes.add(cue);
        List<Double> candidates = new ArrayList<>();
        double lastPts = Double.NEGATIVE_INFINITY;
        for (long keyframe : keyframes) {
            double pts = keyframe / 1_000_000.0;
            if (candidates.isEmpty() || pts - lastPts >= 2.0) {
                candidates.add(pts);
                lastPts = pts;
            }
        }
        double lastKeyframe = keyframes.last() / 1_000_000.0;
        log.debug("Took {} cut candidates from the {} cues of {} (last keyframe {}, last packet ends {})",
                candidates.size(), cues.length, filePath, lastKeyframe, seen.lastPacketEnd());
        return new VideoTiming(candidates, lastKeyframe, seen.lastPacketEnd());
    }

    /**
     * The cues of the video track when there are enough of them for a grid, or none: at least
     * two, none further apart than {@link #MAX_CUE_GAP_SECONDS} and the last one no more than
     * {@link #MAX_CUE_TAIL_SECONDS} before the end of the file.
     */
    private long[] usableCues(String filePath, int video, float duration) {
        // mkvextract numbers the tracks as FFmpeg numbers the streams; the lookups are what
        // that rests on.
        long[] cues = MatroskaCues.read(mkvextractPath, filePath, video);
        if (cues.length < 2) return new long[0];
        long lastCue = cues[cues.length - 1];
        if (MatroskaCues.longestGap(cues) > MAX_CUE_GAP_SECONDS * 1_000_000
                || duration - lastCue / 1_000_000.0 > MAX_CUE_TAIL_SECONDS) {
            log.debug("The cues of {} are too sparse for a grid ({} of them, the last at {} s of {} s)",
                    filePath, cues.length, lastCue / 1_000_000.0, duration);
            return new long[0];
        }
        return cues;
    }

    /** The keyframes of the video one probe came across, in microseconds, and where its last packet ends. */
    private record SeenVideo(java.util.TreeSet<Long> keyframes, double lastPacketEnd) {
    }

    /**
     * Reads the beginning of the file, a moment at each of {@code lookedUp} but the last, and
     * from the last one to the end.
     */
    private SeenVideo lookUp(String filePath, Integer video, TimeBase timeBase, long[] lookedUp) {
        StringBuilder intervals = new StringBuilder(String.format(Locale.ROOT, "%%+%.1f", CUE_HEAD_SECONDS));
        for (int i = 0; i < lookedUp.length - 1; i++) {
            intervals.append(String.format(Locale.ROOT, ",%.6f%%+0.1", lookedUp[i] / 1_000_000.0));
        }
        // The last interval has an end too, past the end of the file, and the probe asks for
        // packets only: FFprobe 9.0.3 on the images returns nothing for an interval without an
        // end when the streams are asked for with it (the same build does on a desktop).
        intervals.append(String.format(Locale.ROOT, ",%.6f%%+%.0f",
                lookedUp[lookedUp.length - 1] / 1_000_000.0, 2 * MAX_CUE_TAIL_SECONDS));
        // No -select_streams, see executeSeeking.
        FFprobeResult result = executeSeeking(jaffree.getFFPROBE()
                .setShowEntries("packet=stream_index,pts,pts_time,duration,duration_time,flags")
                .setReadIntervals(intervals.toString())
                .setInput(filePath)
                .setLogLevel(LogLevel.ERROR), filePath);

        java.util.TreeSet<Long> keyframes = new java.util.TreeSet<>();
        double lastPacketEnd = Double.NaN;
        for (var packet : result.getPackets()) {
            double pts = video.equals(packet.getStreamIndex())
                    ? exactSeconds(packet.getPts(), packet.getPtsTime(), timeBase) : Double.NaN;
            if (Double.isNaN(pts)) continue;
            double end = endOf(packet, timeBase);
            if (Double.isNaN(lastPacketEnd) || end > lastPacketEnd) lastPacketEnd = end;
            if (packet.getFlags() != null && packet.getFlags().contains("K")) {
                keyframes.add(Math.round(pts * 1_000_000.0));
            }
        }
        return new SeenVideo(keyframes, lastPacketEnd);
    }

    /**
     * Scans the video packets once and reports both the cut grid and the two end
     * timestamps a segment pass can reach. One scan, three answers — the packets
     * were being read anyway.
     */
    public VideoTiming scanVideoTiming(String filePath) {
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

    /** Where a packet ends (its timestamp when it has no duration), or NaN when it has no timestamp. */
    private static double endOf(com.github.kokorin.jaffree.ffprobe.Packet packet, TimeBase timeBase) {
        double pts = exactSeconds(packet.getPts(), packet.getPtsTime(), timeBase);
        double duration = exactSeconds(packet.getDuration(), packet.getDurationTime(), timeBase);
        return Double.isNaN(duration) ? pts : pts + duration;
    }

    /** The time base of every stream in a probe result, by absolute stream index. */
    private static Map<Integer, TimeBase> timeBasesOf(FFprobeResult result) {
        Map<Integer, TimeBase> timeBases = new HashMap<>();
        if (result.getStreams() != null) {
            for (var stream : result.getStreams()) {
                TimeBase timeBase = parseTimeBase(stream.getTimeBase());
                if (stream.getIndex() != null && timeBase != null) {
                    timeBases.put(stream.getIndex(), timeBase);
                }
            }
        }
        return timeBases;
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
        FFprobe probe = jaffree.getFFPROBE()
                .setShowEntries("packet=stream_index,pts,pts_time,flags:stream=index,time_base")
                .setInput(filePath)
                .setLogLevel(LogLevel.ERROR);
        FFprobeResult result;
        if (atOrAfter <= 0) {
            // Read from the start of the file: nothing to seek, so selecting the stream is safe.
            result = probe.setSelectStreams(String.valueOf(streamIndex)).setReadIntervals("%+#8").execute();
        } else {
            // No -select_streams here, see executeSeeking. The interval then ends on the first
            // packet of ANY stream past its end, and streams are interleaved with some slack:
            // hence the wider margin behind the packet that is wanted.
            result = executeSeeking(probe.setReadIntervals(String.format(Locale.ROOT, "%.6f%%%.6f",
                    Math.max(0.0, atOrAfter - 0.5), atOrAfter + SEEK_INTERVAL_MARGIN)), filePath);
        }
        Map<Integer, TimeBase> timeBases = timeBasesOf(result);
        double best = Double.NaN;
        for (var packet : result.getPackets()) {
            double pts = entryPoint(packet, streamIndex, timeBases.get(streamIndex));
            if (pts >= atOrAfter - 1e-7 && (Double.isNaN(best) || pts < best)) best = pts;
        }
        return best;
    }

    /** The timestamp of a packet of {@code streamIndex} that a stream can be entered on, else NaN. */
    private static double entryPoint(com.github.kokorin.jaffree.ffprobe.Packet packet, int streamIndex, TimeBase timeBase) {
        boolean ofStream = packet.getStreamIndex() != null && packet.getStreamIndex() == streamIndex;
        boolean keyframe = packet.getFlags() == null || packet.getFlags().contains("K");
        return ofStream && keyframe ? exactSeconds(packet.getPts(), packet.getPtsTime(), timeBase) : Double.NaN;
    }

    /** Seconds read past the wanted position by a probe that cannot stop on its own stream. */
    private static final double SEEK_INTERVAL_MARGIN = 4.0;

    /**
     * Runs a probe whose {@code -read_intervals} starts halfway the file.
     * <p>
     * <b>Such a probe must not carry {@code -select_streams}.</b> ffprobe discards every stream
     * that is not selected, and the seek then has to go by one that is left. In Matroska only
     * the video stream has an index (the Cues), so with just an audio stream selected there is
     * nothing to seek by: FFmpeg falls back to reading the file from its first byte up to the
     * position asked for. On a 74 GB film that was nine minutes per audio stream, eleven
     * streams in a row. Read every stream and filter on {@code stream_index} instead.
     * <p>
     * The time limit is the safety net for whatever else can make a seek degrade into a full
     * read (a file without an index, storage that stalls).
     *
     * @throws IllegalStateException when the probe fails or runs out of time
     */
    private FFprobeResult executeSeeking(FFprobe probe, String filePath) {
        Future<FFprobeResult> running = probe.executeAsync();
        try {
            return running.get(seekProbeTimeoutMs, TimeUnit.MILLISECONDS);
        } catch (TimeoutException _) {
            // Interrupts Jaffree's runner thread, which stops the ffprobe process.
            running.cancel(true);
            throw new IllegalStateException("ffprobe did not finish within " + seekProbeTimeoutMs
                    + " ms on " + filePath);
        } catch (InterruptedException e) {
            running.cancel(true);
            Thread.currentThread().interrupt();
            throw new IllegalStateException("Interrupted while probing " + filePath, e);
        } catch (ExecutionException e) {
            throw new IllegalStateException("ffprobe failed on " + filePath, e.getCause());
        }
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
     * End of the last packet of every stream that still has packets in the last 30 seconds of
     * the file (or since the keyframe before them), by absolute stream index. A stream that is missing from the answer ended
     * earlier or could not be measured; an empty map means the probe itself failed.
     * <p>
     * Audio commonly ends before the container does, and the cut grid comes from
     * the <i>video</i> keyframes — so without this a playlist advertises an audio
     * segment past the end of its own stream, which FFmpeg never writes.
     * <p>
     * Only the last 30 seconds are read: {@code -read_intervals} seeks straight
     * there, which keeps this to a fraction of a second even on a 40-minute file —
     * as long as no stream is deselected, see {@link #executeSeeking}. That is also why this
     * is one probe for all streams and not one per audio stream.
     * <b>Never call this with an http(s) input</b> — the remote download endpoint
     * serves no ranges, so the seek would degrade into streaming the whole file.
     */
    public Map<Integer, Double> getStreamEnds(String filePath, double totalDuration) {
        double from = Math.max(0.0, totalDuration - 30.0);
        try {
            FFprobeResult result = executeSeeking(jaffree.getFFPROBE()
                    .setShowEntries("packet=stream_index,pts,pts_time,duration,duration_time:stream=index,time_base")
                    // The length counts from the packet the seek ends up at, which is the keyframe
                    // before `from`: 30 seconds stopped as long before the end of the file. It does
                    // not go without a length either, see lookUp.
                    .setReadIntervals(String.format(Locale.ROOT, "%.3f%%+90", from))
                    .setInput(filePath)
                    .setLogLevel(LogLevel.ERROR), filePath);
            Map<Integer, TimeBase> timeBases = timeBasesOf(result);
            Map<Integer, Double> ends = new HashMap<>();
            for (var packet : result.getPackets()) {
                Integer index = packet.getStreamIndex();
                double end = index == null ? Double.NaN : endOf(packet, timeBases.get(index));
                if (!Double.isNaN(end)) ends.merge(index, end, Math::max);
            }
            log.debug("Streams of {} end at {}", filePath, ends);
            return Map.copyOf(ends);
        } catch (Exception e) {
            // Falling back to the container duration only costs the accuracy this
            // probe was meant to add; failing the playlist would cost playback.
            log.warn("Could not probe where the streams of {} end: {}", filePath, e.toString());
            return Map.of();
        }
    }

    /**
     * How the colours of the video are to be read ({@code smpte2084}); null when the file does not say.
     * Some files say it of the picture alone and not of the stream, so the first one is looked at as well.
     */
    public String getColorTransfer(String filePath) {
        FFprobeResult result = jaffree.getFFPROBE()
                .setShowEntries("stream=index,color_transfer:frame=color_transfer")
                .setSelectStreams("v:0")
                .setReadIntervals("%+#1")
                .setInput(filePath)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        String ofStream = result.getStreams() == null || result.getStreams().isEmpty() ? null
                : result.getStreams().getFirst().getColorTransfer();
        if (ofStream != null && !"unknown".equals(ofStream)) return ofStream;
        return result.getFrames() != null && !result.getFrames().isEmpty()
                && result.getFrames().getFirst() instanceof Frame picture
                ? picture.getProbeData().getString("color_transfer") : null;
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
