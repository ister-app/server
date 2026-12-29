package app.ister.transcoder;

import app.ister.core.node.MediaFileInputResolver;
import app.ister.core.utils.BackgroundFfmpeg;
import app.ister.core.utils.Jaffree;
import com.github.kokorin.jaffree.LogLevel;
import com.github.kokorin.jaffree.ffmpeg.UrlInput;
import com.github.kokorin.jaffree.ffmpeg.UrlOutput;
import jakarta.annotation.PostConstruct;
import lombok.RequiredArgsConstructor;
import lombok.extern.slf4j.Slf4j;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.scheduling.annotation.Scheduled;
import org.springframework.stereotype.Service;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.attribute.FileTime;
import java.time.Instant;
import java.time.temporal.ChronoUnit;
import java.util.Comparator;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Semaphore;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.Consumer;
import java.util.stream.Collectors;

/**
 * Manages background FFmpeg transcoding passes, segment polling, and HLS cache cleanup.
 * <p>
 * A/V sync strategy: instead of running a separate FFmpeg process per segment (which
 * resets the AAC encoder and causes ~21 ms of drift per segment boundary), a quality level
 * is produced by continuous FFmpeg passes using {@code -f segment}. A pass does not have to
 * begin at the start of the file: {@link SeekRecipe} makes one that starts at segment
 * {@code k} write exactly what a pass from zero would have, so a viewer who resumes halfway
 * gets a pass that begins where they are, and the segments stay shared between viewers.
 * <p>
 * Every pass writes into its own {@link PassWorkDir}; a segment only appears in the cache
 * directory once FFmpeg has closed it. Requests either find the file there (cache hit) or
 * poll until a pass has delivered it.
 */
@Service
@Slf4j
@RequiredArgsConstructor
public class HlsTranscodeService {

    private static final String FORMAT_MPEGTS = "mpegts";
    private static final String FORMAT_SEGMENT = "segment";
    private static final String ARG_SEGMENT_FORMAT = "-segment_format";
    private static final String FIRST_VIDEO = "0:v:0";
    private static final String VIDEO_RENDITION = "video_";
    private static final String AUDIO_RENDITION = "audio_";
    private static final String ARG_SEGMENT_TIMES = "-segment_times";
    private static final String ARG_FORCE_KEY_FRAMES = "-force_key_frames";
    private static final String EXTINF = "#EXTINF:";
    private static final String EXT_M3U8 = ".m3u8";
    private static final String ARG_SEGMENT_TIME_DELTA = "-segment_time_delta";
    private static final String ARG_SEGMENT_FORMAT_OPTIONS = "-segment_format_options";
    /**
     * Audio filter for every AAC re-encode. The encoder copies the source's timestamps onto its
     * output packets, so a source with jittery audio timestamps (an AC-3 track whose frames sit
     * 32 ms off for a few frames at a time is common) yields AAC packets whose PTS deltas jump
     * around 21.3 ms. Native players run on a sample clock and never notice, but hls.js trusts
     * every PTS: it injects silent frames on each "gap", the segment grows past its slot, and
     * Firefox keeps the surplus — the audio then falls further behind the picture every segment.
     * {@code aresample=async=1} derives the timestamps from the sample count instead and only
     * pads/trims when the discrepancy reaches 0.1 s, so genuine gaps still keep the timeline.
     */
    static final String AUDIO_TIMESTAMP_FILTER = "aresample=async=1";
    private static final String AUDIO_SAMPLE_RATE = "48000";
    /** The codec the AAC transcode qualities re-encode to; a source already in this codec is copied instead. */
    private static final String AAC_CODEC = "aac";
    private static final String AC3_CODEC = "ac3";
    /** How often a running pass is checked for finished segments — the latency a viewer adds to FFmpeg's own. */
    private static final long PASS_POLL_MS = 100;

    private static final String VIDEO_PES_LENGTH_OPTION = "omit_video_pes_length=0";

    /** How far the first segment of a pass may start from where its recipe put it. */
    private static final double TIMING_TOLERANCE_SECONDS = 0.002;

    /** Marker in a cache dir: this file's passes fell back to starting at zero, see {@link #fallBackToLegacyTiming}. */
    static final String LEGACY_TIMING_MARKER = "legacy_timing";

    /**
     * The audio codecs the copy quality leaves as they are. {@code dts} is every DTS profile,
     * DTS-HD Master Audio included; with {@code truehd} that covers the lossless tracks of a
     * Blu-ray, which a player passes on to a receiver only when they arrive untouched.
     */
    static final Set<String> MPEGTS_NATIVE_AUDIO_CODECS = Set.of("aac", "mp3", "ac3", "eac3", "dts", "truehd");

    /** Marker file written after a pass finished successfully: {@code done_<segmentPrefix>}. */
    static final String DONE_MARKER_PREFIX = "done_";

    /** Separates a rendition from the segment a range pass starts at: {@code <id>_video_720p@42}. */
    static final char RANGE_SEPARATOR = '@';

    private static final String SEG_VIDEO_PREFIX = "seg_video_";

    /** Per-cache-dir file holding the epoch-millis timestamp until which the dir must be kept. */
    private static final String KEEP_UNTIL_FILE = "keep_until";

    private final Jaffree jaffree;
    private final FfprobeService ffprobeService;

    @Value("${app.ister.server.tmp-dir}")
    private String tmpDir;

    @Value("${app.ister.server.hls.segment-timeout-ms:60000}")
    private long segmentTimeoutMs;

    @Value("${app.ister.transcoder.hls.hwaccel:none}")
    private String hwaccelProperty = "none";

    @Value("${app.ister.transcoder.hls.hwaccel-device:/dev/dri/renderD128}")
    private String hwaccelDevice = "/dev/dri/renderD128";

    @Value("${app.ister.transcoder.hls.max-concurrent-files:2}")
    private int maxConcurrentFiles;

    /** Upper bound on concurrent FFmpeg passes across all files (one pass per quality level). */
    @Value("${app.ister.transcoder.hls.max-concurrent-passes:4}")
    private int maxConcurrentPasses;

    /** Of the {@code max-concurrent-files} slots, background (pre-transcode/prefetch) work may hold at most this many. */
    @Value("${app.ister.transcoder.hls.max-background-files:1}")
    private int maxBackgroundFiles;

    /** Of the {@code max-concurrent-passes} threads, background work may hold at most this many. */
    @Value("${app.ister.transcoder.hls.max-background-passes:2}")
    private int maxBackgroundPasses;

    /** Nice-wrapped ffmpeg for background passes; shared with the analysis handlers in disk. */
    private final BackgroundFfmpeg backgroundFfmpeg;

    /**
     * Which passes may begin halfway a file: {@code all}, {@code video} (audio always starts at
     * zero) or {@code off} (every pass starts at zero, as before range passes existed).
     */
    @Value("${app.ister.transcoder.hls.seek-start:all}")
    private String seekStart = "all";

    /** A pass is force-stopped after {@code max(duration * multiplier, minimum)} to reap hung FFmpeg processes. */
    @Value("${app.ister.transcoder.hls.pass-timeout-multiplier:4}")
    private double passTimeoutMultiplier;

    @Value("${app.ister.transcoder.hls.pass-timeout-min-seconds:1800}")
    private long passTimeoutMinSeconds;

    /**
     * A pass that has not written a single segment within this window is force-stopped as
     * "stalled". This reaps an FFmpeg that hangs on a specific input (emitting zero bytes)
     * long before the much larger {@link #passTimeoutMinSeconds}, so the waiting segment
     * request fails fast instead of holding the connection open for the whole segment timeout.
     */
    @Value("${app.ister.transcoder.hls.pass-stall-timeout-seconds:60}")
    private long passStallTimeoutSeconds;

    /** HLS cache directories untouched for this long are removed by the cleanup job. */
    @Value("${app.ister.transcoder.hls.cache-retention-hours:2}")
    private long cacheRetentionHours;

    /**
     * Per-quality-level locks used by {@link #ensurePassStarted}.
     * Key format: "{mediaFileId}_video_{quality}" or "{mediaFileId}_audio_{streamIdx}_{bitrate}".
     */
    private final ConcurrentHashMap<String, Object> generationLocks = new ConcurrentHashMap<>();

    /** Tracks the in-progress background FFmpeg pass per quality level. */
    private final ConcurrentHashMap<String, CompletableFuture<Void>> activeGenerations = new ConcurrentHashMap<>();

    /** Cached keyframes per file path — shared between video and audio passes to avoid redundant ffprobe calls. */
    private final ConcurrentHashMap<String, List<Double>> keyframeCache = new ConcurrentHashMap<>();

    /** Cached total duration per file path — used to derive the pass timeout. */
    private final ConcurrentHashMap<String, Double> durationCache = new ConcurrentHashMap<>();

    /** Cached video timing (grid + where a copy and a re-encode end) per file path. */
    private final ConcurrentHashMap<String, FfprobeService.VideoTiming> videoTimingCache = new ConcurrentHashMap<>();

    /** Cached measured stream ends per file path: one probe answers for every stream of the file. */
    private final ConcurrentHashMap<String, Map<Integer, Double>> streamEndCache = new ConcurrentHashMap<>();

    /** Cached segment grids per file path and stream role. */
    private final ConcurrentHashMap<String, SegmentGrid> gridCache = new ConcurrentHashMap<>();

    /** Bounded thread pool for background FFmpeg passes (one pass per quality level). Initialised in {@link #init()}. */
    ExecutorService transcodeExecutor;

    /**
     * Runs the interactive passes that copy a stream instead of encoding it. They cost next to
     * no CPU, so they are not what {@code max-concurrent-passes} is there to hold back, and the
     * copied video a viewer is waiting for must never queue behind the encodes of renditions a
     * player merely looked at. Their number is bounded by the file slots: a file has a handful
     * of renditions. Initialised in {@link #init()}.
     */
    ExecutorService copyExecutor;

    /** Limits the number of media files being transcoded simultaneously. Initialised in {@link #init()}. */
    Semaphore concurrentFileSlots;

    /** Cached container/stream start times per file path — what decides whether a file can be entered halfway. */
    private final ConcurrentHashMap<String, FfprobeService.SourceTiming> sourceTimingCache = new ConcurrentHashMap<>();
    /** How the colours of a file are to be read, by its path; empty for one that does not say. */
    private final ConcurrentHashMap<String, String> colorTransferCache = new ConcurrentHashMap<>();

    /** Cached first packet of an audio stream, keyed by file path and stream index. */
    private final ConcurrentHashMap<String, Double> firstAudioPacketCache = new ConcurrentHashMap<>();

    /**
     * Start index of every running range pass, per rendition ({@code <cacheDir>/<segmentPrefix>}).
     * A pass that reaches the start of another one stops there instead of encoding it twice.
     * The value is when a viewer last asked for a segment this pass is the nearest one below of —
     * see {@link #touchDemand}.
     */
    private final ConcurrentHashMap<String, java.util.concurrent.ConcurrentSkipListMap<Integer, java.util.concurrent.atomic.AtomicLong>>
            runningRangeStarts = new ConcurrentHashMap<>();

    /** Number of active FFmpeg passes per media file ID. */
    private final ConcurrentHashMap<String, AtomicInteger> activePassesPerFile = new ConcurrentHashMap<>();

    /** Media file IDs that currently hold a semaphore slot. */
    private final Set<String> filesWithAcquiredSlot = ConcurrentHashMap.newKeySet();

    /** Limits the file slots background work may hold. Initialised in {@link #init()}. */
    Semaphore backgroundFileBudget;

    /** Limits the executor threads background passes may hold. Initialised in {@link #init()}. */
    Semaphore backgroundPassBudget;

    /** Media file IDs whose slot was acquired under the background budget (preemptable). */
    private final Set<String> filesWithBackgroundBudget = ConcurrentHashMap.newKeySet();

    /** Media file IDs preempted in favour of interactive work; queued background passes for these skip FFmpeg. */
    private final Set<String> preemptedFiles = ConcurrentHashMap.newKeySet();

    /** Generation keys whose running pass was individually preempted (removed from activeGenerations on failure). */
    private final Set<String> preemptedKeys = ConcurrentHashMap.newKeySet();

    /** Called with the media file ID after each background pass finished successfully; set by {@link HlsService}. */
    private final AtomicReference<Consumer<UUID>> backgroundPassFinishedListener = new AtomicReference<>();

    public void setBackgroundPassFinishedListener(Consumer<UUID> listener) {
        backgroundPassFinishedListener.set(listener);
    }

    /** Called with a playlist that was rewritten after a pass; set by {@link HlsService} to re-upload it. */
    private final AtomicReference<Consumer<Path>> playlistRewrittenListener = new AtomicReference<>();

    public void setPlaylistRewrittenListener(Consumer<Path> listener) {
        playlistRewrittenListener.set(listener);
    }

    /** Bookkeeping for a pass that is currently executing on a pool thread. */
    private static final class RunningPass {
        final String generationKey;
        final String mediaFileId;
        final boolean background;
        /** Whether it holds a thread of the bounded pool; a copy pass for a viewer does not. */
        final boolean pooled;
        final long startedAtMillis;
        private Thread thread;
        /** What the pass delivered so far; written by its own thread, read by the status publisher. */
        private volatile int firstSegment = -1;
        private volatile int lastSegment = -1;
        private volatile int segments;
        /** Set by the pass itself when it stops before the end of the file, and why. */
        private volatile EndOutcome notedOutcome;
        private volatile String notedReason;

        void progress(PassWorkDir work) {
            firstSegment = work.firstPromoted();
            lastSegment = work.highestPromoted();
            segments = work.promotedCount();
        }

        void note(EndOutcome outcome, String reason) {
            notedOutcome = outcome;
            notedReason = reason;
        }

