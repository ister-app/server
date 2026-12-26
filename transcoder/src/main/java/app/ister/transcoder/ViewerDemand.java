package app.ister.transcoder;

import app.ister.core.status.PlaybackSessionRegistry;
import lombok.extern.slf4j.Slf4j;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Component;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.attribute.FileTime;
import java.util.List;
import java.util.Locale;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import java.util.function.LongSupplier;

/**
 * Whether an interactive pass still has somebody to transcode for, and how far ahead of them
 * it is.
 * <p>
 * A pass used to run to the end of its file once started, whether its viewer watched the whole
 * film or closed the player after a minute — holding an FFmpeg and a file slot that the next
 * viewer then had to wait for. Now a pass stops when
 * <ul>
 *   <li>its viewer left: no playback session has the file open any more (the player said so, or
 *       its heartbeats stopped), and nobody asked this node for a segment of it either, for
 *       {@code idle-stop-seconds};</li>
 *   <li>its viewer paused for longer than {@code pause-stop-seconds};</li>
 *   <li>it is more than {@code max-lead-seconds} ahead of the furthest viewer;</li>
 *   <li>its rendition was only looked at: no more than {@link #OPENING_SEGMENTS} segments next
 *       to each other were asked for, and the pass is {@link #PROBE_LEAD_SECONDS} past them.</li>
 * </ul>
 * The last one is for a player that opens every rendition a master playlist names before it
 * plays one of them, as FFmpeg's HLS demuxer (mpv) does, which reads the first segment and
 * already asks for the second: without it each of those passes ran on
 * for {@code max-lead-seconds} of media and kept the rendition that <i>is</i> played waiting for
 * a thread.
 * Stopping is always safe to undo: what was written stays, and the request side
 * ({@code HlsService.segmentOrWait}) starts a pass at the first missing segment, in time
 * through {@link #lookAheadSeconds()} or else when a viewer asks for it.
 * <p>
 * Two kinds of evidence count as a viewer: a playback session (known on every node, through the
 * status fan-out) and a segment request (seen only by the node that serves the viewer). A node
 * that has neither — it transcodes for a viewer of another node whose player sends no
 * heartbeats — cannot tell a viewer from none, and leaves the pass alone.
 */
@Component
@Slf4j
public class ViewerDemand {

    /** A segment request that is older than this says nothing about a pass that begins now. */
    private static final long REQUEST_MEMORY_MS = 300_000;

    /** How long a request counts as "watching" when leaving is not what stops a pass. */
    private static final long DEFAULT_RECENT_MS = 30_000;

    /** Renditions remembered before the maps are tidied: a bound, not a tuning knob. */
    private static final int MAX_REMEMBERED = 1_000;

    /** A pass asks at most this often; the answer changes on the scale of seconds. */
    private static final long CHECK_INTERVAL_MS = 1_000;

    /**
     * How far past the one segment that was asked for a pass goes on, in seconds of media, while
     * nothing else of its rendition is asked for. Enough for a player that does go on with the
     * rendition to have something to play while the next pass starts.
     */
    static final double PROBE_LEAD_SECONDS = 30;

    /**
     * How many segments next to each other a player asks for when it only opens a rendition:
     * FFmpeg's HLS demuxer reads the first and opens the one after it ahead of time.
     */
    static final int OPENING_SEGMENTS = 2;

    private final PlaybackSessionRegistry sessions;
    private final LongSupplier clock;

    /** How far ahead of its furthest viewer a pass may get, in seconds of media; 0 = to the end. */
    @Value("${app.ister.transcoder.hls.max-lead-seconds:600}")
    private long maxLeadSeconds = 600;

    /** How long after the last sign of a viewer a pass stops; 0 = never for that reason. */
    @Value("${app.ister.transcoder.hls.idle-stop-seconds:30}")
    private long idleStopSeconds = 30;

    /** A viewer paused for longer than this no longer keeps a pass running; 0 = a pause never ends it. */
    @Value("${app.ister.transcoder.hls.pause-stop-seconds:600}")
    private long pauseStopSeconds = 600;

    /**
     * @param first   the segment the stretch of requests this one belongs to began with
     * @param several whether that stretch went beyond the {@link #OPENING_SEGMENTS} a player
     *                asks for to open the rendition
     */
    private record Request(int index, double positionSeconds, long at, int first, boolean several) {
    }

