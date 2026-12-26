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
 * The whole chain a player drives, on the real FFmpeg: playlists, a segment request halfway a
 * cold file, the pass that request starts, a second viewer at the beginning, and playing on
 * across the place where the two passes meet. Only RabbitMQ and the database are stand-ins
 * (a pass request is handed straight to the handler's entry point).
 * <p>
 * Not named {@code *IntegrationTest}: on an FFmpeg older than 9 these tests skip, and
 * {@code ci/check-integration-tests.sh} fails a build in which such a class did not run. The CI
 * job {@code transcoder-ffmpeg} runs them on the FFmpeg the images ship and does not let them skip.
 */
class HlsRangePlaybackFfmpegTest {

    private static final String NODE = "test-node";
    private static final int HALFWAY = 6;

    @TempDir
    Path tempDir;

    private Jaffree jaffree;
    private HlsTranscodeService transcodeService;
    private HlsService hlsService;
    private final List<TranscodePassRequestedData> requested = Collections.synchronizedList(new ArrayList<>());
    private UUID id;
    private Path source;
    private Path cacheDir;

    @BeforeEach
    void setUp() throws IOException {
        assumeTrue(FfmpegTestMedia.ffmpegInstalled(), "ffmpeg not installed");
        jaffree = FfmpegTestMedia.jaffree();
        assumeTrue(FfmpegTestMedia.supportsSeekPasses(jaffree), "passes that begin halfway need FFmpeg 9 or newer");
        Path tmp = Files.createDirectory(tempDir.resolve("tmp"));
        transcodeService = FfmpegTestMedia.service(jaffree, tmp);
        source = FfmpegTestMedia.source(jaffree, tempDir, 24.0, 24.0, "film.mkv", "ac3", 2);
        id = UUID.randomUUID();
        cacheDir = tmp.resolve(id.toString());

        MediaFileEntity mediaFile = mediaFile(source);
        MediaFileRepository mediaFiles = mock(MediaFileRepository.class);
        when(mediaFiles.findById(id)).thenReturn(Optional.of(mediaFile));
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
        hlsService.registerBackgroundPassResume(); // @PostConstruct
        // What HandleTranscodePassRequested does with the message.
        doAnswer(invocation -> {
            TranscodePassRequestedData data = invocation.getArgument(0);
            requested.add(data);
            hlsService.startPass(data);
            return null;
        }).when(messageSender).sendTranscodePassRequested(any(), any());

        hlsService.generateAllPlaylists(id, false, true, SubtitleFormat.WEBVTT);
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

    private static String audio(int index) {
        return String.format("seg_audio_1_192k_%05d.ts", index);
    }

    @Test
    void aViewerWhoResumesHalfwayIsServedFromThereAndTheRenditionStillCompletes() throws IOException {
        int count = transcodeService.gridFor(source.toString(), StreamRole.videoEncode()).segmentCount();
        assertTrue(count > HALFWAY + 3, "expected more segments, got " + count);
        assertTrue(Files.readString(cacheDir.resolve("stream_video_480p.m3u8")).contains(HlsPlaylistBuilder.SEEK_TAG),
                "the playlist must tell the requesting side that passes may begin halfway");

        // Resume halfway, on a cold cache.
        Path firstVideo = hlsService.getVideoSegment(id, video(HALFWAY));
        Path firstAudio = hlsService.getAudioSegment(id, audio(HALFWAY));

        assertTrue(Files.size(firstVideo) > 0);
        assertTrue(Files.size(firstAudio) > 0);
        assertFalse(Files.exists(cacheDir.resolve(video(0))), "the pass must have begun at the requested segment");
        assertFalse(Files.exists(cacheDir.resolve(audio(0))));
        assertEquals(Integer.valueOf(HALFWAY), requested.getFirst().getStartSegment());
        assertEquals(id + "_video_480p@" + HALFWAY, requested.getFirst().getPassKey());

        // The player reads on: the same pass serves it, nothing new is asked for.
        hlsService.getVideoSegment(id, video(HALFWAY + 1));
        hlsService.getAudioSegment(id, audio(HALFWAY + 1));
        assertEquals(2, requested.size(), "one pass per rendition, however many segments are read from it");

        // A second viewer starts at the beginning and plays across the place the first one entered.
        for (int i = 0; i < count; i++) {
            assertTrue(Files.size(hlsService.getVideoSegment(id, video(i))) > 0, video(i));
            assertTrue(Files.size(hlsService.getAudioSegment(id, audio(i))) > 0, audio(i));
        }
        TranscodePassRequestedData fromZero = requested.stream()
                .filter(r -> r.getStartSegment() == null && "VIDEO".equalsIgnoreCase(r.getPassCategory()))
                .findFirst().orElseThrow();
        assertEquals(id + "_video_480p", fromZero.getPassKey());

        await().atMost(30, TimeUnit.SECONDS).until(() ->
                transcodeService.hasDoneMarker(cacheDir, "seg_video_480p_")
                        && transcodeService.hasDoneMarker(cacheDir, "seg_audio_1_192k_"));
        assertEquals(count, FfmpegTestMedia.segments(cacheDir, "seg_video_480p_").size());

        // Two passes per rendition, one stream for the player.
        Path videoStream = FfmpegTestMedia.concatenate(cacheDir, "seg_video_480p_");
        assertEquals(FfmpegTestMedia.decodableFrames(jaffree, source, null),
                FfmpegTestMedia.decodableFrames(jaffree, videoStream, "mpegts"),
                "every source frame must decode from the assembled video");
        assertEvenlySpaced(FfmpegTestMedia.packetTimes(jaffree, FfmpegTestMedia.concatenate(cacheDir, "seg_audio_1_192k_")),
                SeekRecipe.AAC_FRAME, "audio");
    }

    @Test
    void seekingBackBeforeTheOpenPositionStartsAPassThatStopsWhereTheFirstBegan() throws IOException {
        hlsService.getVideoSegment(id, video(HALFWAY));
        await().atMost(30, TimeUnit.SECONDS).until(() -> transcodeService.activeStarts(id + "_video_480p").isEmpty());

        hlsService.getVideoSegment(id, video(2));

        TranscodePassRequestedData back = requested.getLast();
        assertEquals(Integer.valueOf(2), back.getStartSegment());
        assertEquals(Integer.valueOf(HALFWAY), back.getEndSegment(), "up to the first segment that is already there");
        await().atMost(30, TimeUnit.SECONDS).until(() -> transcodeService.activeStarts(id + "_video_480p").isEmpty());
        assertFalse(Files.exists(cacheDir.resolve(video(1))), "nothing before the seek target is encoded");
        for (int i = 2; i < HALFWAY; i++) {
            assertTrue(Files.exists(cacheDir.resolve(video(i))), video(i));
        }
        assertFalse(transcodeService.hasDoneMarker(cacheDir, "seg_video_480p_"));
    }

    @Test
    void preTranscodeBeginsWhereTheViewerLeftOffAndThenFillsInWhatCameBefore() throws IOException {
        SegmentGrid grid = transcodeService.gridFor(source.toString(), StreamRole.videoEncode());
        int resumeSegment = 5;
        long resumeMs = Math.round(grid.starts().get(resumeSegment) * 1000) + 500;

        hlsService.startAllPasses(id, false, true, PassFilter.preTranscode(List.of("en"), 480), resumeMs);

        await().atMost(60, TimeUnit.SECONDS).until(() ->
                transcodeService.hasDoneMarker(cacheDir, "seg_video_480p_")
                        && transcodeService.hasDoneMarker(cacheDir, "seg_audio_1_192k_"));
        assertEquals(grid.segmentCount(), FfmpegTestMedia.segments(cacheDir, "seg_video_480p_").size());
        assertFalse(Files.exists(cacheDir.resolve("seg_video_720p_00000.ts")), "capped at 480p");
        // FFmpeg closed the segment at the resume position before it ever opened the first one.
        assertTrue(Files.getLastModifiedTime(cacheDir.resolve(video(resumeSegment)))
                        .compareTo(Files.getLastModifiedTime(cacheDir.resolve(video(0)))) <= 0,
                "the part the viewer is about to watch must be transcoded first");
        assertEquals(FfmpegTestMedia.decodableFrames(jaffree, source, null),
                FfmpegTestMedia.decodableFrames(jaffree, FfmpegTestMedia.concatenate(cacheDir, "seg_video_480p_"), "mpegts"));
    }

    /** Consecutive audio packets one frame apart: no gap, overlap or repeat anywhere, seams included. */
    private static void assertEvenlySpaced(List<Double> times, double step, String what) {
        assertTrue(times.size() > 10, what + " has too few packets: " + times.size());
        for (int i = 1; i < times.size(); i++) {
            assertEquals(step, times.get(i) - times.get(i - 1), 0.0005,
                    what + " packet " + i + " at " + times.get(i) + " does not follow " + times.get(i - 1));
        }
    }
}
