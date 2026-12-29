package app.ister.transcoder;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.stream.Collectors;

/**
 * The FFmpeg arguments that make a pass starting at segment {@code k} write the very same
 * segments a pass from the beginning would have written.
 * <p>
 * The rule every pass obeys: <b>segment {@code i} begins at the first packet whose time is at or
 * after {@code grid[i] - CUT_TOLERANCE}</b>, in the source's own timeline, and no pass shifts its
 * timestamps. With that, which pass produced a segment stops mattering — a viewer who resumes at
 * minute sixty and one who started at zero share the files on disk.
 * <p>
 * Three properties of FFmpeg (verified against 9.0, see {@code HlsSeekPassFfmpegTest}) shape
 * the arguments:
 * <ul>
 *   <li>{@code -segment_times} is measured from the <i>first packet the muxer is given</i>, not
 *       from zero. Every time list is therefore {@code grid[i] - firstWritten}.</li>
 *   <li>With {@code -ss} before the input FFmpeg rebases timestamps to the seek point;
 *       {@code -initial_offset} puts them back. For a stream copy {@code -copypriorss 0} drops
 *       what the demuxer returns before the seek point (it lands on a keyframe earlier).</li>
 *   <li>An audio encoder starts its first packet earlier than the first sample it was given (AAC
 *       by a whole frame, AC-3 by 256 samples), and its frames sit on a grid (1024 samples for
 *       AAC, 1536 for AC-3) counted from where decoding began. A pass that starts halfway
 *       therefore begins decoding <i>on that grid</i>, a few frames early, and lets the priming
 *       packet and the warm-up frames fall into a throwaway segment {@code k-1}.</li>
 * </ul>
 *
 * @param seekTo           input {@code -ss}, or NaN to read from the start
 * @param dropPriorPackets stream copy only: discard packets before the seek point
 * @param initialOffset    {@code -initial_offset} restoring the source timeline, or NaN
 * @param segmentTimes     {@code -segment_times}, relative to the first written packet
 * @param forceKeyFrames   {@code -force_key_frames} in the pass's own output time; null for
 *                         copies and audio
 * @param startNumber      {@code -segment_start_number}
 * @param firstValidIndex  the first index this pass really produces; a lower index it writes is
 *                         the AAC throwaway
 * @param expectedFirstPts time of the first packet of segment {@code firstValidIndex} — what
 *                         the pass is checked against once that segment is written
 */