    /** A playlist's segment starts, and the modification time they were read at. */
    private static final class Starts {
        private final FileTime modified;
        private final double[] seconds;

        private Starts(FileTime modified, double[] seconds) {
            this.modified = modified;
            this.seconds = seconds;
        }
    }

    /** The last segment asked for on this node, per rendition ({@code <cacheDir>/<segmentPrefix>}). */
    private final ConcurrentHashMap<String, Request> lastRequests = new ConcurrentHashMap<>();

    /** Segment start times read from a rendition's playlist, per playlist file. */
    private final ConcurrentHashMap<Path, Starts> startsCache = new ConcurrentHashMap<>();

    @Autowired
    public ViewerDemand(PlaybackSessionRegistry sessions) {
        this(sessions, System::currentTimeMillis);
    }

    ViewerDemand(PlaybackSessionRegistry sessions, LongSupplier clock) {
        this.sessions = sessions;
        this.clock = clock;
    }

    /** Records that a viewer asked this node for segment {@code index} of a rendition. */
    public void requested(Path cacheDir, String segmentPrefix, int index) {
        long now = clock.getAsLong();
        if (lastRequests.size() > MAX_REMEMBERED) {
            lastRequests.values().removeIf(request -> now - request.at() > REQUEST_MEMORY_MS);
        }
        if (startsCache.size() > MAX_REMEMBERED) {
            startsCache.clear();
        }
        double position = startOf(cacheDir, segmentPrefix, index);
        lastRequests.compute(key(cacheDir, segmentPrefix), (_, last) -> {
            if (last == null || now - last.at() > REQUEST_MEMORY_MS) {
                return new Request(index, position, now, index, false);
            }
            boolean several = last.several() || Math.abs(index - last.first()) >= OPENING_SEGMENTS;
            return new Request(index, position, now, last.first(), several);
        });
    }

    /**
     * How far past the segment a viewer asks for the next one should already be on its way, in
     * seconds of media; 0 when passes are not held back and there is nothing to look ahead for.
     */
    public double lookAheadSeconds() {
        return maxLeadSeconds / 2.0;
    }

    /** Where segment {@code index} of a rendition begins, in seconds; NaN when its playlist does not say. */
    public double startOf(Path cacheDir, String segmentPrefix, int index) {
        double[] starts = starts(cacheDir, segmentPrefix);
        return index >= 0 && index < starts.length ? starts[index] : Double.NaN;
    }

    /** The start of every segment the rendition's playlist lists; empty without a playlist. */
    double[] starts(Path cacheDir, String segmentPrefix) {
        String playlistName = HlsTranscodeService.playlistNameFor(segmentPrefix);
        if (playlistName == null) return new double[0];
        Path playlist = cacheDir.resolve(playlistName);
        try {
            FileTime modified = Files.getLastModifiedTime(playlist);
            Starts cached = startsCache.get(playlist);
            if (cached != null && cached.modified.equals(modified)) return cached.seconds;
            double[] seconds = parseStarts(Files.readAllLines(playlist));
            startsCache.put(playlist, new Starts(modified, seconds));
            return seconds;
        } catch (IOException | RuntimeException _) {
            startsCache.remove(playlist);
            return new double[0];
        }
    }

    static double[] parseStarts(List<String> playlistLines) {
        double[] starts = new double[playlistLines.size()];
        int count = 0;
        double at = 0;
        for (String line : playlistLines) {
            if (!line.startsWith("#EXTINF:")) continue;
            int comma = line.indexOf(',');
            starts[count++] = at;
            at += Double.parseDouble(line.substring("#EXTINF:".length(), comma < 0 ? line.length() : comma).trim());
        }
        return java.util.Arrays.copyOf(starts, count);
    }

    /** Begins watching the demand for one pass; ask it while the pass runs. */
    public Watch watch(Path cacheDir, String segmentPrefix) {
        return new Watch(cacheDir, segmentPrefix);
    }

    private static String key(Path cacheDir, String segmentPrefix) {
        return cacheDir + "/" + segmentPrefix;
    }

    /** The demand for one running pass. Used by the thread of that pass only. */
    public final class Watch {
        private final Path cacheDir;
        private final String segmentPrefix;
        private final UUID mediaFileId;
        private final long startedAt = clock.getAsLong();
        private long lastWanted = startedAt;
        private long nextCheck = 0;
        private boolean sawViewer;