        RunningPass(String generationKey, String mediaFileId, boolean background, boolean pooled, long startedAtMillis) {
            this.generationKey = generationKey;
            this.mediaFileId = mediaFileId;
            this.background = background;
            this.pooled = pooled;
            this.startedAtMillis = startedAtMillis;
        }

        synchronized void setThread(Thread thread) {
            this.thread = thread;
        }

        synchronized boolean isThread(Thread other) {
            return thread == other;
        }

        /** Clears the thread so a preemptor can no longer interrupt it (the pass is finishing). */
        synchronized void clearThread() {
            this.thread = null;
        }

        /** Interrupts the pass thread if it is still running; false when the pass already finished. */
        synchronized boolean interruptIfRunning() {
            if (thread == null) {
                return false;
            }
            thread.interrupt();
            return true;
        }
    }

    /** Passes currently executing on a pool thread, by generation key. */
    private final ConcurrentHashMap<String, RunningPass> runningPasses = new ConcurrentHashMap<>();

    /** The pass the current pool thread is executing; lets the pass loop report into its bookkeeping. */
    private final ThreadLocal<RunningPass> currentPass = new ThreadLocal<>();

    /** How a pass came to its end. */
    public enum EndOutcome {
        /** It wrote what it was asked for: to the end of the file, of its range, or up to a segment that was there. */
        FINISHED,
        /** It was stopped because nobody needed its output any more. */
        STOPPED,
        /** It was interrupted to make room for other work. */
        PREEMPTED,
        /** FFmpeg failed, stalled or ran out of time. */
        FAILED
    }

    /**
     * Immutable view of one running pass, for status publication (see TranscodeActivityPublisher).
     *
     * @param startSegment the segment it was asked to begin at
     * @param lastSegment  the highest segment it delivered so far, -1 before its first
     * @param segments     how many it delivered so far
     */
    public record RunningPassView(String generationKey, String mediaFileId, boolean background,
                                  long startedAtMillis, int startSegment, int lastSegment, int segments) {
    }

    /** A pass that is over; {@code firstSegment}/{@code lastSegment} are -1 when it delivered nothing. */
    public record EndedPassView(String generationKey, String mediaFileId, boolean background, long startedAtMillis,
                                long endedAtMillis, int startSegment, int firstSegment, int lastSegment, int segments,
                                EndOutcome outcome, String reason) {
    }

    /** File slots and pass threads: in use against available, plus the passes waiting for either. */
    public record Capacity(int fileSlots, int fileSlotsInUse, int passThreads, int passesRunning, int passesWaiting) {
    }

    /** How many ended passes are remembered; they are for "what just happened", the log has the rest. */
    static final int ENDED_CAPACITY = 20;

    private final java.util.ArrayDeque<EndedPassView> recentlyEnded = new java.util.ArrayDeque<>();

    /** The passes currently executing, oldest first. */
    public List<RunningPassView> runningPassesSnapshot() {
        return runningPasses.values().stream()
                .map(pass -> new RunningPassView(pass.generationKey, pass.mediaFileId, pass.background,
                        pass.startedAtMillis, startSegmentOf(pass.generationKey), pass.lastSegment, pass.segments))
                .sorted(Comparator.comparingLong(RunningPassView::startedAtMillis))
                .toList();
    }

    /** The passes that ended most recently, newest first. Passes that were dropped before they ran are not in it. */
    public List<EndedPassView> recentlyEndedSnapshot() {
        synchronized (recentlyEnded) {
            return List.copyOf(recentlyEnded);
        }
    }

    public Capacity capacity() {
        int running = runningPasses.size();
        int asked = (int) activeGenerations.values().stream().filter(future -> !future.isDone()).count();
        return new Capacity(maxConcurrentFiles,
                concurrentFileSlots == null ? 0 : Math.max(0, maxConcurrentFiles - concurrentFileSlots.availablePermits()),
                maxConcurrentPasses, pooledPassesRunning(), Math.max(0, asked - running));
    }

    /** The running passes that hold a thread of the bounded pool. */
    private int pooledPassesRunning() {
        return (int) runningPasses.values().stream().filter(pass -> pass.pooled).count();
    }

    /**
     * Whether the pass copies its stream: the video as it is (in MPEG-TS or fragmented MP4) or
     * an audio track as it is (likewise). The rare audio track MPEG-TS cannot carry is encoded to AAC
     * under the same name, which is light work as well.
     */
    static boolean copiesItsStream(String generationKey) {
        int sep = generationKey.indexOf('_');
        if (sep < 0) return false;
        String rendition = renditionOf(generationKey.substring(sep + 1));
        return rendition.equals(VIDEO_RENDITION + VideoQuality.COPY.getLabel())
                || rendition.equals(VIDEO_RENDITION + HlsPlaylistBuilder.FMP4_LABEL)
                || (rendition.startsWith(AUDIO_RENDITION) && (rendition.endsWith("_" + AudioQuality.COPY.getLabel())
                        || rendition.endsWith("_" + AudioQuality.COPY_FMP4.getLabel())));
    }

    /** {@code <rendition>@<startSegment>} to the start segment; a pass without one begins at zero. */
    static int startSegmentOf(String passKey) {
        int at = passKey.indexOf(RANGE_SEPARATOR);
        if (at < 0) return 0;
        try {
            return Integer.parseInt(passKey.substring(at + 1));
        } catch (NumberFormatException _) {
            return 0;
        }
    }

    private void rememberEnded(RunningPass pass, EndOutcome outcome, String reason) {
        EndedPassView ended = new EndedPassView(pass.generationKey, pass.mediaFileId, pass.background,
                pass.startedAtMillis, System.currentTimeMillis(), startSegmentOf(pass.generationKey),
                pass.firstSegment, pass.lastSegment, pass.segments, outcome, reason);
        synchronized (recentlyEnded) {
            recentlyEnded.addFirst(ended);
            while (recentlyEnded.size() > ENDED_CAPACITY) {
                recentlyEnded.removeLast();
            }
        }
    }

    @PostConstruct
    void init() {
        concurrentFileSlots = new Semaphore(maxConcurrentFiles);
        transcodeExecutor = Executors.newFixedThreadPool(maxConcurrentPasses);
        copyExecutor = Executors.newCachedThreadPool(Thread.ofPlatform().daemon().name("hls-copy-", 0).factory());
        backgroundFileBudget = new Semaphore(Math.min(maxBackgroundFiles, maxConcurrentFiles));
        backgroundPassBudget = new Semaphore(Math.min(maxBackgroundPasses, maxConcurrentPasses));
        discardLeftoverWorkDirs();
    }

    /** Nothing is running at startup, so every work dir in the tmp root belongs to a pass that died with the last process. */
    private void discardLeftoverWorkDirs() {
        if (tmpDir == null) return;
        try (var dirs = Files.list(Paths.get(tmpDir))) {
            dirs.filter(Files::isDirectory).forEach(PassWorkDir::discardLeftovers);
        } catch (IOException _) {
            // no tmp root yet
        }
    }

    /** FFmpeg builder for a pass: background passes use the nice-wrapper when available. */
    com.github.kokorin.jaffree.ffmpeg.FFmpeg ffmpegFor(boolean background) {
        Path wrapperDir = backgroundFfmpeg.wrapperDir();
        if (background && wrapperDir != null) {
            return com.github.kokorin.jaffree.ffmpeg.FFmpeg.atPath(wrapperDir);
        }
        return jaffree.getFFMPEG();
    }

    // ========== Hardware acceleration ==========

    private UrlInput buildInput(String path) {
        return buildInput(path, HardwareAccel.fromString(hwaccelProperty).inputArgs(hwaccelDevice));
    }

    /** The input of a pass whose filters work on frames in system memory. */
    private UrlInput buildSoftwareInput(String path) {
        return buildInput(path, HardwareAccel.fromString(hwaccelProperty).softwareInputArgs(hwaccelDevice));
    }

    private static UrlInput buildInput(String path, String[] args) {
        UrlInput input = MediaFileInputResolver.ffmpegInput(path);
        for (int i = 0; i + 1 < args.length; i += 2) {
            input.addArguments(args[i], args[i + 1]);
        }
        return input;
    }

    // ========== Pass management ==========

    /**
     * Ensures a background FFmpeg pass is running for the given generation key.
     * Idempotent: if a pass is already in progress, this is a no-op.
     * If the previous pass failed or completed but the cache was cleared, a new pass is started.
     * <p>
     * The first pass for a media file acquires a slot from {@link #concurrentFileSlots}.
     * Subsequent passes for the same file reuse the same slot. The slot is released when
     * all passes for that file have completed.
     * <p>
     * Slot acquisition happens inside the executor thread, so HTTP handler threads are
     * never blocked. The segment request will time out if a slot is not available in time.
     */
    public boolean isPassActive(String key) {
        CompletableFuture<Void> cf = activeGenerations.get(key);
        return cf != null && !cf.isDone();
    }

    public CompletableFuture<Void> getActiveFuture(String key) {
        return activeGenerations.get(key);
    }

    public boolean hasCompletedPass(String key) {
        CompletableFuture<Void> cf = activeGenerations.get(key);
        return cf != null && cf.isDone() && !cf.isCompletedExceptionally() && !forgetIfWipedFromDisk(key, cf);
    }

    /**
     * A pass that completed normally always left its done marker behind (it is written before the
     * future completes). A missing marker means the cache dir was wiped underneath the in-memory
     * record — by a re-analysis in disk ({@code HandleAnalyzeDataDisk.deleteHlsCache}), which cannot
     * reach this bookkeeping. The record is forgotten so the next request starts a fresh pass,
     * instead of answering "segment not produced" for every segment until the next restart.
     *
     * @return true when the record was stale (and is now removed)
     */
    private boolean forgetIfWipedFromDisk(String key, CompletableFuture<Void> cf) {
        String segmentPrefix = segmentPrefixOf(key);
        if (segmentPrefix == null) return false; // not a pass key: nothing on disk to judge by
        Path cacheDir = Path.of(tmpDir, key.substring(0, key.indexOf('_')));
        if (hasDoneMarker(cacheDir, segmentPrefix)) return false;
        if (activeGenerations.remove(key, cf)) {
            log.info("Pass {} completed but its output was removed from disk; it will be restarted", key);
        }
        return true;
    }

    /** {@code <mediaFileId>_video_<label>} / {@code <mediaFileId>_audio_<idx>_<label>} → its segment prefix, else null. */
    static String segmentPrefixOf(String generationKey) {
        int sep = generationKey.indexOf('_');
        if (sep < 0) return null;
        String rest = renditionOf(generationKey.substring(sep + 1));
        return rest.startsWith(VIDEO_RENDITION) || rest.startsWith(AUDIO_RENDITION) ? "seg_" + rest + "_" : null;
    }

    /** A pass key without its {@code @<startSegment>} suffix: the rendition it works on. */
    public static String renditionOf(String passKey) {
        int at = passKey.indexOf(RANGE_SEPARATOR);
        return at < 0 ? passKey : passKey.substring(0, at);
    }

    /** The key of a pass over {@code rendition} that starts at {@code startSegment}. */
    public static String passKeyFor(String rendition, int startSegment) {
        return startSegment <= 0 ? rendition : rendition + RANGE_SEPARATOR + startSegment;
    }

    /**
     * A pass that ended without completing its rendition — it reached a segment that was already
     * there, or the end of what it was asked for — leaves no record: the next request for a
     * missing segment of the rendition must be able to start a pass.
     */
    private void forgetUnlessRenditionDone(String key, CompletableFuture<Void> future) {
        String segmentPrefix = segmentPrefixOf(key);
        if (segmentPrefix == null) return;
        Path cacheDir = Path.of(tmpDir, key.substring(0, key.indexOf('_')));
        if (!hasDoneMarker(cacheDir, segmentPrefix)) {
            activeGenerations.remove(key, future);
        }
    }

    /** Lets a later request start this pass again; used when its outcome is no longer worth remembering. */
    public void forgetPass(String key) {
        CompletableFuture<Void> cf = activeGenerations.get(key);
        if (cf != null && cf.isDone()) {
            activeGenerations.remove(key, cf);
        }
    }

    public boolean hasFailedPass(String key) {
        CompletableFuture<Void> cf = activeGenerations.get(key);
        return cf != null && cf.isCompletedExceptionally();
    }

    /**
     * True while at least one FFmpeg pass for this file is still encoding (not yet done). Used by
     * the tmp-cleanup sweep to avoid deleting a transcode working directory that is in active use.
     */
    public boolean hasActivePassForFile(UUID mediaFileId) {
        String prefix = mediaFileId.toString() + "_";
        return activeGenerations.entrySet().stream()
                .filter(e -> e.getKey().startsWith(prefix))
                .anyMatch(e -> !e.getValue().isDone());
    }

    public boolean hasAnyActiveOrCompletedPassForFile(UUID mediaFileId) {
        String prefix = mediaFileId.toString() + "_";
        return activeGenerations.entrySet().stream()
                .filter(e -> e.getKey().startsWith(prefix))
                .anyMatch(e -> {
                    CompletableFuture<Void> cf = e.getValue();
                    return !cf.isDone() || (cf.isDone() && !cf.isCompletedExceptionally());
                });
    }

    public void ensurePassStarted(String generationKey, Runnable passStarter) {
        ensurePassStarted(generationKey, passStarter, false);
    }