public record SeekRecipe(double seekTo, boolean dropPriorPackets, double initialOffset,
                         List<Double> segmentTimes, List<Double> forceKeyFrames,
                         int startNumber, int firstValidIndex, double expectedFirstPts) {

    /** How far before a grid time a packet may sit and still open that segment. */
    static final double CUT_TOLERANCE = 0.05;

    /** Sample rate every audio re-encode produces. */
    static final double AAC_SAMPLE_RATE = 48000.0;

    /** One AAC frame. */
    static final double AAC_FRAME = 1024.0 / AAC_SAMPLE_RATE;

    /** One AC-3 frame. */
    static final double AC3_FRAME = 1536.0 / AAC_SAMPLE_RATE;

    /** How much earlier than its first sample FFmpeg's AC-3 encoder starts its first packet. */
    static final double AC3_PRIMING = 256.0 / AAC_SAMPLE_RATE;

    /**
     * Frames encoded and discarded before the first one that is kept. AAC frames overlap their
     * neighbour, so the first frame after a cold start is built on silence that was never in
     * the source; two frames of real audio in front of it is what makes the kept one sound like
     * the continuous encode.
     */
    static final int AAC_WARM_UP_FRAMES = 2;

    /** FFmpeg's MPEG-TS muxer delays every timestamp by this much (its {@code muxdelay}, twice). */
    static final double MPEGTS_OFFSET = 1.4;

    public boolean seeks() {
        return !Double.isNaN(seekTo);
    }

    /**
     * Video, re-encoded or copied.
     *
     * @param videoStart where the video stream starts — the first packet a from-zero pass writes
     */
    static SeekRecipe video(SegmentGrid grid, int k, boolean copy, double videoStart) {
        List<Double> starts = grid.starts();
        if (k <= 0) {
            return new SeekRecipe(Double.NaN, false, Double.NaN,
                    relative(starts, 0, videoStart),
                    copy ? null : relative(starts, 0, 0.0),
                    0, 0, videoStart);
        }
        double seek = starts.get(k);
        return new SeekRecipe(seek, copy, seek,
                relative(starts, k, seek),
                copy ? null : relative(starts, k, seek),
                k, k, seek);
    }

    /**
     * Audio, stream-copied.
     *
     * @param firstPacket the packet the pass begins on: the stream's first one for {@code k == 0},
     *                    otherwise the first at or after {@code grid[k] - CUT_TOLERANCE}
     */
    static SeekRecipe audioCopy(SegmentGrid grid, int k, double firstPacket) {
        List<Double> starts = grid.starts();
        if (k <= 0) {
            return new SeekRecipe(Double.NaN, false, Double.NaN,
                    relative(starts, 0, firstPacket), null, 0, 0, firstPacket);
        }
        return new SeekRecipe(firstPacket, true, firstPacket,
                relative(starts, k, firstPacket), null, k, k, firstPacket);
    }

    /**
     * Audio, re-encoded to AAC.
     *
     * @param origin where decoding of this stream starts in a from-zero pass (the stream's start
     *               time) — the zero point of the encoder's frame grid
     */
    static SeekRecipe aacEncode(SegmentGrid grid, int k, double origin) {
        return audioEncode(grid, k, origin, AAC_FRAME, AAC_FRAME);
    }

    /** Audio, re-encoded to AC-3; {@code origin} as in {@link #aacEncode}. */
    static SeekRecipe ac3Encode(SegmentGrid grid, int k, double origin) {
        return audioEncode(grid, k, origin, AC3_FRAME, AC3_PRIMING);
    }

    /**
     * @param frame   the duration of one frame of the encoder
     * @param priming how much earlier than the first sample its first packet starts
     */
    private static SeekRecipe audioEncode(SegmentGrid grid, int k, double origin, double frame, double priming) {
        List<Double> starts = grid.starts();
        if (k <= 0) {
            double firstWritten = origin - priming;
            return new SeekRecipe(Double.NaN, false, Double.NaN,
                    relative(starts, 0, firstWritten), null, 0, 0, firstWritten);
        }
        double firstKept = firstFrame(starts.get(k), origin - priming, frame);
        double firstWritten = firstKept - (AAC_WARM_UP_FRAMES + (priming < frame ? 0 : 1)) * frame;
        double decodeFrom = firstWritten + priming;
        List<Double> times = new ArrayList<>();
        // The throwaway segment ends where the first kept frame begins. Half a frame of slack
        // either side: the muxer cuts on "at or after", and the frame times are not exact in
        // floating point.
        times.add(firstKept - frame / 2 + CUT_TOLERANCE - firstWritten);
        times.addAll(relative(starts, k, firstWritten));
        return new SeekRecipe(decodeFrom, false, decodeFrom, times, null, k - 1, k, firstKept);
    }

    /** The first frame on the encoder's grid that a from-zero pass puts in the segment at {@code gridTime}. */
    static double firstAacFrame(double gridTime, double origin) {
        return firstFrame(gridTime, origin, AAC_FRAME);
    }

    private static double firstFrame(double gridTime, double origin, double frame) {
        double threshold = gridTime - CUT_TOLERANCE;
        long frames = (long) Math.ceil((threshold - origin) / frame - 1e-9);
        return origin + frames * frame;
    }

    /** {@code grid[i] - reference} for every {@code i > from}. */
    private static List<Double> relative(List<Double> starts, int from, double reference) {
        List<Double> times = new ArrayList<>(Math.max(0, starts.size() - from - 1));
        for (int i = from + 1; i < starts.size(); i++) {
            times.add(starts.get(i) - reference);
        }
        return times;
    }

    static String format(List<Double> times) {
        return times.stream()
                .map(SeekRecipe::format)
                .collect(Collectors.joining(","));
    }

    static String format(double seconds) {
        return String.format(Locale.ROOT, "%.6f", seconds);
    }
}