        private Watch(Path cacheDir, String segmentPrefix) {
            this.cacheDir = cacheDir;
            this.segmentPrefix = segmentPrefix;
            this.mediaFileId = mediaFileIdOf(cacheDir);
        }

        /**
         * @param writingIndex the segment the pass is producing now
         * @return why the pass should stop, or null while it is still wanted
         */
        public String reasonToStop(int writingIndex) {
            long now = clock.getAsLong();
            if (mediaFileId == null || now < nextCheck) return null;
            nextCheck = now + CHECK_INTERVAL_MS;

            List<PlaybackSessionRegistry.Viewer> viewers = sessions.viewersOf(mediaFileId);
            Request request = lastRequests.get(key(cacheDir, segmentPrefix));
            if (request != null && request.at() < startedAt - REQUEST_MEMORY_MS) request = null;
            sawViewer |= !viewers.isEmpty() || request != null;
            if (!sawViewer) return null;
            String lookedAtOnly = lookedAtOnly(writingIndex, request);
            if (lookedAtOnly != null) return lookedAtOnly;

            // Where the furthest viewer is: NaN when nobody watches, infinite when somebody
            // does but this node cannot tell where.
            double sessionPosition = furthestSession(viewers);
            if (!Double.isNaN(sessionPosition)) lastWanted = now;
            if (request != null) {
                // A request is a sign of a viewer at the moment it was made, not for as long as
                // it is remembered: the grace period runs from there.
                lastWanted = Math.max(lastWanted, request.at());
            }
            double furthest = furthest(sessionPosition, requestPosition(request, now));
            if (Double.isNaN(furthest)) {
                return idleStopSeconds > 0 && now - lastWanted >= idleStopSeconds * 1000
                        ? "nobody is watching it any more" : null;
            }
            return tooFarAhead(writingIndex, furthest);
        }

        /**
         * A rendition of which only the segments a player opens it with were asked for is one
         * a player looked at, not one it plays: whoever watches the file does not keep its pass going.
         */
        private String lookedAtOnly(int writingIndex, Request request) {
            // Without a limit on the lead nothing looks ahead either, and the player that does
            // go on with the rendition would have to wait for every next stretch.
            if (maxLeadSeconds <= 0) return null;
            if (request == null || request.several() || Double.isNaN(request.positionSeconds())) return null;
            double writing = startOf(cacheDir, segmentPrefix, writingIndex);
            return !Double.isNaN(writing) && writing > request.positionSeconds() + PROBE_LEAD_SECONDS
                    ? "only opened, not played" : null;
        }

        /** The position of the furthest session that still counts as watching, or NaN without one. */
        private double furthestSession(List<PlaybackSessionRegistry.Viewer> viewers) {
            double position = Double.NaN;
            for (PlaybackSessionRegistry.Viewer viewer : viewers) {
                if (pauseStopSeconds <= 0 || viewer.pausedFor().toSeconds() < pauseStopSeconds) {
                    position = furthest(position, viewer.positionInMilliseconds() / 1000.0);
                }
            }
            return position;
        }

        /** The position of a recent request: NaN when there is none, infinite when its playlist gave no time. */
        private double requestPosition(Request request, long now) {
            long recentMs = idleStopSeconds > 0 ? idleStopSeconds * 1000 : DEFAULT_RECENT_MS;
            if (request == null || now - request.at() >= recentMs) return Double.NaN;
            return Double.isNaN(request.positionSeconds()) ? Double.POSITIVE_INFINITY : request.positionSeconds();
        }

        private String tooFarAhead(int writingIndex, double furthest) {
            if (maxLeadSeconds <= 0) return null;
            double writing = startOf(cacheDir, segmentPrefix, writingIndex);
            return !Double.isNaN(writing) && writing > furthest + maxLeadSeconds
                    ? String.format(Locale.ROOT, "it is %.0f s ahead of its viewer", writing - furthest)
                    : null;
        }
    }

    /** The larger of two positions, where NaN stands for "no position". */
    private static double furthest(double a, double b) {
        if (Double.isNaN(a)) return b;
        return Double.isNaN(b) ? a : Math.max(a, b);
    }

    private static UUID mediaFileIdOf(Path cacheDir) {
        try {
            return UUID.fromString(cacheDir.getFileName().toString());
        } catch (RuntimeException _) {
            return null;
        }
    }
}