    /**
     * @param background pre-transcode/prefetch work: only runs on spare capacity (never blocks
     *                   waiting for a slot) and may be preempted when interactive work needs
     *                   its slot or thread.
     */
    public void ensurePassStarted(String generationKey, Runnable passStarter, boolean background) {
        String mediaFileId = generationKey.split("_", 2)[0];
        Object lock = generationLocks.computeIfAbsent(generationKey, k -> new Object());
        synchronized (lock) {
            CompletableFuture<Void> existing = activeGenerations.get(generationKey);
            if (existing != null && !existing.isDone()) {
                return; // pass already running
            }
            if (existing != null && existing.isCompletedExceptionally()) {
                if (background) {
                    // Don't burn background budget retrying an input that already failed;
                    // an interactive request may still force a restart below.
                    log.debug("Skipping background restart of previously failed pass {}", generationKey);
                    return;
                }
                log.warn("Previous FFmpeg pass for {} failed, restarting", generationKey);
            }
            // An interactive request for a file whose slot was acquired as background promotes
            // the file: it keeps its slot but is no longer preemptable, and the budget frees up.
            if (!background && filesWithBackgroundBudget.remove(mediaFileId)) {
                preemptedFiles.remove(mediaFileId);
                backgroundFileBudget.release();
            }
            boolean isFirstPassForFile = activePassesPerFile
                    .computeIfAbsent(mediaFileId, k -> new AtomicInteger(0))
                    .getAndIncrement() == 0;
            CompletableFuture<Void> future = new CompletableFuture<>();
            activeGenerations.put(generationKey, future);
            if (background) {
                // Slot acquisition is non-blocking for background work, so it happens inline:
                // by the time a sibling pass of the same file is registered, the file either
                // holds its slot or this pass (and its counter increment) is already gone.
                if (isFirstPassForFile && !tryAcquireBackgroundSlot(mediaFileId)) {
                    dropBackgroundPass(generationKey, mediaFileId, future, "no background file slot available");
                    return;
                }
                submitPass(generationKey, mediaFileId, true, passStarter, future);
            } else {
                // The file slot is acquired on a virtual thread, NOT inside the pass pool: if
                // slot-waiters occupied pool threads, a full pool of waiting first-passes would
                // starve the queued passes of the slot-holding files (deadlock until timeout).
                Thread.startVirtualThread(() -> runPassWithSlot(generationKey, mediaFileId, isFirstPassForFile, passStarter, future));
            }
        }
    }

    private void runPassWithSlot(String generationKey, String mediaFileId, boolean isFirstPassForFile,
                                 Runnable passStarter, CompletableFuture<Void> future) {
        try {
            if (isFirstPassForFile) {
                acquireTranscodeSlotPreempting(mediaFileId);
            }
        } catch (RuntimeException e) {
            future.completeExceptionally(e);
            return;
        }
        if (!copiesItsStream(generationKey)) {
            preemptBackgroundPassForThreadIfNeeded();
        }
        submitPass(generationKey, mediaFileId, false, passStarter, future);
    }

    private void submitPass(String generationKey, String mediaFileId, boolean background,
                            Runnable passStarter, CompletableFuture<Void> future) {
        // Background copies stay in the bounded pool: they are held back by its budget.
        boolean pooled = background || !copiesItsStream(generationKey);
        try {
            (pooled ? transcodeExecutor : copyExecutor)
                    .submit(() -> runPass(generationKey, mediaFileId, background, pooled, passStarter, future));
        } catch (RuntimeException e) { // executor shut down
            releaseTranscodeSlotIfDone(mediaFileId);
            future.completeExceptionally(e);
        }
    }

    /** Why a pass failed, in words for whoever looks at what ended. */
    private String failureOf(String generationKey, Exception failure) {
        if (failure instanceof PassTimingException) {
            // The file switched to from-zero passes; the retry must not find a failure here.
            activeGenerations.remove(generationKey);
        }
        return failure.getMessage() == null ? failure.toString() : failure.getMessage();
    }

    private void runPass(String generationKey, String mediaFileId, boolean background, boolean pooled,
                         Runnable passStarter, CompletableFuture<Void> future) {
        if (background && preemptedFiles.contains(mediaFileId)) {
            // Queued pass of a file that was preempted while this task waited for a thread:
            // don't start FFmpeg, just drain the bookkeeping so the slot frees up quickly.
            dropBackgroundPass(generationKey, mediaFileId, future, "file was preempted by interactive work");
            return;
        }
        if (background && !backgroundPassBudget.tryAcquire()) {
            dropBackgroundPass(generationKey, mediaFileId, future, "background pass budget exhausted");
            return;
        }
        RunningPass runningPass = new RunningPass(generationKey, mediaFileId, background, pooled, System.currentTimeMillis());
        runningPass.setThread(Thread.currentThread());
        runningPasses.put(generationKey, runningPass);
        currentPass.set(runningPass);
        EndOutcome outcome = EndOutcome.FINISHED;
        String reason = null;
        try {
            passStarter.run();
            forgetUnlessRenditionDone(generationKey, future);
            future.complete(null);
            if (runningPass.notedOutcome != null) {
                outcome = runningPass.notedOutcome;
                reason = runningPass.notedReason;
            }
        } catch (Exception t) {
            if (preemptedKeys.remove(generationKey)) {
                // Preempted, not failed: forget the pass so a later event can restart it.
                activeGenerations.remove(generationKey);
                log.info("Pass {} preempted", generationKey);
                outcome = EndOutcome.PREEMPTED;
                reason = "interrupted to make room for other work on this file or for interactive playback";
            } else {
                outcome = EndOutcome.FAILED;
                reason = failureOf(generationKey, t);
            }
            future.completeExceptionally(t);
        } finally {
            currentPass.remove();
            rememberEnded(runningPass, outcome, reason);
            runningPass.clearThread();
            Thread.interrupted(); // clear a leaked preemption interrupt before the pool thread is reused
            runningPasses.remove(generationKey);
            if (background) {
                backgroundPassBudget.release();
                notifyBackgroundPassFinished(mediaFileId, future);
            }
            releaseTranscodeSlotIfDone(mediaFileId);
        }
    }

    /**
     * Lets a finished background pass hand its freed budget to the next pass of the same file.
     * Without it, the passes that found no budget when the file was first requested stay dropped
     * until the next pre-transcode cycle, so a file with many streams needs as many cycles as it
     * has passes to finish. Fired before the file's active-pass counter drops to zero, so the
     * follow-up pass inherits the file slot rather than racing another file for it.
     */
    private void notifyBackgroundPassFinished(String mediaFileId, CompletableFuture<Void> future) {
        Consumer<UUID> listener = backgroundPassFinishedListener.get();
        if (listener == null || future.isCompletedExceptionally() || preemptedFiles.contains(mediaFileId)) {
            return;
        }
        try {
            listener.accept(UUID.fromString(mediaFileId));
        } catch (RuntimeException e) {
            log.warn("Failed to start a follow-up background pass for {}", mediaFileId, e);
        }
    }

    /**
     * Drops a background pass that cannot (or should no longer) run. The generation key is
     * removed so a later scheduler/prefetch event simply retries; nothing is queued.
     */
    private void dropBackgroundPass(String generationKey, String mediaFileId, CompletableFuture<Void> future, String reason) {
        log.info("Dropping background pass {}: {}", generationKey, reason);
        activeGenerations.remove(generationKey);
        future.completeExceptionally(new IllegalStateException("Background pass dropped: " + reason));
        releaseTranscodeSlotIfDone(mediaFileId);
    }

    private boolean tryAcquireBackgroundSlot(String mediaFileId) {
        if (!backgroundFileBudget.tryAcquire()) {
            return false;
        }
        if (!concurrentFileSlots.tryAcquire()) {
            backgroundFileBudget.release();
            return false;
        }
        filesWithBackgroundBudget.add(mediaFileId);
        filesWithAcquiredSlot.add(mediaFileId);
        log.debug("Acquired background transcode slot: {}", mediaFileId);
        return true;
    }

    /**
     * Interactive slot acquisition: when no slot is free, the youngest background file is
     * preempted (its running passes are interrupted, which releases its slot) before falling
     * back to the normal blocking acquire.
     */
    private void acquireTranscodeSlotPreempting(String mediaFileId) {
        if (concurrentFileSlots.tryAcquire()) {
            filesWithAcquiredSlot.add(mediaFileId);
            log.debug("Acquired transcode slot: {}", mediaFileId);
            return;
        }
        preemptYoungestBackgroundFile();
        acquireTranscodeSlot(mediaFileId);
    }

    private void preemptYoungestBackgroundFile() {
        runningPasses.values().stream()
                .filter(pass -> pass.background && filesWithBackgroundBudget.contains(pass.mediaFileId))
                .max(Comparator.comparingLong(pass -> pass.startedAtMillis))
                .ifPresent(youngest -> {
                    log.info("Preempting background transcode of {} for interactive playback", youngest.mediaFileId);
                    preemptedFiles.add(youngest.mediaFileId);
                    runningPasses.values().stream()
                            .filter(pass -> pass.mediaFileId.equals(youngest.mediaFileId))
                            .forEach(this::preemptPass);
                });
    }

    /**
     * When the pass pool is saturated and a background pass is running, interrupt the youngest
     * background pass so the interactive pass that is about to be submitted gets its thread.
     */
    private void preemptBackgroundPassForThreadIfNeeded() {
        if (pooledPassesRunning() < maxConcurrentPasses) {
            return;
        }
        runningPasses.values().stream()
                .filter(pass -> pass.background)
                .max(Comparator.comparingLong(pass -> pass.startedAtMillis))
                .ifPresent(this::preemptPass);
    }

    private void preemptPass(RunningPass pass) {
        // Key is marked before the interrupt so the pass's failure handler always sees it;
        // when the pass turns out to have finished already, the mark is rolled back.
        preemptedKeys.add(pass.generationKey);
        if (!pass.interruptIfRunning()) {
            preemptedKeys.remove(pass.generationKey);
        }
    }

    private void acquireTranscodeSlot(String mediaFileId) {
        try {
            log.debug("Waiting for transcode slot: {} (available: {})", mediaFileId, concurrentFileSlots.availablePermits());
            concurrentFileSlots.acquire();
            filesWithAcquiredSlot.add(mediaFileId);
            log.debug("Acquired transcode slot: {}", mediaFileId);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            AtomicInteger counter = activePassesPerFile.get(mediaFileId);
            if (counter != null) counter.decrementAndGet();
            throw new IllegalStateException("Interrupted waiting for transcode slot", e);
        }
    }

    private void releaseTranscodeSlotIfDone(String mediaFileId) {
        AtomicInteger counter = activePassesPerFile.get(mediaFileId);
        if (counter != null && counter.decrementAndGet() == 0) {
            if (filesWithAcquiredSlot.remove(mediaFileId)) {
                concurrentFileSlots.release();
                log.debug("Released transcode slot: {}", mediaFileId);
            }
            if (filesWithBackgroundBudget.remove(mediaFileId)) {
                backgroundFileBudget.release();
            }
            preemptedFiles.remove(mediaFileId);
            activePassesPerFile.remove(mediaFileId);
        }
    }

    /** Which stretch of a rendition a pass is asked to produce: segments {@code [start, endExclusive)}. */
    public record PassRange(int start, int endExclusive) {
        public static PassRange whole() {
            return new PassRange(0, Integer.MAX_VALUE);
        }

        /** From the nullable fields of a pass request; absent means "from the start" / "to the end". */
        public static PassRange of(Integer start, Integer endExclusive) {
            return new PassRange(start == null ? 0 : Math.max(0, start),
                    endExclusive == null ? Integer.MAX_VALUE : endExclusive);
        }
    }

    /** A pass that started halfway did not land where {@link SeekRecipe} said it would. */
    static final class PassTimingException extends IllegalStateException {
        PassTimingException(String message) {
            super(message);
        }
    }

    /**
     * Starts a video-only FFmpeg pass for the given quality.
     * Uses {@code -f segment -segment_times} so the encoder runs continuously,
     * eliminating the per-segment PTS reset that causes A/V drift.
     */
    public void startVideoPass(String inputPath, Path cacheDir, VideoQuality quality) {
        startVideoPass(inputPath, cacheDir, quality, false);
    }

    public void startVideoPass(String inputPath, Path cacheDir, VideoQuality quality, boolean background) {
        startVideoPass(inputPath, cacheDir, quality, background, PassRange.whole());
    }

    /**
     * @param range the segments wanted. A file that cannot be entered halfway (see
     *              {@link #isSeekable}) is always produced from its first segment.
     */
    public void startVideoPass(String inputPath, Path cacheDir, VideoQuality quality, boolean background,
                               PassRange range) {
        startVideoPass(inputPath, cacheDir, quality, null, null, background, range);
    }

    /**
     * What a burned-in pass draws into the picture.
     *
     * @param source      the subtitle
     * @param externalSrt the readable SRT of an external subtitle on this node; null for an
     *                    embedded stream
     */
    public record BurnInRequest(BurnIn.Source source, String externalSrt) {
    }

    /**
     * Starts a re-encoding pass that draws a subtitle into the picture
     * ({@code seg_video_720p-burn-<streamId>_NNNNN.ts}), see {@link BurnIn}. It follows the grid
     * and the timeline of the ordinary re-encoded rendition, so it plays beside the same audio.
     */
    public void startBurnInVideoPass(String inputPath, Path cacheDir, VideoQuality quality, BurnInRequest burnIn,
                                     boolean background, PassRange range) {
        if (quality == VideoQuality.COPY) {
            throw new IllegalArgumentException("A copied video cannot carry burned-in subtitles");
        }
        startVideoPass(inputPath, cacheDir, quality, null, burnIn, background, range);
    }

    /**
     * Starts a pass that copies the video into fragmented MP4 ({@code seg_video_fmp4_NNNNN.m4s}).
     * It follows the very grid and timeline of the MPEG-TS copy, the 1.4 seconds the MPEG-TS
     * muxer adds included, so that it plays beside the audio renditions, which stay MPEG-TS.
     *
     * @param tag the sample entry of the video, see {@link HlsCodecs#fmp4Tag}
     */
    public void startFmp4VideoPass(String inputPath, Path cacheDir, String tag, boolean background, PassRange range) {
        startVideoPass(inputPath, cacheDir, VideoQuality.COPY, tag, null, background, range);
    }

