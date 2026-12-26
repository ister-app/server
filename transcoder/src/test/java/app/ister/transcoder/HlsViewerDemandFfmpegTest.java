package app.ister.transcoder;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MediaFileStreamEntity;
import app.ister.core.entity.NodeEntity;
import app.ister.core.enums.DirectoryType;
import app.ister.core.enums.StreamCodecType;
import app.ister.core.enums.SubtitleFormat;
import app.ister.core.eventdata.TranscodePassRequestedData;
import app.ister.core.node.MediaFileInputResolver;
import app.ister.core.node.NodeTokenManager;
import app.ister.core.node.RemoteNodeClient;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.MediaFileStreamRepository;
import app.ister.core.service.MessageSender;
import app.ister.core.status.PlaybackSessionRegistry;
import app.ister.core.utils.Jaffree;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.springframework.test.util.ReflectionTestUtils;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Optional;
import java.util.UUID;
import java.util.concurrent.TimeUnit;

import static org.awaitility.Awaitility.await;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyString;
import static org.mockito.Mockito.doAnswer;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.when;

/**
 * Passes that stop for their viewer, on the real FFmpeg: one that got far enough ahead, one
 * whose viewer left, and the request side that has the next stretch started in time.
 */
class HlsViewerDemandFfmpegTest {

    private static final String NODE = "test-node";
    private static final String VIDEO = "seg_video_480p_";
    /** Long enough that a pass is still running when its demand is first looked at. */
    private static final double SOURCE_SECONDS = 900.0;

    @TempDir
    Path tempDir;

    private Jaffree jaffree;
    private HlsTranscodeService transcodeService;
    private HlsService hlsService;
    private ViewerDemand demand;
    private final List<TranscodePassRequestedData> requested = Collections.synchronizedList(new ArrayList<>());
    private UUID id;
    private Path cacheDir;
    private int segmentCount;

    @BeforeEach
    void setUp() throws IOException {
        assumeTrue(FfmpegTestMedia.ffmpegInstalled(), "ffmpeg not installed");
        jaffree = FfmpegTestMedia.jaffree();
        assumeTrue(FfmpegTestMedia.supportsSeekPasses(jaffree), "passes that begin halfway need FFmpeg 9 or newer");
        Path tmp = Files.createDirectory(tempDir.resolve("tmp"));
        transcodeService = FfmpegTestMedia.service(jaffree, tmp);
        Path source = FfmpegTestMedia.source(jaffree, tempDir, SOURCE_SECONDS, SOURCE_SECONDS, "film.mkv");
        id = UUID.randomUUID();
        cacheDir = tmp.resolve(id.toString());
        demand = new ViewerDemand(new PlaybackSessionRegistry());
        transcodeService.setViewerDemand(demand);

        MediaFileRepository mediaFiles = mock(MediaFileRepository.class);
        when(mediaFiles.findById(id)).thenReturn(Optional.of(mediaFile(source)));
        var amqpAdmin = mock(org.springframework.amqp.core.AmqpAdmin.class);
        when(amqpAdmin.getQueueProperties(anyString())).thenReturn(new java.util.Properties());
        MediaFileInputResolver inputResolver = new MediaFileInputResolver(mock(NodeTokenManager.class),
                mock(app.ister.core.storage.ObjectStoreRegistry.class), new app.ister.core.config.S3Properties(),
                mock(app.ister.core.repository.DirectoryRepository.class), NODE, "http://127.0.0.1:8080");
        var tmpStores = new app.ister.core.storage.TmpStoreProvider((app.ister.core.storage.TmpStore) null);
        RemoteNodeClient remoteNodeClient = mock(RemoteNodeClient.class);
        SegmentUploadCoordinator uploads = new SegmentUploadCoordinator(transcodeService, remoteNodeClient, inputResolver, tmpStores);
        SharedTmpReadThrough sharedTmp = new SharedTmpReadThrough(tmpStores);
        ReflectionTestUtils.setField(sharedTmp, "tmpDir", tmp.toString());
        MessageSender messageSender = mock(MessageSender.class);
        hlsService = new HlsService(new HlsPlaylistBuilder(), mock(HlsSubtitleService.class),
                new HlsBitmapSubtitleService(jaffree, "/usr/bin/mkvextract"), transcodeService,
                mediaFiles, mock(MediaFileStreamRepository.class), messageSender,
                remoteNodeClient, inputResolver, mock(app.ister.core.storage.ObjectStoreRegistry.class), tmpStores, amqpAdmin,
                mock(org.springframework.transaction.PlatformTransactionManager.class), uploads, sharedTmp);
        ReflectionTestUtils.setField(hlsService, "tmpDir", tmp.toString());
        ReflectionTestUtils.setField(hlsService, "segmentTimeoutMs", 60000L);
        hlsService.setViewerDemand(demand);
        hlsService.registerBackgroundPassResume(); // @PostConstruct
        // What HandleTranscodePassRequested does with the message.
        doAnswer(invocation -> {
            TranscodePassRequestedData data = invocation.getArgument(0);
            requested.add(data);
            hlsService.startPass(data);
            return null;
        }).when(messageSender).sendTranscodePassRequested(any(), any());

        hlsService.generateAllPlaylists(id, false, true, SubtitleFormat.WEBVTT);
        segmentCount = transcodeService.gridFor(source.toString(), StreamRole.videoEncode()).segmentCount();
    }

