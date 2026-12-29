package app.ister.transcoder;

import app.ister.core.utils.BackgroundFfmpeg;
import app.ister.core.utils.Jaffree;
import com.github.kokorin.jaffree.ffmpeg.FFmpeg;
import com.github.kokorin.jaffree.ffmpeg.FFmpegResult;
import com.github.kokorin.jaffree.ffmpeg.FFmpegResultFuture;
import com.github.kokorin.jaffree.ffmpeg.Output;
import com.github.kokorin.jaffree.process.Stopper;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import java.util.Optional;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.junit.jupiter.api.io.TempDir;
import org.mockito.ArgumentCaptor;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.test.util.ReflectionTestUtils;

import java.io.IOException;
import java.io.UncheckedIOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.attribute.FileTime;
import java.time.Instant;
import java.time.temporal.ChronoUnit;
import java.util.Collections;
import java.util.List;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.Semaphore;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import java.time.Duration;
import java.util.concurrent.atomic.AtomicInteger;

import static org.awaitility.Awaitility.await;
import static org.junit.jupiter.api.Assertions.*;
import static org.mockito.Mockito.*;
import static org.mockito.Mockito.RETURNS_SELF;

@ExtendWith(MockitoExtension.class)
class HlsTranscodeServiceTest {

    @Mock private Jaffree jaffree;
    @Mock private FfprobeService ffprobeService;

    @TempDir Path tempDir;

    @Mock
    private BackgroundFfmpeg backgroundFfmpeg;

    @InjectMocks
    private HlsTranscodeService service;

    @BeforeEach
    void setUp() {
        ReflectionTestUtils.setField(service, "tmpDir", tempDir.toString());
        ReflectionTestUtils.setField(service, "segmentTimeoutMs", 5000L);
        ReflectionTestUtils.setField(service, "hwaccelProperty", "none");
        ReflectionTestUtils.setField(service, "hwaccelDevice", "/dev/dri/renderD128");
        ReflectionTestUtils.setField(service, "maxConcurrentFiles", 2);
        ReflectionTestUtils.setField(service, "maxConcurrentPasses", 4);
        ReflectionTestUtils.setField(service, "maxBackgroundFiles", 10);
        ReflectionTestUtils.setField(service, "maxBackgroundPasses", 4);
        ReflectionTestUtils.setField(service, "passTimeoutMultiplier", 4.0);
        ReflectionTestUtils.setField(service, "passTimeoutMinSeconds", 1800L);
        ReflectionTestUtils.setField(service, "passStallTimeoutSeconds", 60L);
        ReflectionTestUtils.setField(service, "cacheRetentionHours", 2L);
        service.init();
    }

    @AfterEach
    void tearDown() throws InterruptedException {
        // Pass threads must not outlive the test: a lingering pass writes segments/done markers
        // into the @TempDir while JUnit deletes it, failing the cleanup of this or a later test.
        FfmpegTestMedia.stopCopyPasses(service);
        service.transcodeExecutor.shutdown();
        if (!service.transcodeExecutor.awaitTermination(10, TimeUnit.SECONDS)) {
            service.transcodeExecutor.shutdownNow();
            assertTrue(service.transcodeExecutor.awaitTermination(5, TimeUnit.SECONDS),
                    "transcode pass threads did not terminate");
        }
    }

    private static final Stopper NOOP_STOPPER = new Stopper() {
        @Override public void graceStop() { /* no-op: test double never runs a real process */ }
        @Override public void forceStop() { /* no-op: test double never runs a real process */ }
        @Override public void setProcess(Process process) { /* no-op: test double never runs a real process */ }
    };

    private static FFmpegResultFuture completedFFmpegFuture() {
        return new FFmpegResultFuture(CompletableFuture.completedFuture(null), NOOP_STOPPER);
    }

    private static FFmpegResultFuture neverCompletingFFmpegFuture() {
        return new FFmpegResultFuture(new CompletableFuture<>(), NOOP_STOPPER);
    }

    /**
     * A future that is already completed but whose first timed {@code get} still reports a timeout.
     * That deterministically drives the pass loop through its TimeoutException branch — where the
     * stall check lives — exactly once, without any sleeping or wall-clock racing.
     */
    private static final class TimesOutOnceFuture extends CompletableFuture<FFmpegResult> {
        private final AtomicInteger timeouts = new AtomicInteger();
        private final AtomicInteger gets = new AtomicInteger();

        @Override
        public FFmpegResult get(long timeout, TimeUnit unit)
                throws InterruptedException, ExecutionException, TimeoutException {
            if (gets.getAndIncrement() == 0) {
                timeouts.incrementAndGet();
                throw new TimeoutException("still encoding");
            }
            return super.get(timeout, unit);
        }

        int timeouts() {
            return timeouts.get();
        }
    }

    /** The FFmpeg arguments of the single output the service handed to FFmpeg. */
    private static List<String> outputArgsOf(FFmpeg ffmpegMock) {
        ArgumentCaptor<Output> captor = ArgumentCaptor.forClass(Output.class);
        verify(ffmpegMock).addOutput(captor.capture());
        return captor.getValue().buildArguments();
    }

    private static void assertContainsSequence(List<String> args, String... expected) {
        assertTrue(Collections.indexOfSubList(args, List.of(expected)) >= 0,
                () -> args + " should contain " + List.of(expected));
    }

    private static void assertDoesNotContain(List<String> args, String argument) {
        assertFalse(args.contains(argument), () -> args + " should not contain " + argument);
    }

    @SuppressWarnings("unchecked")
    private ConcurrentHashMap<String, CompletableFuture<Void>> activeGenerations() {
        return (ConcurrentHashMap<String, CompletableFuture<Void>>)
                ReflectionTestUtils.getField(service, "activeGenerations");
    }

    @SuppressWarnings("unchecked")
    private Set<String> filesWithAcquiredSlot() {
        return (Set<String>) ReflectionTestUtils.getField(service, "filesWithAcquiredSlot");
    }

    @SuppressWarnings("unchecked")
    private ConcurrentHashMap<String, Object> generationLocks() {
        return (ConcurrentHashMap<String, Object>)
                ReflectionTestUtils.getField(service, "generationLocks");
    }

    // ========== init ==========

    @Test
    void initCreatesSemaphoreWithConfiguredPermits() {
        Semaphore slots = (Semaphore) ReflectionTestUtils.getField(service, "concurrentFileSlots");
        assertNotNull(slots);
        assertEquals(2, slots.availablePermits());
    }

    // ========== isPassActive ==========

    @Test
    void isPassActiveReturnsFalseWhenNoPassRegistered() {
        assertFalse(service.isPassActive("nonexistent_key"));
    }

    @Test
    void isPassActiveReturnsTrueWhenPassIsRunning() {
        String key = "test_video_720p";
        activeGenerations().put(key, new CompletableFuture<>()); // never completes

        assertTrue(service.isPassActive(key));
    }

    @Test
    void isPassActiveReturnsFalseWhenPassCompleted() {
        String key = "test_video_720p";
        activeGenerations().put(key, CompletableFuture.completedFuture(null));

        assertFalse(service.isPassActive(key));
    }

    // ========== getActiveFuture ==========

    @Test
    void getActiveFutureReturnsNullWhenNoPassRegistered() {
        assertNull(service.getActiveFuture("nonexistent"));
    }

    @Test
    void getActiveFutureReturnsRegisteredFuture() {
        String key = "test_key";
        CompletableFuture<Void> cf = new CompletableFuture<>();
        activeGenerations().put(key, cf);

        assertSame(cf, service.getActiveFuture(key));
    }