    /**
     * The options of the MP4 muxer inside the segment muxer. Every segment is one fragment that
     * says where on the timeline it lies ({@code frag_discont}: without it each file starts at
     * zero again), no edit list moves the pictures (it would shift every segment after the first
     * by the reorder delay), and {@code strict=unofficial} lets the Dolby Vision configuration
     * through.
     */
    private static final String FMP4_OPTIONS =
            "movflags=+frag_keyframe+empty_moov+default_base_moof+frag_discont:use_editlist=0:strict=unofficial";
    /**
     * As {@link #FMP4_OPTIONS}, for Dolby Digital Plus: the MP4 muxer cannot describe it in the
     * header before it has seen a packet, so the header waits for the first one.
     */
    private static final String FMP4_AUDIO_OPTIONS = FMP4_OPTIONS.replace("movflags=", "movflags=+delay_moov");
    private static final String FORMAT_MP4 = "mp4";

    @SuppressWarnings("java:S107") // one pass, described once
    private void startVideoPass(String inputPath, Path cacheDir, VideoQuality quality, String fmp4Tag,
                                BurnInRequest burnIn, boolean background, PassRange range) {
        createCacheDir(cacheDir);
        boolean copy = quality == VideoQuality.COPY;
        boolean fmp4 = fmp4Tag != null;
        SegmentGrid grid = gridFor(inputPath, copy ? StreamRole.videoCopy() : StreamRole.videoEncode());
        String label = videoLabel(quality, fmp4, burnIn);
        String segmentPrefix = SEG_VIDEO_PREFIX + label + "_";
        boolean seekable = isSeekable(inputPath, cacheDir);
        if (fmp4 && !seekable) {
            // The timeline of such a file is whatever FFmpeg makes of it in a pass from zero;
            // only MPEG-TS, written by that same pass as the sound, is sure to match it.
            throw new IllegalStateException("No fragmented MP4 for a file that cannot be entered halfway: " + inputPath);
        }
        int start = passStart(cacheDir, segmentPrefix, grid, range, seekable);
        if (start < 0) {
            finishRendition(cacheDir, segmentPrefix, false, -1);
            return;
        }
        SeekRecipe recipe = seekable
                ? SeekRecipe.video(grid, start, copy, getSourceTiming(inputPath).videoStart())
                : null;
        PassWorkDir work = openWorkDir(cacheDir, segmentPrefix, recipe, start, range);

        log.debug("Starting video pass: quality={} segments={} from={} hwaccel={}",
                label, grid.segmentCount(), start, hwaccelProperty);

        HardwareAccel hw = HardwareAccel.fromString(hwaccelProperty);

        var output = UrlOutput.toUrl(work.outputPattern().toString())
                .setFormat(FORMAT_SEGMENT)
                .addArguments(ARG_SEGMENT_FORMAT, fmp4 ? FORMAT_MP4 : FORMAT_MPEGTS);
        if (burnIn == null) {
            output.addArguments("-map", FIRST_VIDEO).addArgument("-an");
            addVideoCodec(output, quality, hw, copy ? null : scaleFilter(hw, quality, inputPath));
        } else {
            log.info("Burning subtitle stream {} into {} of {}: a full encode for this one subtitle",
                    burnIn.source().streamId(), quality.getLabel(), inputPath);
            addBurnInVideo(output, quality, hw, burnIn, inputPath, cacheDir, recipe);
        }
        if (fmp4) {
            output.addArguments("-tag:v", fmp4Head(inputPath, fmp4Tag).tag());
        }

        UrlInput input = burnIn == null ? buildInput(inputPath) : buildSoftwareInput(inputPath);
        // By default the mpegts muxer writes video PES packets with length 0
        // (unbounded); the final PES of every segment then has no terminator, and a
        // client reading segments back to back flags it as a corrupt packet on each
        // boundary — a decode hiccup every few seconds. Explicit PES lengths let the
        // demuxer see the packet end cleanly. (Packets over 64k fall back to
        // unbounded, but boundary-final packets are small delta frames in practice.)
        if (fmp4) {
            applyRecipe(input, output, recipe, FMP4_OPTIONS, SeekRecipe.MPEGTS_OFFSET);
        } else if (recipe != null) {
            applyRecipe(input, output, recipe, VIDEO_PES_LENGTH_OPTION);
        } else {
            output.addArguments(ARG_SEGMENT_FORMAT_OPTIONS, VIDEO_PES_LENGTH_OPTION);
            addGridCuts(output, grid, !copy);
        }

        runSegmentPass(ffmpegFor(background)
                        .addInput(input)
                        .addOutput(output)
                        .setOverwriteOutput(true)
                        .setLogLevel(LogLevel.ERROR),
                inputPath, "video pass " + label + (start > 0 ? " from segment " + start : ""),
                cacheDir, segmentPrefix, work, recipe, start, background);
    }

    private String scaleFilter(HardwareAccel hw, VideoQuality quality, String inputPath) {
        String toneMap = toneMapOf(inputPath);
        return toneMap == null ? hw.scaleFilter(quality.getScale())
                : hw.toneMappedScaleFilter(quality.getScale(), toneMap);
    }

    /**
     * What brings the colours of this file back to those of an ordinary screen; null for a file
     * that is not HDR, and on a server whose FFmpeg cannot do it.
     */
    private String toneMapOf(String inputPath) {
        String transfer = colorTransferCache.computeIfAbsent(inputPath, path -> {
            String told = ffprobeService.getColorTransfer(path);
            return told == null ? "" : told;
        });
        String filter = ToneMap.filterFor(transfer);
        if (filter == null) return null;
        for (String needed : ToneMap.NEEDED_FILTERS) {
            if (!jaffree.hasFilter(needed)) {
                log.warn("This FFmpeg has no {} filter: the HDR colours of {} will look washed out", needed, inputPath);
                return null;
            }
        }
        return filter;
    }

    private static String videoLabel(VideoQuality quality, boolean fmp4, BurnInRequest burnIn) {
        if (burnIn != null) {
            return BurnIn.label(quality, burnIn.source().streamId());
        }
        return fmp4 ? HlsPlaylistBuilder.FMP4_LABEL : quality.getLabel();
    }

    /**
     * The video of a burned-in pass. The subtitle is drawn on the picture as it is in the file
     * and scaled down with it, on frames in system memory whatever the hardware backend is.
     * Text goes through libass in the plain filter chain; pictures are a second input of the
     * graph, taken from the source the pass reads anyway.
     */
    @SuppressWarnings("java:S107") // one pass, described once
    private void addBurnInVideo(UrlOutput output, VideoQuality quality, HardwareAccel hw, BurnInRequest burnIn,
                                String inputPath, Path cacheDir, SeekRecipe recipe) {
        String toneMap = toneMapOf(inputPath);
        String scale = toneMap == null ? hw.softwareScaleFilter(quality.getScale())
                : hw.toneMappedSoftwareScaleFilter(quality.getScale(), toneMap);
        if (burnIn.source().bitmap()) {
            output.addArguments("-filter_complex", BurnIn.bitmapFilterGraph(burnIn.source(), scale))
                    .addArguments("-map", "[v]")
                    .addArgument("-an");
            addVideoCodec(output, quality, hw, null);
            return;
        }
        Path subtitleFile;
        try {
            subtitleFile = BurnIn.prepareTextFile(jaffree, inputPath, cacheDir, burnIn.source(), burnIn.externalSrt());
        } catch (IOException e) {
            throw new IllegalStateException("Could not prepare subtitle " + burnIn.source().streamId()
                    + " of " + inputPath + " for burning in", e);
        }
        double seekTo = recipe != null && recipe.seeks() ? recipe.seekTo() : Double.NaN;
        output.addArguments("-map", FIRST_VIDEO).addArgument("-an");
        addVideoCodec(output, quality, hw, BurnIn.textFilter(subtitleFile, seekTo) + "," + scale);
    }

    /** @param videoFilter the {@code -vf} chain, or null when the pass brings a filter graph of its own */
    private static void addVideoCodec(UrlOutput output, VideoQuality quality, HardwareAccel hw, String videoFilter) {
        if (quality == VideoQuality.COPY) {
            output.addArguments("-c:v", "copy");
            return;
        }
        String codec = hw.encoder() != null ? hw.encoder() : quality.getCodec();
        String preset = hw.preset();
        output.addArguments("-c:v", codec);
        if (videoFilter != null) {
            output.addArguments("-vf", videoFilter);
        }
        output.addArguments("-b:v", quality.getBitrate())
                .addArguments("-maxrate", quality.getMaxRate())
                .addArguments("-bufsize", quality.getMaxRate());
        if (preset != null) {
            output.addArguments("-preset", preset);
        }
    }

    private static void addAudioCodec(UrlOutput output, AudioQuality audioQuality, boolean copySource) {
        if (copySource) {
            output.addArguments("-c:a", "copy");
            return;
        }
        if (audioQuality == AudioQuality.AC3) {
            // No -ac: FFmpeg keeps the channels of the source, and brings what AC-3 has no
            // layout for (7.1) down to 5.1.
            output.addArguments("-c:a", AC3_CODEC)
                    .addArguments("-af", AUDIO_TIMESTAMP_FILTER)
                    .addArguments("-ar", AUDIO_SAMPLE_RATE)
                    .addArguments("-b:a", audioQuality.getBitrate());
            return;
        }
        // COPY has no bitrate of its own; its AAC fallback mirrors the 192k quality.
        String bitrate = audioQuality.getBitrate() != null ? audioQuality.getBitrate() : "192k";
        output.addArguments("-c:a", AAC_CODEC)
                .addArguments("-af", AUDIO_TIMESTAMP_FILTER)
                .addArguments("-ar", AUDIO_SAMPLE_RATE)
                .addArguments("-b:a", bitrate)
                .addArguments("-ac", "2");
    }

    /**
     * The cut points of a pass from zero (a range pass gets its own from {@link SeekRecipe}).
     * No -segment_time fallback: a grid with a single start means one segment for the whole
     * stream, and cutting it into ten-second pieces the playlist does not mention is exactly
     * the mismatch this grid exists to prevent. Files without keyframes get a synthetic grid
     * from SegmentGrid instead.
     *
     * @param forceKeyFrames makes the encoder align its frames with the cut points; meaningless
     *                       (and rejected) when the stream is copied
     */
    private void addGridCuts(UrlOutput output, SegmentGrid grid, boolean forceKeyFrames) {
        String segmentTimes = buildSegmentTimes(grid);
        if (segmentTimes.isEmpty()) {
            return;
        }
        if (forceKeyFrames) {
            output.addArguments(ARG_FORCE_KEY_FRAMES, segmentTimes);
        }
        output.addArguments(ARG_SEGMENT_TIMES, segmentTimes);
        output.addArguments(ARG_SEGMENT_TIME_DELTA, "0.05");
    }

    /**
     * Starts an audio-only FFmpeg pass for the given stream index and quality.
     * The encoder runs continuously across all segments, so PTS is never reset.
     * <p>
     * When the source stream is already AAC (the codec the transcode qualities target) and
     * therefore MPEG-TS-native, the audio is stream-copied instead of re-encoded. This both
     * saves CPU and avoids re-encoding an audio track through the AAC encoder — a path that
     * can hang indefinitely on some inputs (e.g. an audio file carrying an embedded cover-art
     * picture), whereas the copy path handles the same source without issue.
     */
    public void startAudioPass(String inputPath, Path cacheDir, int streamIdx, AudioQuality audioQuality,
                               String sourceCodecName) {
        startAudioPass(inputPath, cacheDir, streamIdx, audioQuality, sourceCodecName, false);
    }

    public void startAudioPass(String inputPath, Path cacheDir, int streamIdx, AudioQuality audioQuality,
                               String sourceCodecName, boolean background) {
        startAudioPass(inputPath, cacheDir, streamIdx, audioQuality, sourceCodecName, background, PassRange.whole());
    }

    public void startAudioPass(String inputPath, Path cacheDir, int streamIdx, AudioQuality audioQuality,
                               String sourceCodecName, boolean background, PassRange range) {
        createCacheDir(cacheDir);
        SegmentGrid grid = gridFor(inputPath, StreamRole.audio(streamIdx));
        String segmentPrefix = String.format("seg_audio_%d_%s_", streamIdx, audioQuality.getLabel());

        // COPY keeps any MPEG-TS-native codec (DTS, TrueHD, AC-3, MP3, AAC, …) untouched and only
        // falls back to AAC for codecs MPEG-TS cannot carry (FLAC, ALAC). The transcode
        // qualities target one codec, so there a copy is only possible when the source already is it.
        boolean copySource = switch (audioQuality) {
            case COPY -> MPEGTS_NATIVE_AUDIO_CODECS.contains(sourceCodecName.toLowerCase(Locale.ROOT));
            case COPY_FMP4 -> true;
            case AC3 -> AC3_CODEC.equalsIgnoreCase(sourceCodecName);
            case Q192K, Q64K -> AAC_CODEC.equalsIgnoreCase(sourceCodecName);
        };
        boolean fmp4 = audioQuality == AudioQuality.COPY_FMP4;

        boolean seekable = isSeekable(inputPath, cacheDir);
        if (fmp4 && !seekable) {
            // As for the video: the timeline of such a file is only sure to match in MPEG-TS.
            throw new IllegalStateException("No fragmented MP4 for a file that cannot be entered halfway: " + inputPath);
        }
        // "video" keeps audio on the timeline range passes share, but always starts it at zero.
        PassRange audioRange = audioMayStartHalfway() ? range : PassRange.whole();
        int start = passStart(cacheDir, segmentPrefix, grid, audioRange, seekable);
        SeekRecipe recipe = start < 0 || !seekable ? null
                : audioRecipe(inputPath, streamIdx, grid, start, audioQuality, copySource);
        if (start < 0 || (seekable && recipe == null)) {
            // Nothing left to write: everything asked for exists, or the track ends before
            // segment `start` — which a pass from zero would have found out by ending there.
            finishRendition(cacheDir, segmentPrefix, false, start > 0 ? start - 1 : -1);
            return;
        }
        PassWorkDir work = openWorkDir(cacheDir, segmentPrefix, recipe, start, audioRange);

        log.debug("Starting audio pass: streamIdx={} quality={} sourceCodec={} copy={} from={}",
                streamIdx, audioQuality.getLabel(), sourceCodecName, copySource, start);

        // -vn guarantees an attached cover-art picture can never pull FFmpeg into a video
        // encode/mux path; only the explicitly mapped audio stream is written.
        var output = UrlOutput.toUrl(work.outputPattern().toString())
                .setFormat(FORMAT_SEGMENT)
                .addArguments(ARG_SEGMENT_FORMAT, fmp4 ? FORMAT_MP4 : FORMAT_MPEGTS)
                .addArguments("-map", "0:" + streamIdx)
                .addArgument("-vn");

        addAudioCodec(output, audioQuality, copySource);

        UrlInput input = MediaFileInputResolver.ffmpegInput(inputPath);
        if (fmp4) {
            applyRecipe(input, output, recipe, FMP4_AUDIO_OPTIONS, SeekRecipe.MPEGTS_OFFSET);
        } else if (recipe != null) {
            applyRecipe(input, output, recipe, null);
        } else {
            addGridCuts(output, grid, !copySource);
        }

        runSegmentPass(ffmpegFor(background)
                        .addInput(input)
                        .addOutput(output)
                        .setOverwriteOutput(true)
                        .setLogLevel(LogLevel.ERROR),
                inputPath, "audio pass " + streamIdx + "/" + audioQuality.getLabel()
                        + (start > 0 ? " from segment " + start : ""),
                cacheDir, segmentPrefix, work, recipe, start, background);
    }