    @AfterEach
    void tearDown() throws InterruptedException {
        if (transcodeService == null) return;
        FfmpegTestMedia.stopCopyPasses(transcodeService);
        transcodeService.transcodeExecutor.shutdown();
        if (!transcodeService.transcodeExecutor.awaitTermination(20, TimeUnit.SECONDS)) {
            transcodeService.transcodeExecutor.shutdownNow();
        }
    }

    private MediaFileEntity mediaFile(Path path) {
        DirectoryEntity directory = DirectoryEntity.builder()
                .name("test-dir")
                .path(path.getParent().toString())
                .directoryType(DirectoryType.LIBRARY)
                .nodeEntity(NodeEntity.builder().name(NODE).url("http://localhost:8080").build())
                .build();
        MediaFileEntity entity = MediaFileEntity.builder()
                .path(path.toString())
                .size(0)
                .directoryEntityId(UUID.randomUUID())
                .mediaFileStreamEntity(List.of(
                        MediaFileStreamEntity.builder().streamIndex(0).codecType(StreamCodecType.VIDEO)
                                .codecName("h264").width(640).height(360).path("").build(),
                        MediaFileStreamEntity.builder().streamIndex(1).codecType(StreamCodecType.AUDIO)
                                .codecName("ac3").width(0).height(0).language("eng").path("").build()))
                .build();
        entity.setDirectoryEntity(directory);
        return entity;
    }

    private static String video(int index) {
        return String.format("seg_video_480p_%05d.ts", index);
    }

    private void limits(long maxLeadSeconds, long idleStopSeconds) {
        ReflectionTestUtils.setField(demand, "maxLeadSeconds", maxLeadSeconds);
        ReflectionTestUtils.setField(demand, "idleStopSeconds", idleStopSeconds);
    }

    private void awaitNoPassRunning() {
        await().atMost(60, TimeUnit.SECONDS).until(() -> transcodeService.activeStarts(id + "_video_480p").isEmpty());
    }

    private int highestSegment() {
        return transcodeService.existingSegments(cacheDir, VIDEO).stream().mapToInt(Integer::intValue).max().orElse(-1);
    }