    // ========== hasCompletedPass ==========

    @Test
    void hasCompletedPassReturnsFalseWhenNoPass() {
        assertFalse(service.hasCompletedPass("nonexistent"));
    }

    @Test
    void hasCompletedPassReturnsTrueWhenNormallyCompleted() throws IOException {
        String key = "test_video_720p";
        Files.createDirectories(tempDir.resolve("test"));
        Files.writeString(tempDir.resolve("test").resolve("done_seg_video_720p_"), "");
        activeGenerations().put(key, CompletableFuture.completedFuture(null));

        assertTrue(service.hasCompletedPass(key));
    }

    @Test
    void hasCompletedPassForgetsPassWhoseOutputWasWipedFromDisk() throws IOException {
        // Re-analysis deletes the cache dir; the playlists come back, the segments and marker do not.
        UUID id = UUID.randomUUID();
        Files.createDirectories(tempDir.resolve(id.toString()));
        String key = id + "_audio_1_copy";
        activeGenerations().put(key, CompletableFuture.completedFuture(null));

        assertFalse(service.hasCompletedPass(key));
        assertFalse(activeGenerations().containsKey(key));
    }

    @Test
    void segmentPrefixOfMapsPassKeysToTheirSegmentPrefix() {
        UUID id = UUID.randomUUID();
        assertEquals("seg_video_720p_", HlsTranscodeService.segmentPrefixOf(id + "_video_720p"));
        assertEquals("seg_audio_1_copy_", HlsTranscodeService.segmentPrefixOf(id + "_audio_1_copy"));
        assertNull(HlsTranscodeService.segmentPrefixOf(id + "_sub_x"));
        assertNull(HlsTranscodeService.segmentPrefixOf("nokey"));
    }

    @Test
    void hasCompletedPassReturnsFalseWhenPassFailed() {
        String key = "test_video_720p";
        activeGenerations().put(key, CompletableFuture.failedFuture(new RuntimeException("crash")));

        assertFalse(service.hasCompletedPass(key));
    }

    @Test
    void hasCompletedPassReturnsFalseWhenPassStillRunning() {
        String key = "test_video_720p";
        activeGenerations().put(key, new CompletableFuture<>());

        assertFalse(service.hasCompletedPass(key));
    }

    // ========== hasAnyActiveOrCompletedPassForFile ==========

    @Test
    void hasAnyActiveOrCompletedPassForFileReturnsFalseWhenNoPass() {
        assertFalse(service.hasAnyActiveOrCompletedPassForFile(UUID.randomUUID()));
    }

    @Test
    void hasAnyActiveOrCompletedPassForFileReturnsTrueWhenActivePass() {
        UUID id = UUID.randomUUID();
        activeGenerations().put(id + "_video_720p", new CompletableFuture<>());

        assertTrue(service.hasAnyActiveOrCompletedPassForFile(id));
    }

    @Test
    void hasAnyActiveOrCompletedPassForFileReturnsTrueWhenCompletedPass() {
        UUID id = UUID.randomUUID();
        activeGenerations().put(id + "_video_720p", CompletableFuture.completedFuture(null));

        assertTrue(service.hasAnyActiveOrCompletedPassForFile(id));
    }

    @Test
    void hasAnyActiveOrCompletedPassForFileReturnsFalseWhenOnlyFailedPass() {
        UUID id = UUID.randomUUID();
        activeGenerations().put(id + "_video_720p",
                CompletableFuture.failedFuture(new RuntimeException("err")));

        assertFalse(service.hasAnyActiveOrCompletedPassForFile(id));
    }

    // ========== getCachedKeyframes ==========