    private static void createCacheDir(Path cacheDir) {
        try {
            Files.createDirectories(cacheDir);
        } catch (IOException e) {
            throw new IllegalStateException("Could not create cache dir: " + cacheDir, e);
        }
    }

    private boolean audioMayStartHalfway() {
        return "all".equalsIgnoreCase(seekStart);
    }

    /** Whether a pass of this kind over this file may begin at another segment than the first. */
    public boolean mayStartHalfway(String inputPath, Path cacheDir, boolean audio) {
        return (!audio || audioMayStartHalfway()) && isSeekable(inputPath, cacheDir);
    }

    /**
     * Whether the rendition's playlist says its passes may begin halfway. The playlist is
     * written by the node that probed the file and travels to whichever node serves the viewer,
     * so that node can tell without probing the file itself.
     */
    public boolean playlistAllowsSeek(Path cacheDir, String segmentPrefix) {
        String playlistName = playlistNameFor(segmentPrefix);
        if (playlistName == null) return false;
        try {
            return Files.readString(cacheDir.resolve(playlistName)).contains(HlsPlaylistBuilder.SEEK_TAG);
        } catch (IOException _) {
            return false;
        }
    }

    /**
     * The recipe for an audio pass, or null when the track has no packet left at {@code start}
     * (it ends before that segment begins).
     */
    private SeekRecipe audioRecipe(String inputPath, int streamIdx, SegmentGrid grid, int start,
                                   AudioQuality audioQuality, boolean copySource) {
        if (!copySource) {
            double origin = getSourceTiming(inputPath).streamStart(streamIdx);
            return audioQuality == AudioQuality.AC3
                    ? SeekRecipe.ac3Encode(grid, start, origin)
                    : SeekRecipe.aacEncode(grid, start, origin);
        }
        double firstPacket = start == 0
                ? firstAudioPacketCache.computeIfAbsent(inputPath + "|" + streamIdx,
                        _ -> ffprobeService.firstPacketAtOrAfter(inputPath, streamIdx, -1.0))
                : ffprobeService.firstPacketAtOrAfter(inputPath, streamIdx,
                        grid.starts().get(start) - SeekRecipe.CUT_TOLERANCE);
        return Double.isNaN(firstPacket) ? null : SeekRecipe.audioCopy(grid, start, firstPacket);
    }

    /**
     * Where a pass over {@code range} really begins: the first segment in it that does not
     * exist yet, or -1 when there is nothing to do. A file that cannot be entered halfway
     * starts at zero whatever was asked.
     */
    private int passStart(Path cacheDir, String segmentPrefix, SegmentGrid grid, PassRange range, boolean seekable) {
        if (!seekable) {
            return hasDoneMarker(cacheDir, segmentPrefix) ? -1 : 0;
        }
        int end = Math.min(range.endExclusive(), grid.segmentCount());
        Set<Integer> existing = existingSegments(cacheDir, segmentPrefix);
        for (int i = Math.min(range.start(), grid.segmentCount()); i < end; i++) {
            if (!existing.contains(i)) return i;
        }
        return -1;
    }

    private PassWorkDir openWorkDir(Path cacheDir, String segmentPrefix, SeekRecipe recipe, int start, PassRange range) {
        try {
            if (recipe == null) {
                // A pass that cannot start halfway cannot stop halfway either: it runs through
                // whatever is already there and only fills what is missing.
                return new PassWorkDir(cacheDir, segmentPrefix, 0, Integer.MAX_VALUE, false, _ -> false);
            }
            var running = runningRangeStarts.computeIfAbsent(rangeKey(cacheDir, segmentPrefix),
                    _ -> new java.util.concurrent.ConcurrentSkipListMap<>());
            return new PassWorkDir(cacheDir, segmentPrefix, recipe.firstValidIndex(), range.endExclusive(), true,
                    index -> index != start && running.containsKey(index));
        } catch (IOException e) {
            throw new IllegalStateException("Could not create a work dir in " + cacheDir, e);
        }
    }

    private static String rangeKey(Path cacheDir, String segmentPrefix) {
        return cacheDir + "/" + segmentPrefix;
    }

    private static void applyRecipe(UrlInput input, UrlOutput output, SeekRecipe recipe, String formatOptions) {
        applyRecipe(input, output, recipe, formatOptions, 0);
    }

    /**
     * @param delay what the muxer inside the segment muxer does not add to the timestamps by
     *              itself while the renditions beside it have it: 1.4 seconds for MP4, see
     *              {@link SeekRecipe#MPEGTS_OFFSET}
     */
    private static void applyRecipe(UrlInput input, UrlOutput output, SeekRecipe recipe, String formatOptions,
                                    double delay) {
        if (recipe.seeks()) {
            input.addArguments("-ss", SeekRecipe.format(recipe.seekTo()));
        }
        if (recipe.dropPriorPackets()) {
            output.addArguments("-copypriorss", "0");
        }
        // No pass may shift its timestamps: FFmpeg would move each stream by a different amount
        // (the reorder delay of the video, the priming of the audio), which both breaks the
        // match between a pass from zero and one from halfway, and leaves a copied video with
        // B-frames ~80 ms behind its audio. Both muxers have to be told — the inner MPEG-TS one
        // otherwise shifts the first segment on its own.
        output.addArguments("-avoid_negative_ts", "disabled")
                .addArguments(ARG_SEGMENT_FORMAT_OPTIONS,
                        (formatOptions == null ? "" : formatOptions + ":") + "avoid_negative_ts=disabled");
        if (recipe.forceKeyFrames() != null && !recipe.forceKeyFrames().isEmpty()) {
            output.addArguments(ARG_FORCE_KEY_FRAMES, SeekRecipe.format(recipe.forceKeyFrames()));
        }
        if (recipe.segmentTimes().isEmpty()) {
            // Without a list the muxer falls back to cutting every two seconds.
            output.addArguments("-segment_time", "1000000");
        } else {
            output.addArguments(ARG_SEGMENT_TIMES, SeekRecipe.format(recipe.segmentTimes()));
        }
        output.addArguments(ARG_SEGMENT_TIME_DELTA, SeekRecipe.format(SeekRecipe.CUT_TOLERANCE));
        double offset = (Double.isNaN(recipe.initialOffset()) ? 0 : recipe.initialOffset()) + delay;
        if (!Double.isNaN(recipe.initialOffset()) || delay != 0) {
            output.addArguments("-initial_offset", SeekRecipe.format(offset));
        }
        if (recipe.startNumber() != 0) {
            output.addArguments("-segment_start_number", String.valueOf(recipe.startNumber()));
        }
    }

    /**
     * Runs one pass to its end — of the file, of its range, or up to a segment that is already
     * there — and settles what that means for the rendition.
     */
    @SuppressWarnings("java:S107") // one pass, described once
    private void runSegmentPass(com.github.kokorin.jaffree.ffmpeg.FFmpeg ffmpeg, String inputPath, String what,
                                Path cacheDir, String segmentPrefix, PassWorkDir work, SeekRecipe recipe, int start,
                                boolean background) {
        var running = recipe == null ? null : runningRangeStarts.get(rangeKey(cacheDir, segmentPrefix));
        if (running != null) running.put(start, new java.util.concurrent.atomic.AtomicLong(System.currentTimeMillis()));
        // Background work has no viewer to lose; it is stopped by preemption, not by lack of demand.
        // And only a pass that can be taken up again where it stopped is stopped for its viewer.
        java.util.function.Supplier<String> abandoned = running == null || background
                ? () -> null
                : lostViewer(running, cacheDir, segmentPrefix, work, start);
        boolean ranToTheEnd;
        try {
            ranToTheEnd = executePass(ffmpeg, inputPath, new PassRun(what, cacheDir, segmentPrefix, work, recipe), abandoned);
        } catch (PassTimingException e) {
            fallBackToLegacyTiming(cacheDir, e);
            throw e;
        } finally {
            if (running != null) running.remove(start);
            work.discard();
        }
        // A pass that reached the end of the file without writing anything started beyond the
        // end of its stream: the segments from there on will never exist.
        finishRendition(cacheDir, segmentPrefix, ranToTheEnd && start == 0,
                ranToTheEnd ? Math.max(work.highestPromoted(), start - 1) : -1);
    }

    /** Why the pass that began at {@code start} has no viewer any more, or null while it has one. */
    private java.util.function.Supplier<String> lostViewer(
            java.util.concurrent.ConcurrentSkipListMap<Integer, java.util.concurrent.atomic.AtomicLong> running,
            Path cacheDir, String segmentPrefix, PassWorkDir work, int start) {
        ViewerDemand.Watch demand = viewerDemand == null ? null : viewerDemand.watch(cacheDir, segmentPrefix);
        return () -> {
            if (isAbandoned(running, start)) return "its viewer moved to another part of the file";
            return demand == null ? null : demand.reasonToStop(Math.max(start, work.highestPromoted() + 1));
        };
    }

    /** How long a pass keeps running after the last request it was the nearest pass for, once another pass is wanted more. */
    static final long ABANDON_MS = 15_000;

    /**
     * Records that a viewer asked for {@code index}. It counts for the running pass that is
     * the nearest at or below that segment — the one that is (or was) writing it.
     */
    public void touchDemand(Path cacheDir, String segmentPrefix, int index) {
        var running = runningRangeStarts.get(rangeKey(cacheDir, segmentPrefix));
        if (running == null) return;
        var nearest = running.floorEntry(index);
        if (nearest != null) nearest.getValue().set(System.currentTimeMillis());
    }

    /**
     * A pass is abandoned when its viewer has moved on: nobody asked for its part of the file
     * for a while, <i>and</i> somebody did ask for another pass's part since. The second half
     * is what keeps a paused player's pass alive, and a pass whose viewer talks to another node
     * (this node sees no requests at all then).
     */
    private static boolean isAbandoned(java.util.concurrent.ConcurrentSkipListMap<Integer, java.util.concurrent.atomic.AtomicLong> running,
                                       int start) {
        var own = running.get(start);
        if (own == null) return false;
        long lastWanted = own.get();
        if (System.currentTimeMillis() - lastWanted < ABANDON_MS) return false;
        return running.entrySet().stream()
                .anyMatch(e -> e.getKey() != start && e.getValue().get() > lastWanted);
    }

    /**
     * Decides whether a rendition is complete after a pass, and corrects its playlist first.
     * <p>
     * The grid is trimmed up front so the correction should never fire; it is the net for
     * whatever the prediction cannot reach — a remote input whose audio end could not be
     * probed, or FFmpeg dropping more than expected on a codec we have not seen. Only a pass
     * that ran to the end of the file may shorten the playlist: a rendition assembled from
     * several passes has holes that are simply not written <i>yet</i>.
     *
     * @param ranFromZeroToEnd one pass wrote the whole rendition, so it is complete by definition
     * @param lastIndexAtEnd   the last segment a pass wrote before the file ended, or -1 when the
     *                         pass stopped earlier (its range was done) or wrote nothing
     */
    void finishRendition(Path cacheDir, String segmentPrefix, boolean ranFromZeroToEnd, int lastIndexAtEnd) {
        if (lastIndexAtEnd >= 0) {
            trimPlaylist(cacheDir, segmentPrefix, lastIndexAtEnd + 1);
        }
        if (ranFromZeroToEnd && lastIndexAtEnd < 0 && !existingSegments(cacheDir, segmentPrefix).isEmpty()) {
            // The whole file was read and every segment it yields was already there.
            writeDoneMarker(cacheDir, segmentPrefix);
            return;
        }
        if (ranFromZeroToEnd) {
            writeDoneMarker(cacheDir, segmentPrefix);
            return;
        }
        int advertised = advertisedSegments(cacheDir, segmentPrefix);
        if (advertised > 0 && existingSegments(cacheDir, segmentPrefix).containsAll(indexes(advertised))) {
            writeDoneMarker(cacheDir, segmentPrefix);
        }
    }

    private static Set<Integer> indexes(int count) {
        return java.util.stream.IntStream.range(0, count).boxed().collect(Collectors.toSet());
    }