    @Test
    void aPassStopsAheadOfItsViewerAndTheNextStretchIsStartedBeforeTheyGetThere() throws IOException {
        limits(60, 0);

        // The viewer starts at the beginning and stays there.
        assertTrue(Files.size(hlsService.getVideoSegment(id, video(0))) > 0);
        assertTrue(Files.size(hlsService.getVideoSegment(id, video(2))) > 0);
        awaitNoPassRunning();

        int reached = highestSegment();
        double reachedSeconds = demand.startOf(cacheDir, VIDEO, reached);
        assertTrue(reachedSeconds >= 60.0, "a pass may get a minute ahead, it stopped at " + reachedSeconds);
        assertTrue(reached < segmentCount - 1, "the pass ran to the end of the file (" + segmentCount + " segments)");
        assertFalse(transcodeService.hasDoneMarker(cacheDir, VIDEO));
        assertEquals(1, requested.size());

        // They watch on. Well before the end of what is there nothing new is asked for …
        ReflectionTestUtils.setField(hlsService, "nextLookAhead", new java.util.concurrent.ConcurrentHashMap<String, Long>());
        hlsService.getVideoSegment(id, video(1));
        assertEquals(1, requested.size());

        // … but within the look-ahead (half the lead) of it, the next stretch is started, at
        // the first segment that is missing, without the viewer having to wait for anything.
        int near = reached;
        while (demand.startOf(cacheDir, VIDEO, near) > reachedSeconds - 10.0) near--;
        // (The planner gives a pass it did not see end twenty seconds to show another segment.)
        int nearTheEnd = near;
        await().atMost(60, TimeUnit.SECONDS).pollInterval(1, TimeUnit.SECONDS).until(() -> {
            ReflectionTestUtils.setField(hlsService, "nextLookAhead", new java.util.concurrent.ConcurrentHashMap<String, Long>());
            hlsService.getVideoSegment(id, video(nearTheEnd));
            return requested.size() == 2;
        });
        assertEquals(Integer.valueOf(reached + 1), requested.get(1).getStartSegment());
        await().atMost(30, TimeUnit.SECONDS).until(() -> Files.exists(cacheDir.resolve(video(reached + 1))));
        awaitNoPassRunning();
        assertTrue(highestSegment() < segmentCount - 1, "the second pass is held back like the first");
    }

    @Test
    void aRenditionAPlayerOnlyLookedAtIsNotTranscodedFurther() throws IOException {
        // The lead it would otherwise get is the whole file.
        limits(3600, 0);

        // mpv reads the first segment of every rendition of the master and asks for the second
        // ahead of time, and plays another one.
        assertTrue(Files.size(hlsService.getVideoSegment(id, video(0))) > 0);
        assertTrue(Files.size(hlsService.getVideoSegment(id, video(1))) > 0);
        awaitNoPassRunning();

        assertEquals("only opened, not played", transcodeService.recentlyEndedSnapshot().getFirst().reason());
        assertEquals(HlsTranscodeService.EndOutcome.STOPPED, transcodeService.recentlyEndedSnapshot().getFirst().outcome());
        int reached = highestSegment();
        assertTrue(demand.startOf(cacheDir, VIDEO, reached) >= ViewerDemand.PROBE_LEAD_SECONDS,
                "half a minute is there for a player that does go on with it");
        assertTrue(reached < segmentCount - 1, "the pass ran to the end of the file (" + segmentCount + " segments)");
        assertFalse(transcodeService.hasDoneMarker(cacheDir, VIDEO));

        // The player does go on with it after all: what is missing is started for them.
        ReflectionTestUtils.setField(hlsService, "nextLookAhead", new java.util.concurrent.ConcurrentHashMap<String, Long>());
        await().atMost(60, TimeUnit.SECONDS).pollInterval(1, TimeUnit.SECONDS).until(() -> {
            ReflectionTestUtils.setField(hlsService, "nextLookAhead", new java.util.concurrent.ConcurrentHashMap<String, Long>());
            hlsService.getVideoSegment(id, video(2));
            return requested.size() == 2;
        });
        assertEquals(Integer.valueOf(reached + 1), requested.get(1).getStartSegment());
        limits(60, 0);
        awaitNoPassRunning();
    }

    @Test
    void aPassStopsWhenItsViewerIsGoneAndComingBackStartsOneWhereTheyAre() throws IOException {
        limits(0, 1);

        assertTrue(Files.size(hlsService.getVideoSegment(id, video(0))) > 0);
        // Not another request: the viewer closed the player.
        awaitNoPassRunning();
        int reached = highestSegment();
        assertTrue(reached < segmentCount - 1, "the pass ran to the end of the file (" + segmentCount + " segments)");
        assertFalse(transcodeService.hasDoneMarker(cacheDir, VIDEO));

        // Back again, further on than anything that was written.
        int later = Math.min(segmentCount - 2, reached + 20);
        assertTrue(Files.size(hlsService.getVideoSegment(id, video(later))) > 0);
        assertEquals(Integer.valueOf(later), requested.getLast().getStartSegment());
    }
}