    @Test
    void getCachedKeyframesCallsFfprobeOnFirstCall() {
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0, 10.0)));

        List<Double> result = service.getCachedKeyframes("/test/video.mkv");

        assertEquals(List.of(0.0, 5.0, 10.0), result);
        verify(ffprobeService, times(1)).getVideoTiming("/test/video.mkv");
    }

    @Test
    void getCachedKeyframesReturnsCachedResultOnSubsequentCalls() {
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        service.getCachedKeyframes("/test/video.mkv");
        service.getCachedKeyframes("/test/video.mkv");

        verify(ffprobeService, times(1)).getVideoTiming("/test/video.mkv");
    }

    // ========== getTotalDuration ==========

    @Test
    void getTotalDurationDelegatesToFfprobe() {
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(120.5);

        assertEquals(120.5, service.getTotalDuration("/test/video.mkv"));
    }

    // ========== stableSegmentOrNull ==========

    @Test
    void stableSegmentOrNullReturnsNullWhenFileDoesNotExist() throws IOException {
        Path nonExistent = tempDir.resolve("missing.ts");
        assertNull(service.stableSegmentOrNull(nonExistent));
    }

    @Test
    void stableSegmentOrNullReturnsNullWhenFileIsEmpty() throws IOException {
        Path empty = tempDir.resolve("empty.ts");
        Files.createFile(empty);
        assertNull(service.stableSegmentOrNull(empty));
    }

    @Test
    void aSegmentInTheCacheDirIsServedAtOnce() throws IOException {
        // It only gets there by an atomic move, so there is no "still being written" to wait out.
        Path seg = tempDir.resolve("stable.ts");
        Files.writeString(seg, "video segment data");

        assertEquals(seg, service.stableSegmentOrNull(seg));
    }

    // ========== waitForSegment ==========

    // ========== cleanupOldFiles ==========

    @Test
    void cleanupOldFilesDoesNothingWhenRootDoesNotExist() {
        ReflectionTestUtils.setField(service, "tmpDir", tempDir.resolve("nonexistent").toString());
        assertDoesNotThrow(() -> service.cleanupOldFiles());
    }

    @Test
    void cleanupOldFilesRemovesStaleDirAndClearsGeneration() throws IOException {
        Path staleDir = tempDir.resolve("stale-dir-uuid");
        Files.createDirectories(staleDir);
        Path staleFile = staleDir.resolve("seg_video_720p_00000.ts");
        Files.writeString(staleFile, "old data");
        Files.setLastModifiedTime(staleFile, FileTime.from(Instant.now().minus(3, ChronoUnit.HOURS)));

        activeGenerations().put("stale-dir-uuid_video_720p", CompletableFuture.completedFuture(null));
        generationLocks().put("stale-dir-uuid_video_720p", new Object());

        service.cleanupOldFiles();

        assertFalse(Files.exists(staleDir));
        assertFalse(activeGenerations().containsKey("stale-dir-uuid_video_720p"));
        assertFalse(generationLocks().containsKey("stale-dir-uuid_video_720p"));
    }

    @Test
    void cleanupOldFilesKeepsDirWithRecentFile() throws IOException {
        Path recentDir = tempDir.resolve("recent-dir-uuid");
        Files.createDirectories(recentDir);
        Files.writeString(recentDir.resolve("seg_video_720p_00000.ts"), "new data");

        service.cleanupOldFiles();

        assertTrue(Files.exists(recentDir));
    }

    @Test
    void cleanupOldFilesKeepsPlaylistOnlyDirForever() throws IOException {
        // Pre-generated playlists (e.g. scan-time music playlists) have no .ts segments;
        // they are kilobytes and keeping them is what makes first play instant.
        Path playlistDir = tempDir.resolve("playlist-only-uuid");
        Files.createDirectories(playlistDir);
        Path master = playlistDir.resolve("master_d1_t1_sWEBVTT.m3u8");
        Files.writeString(master, "#EXTM3U");
        Files.setLastModifiedTime(master, FileTime.from(Instant.now().minus(30, ChronoUnit.DAYS)));

        service.cleanupOldFiles();

        assertTrue(Files.exists(playlistDir));
    }

    @Test
    void cleanupOldFilesRemovesStaleSubtitleOnlyDir() throws IOException {
        // A dir with extracted subtitles but no segments (direct play with subtitles)
        // is not a pre-generated playlist dir and must still age out.
        Path subDir = tempDir.resolve("subtitle-only-uuid");
        Files.createDirectories(subDir);
        for (String name : new String[]{"master_d1_t1_sWEBVTT.m3u8", "sub_abc.srt", "seg_sub_abc_00000.vtt"}) {
            Path file = subDir.resolve(name);
            Files.writeString(file, "old data");
            Files.setLastModifiedTime(file, FileTime.from(Instant.now().minus(3, ChronoUnit.HOURS)));
        }

        service.cleanupOldFiles();

        assertFalse(Files.exists(subDir));
    }

    @Test
    void cleanupOldFilesKeepsDirWithMixOfOldAndRecentFiles() throws IOException {
        Path dir = tempDir.resolve("mixed-dir-uuid");
        Files.createDirectories(dir);
        Path oldFile = dir.resolve("seg_video_720p_00000.ts");
        Files.writeString(oldFile, "old data");
        Files.setLastModifiedTime(oldFile, FileTime.from(Instant.now().minus(3, ChronoUnit.HOURS)));
        Files.writeString(dir.resolve("seg_video_720p_00001.ts"), "new data");

        service.cleanupOldFiles();

        assertTrue(Files.exists(dir));
    }

    @Test
    void cleanupOldFilesSkipsDirWithUnexpiredKeepUntil() throws IOException {
        UUID mediaFileId = UUID.randomUUID();
        Path keepDir = tempDir.resolve(mediaFileId.toString());
        Files.createDirectories(keepDir);
        Path staleFile = keepDir.resolve("seg.ts");
        Files.writeString(staleFile, "data");
        Files.setLastModifiedTime(staleFile, FileTime.from(Instant.now().minus(3, ChronoUnit.HOURS)));

        service.extendKeepUntil(mediaFileId, System.currentTimeMillis() + 60_000);
        // Retention deadline is set, but the segment itself is stale
        Files.setLastModifiedTime(staleFile, FileTime.from(Instant.now().minus(3, ChronoUnit.HOURS)));

        service.cleanupOldFiles();

        assertTrue(Files.exists(keepDir));
    }

    @Test
    void cleanupOldFilesRemovesDirWithExpiredKeepUntil() throws IOException {
        UUID mediaFileId = UUID.randomUUID();
        Path keepDir = tempDir.resolve(mediaFileId.toString());
        Files.createDirectories(keepDir);
        service.extendKeepUntil(mediaFileId, System.currentTimeMillis() - 1_000);
        Path staleFile = keepDir.resolve("seg.ts");
        Files.writeString(staleFile, "data");
        try (var files = Files.list(keepDir)) {
            files.forEach(p -> {
                try {
                    Files.setLastModifiedTime(p, FileTime.from(Instant.now().minus(3, ChronoUnit.HOURS)));
                } catch (IOException e) {
                    throw new UncheckedIOException(e);
                }
            });
        }

        service.cleanupOldFiles();

        assertFalse(Files.exists(keepDir));
    }

    @Test
    void extendKeepUntilKeepsHighestDeadline() {
        UUID mediaFileId = UUID.randomUUID();
        long high = System.currentTimeMillis() + 3_600_000;
        service.extendKeepUntil(mediaFileId, high);
        service.extendKeepUntil(mediaFileId, System.currentTimeMillis() + 60_000);

        Path keepUntilFile = tempDir.resolve(mediaFileId.toString()).resolve("keep_until");
        assertTrue(Files.exists(keepUntilFile));
        assertDoesNotThrow(() -> assertEquals(high, Long.parseLong(Files.readString(keepUntilFile).trim())));
    }

    @Test
    void cleanupOldFilesDeletesLegacyKeepFiles() throws IOException {
        Path legacy = tempDir.resolve("pretranscode_keep_abc.txt");
        Files.writeString(legacy, "some-id\n");

        service.cleanupOldFiles();

        assertFalse(Files.exists(legacy));
    }

    @Test
    void cleanupOldFilesReleasesStaleTranscodeSlot() throws IOException {
        String dirName = "slot-holder-uuid";
        Path staleDir = tempDir.resolve(dirName);
        Files.createDirectories(staleDir);
        Path staleFile = staleDir.resolve("seg.ts");
        Files.writeString(staleFile, "data");
        Files.setLastModifiedTime(staleFile, FileTime.from(Instant.now().minus(3, ChronoUnit.HOURS)));

        filesWithAcquiredSlot().add(dirName);
        Semaphore semaphore = new Semaphore(0);
        ReflectionTestUtils.setField(service, "concurrentFileSlots", semaphore);

        service.cleanupOldFiles();

        assertEquals(1, semaphore.availablePermits());
        assertFalse(filesWithAcquiredSlot().contains(dirName));
    }

    @Test
    void cleanupOldFilesIgnoresKeepFileWithBlankLines() throws IOException {
        String keepId = "keep-blank-uuid";
        Path keepDir = tempDir.resolve(keepId);
        Files.createDirectories(keepDir);
        Path staleFile = keepDir.resolve("seg.ts");
        Files.writeString(staleFile, "data");
        Files.setLastModifiedTime(staleFile, FileTime.from(Instant.now().minus(3, ChronoUnit.HOURS)));

        // Keep file that contains blank lines and another ID — NOT keepId
        Path keepFile = tempDir.resolve("pretranscode_keep_xyz.txt");
        Files.writeString(keepFile, "\n  \nother-id\n");

        service.cleanupOldFiles();

        // Dir is not in keep list → should be removed
        assertFalse(Files.exists(keepDir));
    }

    // ========== ensurePassStarted ==========

    @Test
    void ensurePassStartedIsNoOpWhenPassAlreadyRunning() {
        String key = "file_video_720p";
        CompletableFuture<Void> running = new CompletableFuture<>(); // never completes
        activeGenerations().put(key, running);

        service.ensurePassStarted(key, () -> { throw new AssertionError("Should not be called"); });

        assertSame(running, activeGenerations().get(key));
    }

    // ========== ended passes & capacity ==========

    @Test
    void aPassThatRanToItsEndIsRememberedAsFinished() {
        service.ensurePassStarted("file-a_video_720p@12", () -> { });

        await().atMost(Duration.ofSeconds(5)).until(() -> !service.recentlyEndedSnapshot().isEmpty());
        HlsTranscodeService.EndedPassView ended = service.recentlyEndedSnapshot().getFirst();
        assertEquals("file-a", ended.mediaFileId());
        assertEquals(12, ended.startSegment());
        assertEquals(HlsTranscodeService.EndOutcome.FINISHED, ended.outcome());
        assertNull(ended.reason());
        assertEquals(-1, ended.lastSegment(), "it delivered nothing");
        assertTrue(ended.endedAtMillis() >= ended.startedAtMillis());
    }

    @Test
    void aFailedPassIsRememberedWithItsMessageAndNewestComesFirst() {
        service.ensurePassStarted("file-a_video_720p", () -> { });
        await().atMost(Duration.ofSeconds(5)).until(() -> service.recentlyEndedSnapshot().size() == 1);
        service.ensurePassStarted("file-b_audio_0_192k", () -> { throw new IllegalStateException("FFmpeg timed out"); });

        await().atMost(Duration.ofSeconds(5)).until(() -> service.recentlyEndedSnapshot().size() == 2);
        HlsTranscodeService.EndedPassView newest = service.recentlyEndedSnapshot().getFirst();
        assertEquals("file-b", newest.mediaFileId());
        assertEquals(HlsTranscodeService.EndOutcome.FAILED, newest.outcome());
        assertEquals("FFmpeg timed out", newest.reason());
    }

    @Test
    void onlyTheLastEndedPassesAreKept() {
        for (int i = 0; i < HlsTranscodeService.ENDED_CAPACITY + 5; i++) {
            int n = i;
            service.ensurePassStarted("file-" + n + "_video_720p", () -> { });
            await().atMost(Duration.ofSeconds(5)).until(() -> service.recentlyEndedSnapshot().stream()
                    .anyMatch(pass -> pass.mediaFileId().equals("file-" + n)));
        }

        assertEquals(HlsTranscodeService.ENDED_CAPACITY, service.recentlyEndedSnapshot().size());
    }

    @Test
    void capacityCountsRunningAndWaitingPasses() throws Exception {
        java.util.concurrent.CountDownLatch release = new java.util.concurrent.CountDownLatch(1);
        java.util.concurrent.CountDownLatch started = new java.util.concurrent.CountDownLatch(1);
        service.ensurePassStarted("file-a_video_720p", () -> {
            started.countDown();
            try {
                release.await();
            } catch (InterruptedException _) {
                Thread.currentThread().interrupt();
            }
        });
        assertTrue(started.await(5, java.util.concurrent.TimeUnit.SECONDS));

        HlsTranscodeService.Capacity busy = service.capacity();
        assertEquals(2, busy.fileSlots());
        assertEquals(1, busy.fileSlotsInUse());
        assertEquals(4, busy.passThreads());
        assertEquals(1, busy.passesRunning());
        assertEquals(0, busy.passesWaiting());
        HlsTranscodeService.RunningPassView running = service.runningPassesSnapshot().getFirst();
        assertEquals(0, running.startSegment());
        assertEquals(-1, running.lastSegment());

        release.countDown();
        await().atMost(Duration.ofSeconds(5)).until(() -> service.capacity().fileSlotsInUse() == 0);
    }

    @Test
    void aCopyPassDoesNotWaitForAThreadOfTheEncodes() throws Exception {
        // A player looked at every rendition of the file: the four pool threads are encoding.
        CountDownLatch release = new CountDownLatch(1);
        CountDownLatch encoding = new CountDownLatch(4);
        for (String rendition : List.of("video_720p", "video_480p", "audio_1_192k", "audio_2_192k")) {
            service.ensurePassStarted("file-a_" + rendition, () -> {
                encoding.countDown();
                try {
                    release.await();
                } catch (InterruptedException _) {
                    Thread.currentThread().interrupt();
                }
            });
        }
        assertTrue(encoding.await(5, TimeUnit.SECONDS));

        CountDownLatch copied = new CountDownLatch(3);
        service.ensurePassStarted("file-a_video_copy", copied::countDown);
        service.ensurePassStarted("file-a_video_fmp4@12", copied::countDown);
        service.ensurePassStarted("file-a_audio_1_copy", copied::countDown);
        assertTrue(copied.await(5, TimeUnit.SECONDS), "the copies ran while every pool thread was taken");
        assertEquals(4, service.capacity().passesRunning());

        release.countDown();
        await().atMost(Duration.ofSeconds(5)).until(() -> service.capacity().fileSlotsInUse() == 0);
    }

    @Test
    void whichPassesCopyTheirStream() {
        assertTrue(HlsTranscodeService.copiesItsStream("id_video_copy"));
        assertTrue(HlsTranscodeService.copiesItsStream("id_video_copy@40"));
        assertTrue(HlsTranscodeService.copiesItsStream("id_video_fmp4"));
        assertTrue(HlsTranscodeService.copiesItsStream("id_audio_3_copy@7"));
        assertTrue(HlsTranscodeService.copiesItsStream("id_audio_3_fmp4@7"));
        assertFalse(HlsTranscodeService.copiesItsStream("id_audio_3_ac3"));
        assertFalse(HlsTranscodeService.copiesItsStream("id_video_720p"));
        assertFalse(HlsTranscodeService.copiesItsStream("id_audio_3_192k"));
        assertFalse(HlsTranscodeService.copiesItsStream("nothing"));
    }

    @Test
    void startSegmentComesFromThePassKey() {
        assertEquals(0, HlsTranscodeService.startSegmentOf("id_video_720p"));
        assertEquals(37, HlsTranscodeService.startSegmentOf("id_video_720p@37"));
        assertEquals(0, HlsTranscodeService.startSegmentOf("id_video_720p@x"));
    }

    // ========== background niceness ==========

    @Test
    void backgroundPassUsesNiceWrapperWhenAvailable() throws IOException {
        Path wrapperDir = Files.createDirectories(tempDir.resolve("nice-wrapper"));
        when(backgroundFfmpeg.wrapperDir()).thenReturn(wrapperDir);

        assertNotNull(service.ffmpegFor(true));
        verify(jaffree, never()).getFFMPEG();

        service.ffmpegFor(false);
        verify(jaffree).getFFMPEG();
    }

    @Test
    void backgroundPassFallsBackToNormalFfmpegWithoutWrapper() {

        service.ffmpegFor(true);

        verify(jaffree).getFFMPEG();
    }

    // ========== background priority & preemption ==========

    @Test
    void backgroundPassIsDroppedWhenNoBackgroundFileSlotAvailable() {
        ReflectionTestUtils.setField(service, "backgroundFileBudget", new Semaphore(0));
        java.util.concurrent.atomic.AtomicBoolean started = new java.util.concurrent.atomic.AtomicBoolean(false);

        service.ensurePassStarted("bg-file_video_720p", () -> started.set(true), true);

        await().atMost(2, TimeUnit.SECONDS)
                .until(() -> !activeGenerations().containsKey("bg-file_video_720p"));
        assertFalse(started.get(), "dropped background pass must not start FFmpeg");
    }

    @Test
    void backgroundPassIsDroppedWhenPassBudgetExhausted() {
        ReflectionTestUtils.setField(service, "backgroundPassBudget", new Semaphore(0));
        java.util.concurrent.atomic.AtomicBoolean started = new java.util.concurrent.atomic.AtomicBoolean(false);

        service.ensurePassStarted("bg-file_video_720p", () -> started.set(true), true);

        await().atMost(2, TimeUnit.SECONDS)
                .until(() -> !activeGenerations().containsKey("bg-file_video_720p"));
        assertFalse(started.get(), "dropped background pass must not start FFmpeg");
    }

    @Test
    void interactivePassPreemptsRunningBackgroundPassForFileSlot() throws Exception {
        ReflectionTestUtils.setField(service, "concurrentFileSlots", new Semaphore(1));
        CountDownLatch backgroundRunning = new CountDownLatch(1);
        CountDownLatch interactiveRan = new CountDownLatch(1);

        service.ensurePassStarted("bg-file_video_720p", () -> {
            backgroundRunning.countDown();
            try {
                // Simulates a long FFmpeg pass; the await is interrupted by preemption
                new CountDownLatch(1).await(30, TimeUnit.SECONDS);
                throw new IllegalStateException("pass was not preempted");
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                throw new IllegalStateException("interrupted", e);
            }
        }, true);
        assertTrue(backgroundRunning.await(2, TimeUnit.SECONDS));

        service.ensurePassStarted("fg-file_video_copy", interactiveRan::countDown, false);

        assertTrue(interactiveRan.await(5, TimeUnit.SECONDS), "interactive pass should run after preempting background");
        // The preempted background pass is forgotten so a later event can restart it
        await().atMost(2, TimeUnit.SECONDS)
                .until(() -> !activeGenerations().containsKey("bg-file_video_720p"));
    }

    @Test
    void backgroundRequestDoesNotRestartFailedPass() {
        String key = "bg-file_video_720p";
        activeGenerations().put(key, CompletableFuture.failedFuture(new IllegalStateException("boom")));

        service.ensurePassStarted(key, () -> { throw new AssertionError("Should not restart"); }, true);

        assertTrue(activeGenerations().get(key).isCompletedExceptionally());
    }

    // ========== startAudioPass ==========

    @Test
    void startAudioPassCutsAudioOnlyFilesOnTheSameSyntheticGridAsThePlaylist() {
        when(ffprobeService.getVideoTiming("/test/audio.mkv")).thenReturn(timing(List.of()));
        when(ffprobeService.getTotalDuration("/test/audio.mkv")).thenReturn(30.0);
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        // Non-AAC source (e.g. Opus) must be re-encoded to AAC
        service.startAudioPass("/test/audio.mkv", tempDir, 0, AudioQuality.Q192K, "opus");

        verify(ffmpegMock).executeAsync();
        List<String> args = outputArgsOf(ffmpegMock);
        assertContainsSequence(args, "-c:a", "aac");
        assertContainsSequence(args, "-b:a", "192k");
        // Jittery source timestamps must not reach the AAC packets: hls.js would inject silent
        // frames on every jump and the web player's audio would fall behind the picture.
        assertContainsSequence(args, "-af", "aresample=async=1");
        // A file without keyframes (audio-only) gets a synthetic 10s grid, and the
        // pass cuts on exactly the boundaries the playlist advertises. A plain
        // -segment_time would slice it into pieces the playlist never mentions.
        assertContainsSequence(args, "-segment_times", "10.000000,20.000000");
        assertDoesNotContain(args, "-segment_time");
    }

    @Test
    void startAudioPassCopiesWhenSourceIsAac() {
        when(ffprobeService.getVideoTiming("/test/audio.m4a")).thenReturn(timing(List.of()));
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        // AAC source targeting the AAC 192k quality → stream copy instead of a re-encode,
        // so the AAC encoder (which can hang on some inputs) is never invoked.
        service.startAudioPass("/test/audio.m4a", tempDir, 0, AudioQuality.Q192K, "aac");

        verify(ffmpegMock).executeAsync();
        List<String> args = outputArgsOf(ffmpegMock);
        assertContainsSequence(args, "-c:a", "copy");
        // A stream copy has no filter graph; -af would make FFmpeg reject the command.
        assertDoesNotContain(args, "-af");
        // -force_key_frames is meaningless (and rejected) with -c:a copy
        assertDoesNotContain(args, "-force_key_frames");
    }

    @Test
    void startAudioPassCopyQualityStreamCopiesMpegTsNativeCodec() {
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of()));
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        // DTS is MPEG-TS native: the copy quality must never re-encode it.
        service.startAudioPass("/test/video.mkv", tempDir, 1, AudioQuality.COPY, "dts");

        verify(ffmpegMock).executeAsync();
        List<String> args = outputArgsOf(ffmpegMock);
        assertContainsSequence(args, "-c:a", "copy");
        assertDoesNotContain(args, "-force_key_frames");
    }

    @Test
    void startAudioPassCopyQualityStreamCopiesTrueHd() {
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of()));
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        // A receiver only decodes TrueHD (and the Atmos in it) that arrives as it is in the file.
        service.startAudioPass("/test/video.mkv", tempDir, 1, AudioQuality.COPY, "truehd");

        verify(ffmpegMock).executeAsync();
        assertContainsSequence(outputArgsOf(ffmpegMock), "-c:a", "copy");
    }

    @Test
    void startAudioPassCopyQualityTranscodesNonNativeCodecToAac() {
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of()));
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        // FLAC cannot be carried in MPEG-TS: the copy quality falls back to AAC at 192k.
        service.startAudioPass("/test/video.mkv", tempDir, 1, AudioQuality.COPY, "flac");

        verify(ffmpegMock).executeAsync();
        List<String> args = outputArgsOf(ffmpegMock);
        assertContainsSequence(args, "-c:a", "aac");
        assertContainsSequence(args, "-b:a", "192k");
        assertContainsSequence(args, "-af", "aresample=async=1");
    }

    @Test
    void startVideoPassWritesExplicitPesLengthsForCleanSegmentBoundaries() {
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 2.0, 4.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(6.0);
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        service.startVideoPass("/test/video.mkv", tempDir, VideoQuality.COPY);

        verify(ffmpegMock).executeAsync();
        List<String> args = outputArgsOf(ffmpegMock);
        assertContainsSequence(args, "-c:v", "copy");
        // Without explicit PES lengths the final PES packet of every segment is unbounded
        // and clients reading segments back to back flag it corrupt on each boundary.
        assertContainsSequence(args, "-segment_format_options", "omit_video_pes_length=0");
        // The cut grid must stay exactly the keyframe grid the playlists advertise.
        assertContainsSequence(args, "-segment_times", "2.000000,4.000000");
    }

    @Test
    void startAudioPassForceStopsStalledPassThatProducesNoOutput() {
        ReflectionTestUtils.setField(service, "passStallTimeoutSeconds", 0L);
        when(ffprobeService.getVideoTiming("/test/audio.mkv")).thenReturn(timing(List.of()));
        when(ffprobeService.getTotalDuration("/test/audio.mkv")).thenReturn(30.0);

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        // A pass that never completes and never writes a segment → must be reaped as stalled.
        FFmpegResultFuture neverCompletes = new FFmpegResultFuture(new CompletableFuture<>(), new Stopper() {
            @Override public void graceStop() { /* no-op */ }
            @Override public void forceStop() { /* no-op */ }
            @Override public void setProcess(Process process) { /* no-op */ }
        });
        when(ffmpegMock.executeAsync()).thenReturn(neverCompletes);

        assertThrows(IllegalStateException.class,
                () -> service.startAudioPass("/test/audio.mkv", tempDir, 0, AudioQuality.Q192K, "opus"));
    }

    // ========== generateVideoSegment ==========

    @Test
    void generateVideoSegmentCopyModeCallsExecute() {
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        service.generateVideoSegment("/test/video.mkv", tempDir.resolve("out.ts"), 0.0, 10.0, VideoQuality.COPY);

        verify(ffmpegMock).executeAsync();
        List<String> args = outputArgsOf(ffmpegMock);
        assertContainsSequence(args, "-c:v", "copy");
        assertDoesNotContain(args, "-b:v");
        assertDoesNotContain(args, "-vf");
    }

    @Test
    void generateVideoSegmentTranscodeModeCallsExecute() {
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        service.generateVideoSegment("/test/video.mkv", tempDir.resolve("out.ts"), 0.0, 10.0, VideoQuality.Q720P);

        verify(ffmpegMock).executeAsync();
        List<String> args = outputArgsOf(ffmpegMock);
        assertContainsSequence(args, "-c:v", "libx264");
        assertContainsSequence(args, "-vf", "scale=1280:720,format=yuv420p");
        assertContainsSequence(args, "-b:v", "2000k");
        // A ceiling, so no segment blows through what the master advertises.
        assertContainsSequence(args, "-maxrate", "4000k");
        assertContainsSequence(args, "-bufsize", "4000k");
        assertContainsSequence(args, "-preset", "ultrafast");
    }

    // ========== generateAudioSegment ==========

    @Test
    void generateAudioSegmentTranscodeModeCallsExecute() {
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        service.generateAudioSegment("/test/audio.mkv", tempDir.resolve("out.ts"), 0.0, 10.0, 0, AudioQuality.Q192K, "aac");

        verify(ffmpegMock).executeAsync();
        assertContainsSequence(outputArgsOf(ffmpegMock), "-af", "aresample=async=1");
    }

    @Test
    void generateAudioSegmentCopyModeNativeCodecCallsExecute() {
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        // AAC and MP3 are MPEG-TS native — stream copy should be used
        service.generateAudioSegment("/test/audio.mp3", tempDir.resolve("out.ts"), 0.0, 10.0, 0, AudioQuality.COPY, "mp3");

        verify(ffmpegMock).executeAsync();
    }

    @Test
    void generateAudioSegmentCopyModeNonNativeCodecTranscodesToAac() {
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        // FLAC cannot be muxed into MPEG-TS — must be transcoded to AAC
        service.generateAudioSegment("/test/audio.flac", tempDir.resolve("out.ts"), 0.0, 10.0, 0, AudioQuality.COPY, "flac");

        verify(ffmpegMock).executeAsync();
    }

    @Test
    void generateVideoSegmentThrowsWhenFfmpegFails() {
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync())
                .thenReturn(new FFmpegResultFuture(CompletableFuture.failedFuture(new IllegalStateException("boom")), NOOP_STOPPER));

        Path out = tempDir.resolve("out.ts");
        assertThrows(IllegalStateException.class,
                () -> service.generateVideoSegment("/test/video.mkv", out, 0.0, 10.0, VideoQuality.COPY));
    }

    // ========== pass timeouts ==========

    @Test
    void startVideoPassForceStopsPassThatExceedsTheOverallTimeout() {
        ReflectionTestUtils.setField(service, "passTimeoutMultiplier", 0.0);
        ReflectionTestUtils.setField(service, "passTimeoutMinSeconds", 0L);
        ReflectionTestUtils.setField(service, "passStallTimeoutSeconds", 3600L);
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(neverCompletingFFmpegFuture());

        assertThrows(IllegalStateException.class,
                () -> service.startVideoPass("/test/video.mkv", tempDir, VideoQuality.Q720P));
    }

    @Test
    void startVideoPassKeepsRunningWhileItProducesSegments() throws IOException {
        // The stall deadline has already passed and the FFmpeg future times out on the first poll,
        // so the pass loop really enters its TimeoutException branch and evaluates the stall check.
        // FFmpeg has written into its work dir → the pass is judged healthy and runs on to completion.
        ReflectionTestUtils.setField(service, "passStallTimeoutSeconds", 0L);
        Path cacheDir = Files.createDirectories(tempDir.resolve("producing"));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        TimesOutOnceFuture ffmpegFuture = new TimesOutOnceFuture();
        ffmpegFuture.complete(null);
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenAnswer(_ -> {
            try (var dirs = Files.list(cacheDir)) {
                Path workDir = dirs.filter(p -> p.getFileName().toString().startsWith(PassWorkDir.DIR_PREFIX))
                        .findFirst().orElseThrow();
                Files.writeString(workDir.resolve("seg_video_720p_00000.ts"), "data");
            }
            return new FFmpegResultFuture(ffmpegFuture, NOOP_STOPPER);
        });

        service.startVideoPass("/test/video.mkv", cacheDir, VideoQuality.Q720P);

        assertEquals(1, ffmpegFuture.timeouts(), "the pass must have gone through the stall check");
        assertTrue(service.hasDoneMarker(cacheDir, "seg_video_720p_"));
        assertEquals("data", Files.readString(cacheDir.resolve("seg_video_720p_00000.ts")),
                "the segment must have been delivered out of the work dir");
    }

    @Test
    void startVideoPassIsForceStoppedWhenItProducesNoSegmentBeforeTheStallDeadline() throws IOException {
        // Same timing as the test above, but with an empty cache dir: the stall check now trips.
        ReflectionTestUtils.setField(service, "passStallTimeoutSeconds", 0L);
        Path cacheDir = Files.createDirectories(tempDir.resolve("stalled"));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        TimesOutOnceFuture ffmpegFuture = new TimesOutOnceFuture();
        ffmpegFuture.complete(null);
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(new FFmpegResultFuture(ffmpegFuture, NOOP_STOPPER));

        assertThrows(IllegalStateException.class,
                () -> service.startVideoPass("/test/video.mkv", cacheDir, VideoQuality.Q720P));
        assertFalse(service.hasDoneMarker(cacheDir, "seg_video_720p_"));
    }

    // ========== done markers ==========

    @Test
    void hasDoneMarkerIsFalseBeforeAPassCompleted() {
        assertFalse(service.hasDoneMarker(tempDir, "seg_video_720p_"));
    }

    @Test
    void startAudioPassWritesDoneMarker() {
        when(ffprobeService.getVideoTiming("/test/audio.mkv")).thenReturn(timing(List.of()));
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        service.startAudioPass("/test/audio.mkv", tempDir, 1, AudioQuality.Q192K, "opus");

        assertTrue(service.hasDoneMarker(tempDir, "seg_audio_1_192k_"));
    }

    // ========== cache dir failures ==========

    @Test
    void startVideoPassThrowsWhenCacheDirCannotBeCreated() throws IOException {
        Path regularFile = tempDir.resolve("not-a-dir");
        Files.writeString(regularFile, "x");
        Path impossibleCacheDir = regularFile.resolve("cache");

        assertThrows(IllegalStateException.class,
                () -> service.startVideoPass("/test/video.mkv", impossibleCacheDir, VideoQuality.Q720P));
    }

    @Test
    void startAudioPassThrowsWhenCacheDirCannotBeCreated() throws IOException {
        Path regularFile = tempDir.resolve("not-a-dir-audio");
        Files.writeString(regularFile, "x");
        Path impossibleCacheDir = regularFile.resolve("cache");

        assertThrows(IllegalStateException.class,
                () -> service.startAudioPass("/test/audio.mkv", impossibleCacheDir, 0, AudioQuality.Q192K, "opus"));
    }

    // ========== hasActivePassForFile ==========

    @Test
    void hasActivePassForFileIsTrueWhileAPassIsEncoding() {
        UUID id = UUID.randomUUID();
        activeGenerations().put(id + "_video_720p", new CompletableFuture<>());

        assertTrue(service.hasActivePassForFile(id));
    }

    @Test
    void hasActivePassForFileIsFalseWhenAllPassesFinished() {
        UUID id = UUID.randomUUID();
        activeGenerations().put(id + "_video_720p", CompletableFuture.completedFuture(null));

        assertFalse(service.hasActivePassForFile(id));
        assertFalse(service.hasActivePassForFile(UUID.randomUUID()));
    }

    // ========== probe cache seeding ==========

    @Test
    void seedAudioOnlyKeyframesSkipsTheKeyframeProbe() {
        service.seedAudioOnlyKeyframes("/test/audio.mp3");

        assertEquals(List.of(), service.getCachedKeyframes("/test/audio.mp3"));
        verify(ffprobeService, never()).getVideoTiming("/test/audio.mp3");
    }

    @Test
    void seedDurationSkipsTheDurationProbe() {
        service.seedDuration("/test/audio.mp3", 42.0);

        assertEquals(42.0, service.getTotalDuration("/test/audio.mp3"));
        verify(ffprobeService, never()).getTotalDuration("/test/audio.mp3");
    }

    // ========== stableSegmentOrNull / waitForSegment ==========

    @Test
    void aSegmentThatWasCleanedUpIsNoLongerServed() throws IOException {
        Path seg = tempDir.resolve("gone.ts");
        Files.writeString(seg, "data");
        assertEquals(seg, service.stableSegmentOrNull(seg));

        Files.delete(seg);

        assertNull(service.stableSegmentOrNull(seg));
    }

    // ========== pass admission failures ==========

    @Test
    void passFailsWhenTheExecutorIsAlreadyShutDown() {
        service.transcodeExecutor.shutdownNow();
        String key = "shutdown-file_video_720p";

        service.ensurePassStarted(key, () -> { /* never runs: the pool is gone */ }, true);

        assertTrue(activeGenerations().get(key).isCompletedExceptionally());
    }

    @Test
    void backgroundPassIsDroppedWhenAllFileSlotsAreTaken() {
        ReflectionTestUtils.setField(service, "concurrentFileSlots", new Semaphore(0));
        Semaphore backgroundBudget = new Semaphore(1);
        ReflectionTestUtils.setField(service, "backgroundFileBudget", backgroundBudget);

        service.ensurePassStarted("bg-file_video_720p", () -> {
            throw new AssertionError("dropped background pass must not start FFmpeg");
        }, true);

        await().atMost(2, TimeUnit.SECONDS)
                .until(() -> !activeGenerations().containsKey("bg-file_video_720p"));
        // The background budget is handed back when the file slot could not be acquired.
        assertEquals(1, backgroundBudget.availablePermits());
    }

    @Test
    void startAudioPassAlignsKeyframesWhenReencoding() {
        when(ffprobeService.getVideoTiming("/test/audio.mkv")).thenReturn(timing(List.of(0.0, 5.0, 10.0)));
        when(ffprobeService.getTotalDuration("/test/audio.mkv")).thenReturn(15.0);
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        // Non-AAC source with keyframes → the AAC encoder is forced onto the segment cut points.
        service.startAudioPass("/test/audio.mkv", tempDir, 0, AudioQuality.Q64K, "opus");

        verify(ffmpegMock).executeAsync();
        List<String> args = outputArgsOf(ffmpegMock);
        assertContainsSequence(args, "-c:a", "aac");
        assertContainsSequence(args, "-b:a", "64k");
        // The keyframe list (0, 5, 10) drives both the encoder's key frames and the segment cuts;
        // the leading 0.0 is not a cut point.
        assertContainsSequence(args, "-force_key_frames", "5.000000,10.000000");
        assertContainsSequence(args, "-segment_times", "5.000000,10.000000");
        assertContainsSequence(args, "-segment_time_delta", "0.05");
        assertTrue(service.hasDoneMarker(tempDir, "seg_audio_0_64k_"));
    }

    @Test
    void extendKeepUntilSurvivesAnUnwritableCacheRoot() throws IOException {
        Path regularFile = tempDir.resolve("tmp-root-is-a-file");
        Files.writeString(regularFile, "x");
        ReflectionTestUtils.setField(service, "tmpDir", regularFile.toString());

        assertDoesNotThrow(() -> service.extendKeepUntil(UUID.randomUUID(), System.currentTimeMillis() + 60_000));
    }

    // ========== cleanup edge cases ==========

    @Test
    void cleanupOldFilesSkipsTheNiceWrapperDirectory() throws IOException {
        Path wrapperDir = Files.createDirectories(tempDir.resolve("ffmpeg-nice"));
        Path script = wrapperDir.resolve("ffmpeg");
        Files.writeString(script, "#!/bin/sh\n");
        Files.setLastModifiedTime(script, FileTime.from(Instant.now().minus(30, ChronoUnit.DAYS)));

        service.cleanupOldFiles();

        assertTrue(Files.exists(script), "the nice wrapper must survive the cache cleanup");
    }

    @Test
    void cleanupOldFilesRemovesDirWithUnreadableKeepUntilFile() throws IOException {
        Path dir = Files.createDirectories(tempDir.resolve("bad-keep-until-uuid"));
        Files.writeString(dir.resolve("keep_until"), "not-a-number");
        Files.writeString(dir.resolve("seg.ts"), "data");
        try (var files = Files.list(dir)) {
            files.forEach(p -> {
                try {
                    Files.setLastModifiedTime(p, FileTime.from(Instant.now().minus(3, ChronoUnit.HOURS)));
                } catch (IOException e) {
                    throw new UncheckedIOException(e);
                }
            });
        }

        service.cleanupOldFiles();

        assertFalse(Files.exists(dir));
    }

    /**
     * A video probe that pins nothing down: NaN ends mean "could not be measured",
     * so the grid falls back to the container duration and nothing is trimmed —
     * the behaviour these tests were written against. Tests about trimming pass
     * real ends instead.
     */
    private static FfprobeService.VideoTiming timing(java.util.List<Double> keyframes) {
        return new FfprobeService.VideoTiming(keyframes, Double.NaN, Double.NaN);
    }

    // ========== Playlist reconciliation ==========

    private Path writePlaylist(String name, int entries) throws IOException {
        StringBuilder sb = new StringBuilder("""
                #EXTM3U
                #EXT-X-VERSION:6
                #EXT-X-TARGETDURATION:2
                #EXT-X-MEDIA-SEQUENCE:0
                #EXT-X-PLAYLIST-TYPE:VOD

                """);
        for (int i = 0; i < entries; i++) {
            sb.append("#EXTINF:2.000000,\n")
                    .append(String.format("seg_video_copy_%05d.ts%n", i));
        }
        sb.append("#EXT-X-ENDLIST\n");
        Path p = tempDir.resolve(name);
        Files.writeString(p, sb.toString());
        return p;
    }

    private void writeSegments(String prefix, int count) throws IOException {
        for (int i = 0; i < count; i++) {
            Files.writeString(tempDir.resolve(String.format("%s%05d.ts", prefix, i)), "data");
        }
    }

    private static long extinfCount(Path playlist) throws IOException {
        return Files.readAllLines(playlist).stream().filter(l -> l.startsWith("#EXTINF:")).count();
    }

    @Test
    void aPassThatRanToTheEndTrimsAPlaylistThatPromisesMore() throws IOException {
        Path playlist = writePlaylist("stream_video_copy.m3u8", 6);
        writeSegments("seg_video_copy_", 5);

        service.finishRendition(tempDir, "seg_video_copy_", true, 4);

        assertEquals(5, extinfCount(playlist));
        String content = Files.readString(playlist);
        assertTrue(content.contains("seg_video_copy_00004.ts"));
        assertFalse(content.contains("seg_video_copy_00005.ts"));
        assertTrue(content.endsWith("#EXT-X-ENDLIST\n"));
        assertTrue(content.startsWith("#EXTM3U"));
        assertFalse(Files.exists(tempDir.resolve("stream_video_copy.m3u8.tmp")));
        assertTrue(service.hasDoneMarker(tempDir, "seg_video_copy_"));
    }

    @Test
    void aMatchingPlaylistIsLeftAlone() throws IOException {
        Path playlist = writePlaylist("stream_video_copy.m3u8", 5);
        writeSegments("seg_video_copy_", 5);
        String before = Files.readString(playlist);

        service.finishRendition(tempDir, "seg_video_copy_", true, 4);

        assertEquals(before, Files.readString(playlist));
    }

    @Test
    void aPassThatStoppedBeforeTheEndNeverTrimsThePlaylist() throws IOException {
        // Its range was done; the segments after it are simply not written yet.
        Path playlist = writePlaylist("stream_video_copy.m3u8", 6);
        writeSegments("seg_video_copy_", 2);
        String before = Files.readString(playlist);

        service.finishRendition(tempDir, "seg_video_copy_", false, -1);

        assertEquals(before, Files.readString(playlist));
        assertFalse(service.hasDoneMarker(tempDir, "seg_video_copy_"));
    }

    @Test
    void aRenditionWithAHoleIsNotDone() throws IOException {
        writePlaylist("stream_video_copy.m3u8", 6);
        writeSegments("seg_video_copy_", 2);
        for (int i = 3; i < 6; i++) {
            Files.writeString(tempDir.resolve(String.format("seg_video_copy_%05d.ts", i)), "data");
        }

        service.finishRendition(tempDir, "seg_video_copy_", false, -1);

        assertFalse(service.hasDoneMarker(tempDir, "seg_video_copy_"));
    }

    @Test
    void aRenditionAssembledFromSeveralPassesIsDoneOnceEverySegmentExists() throws IOException {
        Path playlist = writePlaylist("stream_video_copy.m3u8", 6);
        writeSegments("seg_video_copy_", 6);

        service.finishRendition(tempDir, "seg_video_copy_", false, -1);

        assertTrue(service.hasDoneMarker(tempDir, "seg_video_copy_"));
        assertEquals(6, extinfCount(playlist));
    }

    @Test
    void aRangePassReachingTheEndOfTheFileTrimsTheTailItCouldNotWrite() throws IOException {
        // Started at 3, the file ended after segment 4: the playlist's sixth segment will never exist.
        Path playlist = writePlaylist("stream_video_copy.m3u8", 6);
        writeSegments("seg_video_copy_", 5);

        service.finishRendition(tempDir, "seg_video_copy_", false, 4);

        assertEquals(5, extinfCount(playlist));
        assertTrue(service.hasDoneMarker(tempDir, "seg_video_copy_"), "what is left of the playlist is all there");
    }

    @Test
    void trimmingNotifiesSoARemotePlaylistCanBeReuploaded() throws IOException {
        writePlaylist("stream_video_copy.m3u8", 6);
        writeSegments("seg_video_copy_", 5);
        List<Path> rewritten = new java.util.ArrayList<>();
        service.setPlaylistRewrittenListener(rewritten::add);

        service.trimPlaylist(tempDir, "seg_video_copy_", 5);

        assertEquals(1, rewritten.size());
        assertEquals("stream_video_copy.m3u8", rewritten.getFirst().getFileName().toString());
    }

    @Test
    void finishingDoesNothingWithoutAPlaylist() {
        assertDoesNotThrow(() -> service.finishRendition(tempDir, "seg_video_copy_", false, 3));
    }

    @Test
    void passKeysCarryTheSegmentARangePassStartsAt() {
        assertEquals("id_video_720p", HlsTranscodeService.passKeyFor("id_video_720p", 0));
        assertEquals("id_video_720p@42", HlsTranscodeService.passKeyFor("id_video_720p", 42));
        assertEquals("id_video_720p", HlsTranscodeService.renditionOf("id_video_720p@42"));
        assertEquals("id_audio_1_192k", HlsTranscodeService.renditionOf("id_audio_1_192k"));
        assertEquals("seg_video_720p_", HlsTranscodeService.segmentPrefixOf("id_video_720p@42"));
    }

    // ========== keyframe grid kept in the database ==========

    @Test
    void theKeyframeScanIsStoredForTheMediaFileItBelongsTo() {
        KeyframeGridStore store = mock(KeyframeGridStore.class);
        service.setKeyframeGridStore(store);
        UUID id = UUID.randomUUID();
        FfprobeService.VideoTiming scanned = timing(List.of(0.0, 5.0));
        when(store.load(id, 77L)).thenReturn(Optional.empty());
        when(ffprobeService.getVideoTiming("/test/stored.mkv")).thenReturn(scanned);
        service.registerSource("/test/stored.mkv", id, 77L);

        assertEquals(List.of(0.0, 5.0), service.getCachedKeyframes("/test/stored.mkv"));

        verify(store).save(id, 77L, scanned);
    }

    @Test
    void aStoredKeyframeScanSparesTheFileFromBeingReadAgain() {
        KeyframeGridStore store = mock(KeyframeGridStore.class);
        service.setKeyframeGridStore(store);
        UUID id = UUID.randomUUID();
        when(store.load(id, 77L)).thenReturn(Optional.of(timing(List.of(0.0, 4.0, 8.0))));
        service.registerSource("/test/known.mkv", id, 77L);

        assertEquals(List.of(0.0, 4.0, 8.0), service.getCachedKeyframes("/test/known.mkv"));

        verify(ffprobeService, never()).getVideoTiming("/test/known.mkv");
    }

    @Test
    void aFileWhosePlaylistsAreOutKeepsTheGridOfThePacketScan() throws IOException {
        // Its playlists were written from a scan of every packet and the row is gone: what the
        // file's own index gives may cut elsewhere, and a pass must cut where they say.
        KeyframeGridStore store = mock(KeyframeGridStore.class);
        service.setKeyframeGridStore(store);
        UUID id = UUID.randomUUID();
        Files.createDirectories(tempDir.resolve(id.toString()));
        Files.writeString(tempDir.resolve(id.toString()).resolve("stream_video_copy.m3u8"), "#EXTM3U\n");
        FfprobeService.VideoTiming scanned = timing(List.of(0.0, 5.0));
        when(store.load(id, 77L)).thenReturn(Optional.empty());
        when(ffprobeService.scanVideoTiming("/test/out.mkv")).thenReturn(scanned);
        service.registerSource("/test/out.mkv", id, 77L);

        assertEquals(List.of(0.0, 5.0), service.getCachedKeyframes("/test/out.mkv"));

        verify(ffprobeService, never()).getVideoTiming("/test/out.mkv");
        verify(store).save(id, 77L, scanned);
    }

    @Test
    void aFileNobodyRegisteredIsScannedAndNotStored() {
        KeyframeGridStore store = mock(KeyframeGridStore.class);
        service.setKeyframeGridStore(store);
        when(ffprobeService.getVideoTiming("/test/loose.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        service.getCachedKeyframes("/test/loose.mkv");

        verifyNoInteractions(store);
    }

    @Test
    void playlistNameIsDerivedFromTheSegmentPrefix() {
        assertEquals("stream_video_copy.m3u8", HlsTranscodeService.playlistNameFor("seg_video_copy_"));
        assertEquals("stream_video_480p.m3u8", HlsTranscodeService.playlistNameFor("seg_video_480p_"));
        assertEquals("stream_audio_1_192k.m3u8", HlsTranscodeService.playlistNameFor("seg_audio_1_192k_"));
        assertNull(HlsTranscodeService.playlistNameFor("seg_sub_7_"));
    }
}