    /** Indexes of the segments of a rendition that are in the cache directory. */
    public Set<Integer> existingSegments(Path cacheDir, String segmentPrefix) {
        Set<Integer> present = new java.util.HashSet<>();
        try (var files = Files.list(cacheDir)) {
            files.forEach(p -> {
                int index = PassWorkDir.indexOf(p.getFileName().toString(), segmentPrefix);
                if (index >= 0) present.add(index);
            });
        } catch (IOException _) {
            // no cache dir: nothing exists
        }
        return present;
    }

    /** How many segments the rendition's playlist promises, or -1 when it has no playlist (yet). */
    int advertisedSegments(Path cacheDir, String segmentPrefix) {
        String playlistName = playlistNameFor(segmentPrefix);
        if (playlistName == null) return -1;
        Path playlist = cacheDir.resolve(playlistName);
        try {
            if (!Files.exists(playlist)) return -1;
            return (int) Files.readAllLines(playlist).stream().filter(l -> l.startsWith(EXTINF)).count();
        } catch (IOException _) {
            return -1;
        }
    }

    /** Cuts a playlist back to {@code produced} segments when it advertises more. */
    void trimPlaylist(Path cacheDir, String segmentPrefix, int produced) {
        String playlistName = playlistNameFor(segmentPrefix);
        if (playlistName == null) return;
        Path playlist = cacheDir.resolve(playlistName);
        try {
            if (!Files.exists(playlist)) return;
            List<String> lines = Files.readAllLines(playlist);
            long advertised = lines.stream().filter(l -> l.startsWith(EXTINF)).count();
            if (produced >= advertised) return;

            log.warn("Playlist {} advertised {} segments but the file ended after {}; trimming it",
                    playlistName, advertised, produced);
            HlsService.writePlaylistAtomically(playlist, truncatePlaylist(lines, produced));
            Consumer<Path> listener = playlistRewrittenListener.get();
            if (listener != null) listener.accept(playlist);
        } catch (IOException e) {
            // A playlist we could not repair is the situation we already had.
            log.warn("Could not reconcile playlist {}: {}", playlist, e.toString());
        }
    }

    private static String truncatePlaylist(List<String> lines, int keep) {
        StringBuilder sb = new StringBuilder();
        int kept = 0;
        int i = 0;
        while (i < lines.size()) {
            String line = lines.get(i);
            boolean segment = line.startsWith(EXTINF);
            if (line.startsWith("#EXT-X-ENDLIST") || (segment && kept >= keep)) break;
            sb.append(line).append("\n");
            if (segment) {
                kept++;
                // The URI line belongs to the #EXTINF above it; the two are kept or dropped together.
                if (i + 1 < lines.size()) sb.append(lines.get(i + 1)).append("\n");
                i += 2;
            } else {
                i++;
            }
        }
        return sb.append("#EXT-X-ENDLIST\n").toString();
    }

    /** {@code seg_video_720p_} to {@code stream_video_720p.m3u8}, and the audio equivalent. */
    static String playlistNameFor(String segmentPrefix) {
        if (!segmentPrefix.startsWith("seg_") || !segmentPrefix.endsWith("_")) return null;
        String middle = segmentPrefix.substring("seg_".length(), segmentPrefix.length() - 1);
        if (!middle.startsWith(VIDEO_RENDITION) && !middle.startsWith(AUDIO_RENDITION)) return null;
        return "stream_" + middle + EXT_M3U8;
    }

    /**
     * Marks a pass as fully completed on disk. Presence of the marker (not the presence of
     * segments) tells later pre-transcode runs to skip the pass: a preempted or crashed pass
     * leaves segments behind but no marker, so it is correctly restarted.
     */
    private void writeDoneMarker(Path cacheDir, String segmentPrefix) {
        try {
            Files.writeString(cacheDir.resolve(DONE_MARKER_PREFIX + segmentPrefix), "");
        } catch (IOException e) {
            log.warn("Could not write done marker for {} in {}", segmentPrefix, cacheDir, e);
        }
    }

    /** True if a pass with this segment prefix ran to completion (marker present on disk). */
    public boolean hasDoneMarker(Path cacheDir, String segmentPrefix) {
        return Files.exists(cacheDir.resolve(DONE_MARKER_PREFIX + segmentPrefix));
    }

    /**
     * Whether the rendition's playlist lists segment {@code index}. Without a playlist to ask
     * the answer is yes: only a playlist can say a stream ended earlier.
     */
    public boolean advertises(Path cacheDir, String segmentPrefix, int index) {
        int advertised = advertisedSegments(cacheDir, segmentPrefix);
        return advertised < 0 || index < advertised;
    }

    /** A rendition that lost a segment (cleaned up, wiped) is not complete, whatever its marker says. */
    public void withdrawDoneMarker(Path cacheDir, String segmentPrefix) {
        try {
            Files.deleteIfExists(cacheDir.resolve(DONE_MARKER_PREFIX + segmentPrefix));
        } catch (IOException e) {
            log.warn("Could not remove the done marker for {} in {}", segmentPrefix, cacheDir, e);
        }
    }

    /** Start segments of the passes on {@code rendition} that are queued or running in this process. */
    public Set<Integer> activeStarts(String rendition) {
        Set<Integer> starts = new java.util.HashSet<>();
        activeGenerations.forEach((key, future) -> {
            if (future.isDone() || !renditionOf(key).equals(rendition)) return;
            int at = key.indexOf(RANGE_SEPARATOR);
            try {
                starts.add(at < 0 ? 0 : Integer.parseInt(key.substring(at + 1)));
            } catch (NumberFormatException _) {
                // not a pass key
            }
        });
        return starts;
    }

    // ========== Cache retention ==========

    /**
     * Extends the retention deadline of a media file's cache dir; the highest deadline ever
     * written wins. The cleanup job keeps the dir until the deadline has passed.
     */
    public void extendKeepUntil(UUID mediaFileId, long keepUntilEpochMillis) {
        Path dir = Paths.get(tmpDir, mediaFileId.toString());
        try {
            Files.createDirectories(dir);
            if (keepUntilEpochMillis > readKeepUntil(dir)) {
                Files.writeString(dir.resolve(KEEP_UNTIL_FILE), Long.toString(keepUntilEpochMillis));
            }
        } catch (IOException e) {
            log.warn("Could not write keep-until for {}", mediaFileId, e);
        }
    }

    /** Retention deadline (epoch millis) of a cache dir; 0 when absent or unreadable. */
    private long readKeepUntil(Path cacheDir) {
        Path file = cacheDir.resolve(KEEP_UNTIL_FILE);
        if (!Files.exists(file)) {
            return 0;
        }
        try {
            return Long.parseLong(Files.readString(file).trim());
        } catch (IOException | NumberFormatException e) {
            log.warn("Unreadable keep-until file {}", file, e);
            return 0;
        }
    }

    /**
     * Runs a pass with two time bounds: an overall bound derived from the media duration, and
     * a much shorter stall bound. A pass that never writes anything is force-stopped after
     * {@link #passStallTimeoutSeconds} so a hung FFmpeg (emitting zero bytes for a specific
     * input) is reaped promptly instead of holding its pool thread and slot for the full duration
     * bound. The pass future then completes exceptionally, so the waiting segment request fails fast.
     * <p>
     * While it runs, every segment FFmpeg has closed is moved out of the work dir, and the pass is
     * stopped as soon as the next one is not its to write.
     *
     * @return true when FFmpeg ran to the end of the file, false when the pass was stopped
     * because its range was done
     */
    private boolean executePass(com.github.kokorin.jaffree.ffmpeg.FFmpeg ffmpeg, String inputPath, PassRun run,
                                java.util.function.Supplier<String> abandoned) {
        long timeoutSeconds = Math.max((long) (getTotalDuration(inputPath) * passTimeoutMultiplier), passTimeoutMinSeconds);
        var future = ffmpeg.executeAsync();
        PassWatch watch = new PassWatch(run, abandoned, timeoutSeconds);
        try {
            return awaitPass(future, watch);
        } catch (IOException e) {
            stopAndWait(future);
            throw new IllegalStateException("Could not deliver segments of " + run.what(), e);
        } catch (java.util.concurrent.ExecutionException e) {
            throw new IllegalStateException("FFmpeg failed: " + run.what(), e.getCause());
        } catch (InterruptedException e) {
            stopAndWait(future);
            Thread.currentThread().interrupt();
            throw new IllegalStateException("Interrupted during FFmpeg run: " + run.what(), e);
        } catch (RuntimeException e) {
            // A timing mismatch, a timeout or a stall (see PassWatch): FFmpeg must not outlive its pass.
            stopAndWait(future);
            throw e;
        }
    }

    /** @return true when FFmpeg reached the end of the file, false when the pass was stopped */
    private boolean awaitPass(com.github.kokorin.jaffree.ffmpeg.FFmpegResultFuture future, PassWatch watch)
            throws IOException, InterruptedException, java.util.concurrent.ExecutionException {
        while (true) {
            try {
                future.get(PASS_POLL_MS, java.util.concurrent.TimeUnit.MILLISECONDS);
                watch.finished();
                return true;
            } catch (java.util.concurrent.TimeoutException _) {
                if (!watch.stillNeeded()) {
                    stopAndWait(future);
                    return false;
                }
            }
        }
    }

    /** What one pass writes and where. */
    private record PassRun(String what, Path cacheDir, String segmentPrefix, PassWorkDir work, SeekRecipe recipe) {
    }

    /** The deadlines of one running pass, and whether its first segment was checked yet. */
    private final class PassWatch {
        private final PassRun run;
        /** Why the pass has lost its viewer, or null while it has one. */
        private final java.util.function.Supplier<String> abandoned;
        private final long timeoutSeconds;
        private final long overallDeadline;
        private final long stallDeadline;
        private boolean verified;

        PassWatch(PassRun run, java.util.function.Supplier<String> abandoned, long timeoutSeconds) {
            this.run = run;
            this.abandoned = abandoned;
            this.timeoutSeconds = timeoutSeconds;
            this.overallDeadline = System.currentTimeMillis() + timeoutSeconds * 1000;
            this.stallDeadline = System.currentTimeMillis() + passStallTimeoutSeconds * 1000;
            this.verified = run.recipe() == null;
        }

        /** FFmpeg ended by itself: deliver what it left. */
        void finished() throws IOException {
            run.work().promoteAll();
            report(null, null);
            if (!verified) verify();
        }

        /**
         * One poll while FFmpeg runs: delivers the segments it closed.
         *
         * @return false when the pass has to stop: the next segment is not its to write, or
         * its viewer left
         * @throws IllegalStateException when the pass ran out of time or never wrote anything
         */
        boolean stillNeeded() throws IOException {
            boolean more = run.work().promoteClosed();
            report(null, null);
            if (!verified && run.work().firstPromoted() >= 0) {
                verify();
                verified = true;
            }
            if (!more) {
                report(EndOutcome.FINISHED, "reached a segment that was already there, or the end of its range");
                return false;
            }
            String reason = abandoned.get();
            if (reason != null) {
                log.info("Stopping {}: {}", run.what(), reason);
                report(EndOutcome.STOPPED, reason);
                return false;
            }
            long now = System.currentTimeMillis();
            if (now >= overallDeadline) {
                throw new IllegalStateException("FFmpeg timed out after " + timeoutSeconds + "s: " + run.what());
            }
            if (now >= stallDeadline && !run.work().hasOutput()) {
                throw new IllegalStateException(
                        "FFmpeg produced no output within " + passStallTimeoutSeconds + "s (stalled): " + run.what());
            }
            return true;
        }

        /** Progress, and when the pass stops itself the reason, into the bookkeeping of the pass on this thread. */
        private void report(EndOutcome outcome, String reason) {
            RunningPass pass = currentPass.get();
            if (pass == null) return;
            pass.progress(run.work());
            if (outcome != null) pass.note(outcome, reason);
        }

        /**
         * Checks the first segment a recipe-driven pass delivered against where the recipe said it
         * would begin. The recipes are exact for the containers {@link #isSeekable} lets through,
         * but "exact" was established on the files we could test; a source that behaves differently
         * must be noticed here, on its first segment, and not by a viewer hearing the seam.
         */
        private void verify() {
            PassWorkDir work = run.work();
            SeekRecipe recipe = run.recipe();
            if (work.firstPromoted() != recipe.firstValidIndex()) return;
            Path first = PassWorkDir.segmentPath(run.cacheDir(), run.segmentPrefix(), recipe.firstValidIndex());
            String readable = first.toString();
            if (PassWorkDir.isFmp4(run.segmentPrefix())) {
                // A segment of fragmented MP4 says nothing without the header before it.
                Path init = run.cacheDir().resolve(run.segmentPrefix() + HlsPlaylistBuilder.FMP4_INIT_SUFFIX);
                if (!Files.exists(init)) return;
                readable = "concat:" + init + "|" + first;
            }
            double actual;
            try {
                actual = ffprobeService.firstPacketOf(readable);
            } catch (RuntimeException e) {
                log.debug("Could not check the timing of {}: {}", first, e.toString());
                return;
            }
            double expected = recipe.expectedFirstPts() + SeekRecipe.MPEGTS_OFFSET;
            if (!Double.isNaN(actual) && Math.abs(actual - expected) > TIMING_TOLERANCE_SECONDS) {
                throw new PassTimingException(String.format(Locale.ROOT,
                        "%s: segment %d starts at %.6f, expected %.6f", run.what(), recipe.firstValidIndex(), actual, expected));
            }
        }
    }

    /** How long a stopped FFmpeg gets to be gone before its work directory is removed regardless. */
    private static final long STOP_WAIT_SECONDS = 10;

    /**
     * Stops FFmpeg and waits until it is gone. The caller removes the pass's work directory next:
     * a process that is still alive then logs "Failed to open segment" for the file it wanted to
     * start, and whatever it writes during the removal keeps the directory from being deleted.
     */
    private static void stopAndWait(com.github.kokorin.jaffree.ffmpeg.FFmpegResultFuture future) {
        future.forceStop();
        try {
            future.get(STOP_WAIT_SECONDS, java.util.concurrent.TimeUnit.SECONDS);
        } catch (InterruptedException _) {
            Thread.currentThread().interrupt();
        } catch (java.util.concurrent.ExecutionException | java.util.concurrent.TimeoutException
                 | java.util.concurrent.CancellationException _) {
            // stopped, which is what was asked for; or it would not die, and the caller moves on
        }
    }

    /**
     * A file whose passes do not land where the recipes say is produced the old way from now
     * on: every pass from zero, FFmpeg's own timestamp handling. What was written so far sits
     * on the other timeline and has to go, together with the passes still writing it.
     */
    private void fallBackToLegacyTiming(Path cacheDir, PassTimingException cause) {
        log.warn("Range passes disabled for {}: {}", cacheDir.getFileName(), cause.getMessage());
        String mediaFileId = cacheDir.getFileName().toString();
        try {
            Files.writeString(cacheDir.resolve(LEGACY_TIMING_MARKER), cause.getMessage());
        } catch (IOException e) {
            log.warn("Could not write {} in {}", LEGACY_TIMING_MARKER, cacheDir, e);
        }
        Thread self = Thread.currentThread();
        runningPasses.values().stream()
                .filter(pass -> pass.mediaFileId.equals(mediaFileId) && !pass.isThread(self))
                .forEach(this::preemptPass);
        deleteSegments(cacheDir, name -> name.startsWith("seg_") || name.startsWith(DONE_MARKER_PREFIX));
        withdrawSeekTag(cacheDir);
    }

    /** Tells the requesting side, through the playlists, that this file is entered at zero only. */
    private void withdrawSeekTag(Path cacheDir) {
        try (var files = Files.list(cacheDir)) {
            for (Path playlist : files.filter(p -> p.getFileName().toString().startsWith("stream_")
                    && p.getFileName().toString().endsWith(EXT_M3U8)).toList()) {
                String content = Files.readString(playlist);
                if (!content.contains(HlsPlaylistBuilder.SEEK_TAG)) continue;
                HlsService.writePlaylistAtomically(playlist, content.replace(HlsPlaylistBuilder.SEEK_TAG + "\n", ""));
                Consumer<Path> listener = playlistRewrittenListener.get();
                if (listener != null) listener.accept(playlist);
            }
        } catch (IOException e) {
            log.warn("Could not update the playlists in {}", cacheDir, e);
        }
    }

    /** Deletes the files in a cache dir whose name matches; used when their timeline is no longer valid. */
    void deleteSegments(Path cacheDir, java.util.function.Predicate<String> nameMatches) {
        try (var files = Files.list(cacheDir)) {
            for (Path p : files.toList()) {
                String name = p.getFileName().toString();
                if (!Files.isDirectory(p) && nameMatches.test(name) && (PassWorkDir.isSegment(name)
                        || PassWorkDir.isFmp4Init(name) || name.startsWith(DONE_MARKER_PREFIX))) {
                    Files.deleteIfExists(p);
                }
            }
        } catch (IOException e) {
            log.warn("Could not clear segments in {}", cacheDir, e);
        }
    }

    /**
     * Whether passes over this file may begin halfway — and, with that, whether its passes use
     * the unshifted timeline of {@link SeekRecipe} at all.
     * <p>
     * Deliberately narrow. The recipes were verified on Matroska and MP4, on files that start
     * at zero with every audio track beginning inside the first segment; MPEG-TS sources seek
     * and report their start differently. Anything else keeps the from-zero pass it always had.
     */
    public boolean isSeekable(String inputPath, Path cacheDir) {
        if ("off".equalsIgnoreCase(seekStart) || !ffmpegSupportsSeekRecipes()
                || Files.exists(cacheDir.resolve(LEGACY_TIMING_MARKER))) {
            return false;
        }
        List<Double> keyframes = getCachedKeyframes(inputPath);
        if (keyframes.isEmpty()) {
            return false; // audio-only: short, and a from-zero copy is nearly free
        }
        FfprobeService.SourceTiming timing;
        try {
            timing = getSourceTiming(inputPath);
        } catch (RuntimeException e) {
            log.debug("Could not probe the start times of {}: {}", inputPath, e.toString());
            return false;
        }
        if (timing == null || !timing.startsAtZero() || !timing.isSeekableContainer()) {
            return false;
        }
        double firstCut = keyframes.size() > 1 ? keyframes.get(1) : getTotalDuration(inputPath);
        return timing.audioStarts().stream().allMatch(start -> start < firstCut - 0.5);
    }

    /** The FFmpeg release the seek recipes were established on; older ones time a pass from halfway differently. */
    static final int MIN_SEEK_FFMPEG_MAJOR = app.ister.core.utils.FfmpegVersionGuard.MIN_MAJOR_VERSION;

    private volatile Boolean seekRecipesSupported;

    /**
     * Range passes rest on details of how FFmpeg numbers its timestamps, and those changed between
     * releases: on 6.1 a re-encoded video pass from halfway sits 37 ms beside the pass from zero.
     * {@code FfmpegVersionGuard} keeps the server from starting on such an FFmpeg; this is what
     * holds when that check was switched off: every pass starts at zero, as it always did.
     */
    private boolean ffmpegSupportsSeekRecipes() {
        Boolean known = seekRecipesSupported;
        if (known == null) {
            int major = jaffree.ffmpegMajorVersion();
            known = major >= MIN_SEEK_FFMPEG_MAJOR;
            seekRecipesSupported = known;
            if (major < MIN_SEEK_FFMPEG_MAJOR && !"off".equalsIgnoreCase(seekStart)) {
                log.warn("FFmpeg {} found; passes that begin halfway a file need FFmpeg {} or newer. "
                                + "Every pass starts at the beginning of the file until it is upgraded.",
                        major < 0 ? "of an unknown version" : String.valueOf(major), MIN_SEEK_FFMPEG_MAJOR);
            }
        }
        return known;
    }

    FfprobeService.SourceTiming getSourceTiming(String filePath) {
        return sourceTimingCache.computeIfAbsent(filePath, ffprobeService::getSourceTiming);
    }

    private void executeWithTimeout(com.github.kokorin.jaffree.ffmpeg.FFmpeg ffmpeg, long timeoutSeconds, String what) {
        var future = ffmpeg.executeAsync();
        try {
            future.get(timeoutSeconds, java.util.concurrent.TimeUnit.SECONDS);
        } catch (java.util.concurrent.TimeoutException _) {
            future.forceStop();
            throw new IllegalStateException("FFmpeg timed out after " + timeoutSeconds + "s: " + what);
        } catch (java.util.concurrent.ExecutionException e) {
            throw new IllegalStateException("FFmpeg failed: " + what, e.getCause());
        } catch (InterruptedException e) {
            future.forceStop();
            Thread.currentThread().interrupt();
            throw new IllegalStateException("Interrupted during FFmpeg run: " + what, e);
        }
    }

    // ========== COPY-mode segment generators ==========

    void generateVideoSegment(String inputPath, Path outputPath, double start, double duration, VideoQuality quality) {
        HardwareAccel hw = HardwareAccel.fromString(hwaccelProperty);

        UrlOutput output = UrlOutput.toPath(outputPath)
                .setFormat(FORMAT_MPEGTS)
                .addArguments("-map", FIRST_VIDEO)
                .addArgument("-an");

        if (quality == VideoQuality.COPY) {
            output.addArguments("-c:v", "copy")
                    .addArguments("-t", String.format(Locale.ROOT, "%.6f", duration));
        } else {
            String codec = hw.encoder() != null ? hw.encoder() : quality.getCodec();
            String preset = hw.preset();
            output.addArguments("-t", String.format(Locale.ROOT, "%.6f", duration))
                    .addArguments("-c:v", codec)
                    .addArguments("-vf", scaleFilter(hw, quality, inputPath))
                    .addArguments("-b:v", quality.getBitrate())
                    .addArguments("-maxrate", quality.getMaxRate())
                    .addArguments("-bufsize", quality.getMaxRate());
            if (preset != null) {
                output.addArguments("-preset", preset);
            }
        }

        log.debug("Generating video segment: start={} duration={} quality={} hwaccel={} -> {}", start, duration, quality.getLabel(), hwaccelProperty, outputPath);
        executeWithTimeout(jaffree.getFFMPEG()
                .addInput(buildInput(inputPath).addArguments("-ss", String.format(Locale.ROOT, "%.6f", start)))
                .addOutput(output)
                .setOverwriteOutput(true)
                .setLogLevel(LogLevel.ERROR),
                Math.max(60, segmentTimeoutMs / 1000), "video segment " + outputPath.getFileName());
    }

    /**
     * Writes the initialization segment of the copied video in fragmented MP4: the header the
     * muxer of {@link #startFmp4VideoPass} puts before a segment, made the same way from the
     * first picture of the file. It does not wait for a pass, so a player that asks for it
     * before its first segment does not set one going at the wrong place.
     */
    void generateFmp4Init(String inputPath, Path outputPath, String tag) {
        try {
            Files.write(outputPath, fmp4Head(inputPath, tag).header());
        } catch (IOException e) {
            throw new IllegalStateException("Could not write the MP4 header of " + inputPath, e);
        }
    }

    /** The initialization segment of a Dolby Digital Plus stream in fragmented MP4, from its first packet. */
    void generateFmp4AudioInit(String inputPath, Path outputPath, int streamIdx) {
        try {
            Files.write(outputPath, writeFmp4Header(inputPath, FMP4_AUDIO_OPTIONS, "-map", "0:" + streamIdx,
                    "-c:a", "copy", "-frames:a", "1"));
        } catch (IOException e) {
            throw new IllegalStateException("Could not write the MP4 header of stream " + streamIdx + " of " + inputPath, e);
        }
    }

    /** The header of a file's video in fragmented MP4, and the sample entry it was written with. */
    record Fmp4Head(String tag, byte[] header) {
        @Override
        public boolean equals(Object other) {
            return other instanceof Fmp4Head(String otherTag, byte[] otherHeader)
                    && tag.equals(otherTag) && java.util.Arrays.equals(header, otherHeader);
        }

        @Override
        public int hashCode() {
            return 31 * tag.hashCode() + java.util.Arrays.hashCode(header);
        }

        @Override
        public String toString() {
            return "Fmp4Head[tag=" + tag + ", header=" + header.length + " bytes]";
        }
    }

    private final ConcurrentHashMap<String, Fmp4Head> fmp4Heads = new ConcurrentHashMap<>();

    /**
     * The header for the wanted sample entry — or for the one beside it. {@code hvc1} and
     * {@code dvh1} promise that the parameter sets of the video are in the header, and FFmpeg
     * writes an empty one when the file does not hold them apart from the pictures (a remux of
     * a stream, where they only travel with every keyframe). Such a file gets {@code hev1} or
     * {@code dvhe}, which make no such promise; the pass has to use the same.
     */
    Fmp4Head fmp4Head(String inputPath, String tag) {
        return fmp4Heads.computeIfAbsent(inputPath + "|" + tag, _ -> {
            Fmp4Head head = new Fmp4Head(tag, writeFmp4Header(inputPath, tag));
            String inBand = switch (tag) {
                case "hvc1" -> "hev1";
                case "dvh1" -> "dvhe";
                default -> null;
            };
            if (inBand == null || PassWorkDir.holdsParameterSets(head.header())) {
                return head;
            }
            log.debug("{} keeps its parameter sets with the pictures: fragmented MP4 as {}", inputPath, inBand);
            return new Fmp4Head(inBand, writeFmp4Header(inputPath, inBand));
        });
    }

    private byte[] writeFmp4Header(String inputPath, String tag) {
        return writeFmp4Header(inputPath, FMP4_OPTIONS, "-map", FIRST_VIDEO, "-c:v", "copy", "-tag:v", tag, "-frames:v", "1");
    }

    /** @param what which stream to write, how, and how little of it */
    private byte[] writeFmp4Header(String inputPath, String options, String... what) {
        Path workDir = null;
        try {
            workDir = PassWorkDir.scratchDirectory("ister-fmp4-head");
            Path first = workDir.resolve("init_00000" + PassWorkDir.FMP4_SUFFIX);
            UrlOutput output = UrlOutput.toUrl(workDir.resolve("init_%05d" + PassWorkDir.FMP4_SUFFIX).toString())
                    .setFormat(FORMAT_SEGMENT)
                    .addArguments(ARG_SEGMENT_FORMAT, FORMAT_MP4)
                    .addArguments("-avoid_negative_ts", "disabled")
                    .addArguments(ARG_SEGMENT_FORMAT_OPTIONS, options + ":avoid_negative_ts=disabled")
                    .addArguments("-segment_time", "1000000")
                    .addArguments("-initial_offset", SeekRecipe.format(SeekRecipe.MPEGTS_OFFSET));
            for (String argument : what) {
                output.addArgument(argument);
            }
            executeWithTimeout(jaffree.getFFMPEG()
                    .addInput(MediaFileInputResolver.ffmpegInput(inputPath))
                    .addOutput(output)
                    .setOverwriteOutput(true)
                    .setLogLevel(LogLevel.ERROR), 120, "fmp4 header");
            byte[] header = PassWorkDir.header(first);
            if (header.length == 0) {
                throw new IllegalStateException("No MP4 header in what FFmpeg wrote for " + inputPath);
            }
            return header;
        } catch (IOException e) {
            throw new IllegalStateException("Could not write the MP4 header of " + inputPath, e);
        } finally {
            if (workDir != null) PassWorkDir.deleteRecursively(workDir);
        }
    }

    void generateAudioSegment(String inputPath, Path outputPath, double start, double duration, int audioIdx, AudioQuality quality, String sourceCodecName) {
        UrlOutput output = UrlOutput.toPath(outputPath)
                .setFormat(FORMAT_MPEGTS)
                .addArgument("-vn")
                .addArguments("-map", "0:" + audioIdx);

        if (quality == AudioQuality.COPY && MPEGTS_NATIVE_AUDIO_CODECS.contains(sourceCodecName.toLowerCase())) {
            output.addArguments("-c:a", "copy")
                    .addArguments("-t", String.format(Locale.ROOT, "%.6f", duration));
        } else if (quality == AudioQuality.COPY) {
            // Non-MPEG-TS-native codec (e.g. FLAC, ALAC): transcode to AAC
            log.debug("Codec '{}' cannot be copied into MPEG-TS, transcoding to AAC", sourceCodecName);
            output.addArguments("-t", String.format(Locale.ROOT, "%.6f", duration))
                    .addArguments("-c:a", "aac")
                    .addArguments("-af", AUDIO_TIMESTAMP_FILTER)
                    .addArguments("-ar", AUDIO_SAMPLE_RATE)
                    .addArguments("-b:a", "192k")
                    .addArguments("-ac", "2");
        } else {
            output.addArguments("-t", String.format(Locale.ROOT, "%.6f", duration))
                    .addArguments("-c:a", "aac")
                    .addArguments("-af", AUDIO_TIMESTAMP_FILTER)
                    .addArguments("-ar", AUDIO_SAMPLE_RATE)
                    .addArguments("-b:a", quality.getBitrate())
                    .addArguments("-ac", "2");
        }

        log.debug("Generating audio segment: start={} duration={} idx={} quality={} -> {}", start, duration, audioIdx, quality.getLabel(), outputPath);
        executeWithTimeout(jaffree.getFFMPEG()
                .addInput(MediaFileInputResolver.ffmpegInput(inputPath).addArguments("-ss", String.format(Locale.ROOT, "%.6f", start)))
                .addOutput(output)
                .setOverwriteOutput(true)
                .setLogLevel(LogLevel.ERROR),
                Math.max(60, segmentTimeoutMs / 1000), "audio segment " + outputPath.getFileName());
    }


    /**
     * Returns the segment when it is in the cache directory, else {@code null}.
     * <p>
     * A segment only gets there by an atomic move out of a {@link PassWorkDir} (or, on a node
     * that receives it from another, out of a temp file), so "it exists" means "it is whole".
     * The name is from when that had to be inferred from a file size that stopped changing.
     */
    Path stableSegmentOrNull(Path segmentPath) throws IOException {
        try {
            if (Files.size(segmentPath) == 0) {
                return null;
            }
            Files.setLastModifiedTime(segmentPath, FileTime.fromMillis(System.currentTimeMillis()));
            return segmentPath;
        } catch (java.nio.file.NoSuchFileException _) {
            return null;
        }
    }

    List<Double> getCachedKeyframes(String filePath) {
        return keyframeCache.computeIfAbsent(filePath, path -> getVideoTiming(path).cutCandidates());
    }

    private FfprobeService.VideoTiming getVideoTiming(String filePath) {
        return videoTimingCache.computeIfAbsent(filePath, this::loadOrScanVideoTiming);
    }

    /** The scan of every video packet: from the database when it was done before, else from the file. */
    private FfprobeService.VideoTiming loadOrScanVideoTiming(String filePath) {
        SourceRef source = sources.get(filePath);
        KeyframeGridStore store = keyframeGridStore;
        if (source != null && store != null) {
            var stored = store.load(source.mediaFileId(), source.fileSize());
            if (stored.isPresent()) {
                return stored.get();
            }
        }
        // A file whose playlists are already out was given its grid by a scan of its packets
        // (or by a row that is gone since): what its index gives need not be that grid, and a
        // pass must cut where the playlist says.
        FfprobeService.VideoTiming timing = source != null && hasStreamPlaylist(source.mediaFileId())
                ? ffprobeService.scanVideoTiming(filePath)
                : ffprobeService.getVideoTiming(filePath);
        if (source != null && store != null) {
            store.save(source.mediaFileId(), source.fileSize(), timing);
        }
        return timing;
    }

    private boolean hasStreamPlaylist(UUID mediaFileId) {
        try (var files = Files.newDirectoryStream(Path.of(tmpDir, mediaFileId.toString()), "stream_*.m3u8")) {
            return files.iterator().hasNext();
        } catch (IOException | RuntimeException _) {
            return false;
        }
    }

    /** Which media file an input path is, so its keyframe scan can be kept across restarts. */
    private record SourceRef(UUID mediaFileId, long fileSize) {
    }

    private final ConcurrentHashMap<String, SourceRef> sources = new ConcurrentHashMap<>();

    private KeyframeGridStore keyframeGridStore;

    private ViewerDemand viewerDemand;

    /** Optional: without it an interactive pass runs on whether or not anybody still watches. */
    @org.springframework.beans.factory.annotation.Autowired(required = false)
    public void setViewerDemand(ViewerDemand viewerDemand) {
        this.viewerDemand = viewerDemand;
    }

    /** Optional: without a store every process scans a file once for itself, as before. */
    @org.springframework.beans.factory.annotation.Autowired(required = false)
    public void setKeyframeGridStore(KeyframeGridStore keyframeGridStore) {
        this.keyframeGridStore = keyframeGridStore;
    }

    /** Tells the service which media file {@code filePath} is the input of. */
    public void registerSource(String filePath, UUID mediaFileId, long fileSize) {
        if (filePath != null && mediaFileId != null) {
            sources.put(filePath, new SourceRef(mediaFileId, fileSize));
        }
    }

    /**
     * The segment boundaries for one stream of a file: the shared keyframe grid,
     * trimmed to where that particular stream ends.
     * <p>
     * Both the playlist and the FFmpeg pass go through here with the same
     * arguments, so what is advertised and what is produced cannot drift apart.
     */
    public SegmentGrid gridFor(String filePath, StreamRole role) {
        String key = filePath + "|" + role.kind() + "|" + role.audioStreamIndex();
        return gridCache.computeIfAbsent(key, _ -> {
            double totalDuration = getTotalDuration(filePath);
            List<Double> candidates = getCachedKeyframes(filePath);
            if (candidates.isEmpty() && (role.kind() == StreamRole.Kind.VIDEO_COPY
                    || role.kind() == StreamRole.Kind.VIDEO_ENCODE)) {
                // A video file with no detectable keyframes is broken; a synthetic
                // grid would advertise cuts the pass cannot honour. Fail loudly.
                throw new IllegalStateException("No keyframes found for " + filePath);
            }
            if (role.kind() == StreamRole.Kind.SUBTITLE) {
                // Subtitle segments are written by HlsSubtitleService itself, so
                // they always exist — trimming could only drop a real one.
                return SegmentGrid.trim(candidates, Double.NaN, totalDuration);
            }
            return SegmentGrid.trim(candidates,
                    trimEnd(filePath, role, totalDuration),
                    playlistEnd(filePath, role, totalDuration),
                    totalDuration);
        });
    }

    /**
     * The last position a cut can still land a segment on.
     * <p>
     * For a stream copy that is the last keyframe: the segment muxer cuts at the
     * first keyframe at or after the requested time, so past the last one there
     * is nothing left to cut at. A cut landing <i>on</i> the last keyframe is the
     * uncertain case — synthetically it still splits, but the file this was found
     * on did not — so it is trimmed too. That costs nothing: the previous segment
     * simply runs to the end.
     */
    private double trimEnd(String filePath, StreamRole role, double totalDuration) {
        if (role.kind() == StreamRole.Kind.VIDEO_COPY && !candidatesAreSynthetic(filePath)) {
            return getVideoTiming(filePath).lastKeyframe();
        }
        return playlistEnd(filePath, role, totalDuration);
    }

    /** Where the stream really ends — what the last segment plays to. */
    private double playlistEnd(String filePath, StreamRole role, double totalDuration) {
        if (candidatesAreSynthetic(filePath)) return Double.NaN;
        switch (role.kind()) {
            case VIDEO_COPY, VIDEO_ENCODE -> {
                return getVideoTiming(filePath).lastPacketEnd();
            }
            default -> {
                if (role.kind() != StreamRole.Kind.AUDIO) return Double.NaN;
                return streamEndCache.computeIfAbsent(filePath,
                                _ -> ffprobeService.getStreamEnds(filePath, totalDuration))
                        .getOrDefault(role.audioStreamIndex(), Double.NaN);
            }
        }
    }

    private boolean candidatesAreSynthetic(String filePath) {
        return getCachedKeyframes(filePath).isEmpty();
    }

    double getTotalDuration(String filePath) {
        return durationCache.computeIfAbsent(filePath, ffprobeService::getTotalDuration);
    }

    /**
     * Records that a file has no video stream, so the keyframe probe — an ffprobe that scans
     * the whole file over the mount only to find no video packets — is skipped everywhere the
     * cache is consulted (playlist generation and the FFmpeg passes alike).
     */
    void seedAudioOnlyKeyframes(String filePath) {
        keyframeCache.putIfAbsent(filePath, List.of());
    }

    /** Seeds the duration cache from an already-known value (the database), avoiding an ffprobe. */
    void seedDuration(String filePath, double seconds) {
        durationCache.putIfAbsent(filePath, seconds);
    }

    private String buildSegmentTimes(SegmentGrid grid) {
        return grid.cutTimes().stream()
                .map(t -> String.format(Locale.ROOT, "%.6f", t))
                .collect(Collectors.joining(","));
    }

    // ========== Scheduled cleanup ==========

    @Scheduled(cron = "0 */15 * * * *")
    public void cleanupOldFiles() {
        Path root = Paths.get(tmpDir);
        if (!Files.exists(root)) return;

        deleteLegacyKeepFiles(root);
        Instant retentionThreshold = Instant.now().minus(cacheRetentionHours, ChronoUnit.HOURS);
        long now = System.currentTimeMillis();
        try (var dirs = Files.list(root)) {
            dirs.filter(Files::isDirectory).forEach(dir -> cleanupCacheDir(dir, retentionThreshold, now));
        } catch (IOException e) {
            log.warn("Error during HLS cache cleanup", e);
        }
    }

    /** Removes a single HLS cache dir when it is stale and its retention deadline has passed. */
    private void cleanupCacheDir(Path dir, Instant retentionThreshold, long now) {
        String dirName = dir.getFileName().toString();
        if (BackgroundFfmpeg.WRAPPER_DIR_NAME.equals(dirName)) {
            return;
        }
        if (readKeepUntil(dir) > now) {
            log.debug("Skipping dir kept by retention deadline: {}", dir);
            return;
        }
        try (var entries = Files.list(dir)) {
            List<Path> files = entries.toList();
            // Dirs holding nothing but playlists are a few KB of pre-generated playlists —
            // the scan-time playlists for music. Keeping them permanently is what makes
            // first play instant; re-analysis (deleteHlsCache) still replaces them. The
            // exemption is deliberately this narrow: a dir with extracted subtitles or
            // other leftovers (but no .ts) must still age out, or the cache disk fills.
            boolean playlistsOnly = !files.isEmpty()
                    && files.stream().allMatch(f -> f.getFileName().toString().endsWith(EXT_M3U8));
            if (playlistsOnly) {
                return;
            }
            boolean allOld = files.stream().allMatch(f -> isOlderThan(f, retentionThreshold));
            if (allOld) {
                log.debug("Removing stale HLS cache: {}", dir);
                deleteRecursively(dir);
                forgetCacheDirState(dirName);
            }
        } catch (IOException e) {
            log.warn("Error scanning cache dir {}", dir, e);
        }
    }

    private void deleteRecursively(Path dir) throws IOException {
        try (var walk = Files.walk(dir)) {
            walk.sorted(Comparator.reverseOrder()).forEach(p -> {
                try {
                    Files.deleteIfExists(p);
                } catch (IOException e) {
                    log.warn("Could not delete {}", p, e);
                }
            });
        }
    }

    /** Drops all in-memory pass bookkeeping of a removed cache dir and frees its slot/budget. */
    private void forgetCacheDirState(String dirName) {
        activeGenerations.keySet().removeIf(k -> k.startsWith(dirName));
        generationLocks.keySet().removeIf(k -> k.startsWith(dirName));
        runningRangeStarts.keySet().removeIf(k -> k.contains(dirName));
        if (filesWithAcquiredSlot.remove(dirName)) {
            concurrentFileSlots.release();
            log.warn("Released stale transcode slot during cleanup: {}", dirName);
        }
        if (filesWithBackgroundBudget.remove(dirName)) {
            backgroundFileBudget.release();
        }
        preemptedFiles.remove(dirName);
        activePassesPerFile.remove(dirName);
    }

    /** Removes the keep files of the pre-retention-deadline era; superseded by {@link #KEEP_UNTIL_FILE}. */
    private void deleteLegacyKeepFiles(Path root) {
        try (var files = Files.list(root)) {
            files.filter(p -> !Files.isDirectory(p))
                    .filter(p -> p.getFileName().toString().startsWith("pretranscode_keep_")
                              && p.getFileName().toString().endsWith(".txt"))
                    .forEach(p -> {
                        try {
                            Files.deleteIfExists(p);
                            log.info("Deleted legacy pre-transcode keep file {}", p);
                        } catch (IOException e) {
                            log.warn("Could not delete legacy keep file {}", p, e);
                        }
                    });
        } catch (IOException e) {
            log.warn("Could not scan for legacy keep files", e);
        }
    }

    private boolean isOlderThan(Path path, Instant threshold) {
        try {
            return Files.getLastModifiedTime(path).toInstant().isBefore(threshold);
        } catch (IOException _) {
            return false;
        }
    }
}
