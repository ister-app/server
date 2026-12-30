package app.ister.transcoder;

import app.ister.core.node.MediaFileInputResolver;
import app.ister.core.node.NodeTokenManager;
import app.ister.core.node.RemoteNodeClient;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MediaFileStreamEntity;
import app.ister.core.entity.NodeEntity;
import app.ister.core.enums.DirectoryType;
import app.ister.core.enums.EventType;
import app.ister.core.enums.StreamCodecType;
import app.ister.core.enums.SubtitleFormat;
import app.ister.core.eventdata.TranscodePassRequestedData;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.MediaFileStreamRepository;
import app.ister.core.service.MessageSender;
import app.ister.core.utils.Jaffree;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.junit.jupiter.api.io.TempDir;
import org.mockito.ArgumentCaptor;
import org.mockito.InjectMocks;
import org.mockito.InOrder;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.test.util.ReflectionTestUtils;

import com.github.kokorin.jaffree.ffmpeg.FFmpeg;
import com.github.kokorin.jaffree.ffmpeg.FFmpegResult;
import com.github.kokorin.jaffree.ffmpeg.FFmpegResultFuture;
import com.github.kokorin.jaffree.ffmpeg.Input;
import com.github.kokorin.jaffree.ffmpeg.Output;
import com.github.kokorin.jaffree.process.Stopper;

import java.io.IOException;
import java.nio.file.FileAlreadyExistsException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;
import java.util.concurrent.*;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.stream.Stream;

import static org.awaitility.Awaitility.await;
import static org.junit.jupiter.api.Assertions.*;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.Mockito.*;
import static org.mockito.Mockito.RETURNS_SELF;

@ExtendWith(MockitoExtension.class)
class HlsServiceTest {

    private static final String LOCAL_NODE_NAME = "test-node";

    @Mock private Jaffree jaffree;
    @Mock private FfprobeService ffprobeService;
    @Mock private app.ister.core.utils.BackgroundFfmpeg backgroundFfmpeg;
    @Mock private MediaFileRepository mediaFileRepository;
    @Mock private MediaFileStreamRepository mediaFileStreamRepository;
    @Mock private MessageSender messageSender;
    @Mock private RemoteNodeClient remoteNodeClient;
    @Mock private NodeTokenManager nodeTokenManager;
    @Mock private app.ister.core.storage.ObjectStoreRegistry objectStoreRegistry;
    @Mock private app.ister.core.repository.DirectoryRepository directoryRepository;
    @Mock private org.springframework.amqp.core.AmqpAdmin amqpAdmin;
    // With a mocked manager the TransactionTemplate executes its callback inline.
    @Mock private org.springframework.transaction.PlatformTransactionManager transactionManager;

    @TempDir
    Path tempDir;

    private HlsPlaylistBuilder playlistBuilder;
    @InjectMocks private HlsSubtitleService subtitleService;
    @InjectMocks private HlsTranscodeService transcodeService;
    private HlsService hlsService;
    private PlaybackSubtitles playbackSubtitles;
    private SegmentUploadCoordinator uploadCoordinator;
    private SharedTmpReadThrough sharedTmp;

    @BeforeEach
    void setUp() {
        playlistBuilder = new HlsPlaylistBuilder();
        ReflectionTestUtils.setField(transcodeService, "tmpDir", tempDir.toString());
        ReflectionTestUtils.setField(transcodeService, "segmentTimeoutMs", 5000L);
        ReflectionTestUtils.setField(transcodeService, "maxConcurrentFiles", 10);
        ReflectionTestUtils.setField(transcodeService, "maxConcurrentPasses", 4);
        ReflectionTestUtils.setField(transcodeService, "maxBackgroundFiles", 10);
        ReflectionTestUtils.setField(transcodeService, "maxBackgroundPasses", 4);
        ReflectionTestUtils.setField(transcodeService, "passTimeoutMultiplier", 4.0);
        ReflectionTestUtils.setField(transcodeService, "passTimeoutMinSeconds", 1800L);
        ReflectionTestUtils.setField(transcodeService, "cacheRetentionHours", 2L);
        transcodeService.init();
        ReflectionTestUtils.setField(transcodeService, "concurrentFileSlots", new Semaphore(10));
        // By default the transcode queue for the media file's directory exists.
        lenient().when(amqpAdmin.getQueueProperties(anyString())).thenReturn(new java.util.Properties());
        MediaFileInputResolver inputResolver = new MediaFileInputResolver(nodeTokenManager, objectStoreRegistry,
                new app.ister.core.config.S3Properties(), directoryRepository, LOCAL_NODE_NAME, "http://127.0.0.1:8080");
        app.ister.core.storage.TmpStoreProvider tmpStoreProvider =
                new app.ister.core.storage.TmpStoreProvider((app.ister.core.storage.TmpStore) null);
        uploadCoordinator = new SegmentUploadCoordinator(transcodeService, remoteNodeClient, inputResolver, tmpStoreProvider);
        ReflectionTestUtils.setField(uploadCoordinator, "uploadDrainTimeoutMs", 5000L);
        sharedTmp = new SharedTmpReadThrough(tmpStoreProvider);
        ReflectionTestUtils.setField(sharedTmp, "tmpDir", tempDir.toString());
        playbackSubtitles = new PlaybackSubtitles(subtitleService,
                new HlsBitmapSubtitleService(jaffree, "/usr/bin/mkvextract"), transcodeService, mediaFileRepository,
                mediaFileStreamRepository, remoteNodeClient, inputResolver, objectStoreRegistry, tmpStoreProvider,
                sharedTmp, transactionManager);
        ReflectionTestUtils.setField(playbackSubtitles, "tmpDir", tempDir.toString());
        hlsService = new HlsService(playlistBuilder, playbackSubtitles, transcodeService, mediaFileRepository,
                messageSender, inputResolver, amqpAdmin, transactionManager, uploadCoordinator, sharedTmp);
        ReflectionTestUtils.setField(hlsService, "segmentTimeoutMs", 5000L);
        ReflectionTestUtils.setField(hlsService, "tmpDir", tempDir.toString());
    }

    @AfterEach
    void tearDown() throws InterruptedException {
        // Pass threads must not outlive the test: a lingering pass writes segments/done markers
        // into the @TempDir while JUnit deletes it, failing the cleanup of this or a later test.
        FfmpegTestMedia.stopCopyPasses(transcodeService);
        transcodeService.transcodeExecutor.shutdown();
        if (!transcodeService.transcodeExecutor.awaitTermination(10, TimeUnit.SECONDS)) {
            transcodeService.transcodeExecutor.shutdownNow();
            assertTrue(transcodeService.transcodeExecutor.awaitTermination(5, TimeUnit.SECONDS),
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

    /**
     * Completes shortly after being returned. An instantly-completed future can run its
     * completion (which hands the background-pass budget to the next dropped pass) before the
     * other passes even registered themselves for resume, killing the hand-off chain — a race
     * that cannot happen with real multi-minute ffmpeg passes, but that flaked this suite on
     * slow CI runners. The delay must stay well below the 250ms pass poll, or the poll's
     * stall check force-stops the pass and the hand-off never fires at all.
     */
    private static FFmpegResultFuture delayedFFmpegFuture() {
        CompletableFuture<FFmpegResult> future = new CompletableFuture<>();
        CompletableFuture.delayedExecutor(50, TimeUnit.MILLISECONDS).execute(() -> future.complete(null));
        return new FFmpegResultFuture(future, NOOP_STOPPER);
    }

    private static void writeIfAbsent(Path file, String content) throws IOException {
        try {
            Files.writeString(file, content, StandardOpenOption.CREATE_NEW);
        } catch (FileAlreadyExistsException _) {
            // another pass already wrote it — leave it untouched
        }
    }

    private static FFmpegResultFuture failedFFmpegFuture(Throwable cause) {
        return new FFmpegResultFuture(CompletableFuture.failedFuture(cause), NOOP_STOPPER);
    }

    /** The FFmpeg arguments of the single input the service handed to FFmpeg. */
    private static List<String> inputArgsOf(FFmpeg ffmpegMock) {
        ArgumentCaptor<Input> captor = ArgumentCaptor.forClass(Input.class);
        verify(ffmpegMock).addInput(captor.capture());
        return captor.getValue().buildArguments();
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

    // ========== Master playlist ==========

    @Test
    void getMasterPlaylistDirectOnly() throws IOException {
        UUID id = UUID.randomUUID();
        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream, audioStream);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.WEBVTT);
        String master = hlsService.getMasterPlaylist(id, true, false, SubtitleFormat.WEBVTT);

        assertTrue(master.contains("#EXTM3U"));
        assertTrue(master.contains("stream_video_copy.m3u8"));
        assertFalse(master.contains("stream_video_720p.m3u8"));
        assertFalse(master.contains("stream_video_480p.m3u8"));
        assertTrue(master.contains("audio-copy"));
    }

    @Test
    void getMasterPlaylistTranscodeOnly() throws IOException {
        UUID id = UUID.randomUUID();
        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream, audioStream);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        hlsService.generateAllPlaylists(id, false, true, SubtitleFormat.WEBVTT);
        String master = hlsService.getMasterPlaylist(id, false, true, SubtitleFormat.WEBVTT);

        assertFalse(master.contains("stream_video_copy.m3u8"));
        assertTrue(master.contains("stream_video_720p.m3u8"));
        assertTrue(master.contains("stream_video_480p.m3u8"));
        // Both transcoded variants use the same audio group (192k)
        assertTrue(master.contains("audio-192k"));
        assertFalse(master.contains("audio-64k"));
    }

    @Test
    void getMasterPlaylistTranscodeWithCopiedAudio() throws IOException {
        UUID id = UUID.randomUUID();
        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream, audioStream);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        hlsService.generateAllPlaylists(id, false, true, SubtitleFormat.SRT, null, true);
        String master = hlsService.getMasterPlaylist(id, false, true, SubtitleFormat.SRT, true);

        assertFalse(master.contains("stream_video_copy.m3u8"));
        assertTrue(master.contains("stream_video_720p.m3u8"));
        assertTrue(master.contains("AUDIO=\"audio-copy\""));
        assertFalse(master.contains("audio-192k"));
        // The playlist the master points at was written too, and is kept apart from the
        // master of the same request without copied audio.
        assertTrue(hlsService.getStreamPlaylist(id, "stream_audio_1_copy.m3u8").contains("#EXTINF"));
        hlsService.generateAllPlaylists(id, false, true, SubtitleFormat.SRT);
        assertTrue(hlsService.getMasterPlaylist(id, false, true, SubtitleFormat.SRT).contains("audio-192k"));
    }

    @Test
    void getMasterPlaylistDirectWithConvertedAudio() throws IOException {
        UUID id = UUID.randomUUID();
        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream, audioStream);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.SRT, null, false, true);
        String master = hlsService.getMasterPlaylist(id, true, false, SubtitleFormat.SRT, false, true);

        assertTrue(master.contains("stream_video_copy.m3u8"));
        assertFalse(master.contains("stream_video_720p.m3u8"));
        assertTrue(master.contains("AUDIO=\"audio-192k\""));
        assertFalse(master.contains("audio-copy"));
        // The playlist the master points at was written too, and is kept apart from the
        // master of the same request with the audio as it is.
        assertTrue(hlsService.getStreamPlaylist(id, "stream_audio_1_192k.m3u8").contains("#EXTINF"));
        hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.SRT);
        assertTrue(hlsService.getMasterPlaylist(id, true, false, SubtitleFormat.SRT).contains("audio-copy"));
    }

    @Test
    void getMasterPlaylistBothDirectAndTranscode() throws IOException {
        UUID id = UUID.randomUUID();
        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream, audioStream);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        hlsService.generateAllPlaylists(id, true, true, SubtitleFormat.WEBVTT);
        String master = hlsService.getMasterPlaylist(id, true, true, SubtitleFormat.WEBVTT);

        assertTrue(master.contains("stream_video_copy.m3u8"));
        assertTrue(master.contains("stream_video_720p.m3u8"));
        assertTrue(master.contains("stream_video_480p.m3u8"));
    }

    @Test
    void getMasterPlaylistIncludesSubtitleTracks() throws IOException {
        UUID id = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        MediaFileStreamEntity subtitleStream = subtitleStream(subtitleId, 2, "nld", "Nederlands");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream, audioStream, subtitleStream);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.WEBVTT);
        String master = hlsService.getMasterPlaylist(id, true, false, SubtitleFormat.WEBVTT);

        assertTrue(master.contains("SUBTITLES=\"subs\""));
        assertTrue(master.contains("TYPE=SUBTITLES"));
        assertTrue(master.contains("stream_sub_" + subtitleId));
    }

    @Test
    void getMasterPlaylistIsCached() throws IOException {
        UUID id = UUID.randomUUID();
        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream, audioStream);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming(any())).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration(any())).thenReturn(10.0);

        hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.WEBVTT);
        hlsService.getMasterPlaylist(id, true, false, SubtitleFormat.WEBVTT);
        hlsService.getMasterPlaylist(id, true, false, SubtitleFormat.WEBVTT);

        // ffprobe should only be called once (generateAllPlaylists call; subsequent calls hit cache)
        verify(ffprobeService, times(1)).getVideoTiming(any());
    }

    // ========== Stream playlists ==========

    @Test
    void getStreamPlaylistForVideo720pUsesKeyframes() throws IOException {
        UUID id = UUID.randomUUID();
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0, 10.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(15.0);

        String playlist = hlsService.getStreamPlaylist(id, "stream_video_720p.m3u8");

        assertTrue(playlist.contains("seg_video_720p_00000.ts"));
        assertTrue(playlist.contains("seg_video_720p_00001.ts"));
        assertTrue(playlist.contains("seg_video_720p_00002.ts"));
        assertTrue(playlist.contains("#EXT-X-ENDLIST"));
    }

    @Test
    void getStreamPlaylistForAudioCopyUsesKeyframedSegments() throws IOException {
        UUID id = UUID.randomUUID();
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(60.0);
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 30.0)));

        String playlist = hlsService.getStreamPlaylist(id, "stream_audio_1_copy.m3u8");

        assertTrue(playlist.contains("seg_audio_1_copy_00000.ts"));
        assertTrue(playlist.contains("seg_audio_1_copy_00001.ts"));
        assertTrue(playlist.contains("#EXT-X-ENDLIST"));
    }

    @Test
    void getStreamPlaylistForAudio192kUsesKeyframes() throws IOException {
        UUID id = UUID.randomUUID();
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 4.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(8.0);

        String playlist = hlsService.getStreamPlaylist(id, "stream_audio_1_192k.m3u8");

        assertTrue(playlist.contains("seg_audio_1_192k_00000.ts"));
        assertTrue(playlist.contains("seg_audio_1_192k_00001.ts"));
    }

    @Test
    void getStreamPlaylistUnknownFilenameThrows() {
        UUID id = UUID.randomUUID();
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));

        // Rejected on the filename alone, before anything is probed.
        assertThrows(IllegalArgumentException.class,
                () -> hlsService.getStreamPlaylist(id, "stream_unknown_foo.m3u8"));
    }

    @Test
    void getStreamPlaylistIsCached() throws IOException {
        UUID id = UUID.randomUUID();
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));
        when(ffprobeService.getVideoTiming(any())).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration(any())).thenReturn(10.0);

        hlsService.getStreamPlaylist(id, "stream_video_720p.m3u8");
        hlsService.getStreamPlaylist(id, "stream_video_720p.m3u8");

        verify(ffprobeService, times(1)).getVideoTiming(any());
    }

    // ========== Subtitle segment (SRT to WebVTT) ==========

    @Test
    void getSubtitleSegmentConvertsBasicSrt() throws IOException {
        UUID mediaFileId = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        Path srtFile = tempDir.resolve("sub.srt");
        Files.writeString(srtFile, "1\n00:00:01,000 --> 00:00:03,000\nHello World\n\n");

        MediaFileStreamEntity subtitleStream = MediaFileStreamEntity.builder()
                .codecType(StreamCodecType.EXTERNAL_SUBTITLE)
                .codecName("srt")
                .path(srtFile.toString())
                .width(0).height(0)
                .build();
        ReflectionTestUtils.setField(subtitleStream, "id", subtitleId);

        when(mediaFileStreamRepository.findById(subtitleId)).thenReturn(Optional.of(subtitleStream));
        when(mediaFileRepository.findById(mediaFileId)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        String segmentFilename = String.format("seg_sub_%s_00000.vtt", subtitleId);
        String vtt = hlsService.getSubtitleSegment(mediaFileId, segmentFilename);

        assertTrue(vtt.startsWith("WEBVTT"));
        // Timestamps are shifted by SUBTITLE_OFFSET_MS (1480 ms)
        assertTrue(vtt.contains("00:00:02.480 --> 00:00:04.480"));
        assertTrue(vtt.contains("Hello World"));
    }

    @Test
    void getSubtitleSegmentExcludesEntriesOutsideWindow() throws IOException {
        UUID mediaFileId = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        Path srtFile = tempDir.resolve("sub.srt");
        Files.writeString(srtFile, """
                1
                00:00:01,000 --> 00:00:03,000
                Inside

                2
                00:00:20,000 --> 00:00:25,000
                Outside

                """);

        MediaFileStreamEntity subtitleStream = MediaFileStreamEntity.builder()
                .codecType(StreamCodecType.EXTERNAL_SUBTITLE)
                .codecName("srt")
                .path(srtFile.toString())
                .width(0).height(0)
                .build();
        ReflectionTestUtils.setField(subtitleStream, "id", subtitleId);

        when(mediaFileStreamRepository.findById(subtitleId)).thenReturn(Optional.of(subtitleStream));
        when(mediaFileRepository.findById(mediaFileId)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));
        // Two segments: 0-10s and 10-30s; "Inside" is in segment 0, "Outside" is in segment 1
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 10.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(30.0);

        String segmentFilename = String.format("seg_sub_%s_00000.vtt", subtitleId);
        String vtt = hlsService.getSubtitleSegment(mediaFileId, segmentFilename);

        assertTrue(vtt.contains("Inside"));
        assertFalse(vtt.contains("Outside"));
    }

    @Test
    void getSubtitleSegmentFormatsVttTimestampsCorrectly() throws IOException {
        UUID mediaFileId = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        Path srtFile = tempDir.resolve("sub.srt");
        // 1h2m3s,456ms
        Files.writeString(srtFile, "1\n01:02:03,456 --> 01:02:05,789\nText\n\n");

        MediaFileStreamEntity subtitleStream = MediaFileStreamEntity.builder()
                .codecType(StreamCodecType.EXTERNAL_SUBTITLE)
                .codecName("srt")
                .path(srtFile.toString())
                .width(0).height(0)
                .build();
        ReflectionTestUtils.setField(subtitleStream, "id", subtitleId);

        when(mediaFileStreamRepository.findById(subtitleId)).thenReturn(Optional.of(subtitleStream));
        when(mediaFileRepository.findById(mediaFileId)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(4000.0);

        String segmentFilename = String.format("seg_sub_%s_00000.vtt", subtitleId);
        String vtt = hlsService.getSubtitleSegment(mediaFileId, segmentFilename);

        // Timestamps are shifted by SUBTITLE_OFFSET_MS (1480 ms)
        assertTrue(vtt.contains("01:02:04.936 --> 01:02:07.269"));
    }

    // ========== VOD playlist format ==========

    @Test
    void vodPlaylistHasCorrectTargetDuration() throws IOException {
        UUID id = UUID.randomUUID();
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));
        // Segments: 0-7s (7s), 7-10s (3s) → max=7 → target=7
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 7.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        String playlist = hlsService.getStreamPlaylist(id, "stream_video_720p.m3u8");

        assertTrue(playlist.contains("#EXT-X-TARGETDURATION:7"));
    }

    @Test
    void vodPlaylistThrowsWhenNoKeyframes() {
        UUID id = UUID.randomUUID();
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));
        when(ffprobeService.getVideoTiming(any())).thenReturn(timing(List.of()));
        when(ffprobeService.getTotalDuration(any())).thenReturn(10.0);

        assertThrows(IllegalStateException.class,
                () -> hlsService.getStreamPlaylist(id, "stream_video_720p.m3u8"));
    }

    // ========== Background pass management ==========

    @Test
    void twoSegmentsOfSameQualityStartOnlyOnePass() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0, 10.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        CountDownLatch passStarted = new CountDownLatch(1);
        CountDownLatch releasePass = new CountDownLatch(1);

        doAnswer(inv -> {
            passStarted.countDown();
            releasePass.await(5, TimeUnit.SECONDS);
            Files.writeString(cacheDir.resolve("seg_video_720p_00000.ts"), "video-data-0");
            Files.writeString(cacheDir.resolve("seg_video_720p_00001.ts"), "video-data-1");
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        // Start the pass explicitly (as the event handler would do)
        String generationKey = id + "_video_720p";
        transcodeService.ensurePassStarted(generationKey,
                () -> transcodeService.startVideoPass("/test/video.mkv", cacheDir, VideoQuality.Q720P));
        passStarted.await(3, TimeUnit.SECONDS);

        ExecutorService pool = Executors.newFixedThreadPool(2);

        Future<Path> f1 = pool.submit(() -> hlsService.getVideoSegment(id, "seg_video_720p_00000.ts"));
        Future<Path> f2 = pool.submit(() -> hlsService.getVideoSegment(id, "seg_video_720p_00001.ts"));

        releasePass.countDown();

        f1.get(5, TimeUnit.SECONDS);
        f2.get(5, TimeUnit.SECONDS);
        pool.shutdown();

        // Only ONE FFmpeg pass started for both segments of the same quality
        verify(ffmpegMock, times(1)).executeAsync();
    }

    @Test
    void generationLocksAreBoundedByQualityCount() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        doAnswer(inv -> {
            for (int i = 0; i < 2; i++) {
                Files.writeString(cacheDir.resolve(String.format("seg_video_720p_%05d.ts", i)), "data");
            }
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        // Start the pass explicitly (as the event handler would do)
        transcodeService.ensurePassStarted(id + "_video_720p",
                () -> transcodeService.startVideoPass("/test/video.mkv", cacheDir, VideoQuality.Q720P));

        for (int i = 0; i < 2; i++) {
            hlsService.getVideoSegment(id, String.format("seg_video_720p_%05d.ts", i));
        }

        @SuppressWarnings("unchecked")
        ConcurrentHashMap<String, Object> locks =
                (ConcurrentHashMap<String, Object>) ReflectionTestUtils.getField(transcodeService, "generationLocks");

        assertNotNull(locks);
        // One lock per quality level (not one per segment)
        assertEquals(1, locks.size(), "generationLocks should have one entry per quality, not per segment");
    }

    @Test
    void audioAndVideoPassesAreIndependent() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        AtomicInteger callCount = new AtomicInteger(0);
        doAnswer(inv -> {
            int n = callCount.incrementAndGet();
            if (n == 1) {
                Files.writeString(cacheDir.resolve("seg_video_720p_00000.ts"), "video-data");
            } else {
                Files.writeString(cacheDir.resolve("seg_audio_1_192k_00000.ts"), "audio-data");
            }
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        // Start passes explicitly (as the event handler would do)
        transcodeService.ensurePassStarted(id + "_video_720p",
                () -> transcodeService.startVideoPass("/test/video.mkv", cacheDir, VideoQuality.Q720P));
        transcodeService.ensurePassStarted(id + "_audio_1_192k",
                () -> transcodeService.startAudioPass("/test/video.mkv", cacheDir, 1, AudioQuality.Q192K, "aac"));

        Path videoResult = hlsService.getVideoSegment(id, "seg_video_720p_00000.ts");
        Path audioResult = hlsService.getAudioSegment(id, "seg_audio_1_192k_00000.ts");

        verify(ffmpegMock, times(2)).executeAsync();
        assertTrue(videoResult.toString().contains("seg_video_720p_00000.ts"));
        assertTrue(audioResult.toString().contains("seg_audio_1_192k_00000.ts"));
    }

    // ========== Audio COPY segment ==========

    @Test
    void getAudioSegmentCopyModeGeneratesOnDemand() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        String segFilename = "seg_audio_0.000000_60.000000_1_copy.ts";
        doAnswer(inv -> {
            // On-demand generation writes to a .part sibling that HlsService atomically
            // moves into place — the fake ffmpeg must do the same.
            Files.writeString(cacheDir.resolve(segFilename + ".part"), "audio-copy-data");
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        Path result = hlsService.getAudioSegment(id, segFilename);

        assertNotNull(result);
        assertTrue(result.toString().endsWith(segFilename));
    }

    @Test
    void getAudioSegmentCopyModeIsCached() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        String segFilename = "seg_audio_0.000000_60.000000_1_copy.ts";
        doAnswer(inv -> {
            // On-demand generation writes to a .part sibling that HlsService atomically
            // moves into place — the fake ffmpeg must do the same.
            Files.writeString(cacheDir.resolve(segFilename + ".part"), "audio-copy-data");
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        hlsService.getAudioSegment(id, segFilename);
        hlsService.getAudioSegment(id, segFilename);

        // FFmpeg should only be called once (second call hits cache)
        verify(ffmpegMock, times(1)).executeAsync();
    }

    // ========== SRT subtitle ==========

    @Test
    void getBitmapSubtitleFileServesTheCacheWithoutTouchingTheDatabase() throws Exception {
        UUID mediaFileId = UUID.randomUUID();
        UUID streamId = UUID.randomUUID();
        Path dir = Files.createDirectories(tempDir.resolve(mediaFileId.toString()));
        Path index = Files.writeString(dir.resolve("bsub_" + streamId + ".json"), "{}");
        Files.writeString(dir.resolve("bsub_" + streamId + ".gen"),
                String.valueOf(HlsBitmapSubtitleService.BITMAP_GENERATION));

        assertEquals(index, hlsService.getBitmapSubtitleFile(mediaFileId, "bsub_" + streamId + ".json"));

        verifyNoInteractions(mediaFileRepository);
    }

    @Test
    void getBitmapSubtitleFileIsNotFoundForAFileWithoutBitmapStreams() {
        UUID mediaFileId = UUID.randomUUID();
        when(mediaFileRepository.findById(mediaFileId)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));

        assertThrows(java.util.NoSuchElementException.class,
                () -> hlsService.getBitmapSubtitleFile(mediaFileId, "bsub_" + UUID.randomUUID() + ".json"));
    }

    @Test
    void getSrtSubtitleExternalReturnsOffsetFile() throws Exception {
        UUID mediaFileId = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        // Pre-create the cache dir (getSrtSubtitle for external subtitles relies on the dir existing)
        Files.createDirectories(tempDir.resolve(mediaFileId.toString()));

        Path srtFile = tempDir.resolve("sub.srt");
        Files.writeString(srtFile, "1\n00:00:01,000 --> 00:00:03,000\nHello\n\n");

        MediaFileStreamEntity subtitleStream = MediaFileStreamEntity.builder()
                .codecType(StreamCodecType.EXTERNAL_SUBTITLE)
                .codecName("srt")
                .path(srtFile.toString())
                .width(0).height(0)
                .build();
        ReflectionTestUtils.setField(subtitleStream, "id", subtitleId);

        when(mediaFileStreamRepository.findById(subtitleId)).thenReturn(Optional.of(subtitleStream));
        when(mediaFileRepository.findById(mediaFileId)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));

        Path result = hlsService.getSrtSubtitle(mediaFileId, "sub_" + subtitleId + ".srt");

        assertNotNull(result);
        assertTrue(result.toString().endsWith("_offset_g" + HlsSubtitleService.SUBTITLE_GENERATION + ".srt"));
        String content = Files.readString(result);
        // Timestamps shifted by 1480ms
        assertTrue(content.contains("00:00:02,480 --> 00:00:04,480"));
        assertTrue(content.contains("Hello"));
    }

    @Test
    void getSrtSubtitleExternalIsCached() throws Exception {
        UUID mediaFileId = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        Files.createDirectories(tempDir.resolve(mediaFileId.toString()));

        Path srtFile = tempDir.resolve("sub.srt");
        Files.writeString(srtFile, "1\n00:00:01,000 --> 00:00:03,000\nHello\n\n");

        MediaFileStreamEntity subtitleStream = MediaFileStreamEntity.builder()
                .codecType(StreamCodecType.EXTERNAL_SUBTITLE)
                .codecName("srt")
                .path(srtFile.toString())
                .width(0).height(0)
                .build();
        ReflectionTestUtils.setField(subtitleStream, "id", subtitleId);

        when(mediaFileStreamRepository.findById(subtitleId)).thenReturn(Optional.of(subtitleStream));
        when(mediaFileRepository.findById(mediaFileId)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));

        String filename = "sub_" + subtitleId + ".srt";
        hlsService.getSrtSubtitle(mediaFileId, filename);
        Path second = hlsService.getSrtSubtitle(mediaFileId, filename);

        // Offset file should already exist on second call — no need to re-generate
        assertNotNull(second);
        // streamTokenService not involved; just verify no additional interactions with subtitle service
        verify(mediaFileStreamRepository, times(2)).findById(subtitleId);
    }

    // ========== Subtitle segment caching ==========


    /**
     * An external subtitle's path is local to the owning node. A node transcoding someone
     * else's file fetches the SRT once through the owner's download endpoint.
     */
    @Test
    void getSrtSubtitleExternalOnRemoteNodeDownloadsTheSrtOnce() throws Exception {
        UUID mediaFileId = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        MediaFileStreamEntity subtitleStream = MediaFileStreamEntity.builder()
                .codecType(StreamCodecType.EXTERNAL_SUBTITLE)
                .codecName("srt")
                .path("/remote/cache/sub.srt")
                .width(0).height(0)
                .build();
        ReflectionTestUtils.setField(subtitleStream, "id", subtitleId);
        when(mediaFileStreamRepository.findById(subtitleId)).thenReturn(Optional.of(subtitleStream));
        when(mediaFileRepository.findById(mediaFileId)).thenReturn(Optional.of(remoteMediaFileEntity(mediaFileId)));
        when(nodeTokenManager.getDownloadToken()).thenReturn("tok");
        doAnswer(inv -> {
            Files.writeString(inv.getArgument(1), "1\n00:00:01,000 --> 00:00:03,000\nHello\n\n");
            return null;
        }).when(remoteNodeClient).downloadToFile(anyString(), any(Path.class));

        String filename = "sub_" + subtitleId + ".srt";
        Path result = hlsService.getSrtSubtitle(mediaFileId, filename);
        hlsService.getSrtSubtitle(mediaFileId, filename);

        assertTrue(Files.readString(result).contains("Hello"));
        verify(remoteNodeClient, times(1)).downloadToFile(
                "http://remote:8080/mediaFileStream/" + subtitleId + "/download?token=tok",
                tempDir.resolve(mediaFileId.toString()).resolve("ext_" + subtitleId + ".srt"));
    }
    @Test
    void getSubtitleSegmentIsCached() throws IOException {
        UUID mediaFileId = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        Path srtFile = tempDir.resolve("sub.srt");
        Files.writeString(srtFile, "1\n00:00:01,000 --> 00:00:03,000\nHello\n\n");

        MediaFileStreamEntity subtitleStream = MediaFileStreamEntity.builder()
                .codecType(StreamCodecType.EXTERNAL_SUBTITLE)
                .codecName("srt")
                .path(srtFile.toString())
                .width(0).height(0)
                .build();
        ReflectionTestUtils.setField(subtitleStream, "id", subtitleId);

        when(mediaFileStreamRepository.findById(subtitleId)).thenReturn(Optional.of(subtitleStream));
        when(mediaFileRepository.findById(mediaFileId)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        String segFilename = "seg_sub_" + subtitleId + "_00000.vtt";
        String first = hlsService.getSubtitleSegment(mediaFileId, segFilename);
        String second = hlsService.getSubtitleSegment(mediaFileId, segFilename);

        assertEquals(first, second);
        // ffprobe is only called once: subtitle generation on first call, cache hit on second
        verify(ffprobeService, times(1)).getVideoTiming(any());
    }

    // ========== Hardware decoding ==========

    @Test
    void vaapiModeStartsVideoPassNormally() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        ReflectionTestUtils.setField(transcodeService, "hwaccelProperty", "vaapi");

        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        doAnswer(inv -> {
            Files.writeString(cacheDir.resolve("seg_video_720p_00000.ts"), "video-data");
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        transcodeService.ensurePassStarted(id + "_video_720p",
                () -> transcodeService.startVideoPass("/test/video.mkv", cacheDir, VideoQuality.Q720P));
        Path result = hlsService.getVideoSegment(id, "seg_video_720p_00000.ts");

        assertNotNull(result);
        verify(ffmpegMock, times(1)).executeAsync();
        // -vaapi_device must precede -i, and the VAAPI encoder + hwupload filter must be used.
        assertContainsSequence(inputArgsOf(ffmpegMock), "-vaapi_device", "/dev/dri/renderD128");
        List<String> outputArgs = outputArgsOf(ffmpegMock);
        assertContainsSequence(outputArgs, "-c:v", "h264_vaapi");
        assertContainsSequence(outputArgs, "-vf", "scale=1280:720,format=nv12,hwupload");
    }

    @Test
    void nvdecModeStartsVideoPassNormally() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        ReflectionTestUtils.setField(transcodeService, "hwaccelProperty", "nvdec");

        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        doAnswer(inv -> {
            Files.writeString(cacheDir.resolve("seg_video_720p_00000.ts"), "video-data");
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        transcodeService.ensurePassStarted(id + "_video_720p",
                () -> transcodeService.startVideoPass("/test/video.mkv", cacheDir, VideoQuality.Q720P));
        Path result = hlsService.getVideoSegment(id, "seg_video_720p_00000.ts");

        assertNotNull(result);
        verify(ffmpegMock, times(1)).executeAsync();
        // CUDA decode is requested on the input; the NVENC encoder and cuda scaler on the output.
        assertContainsSequence(inputArgsOf(ffmpegMock), "-hwaccel", "cuda");
        assertContainsSequence(inputArgsOf(ffmpegMock), "-hwaccel_output_format", "cuda");
        List<String> outputArgs = outputArgsOf(ffmpegMock);
        assertContainsSequence(outputArgs, "-c:v", "h264_nvenc");
        assertContainsSequence(outputArgs, "-vf", "scale_cuda=1280:720:format=nv12");
        assertContainsSequence(outputArgs, "-preset", "fast");
    }

    @Test
    void hwaccelDoesNotAffectAudioPass() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        ReflectionTestUtils.setField(transcodeService, "hwaccelProperty", "vaapi");

        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        doAnswer(inv -> {
            Files.writeString(cacheDir.resolve("seg_audio_1_192k_00000.ts"), "audio-data");
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        transcodeService.ensurePassStarted(id + "_audio_1_192k",
                () -> transcodeService.startAudioPass("/test/video.mkv", cacheDir, 1, AudioQuality.Q192K, "aac"));
        Path result = hlsService.getAudioSegment(id, "seg_audio_1_192k_00000.ts");

        assertNotNull(result);
        verify(ffmpegMock, times(1)).executeAsync();
        // An audio-only pass never touches the video hardware, whatever the hwaccel setting is.
        assertFalse(inputArgsOf(ffmpegMock).contains("-vaapi_device"));
    }

    // ========== Concurrent file limit ==========

    @Test
    void multiplePassesForSameFileUseOnlyOneSlot() throws Exception {
        // With max=1, two quality passes for the same file should both succeed
        // because they share a single slot
        ReflectionTestUtils.setField(transcodeService, "concurrentFileSlots", new Semaphore(1));

        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        // Both passes run this answer concurrently; CREATE_NEW prevents the second pass from
        // truncating a segment the first pass wrote while the test thread is reading its size.
        doAnswer(inv -> {
            writeIfAbsent(cacheDir.resolve("seg_video_720p_00000.ts"), "video-data");
            writeIfAbsent(cacheDir.resolve("seg_audio_1_192k_00000.ts"), "audio-data");
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        transcodeService.ensurePassStarted(id + "_video_720p",
                () -> transcodeService.startVideoPass("/test/video.mkv", cacheDir, VideoQuality.Q720P));
        transcodeService.ensurePassStarted(id + "_audio_1_192k",
                () -> transcodeService.startAudioPass("/test/video.mkv", cacheDir, 1, AudioQuality.Q192K, "aac"));

        Path video = hlsService.getVideoSegment(id, "seg_video_720p_00000.ts");
        Path audio = hlsService.getAudioSegment(id, "seg_audio_1_192k_00000.ts");

        assertNotNull(video);
        assertNotNull(audio);
    }

    @Test
    void secondFileWaitsWhenLimitReached() throws Exception {
        // With max=1: file 1 holds the slot; file 2 must wait until file 1 is done
        ReflectionTestUtils.setField(transcodeService, "concurrentFileSlots", new Semaphore(1));
        ReflectionTestUtils.setField(transcodeService, "segmentTimeoutMs", 10000L);

        UUID id1 = UUID.randomUUID();
        UUID id2 = UUID.randomUUID();
        Path cacheDir1 = tempDir.resolve(id1.toString());
        Path cacheDir2 = tempDir.resolve(id2.toString());
        Files.createDirectories(cacheDir1);
        Files.createDirectories(cacheDir2);

        when(ffprobeService.getVideoTiming(any())).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        CountDownLatch file1PassStarted = new CountDownLatch(1);
        CountDownLatch releaseFile1 = new CountDownLatch(1);
        AtomicBoolean file2RanWhileFile1Active = new AtomicBoolean(false);
        AtomicInteger passOrder = new AtomicInteger(0);

        doAnswer(inv -> {
            int order = passOrder.incrementAndGet();
            if (order == 1) {
                // File 1's pass: signal started, then wait
                file1PassStarted.countDown();
                releaseFile1.await(5, TimeUnit.SECONDS);
                Files.writeString(cacheDir1.resolve("seg_video_720p_00000.ts"), "data1");
            } else {
                // File 2's pass: check that file 1's slot has been released
                file2RanWhileFile1Active.set(file1PassStarted.getCount() == 0 && releaseFile1.getCount() > 0);
                Files.writeString(cacheDir2.resolve("seg_video_720p_00000.ts"), "data2");
            }
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        ExecutorService pool = Executors.newFixedThreadPool(4);

        // Start passes explicitly (as the event handler would do)
        pool.submit(() -> transcodeService.ensurePassStarted(id1 + "_video_720p",
                () -> transcodeService.startVideoPass("/test/video1.mkv", cacheDir1, VideoQuality.Q720P)));
        file1PassStarted.await(3, TimeUnit.SECONDS);

        Future<Path> f1 = pool.submit(() -> hlsService.getVideoSegment(id1, "seg_video_720p_00000.ts"));

        // File 2 starts while file 1 holds the slot — it should be queued.
        // Call ensurePassStarted directly (it returns immediately after registering the CF in
        // activeGenerations) so that isPassActive(id2) is true before getVideoSegment checks it.
        transcodeService.ensurePassStarted(id2 + "_video_720p",
                () -> transcodeService.startVideoPass("/test/video2.mkv", cacheDir2, VideoQuality.Q720P));
        Future<Path> f2 = pool.submit(() -> hlsService.getVideoSegment(id2, "seg_video_720p_00000.ts"));

        // Give file 2 time to queue up (wait until the pass is registered), then release file 1
        long waitUntil = System.currentTimeMillis() + 5_000;
        while (!transcodeService.isPassActive(id2 + "_video_720p") && System.currentTimeMillis() < waitUntil) {
            Thread.yield();
        }
        releaseFile1.countDown();

        f1.get(5, TimeUnit.SECONDS);
        f2.get(5, TimeUnit.SECONDS);
        pool.shutdown();

        // File 2 must NOT have run while file 1 was still active
        assertFalse(file2RanWhileFile1Active.get(), "File 2 should have waited for file 1's slot to be released");
        verify(ffmpegMock, times(2)).executeAsync();
    }

    @Test
    void slotIsReleasedAfterAllPassesComplete() throws Exception {
        ReflectionTestUtils.setField(transcodeService, "concurrentFileSlots", new Semaphore(1));

        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        doAnswer(inv -> {
            Files.writeString(cacheDir.resolve("seg_video_720p_00000.ts"), "data");
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        transcodeService.ensurePassStarted(id + "_video_720p",
                () -> transcodeService.startVideoPass("/test/video.mkv", cacheDir, VideoQuality.Q720P));
        // The pass was started here, not through a request: until its thread has taken its place
        // the request side sees nobody working on the rendition and would ask for a pass itself
        // (a duplicate the transcoder ignores, but one this test has no media file row for).
        await().atMost(5, TimeUnit.SECONDS)
                .until(() -> Files.exists(cacheDir.resolve("seg_video_720p_00000.ts")));
        hlsService.getVideoSegment(id, "seg_video_720p_00000.ts");

        // Wait until the pass future completes
        CompletableFuture<Void> passFuture = transcodeService.getActiveFuture(id + "_video_720p");
        if (passFuture != null) passFuture.get(5, TimeUnit.SECONDS);

        // After all passes for file are done, the slot must be back (1 available).
        // The slot is released just after the pass future completes, so poll with a deadline.
        Semaphore slots = (Semaphore) ReflectionTestUtils.getField(transcodeService, "concurrentFileSlots");
        assertNotNull(slots);
        await().atMost(5, TimeUnit.SECONDS)
                .untilAsserted(() -> assertEquals(1, slots.availablePermits(),
                        "Slot should be released after all passes complete"));
    }

    @Test
    void failedPassIsRestartedOnNextRequest() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        AtomicInteger callCount = new AtomicInteger(0);
        doAnswer(inv -> {
            if (callCount.incrementAndGet() == 1) {
                // The production code surfaces this as IllegalStateException("FFmpeg failed: ...")
                return failedFFmpegFuture(new RuntimeException("Simulated FFmpeg crash"));
            }
            Files.writeString(cacheDir.resolve("seg_video_720p_00000.ts"), "data");
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        // First pass: fails
        String generationKey = id + "_video_720p";
        transcodeService.ensurePassStarted(generationKey,
                () -> transcodeService.startVideoPass("/test/video.mkv", cacheDir, VideoQuality.Q720P));
        assertThrows(IOException.class, () -> hlsService.getVideoSegment(id, "seg_video_720p_00000.ts"));

        // Second pass: restarts because first was exceptionally completed
        transcodeService.ensurePassStarted(generationKey,
                () -> transcodeService.startVideoPass("/test/video.mkv", cacheDir, VideoQuality.Q720P));
        Path result = hlsService.getVideoSegment(id, "seg_video_720p_00000.ts");
        assertNotNull(result);
        verify(ffmpegMock, times(2)).executeAsync();
    }

    // ========== startAllPasses ==========

    @Test
    void startAllPassesTranscodeOnlyStartsFourPasses() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080), audioStream);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        CountDownLatch allDone = new CountDownLatch(4);
        doAnswer(inv -> {
            allDone.countDown();
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        hlsService.startAllPasses(id, false, true);
        assertTrue(allDone.await(5, TimeUnit.SECONDS), "All 4 passes should have started");

        // 720p + 480p video, 192k + 64k audio
        verify(ffmpegMock, times(4)).executeAsync();
    }

    @Test
    void startAllPassesDirectStartsCopyVideoAndCopyAudioPasses() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080), audioStream);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        // Copy audio is a segmented background pass just like copy video, so a
        // direct-only warm-up starts exactly two passes: video copy + audio copy.
        CountDownLatch bothDone = new CountDownLatch(2);
        doAnswer(inv -> {
            Files.writeString(cacheDir.resolve("seg_video_copy_00000.ts"), "data");
            bothDone.countDown();
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        hlsService.startAllPasses(id, true, false);
        assertTrue(bothDone.await(5, TimeUnit.SECONDS));

        verify(ffmpegMock, times(2)).executeAsync();
    }

    @Test
    void startAllPassesSkipsAlreadyActivePass() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080), audioStream);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        // Latch to confirm 720p pass is inside execute() before startAllPasses runs
        CountDownLatch pass720pInExecute = new CountDownLatch(1);
        CountDownLatch hold720p = new CountDownLatch(1);
        CountDownLatch allDone = new CountDownLatch(4); // 1 manual 720p + 3 from startAllPasses
        doAnswer(inv -> {
            pass720pInExecute.countDown(); // Signal that we are inside execute()
            hold720p.await(5, TimeUnit.SECONDS);
            Files.writeString(cacheDir.resolve("seg_video_720p_00000.ts"), "data");
            Files.writeString(cacheDir.resolve("seg_video_480p_00000.ts"), "data");
            Files.writeString(cacheDir.resolve("seg_audio_1_192k_00000.ts"), "data");
            Files.writeString(cacheDir.resolve("seg_audio_1_64k_00000.ts"), "data");
            allDone.countDown();
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        // Start 720p pass manually and wait until it is confirmed running
        transcodeService.ensurePassStarted(id + "_video_720p",
                () -> transcodeService.startVideoPass("/test/video.mkv", cacheDir, VideoQuality.Q720P));
        assertTrue(pass720pInExecute.await(3, TimeUnit.SECONDS), "720p pass should be running");

        // 720p is now confirmed active inside execute(); startAllPasses must skip it
        hlsService.startAllPasses(id, false, true);
        hold720p.countDown();
        assertTrue(allDone.await(5, TimeUnit.SECONDS), "All passes should complete");

        // 1 (manual 720p) + 3 (480p + 192k + 64k from startAllPasses) = 4 total; 720p NOT restarted
        verify(ffmpegMock, times(4)).executeAsync();
    }

    @Test
    void startAllPassesWithTwoAudioStreamsStartsSixPasses() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        MediaFileStreamEntity audio1 = audioStream(1, "eng", "English");
        MediaFileStreamEntity audio2 = audioStream(2, "nld", "Dutch");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080), audio1, audio2);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        CountDownLatch allDone = new CountDownLatch(6);
        doAnswer(inv -> {
            allDone.countDown();
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        hlsService.startAllPasses(id, false, true);
        assertTrue(allDone.await(5, TimeUnit.SECONDS), "All 6 passes should have started");

        // 720p + 480p video, 192k×2 + 64k×2 audio
        verify(ffmpegMock, times(6)).executeAsync();
    }

    @Test
    void preTranscodeFinishesAllPassesEvenWhenOnlyOneMayRunAtATime() throws Exception {
        // Only one background pass fits at a time, so five of the six passes are dropped at
        // request time. Each finished pass must pull in the next one, or the file would need
        // six pre-transcode cycles to complete.
        ReflectionTestUtils.setField(transcodeService, "backgroundPassBudget", new Semaphore(1));
        hlsService.registerBackgroundPassResume();

        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);

        MediaFileStreamEntity audio1 = audioStream(1, "eng", "English");
        MediaFileStreamEntity audio2 = audioStream(2, "nld", "Dutch");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080), audio1, audio2);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        CountDownLatch allDone = new CountDownLatch(6);
        doAnswer(inv -> {
            allDone.countDown();
            // Delayed on purpose — see delayedFFmpegFuture: an instant completion can hand the
            // budget over before the other passes registered for resume, stranding the chain.
            return delayedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        hlsService.startAllPasses(id, false, true);

        assertTrue(allDone.await(30, TimeUnit.SECONDS), "All 6 passes should have run despite the budget of 1");
        verify(ffmpegMock, times(6)).executeAsync();
    }

    @Test
    void preTranscodeOnlyTranscodesThePreferredLanguagesAt192k() throws Exception {
        // The case this filter exists for: an episode with seven audio streams used to cost
        // 2 video + 7 x 2 audio = 16 passes. With the users' languages known it is 4.
        UUID id = UUID.randomUUID();
        Files.createDirectories(tempDir.resolve(id.toString()));

        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv",
                videoStream(0, 1920, 1080),
                audioStream(1, "eng", "English"), audioStream(2, "nld", "Dutch"),
                audioStream(3, "fra", "French"), audioStream(4, "deu", "German"),
                audioStream(5, "spa", "Spanish"), audioStream(6, "ita", "Italian"),
                audioStream(7, "pol", "Polish"));

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        CountDownLatch allDone = new CountDownLatch(4);
        doAnswer(inv -> {
            allDone.countDown();
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        hlsService.startAllPasses(id, false, true, PassFilter.preTranscode(List.of("nl", "en"), null));

        assertTrue(allDone.await(5, TimeUnit.SECONDS), "720p, 480p and the two preferred audio streams");
        // 720p + 480p + audio_1_192k (eng) + audio_2_192k (nld). No 64k: no master playlist points at it.
        verify(ffmpegMock, times(4)).executeAsync();
    }

    @Test
    void preTranscodeFallsBackToTheFirstAudioStreamWhenNoLanguageMatches() throws Exception {
        UUID id = UUID.randomUUID();
        Files.createDirectories(tempDir.resolve(id.toString()));

        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080),
                audioStream(1, "jpn", "Japanese"), audioStream(2, "kor", "Korean"));

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        CountDownLatch allDone = new CountDownLatch(3);
        doAnswer(inv -> {
            allDone.countDown();
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        hlsService.startAllPasses(id, false, true, PassFilter.preTranscode(List.of("nl", "en"), null));

        assertTrue(allDone.await(5, TimeUnit.SECONDS), "a warm file must not be mute");
        // 720p + 480p + the first audio stream at 192k
        verify(ffmpegMock, times(3)).executeAsync();
    }

    @Test
    void preTranscodeHonoursTheUsersVideoQualityCap() throws Exception {
        UUID id = UUID.randomUUID();
        Files.createDirectories(tempDir.resolve(id.toString()));

        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080),
                audioStream(1, "nld", "Dutch"));

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);

        CountDownLatch allDone = new CountDownLatch(2);
        doAnswer(inv -> {
            allDone.countDown();
            return completedFFmpegFuture();
        }).when(ffmpegMock).executeAsync();

        hlsService.startAllPasses(id, false, true, PassFilter.preTranscode(List.of("nl"), 480));

        assertTrue(allDone.await(5, TimeUnit.SECONDS));
        // 480p only (720p exceeds the cap) + the Dutch audio stream at 192k
        verify(ffmpegMock, times(2)).executeAsync();
    }

    // ========== generateAllPlaylists edge cases ==========

    @Test
    void aDuplicateRequestDoesNotWaitForTheGenerationThatIsRunning() throws Exception {
        UUID id = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFileEntity("/test/slow.mkv", videoStream(0, 1920, 1080),
                audioStream(1, "eng", "English"));
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getTotalDuration("/test/slow.mkv")).thenReturn(10.0);
        CountDownLatch scanning = new CountDownLatch(1);
        CountDownLatch release = new CountDownLatch(1);
        when(ffprobeService.getVideoTiming("/test/slow.mkv")).thenAnswer(_ -> {
            scanning.countDown();
            assertTrue(release.await(10, TimeUnit.SECONDS));
            return timing(List.of(0.0, 5.0));
        });

        CompletableFuture<Boolean> first = CompletableFuture.supplyAsync(() -> {
            try {
                return hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.WEBVTT, null, false);
            } catch (IOException e) {
                throw new java.io.UncheckedIOException(e);
            }
        });
        assertTrue(scanning.await(10, TimeUnit.SECONDS));

        // The re-sent event of the same viewer: it must come back at once, not sit on a
        // second listener thread for as long as the scan runs.
        assertFalse(assertTimeoutPreemptively(java.time.Duration.ofSeconds(5),
                () -> hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.WEBVTT, null, false)));

        release.countDown();
        assertTrue(first.get(10, TimeUnit.SECONDS));
        // And once it is done the next request is an ordinary cache hit again.
        assertTrue(hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.WEBVTT, null, false));
        verify(ffprobeService, times(1)).getVideoTiming(any());
    }

    @Test
    void aPlaylistWrittenMeanwhileByAnotherThreadKeepsItsSegments() throws IOException {
        // Learn the name of the audio playlist from an ordinary run.
        UUID reference = UUID.randomUUID();
        when(mediaFileRepository.findById(reference)).thenReturn(Optional.of(mediaFileEntity("/test/reference.mkv",
                videoStream(0, 1920, 1080), audioStream(1, "eng", "English"))));
        when(ffprobeService.getVideoTiming(anyString())).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration(anyString())).thenReturn(10.0);
        hlsService.generateAllPlaylists(reference, true, false, SubtitleFormat.WEBVTT);
        String audioPlaylist;
        try (Stream<Path> files = Files.list(tempDir.resolve(reference.toString()))) {
            audioPlaylist = files.map(f -> f.getFileName().toString())
                    .filter(n -> n.startsWith("stream_audio_")).findFirst().orElseThrow();
        }
        String segment = "seg_" + audioPlaylist.substring("stream_".length(), audioPlaylist.length() - ".m3u8".length())
                + "_00000.ts";

        // Now a file for which, while this thread is still probing the audio, another thread
        // publishes that playlist and a pass writes its first segment.
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFileEntity("/test/raced.mkv",
                videoStream(0, 1920, 1080), audioStream(1, "eng", "English"))));
        String byTheOtherThread = HlsPlaylistBuilder.GRID_TAG + "\n#written-by-the-other-thread\n";
        when(ffprobeService.getStreamEnds(eq("/test/raced.mkv"), anyDouble())).thenAnswer(_ -> {
            Files.createDirectories(cacheDir);
            Files.writeString(cacheDir.resolve(audioPlaylist), byTheOtherThread);
            Files.writeString(cacheDir.resolve(segment), "segment");
            return Map.of();
        });

        hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.WEBVTT);

        assertEquals(byTheOtherThread, Files.readString(cacheDir.resolve(audioPlaylist)));
        assertTrue(Files.exists(cacheDir.resolve(segment)), "the segment of the current playlist was deleted");
        try (Stream<Path> files = Files.list(cacheDir)) {
            assertTrue(files.noneMatch(f -> f.toString().endsWith(".tmp")), "a temp file was left behind");
        }
    }

    @Test
    void generateAllPlaylistsIsNoOpWhenAlreadyCached() throws IOException {
        UUID id = UUID.randomUUID();
        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream, audioStream);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        // First call generates the cache
        hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.WEBVTT);
        // Second call should not invoke ffprobe again
        hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.WEBVTT);

        verify(ffprobeService, times(1)).getVideoTiming(any());
    }

    @Test
    void generateAllPlaylistsSkipsWhenNoStreamEntries() throws IOException {
        UUID id = UUID.randomUUID();
        // Media file with no streams → master playlist has no EXT-X-MEDIA or EXT-X-STREAM-INF
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv");
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));

        // Should not throw, but should not write a cache file either
        hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.WEBVTT);

        Path cacheFile = tempDir.resolve(id.toString()).resolve("master_d1_t0_sWEBVTT.m3u8");
        assertFalse(cacheFile.toFile().exists(), "Master playlist should not be cached when content has no streams");
    }

    @Test
    void generateAllPlaylistsUploadsToRemoteNode() throws IOException {
        UUID id = UUID.randomUUID();
        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        // Build a media file entity on a REMOTE node (different from LOCAL_NODE_NAME)
        NodeEntity remoteNode = NodeEntity.builder().name("remote-node").url("http://remote:8080").build();
        DirectoryEntity directory = DirectoryEntity.builder()
                .name("remote-dir")
                .path("/remote")
                .directoryType(DirectoryType.LIBRARY)
                .nodeEntity(remoteNode)
                .build();
        MediaFileEntity remoteFile = MediaFileEntity.builder()
                .path("/remote/video.mkv")
                .size(0)
                .directoryEntityId(UUID.randomUUID())
                .mediaFileStreamEntity(List.of(videoStream, audioStream))
                .build();
        remoteFile.setDirectoryEntity(directory);
        ReflectionTestUtils.setField(remoteFile, "id", id);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(remoteFile));
        when(nodeTokenManager.getDownloadToken()).thenReturn("node-token-123");
        String remoteUrl = "http://remote:8080/mediaFile/" + id + "/download?token=node-token-123";
        when(ffprobeService.getVideoTiming(remoteUrl)).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration(remoteUrl)).thenReturn(10.0);

        hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.WEBVTT);

        verify(remoteNodeClient, atLeastOnce()).uploadFile(eq("http://remote:8080"), eq(id), any(Path.class));
    }

    /** The owner played the file itself before: the node that asks now has nothing yet. */
    @Test
    void playlistsThatAreThereAlreadyAreSentToANodeThatAsksForThem() throws IOException {
        UUID id = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080), audioStream(1, "eng", "English"));
        ReflectionTestUtils.setField(mediaFile, "id", id);
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);
        hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.WEBVTT);
        verify(remoteNodeClient, never()).uploadFile(any(), any(), any());

        hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.WEBVTT, "http://asking:8080");

        Path master = tempDir.resolve(id.toString()).resolve("master_d1_t0_sWEBVTT.m3u8");
        InOrder order = inOrder(remoteNodeClient);
        order.verify(remoteNodeClient).uploadFile("http://asking:8080", id, master.resolveSibling("stream_video_copy.m3u8"));
        order.verify(remoteNodeClient).uploadFile("http://asking:8080", id, master);
    }

    // ========== sound for a television ==========

    private static MediaFileStreamEntity sound(UUID id, int index, String codec) {
        return MediaFileStreamEntity.builder().id(id).streamIndex(index).codecType(StreamCodecType.AUDIO)
                .codecName(codec).width(0).height(0).language("eng").title(codec).path("").build();
    }

    @Test
    void aMasterWithAc3HasEveryPlaylistItNames() throws IOException {
        UUID id = UUID.randomUUID();
        UUID ac3 = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080),
                sound(UUID.randomUUID(), 1, "truehd"), sound(ac3, 2, "ac3"));
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);
        MasterRequest request = MasterRequest.builder().direct(true).subtitleFormat(SubtitleFormat.SRT)
                .convertAudio(true).convertToAc3(true).defaultAudio(ac3).build();

        hlsService.generateAllPlaylists(id, request, null);
        String master = hlsService.getMasterPlaylist(id, request);

        verify(messageSender, never()).sendTranscodeRequested(any(), any());
        assertTrue(master.contains("audio-ac3"), master);
        var named = java.util.regex.Pattern.compile("stream_\\w+\\.m3u8").matcher(master).results()
                .map(java.util.regex.MatchResult::group).toList();
        assertEquals(3, named.size(), master);
        for (String playlist : named) {
            assertTrue(Files.exists(tempDir.resolve(id.toString()).resolve(playlist)), playlist);
        }
    }

    @Test
    void aDefaultTrackTheFileDoesNotHaveIsLeftOutOfTheRequest() {
        UUID id = UUID.randomUUID();
        ReflectionTestUtils.setField(hlsService, "masterPlaylistTimeoutMs", 100L);
        UUID track = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080), sound(track, 1, "ac3"));
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        MasterRequest request = MasterRequest.builder().direct(true).subtitleFormat(SubtitleFormat.SRT)
                .convertAudio(true).convertToAc3(true).fmp4Audio(true).defaultAudio(track).build();

        assertThrows(IOException.class, () -> hlsService.getMasterPlaylist(id, request));
        assertThrows(IOException.class, () -> hlsService.getMasterPlaylist(id,
                request.toBuilder().defaultAudio(UUID.randomUUID()).build()));

        var sent = org.mockito.ArgumentCaptor.forClass(app.ister.core.eventdata.TranscodeRequestedData.class);
        verify(messageSender, atLeastOnce()).sendTranscodeRequested(sent.capture(), any());
        assertEquals(track, sent.getAllValues().getFirst().getDefaultAudioStreamId());
        assertNull(sent.getValue().getDefaultAudioStreamId());
        // What is sent asks the transcoding node for the very same.
        assertEquals(request, MasterRequest.of(sent.getAllValues().getFirst()));
    }

    // ========== burned-in subtitles ==========

    @Test
    void getMasterPlaylistWithABurnedInSubtitleServesItsOwnRenditions() throws IOException {
        UUID id = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080),
                audioStream(1, "eng", "English"), subtitleStream(subtitleId, 2, "nld", "Nederlands"));
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        hlsService.generateAllPlaylists(id, true, true, SubtitleFormat.WEBVTT, null, false, false, false, subtitleId);
        // Whatever else the request said, it is the same master: a subtitle in the picture
        // leaves only the re-encoded variants.
        String master = hlsService.getMasterPlaylist(id, false, false, SubtitleFormat.SRT, false, true, true, subtitleId);

        assertTrue(master.contains("stream_video_720p-burn-" + subtitleId + ".m3u8"));
        assertTrue(master.contains("stream_video_480p-burn-" + subtitleId + ".m3u8"));
        assertFalse(master.contains("stream_video_copy.m3u8"));
        assertFalse(master.contains("TYPE=SUBTITLES"));
        verify(messageSender, never()).sendTranscodeRequested(any(), any());
        String playlist = hlsService.getStreamPlaylist(id, "stream_video_720p-burn-" + subtitleId + ".m3u8");
        assertTrue(playlist.contains("seg_video_720p-burn-" + subtitleId + "_00001.ts"));
        // The master of the same file without a burned-in subtitle is another one.
        hlsService.generateAllPlaylists(id, true, true, SubtitleFormat.WEBVTT);
        assertTrue(hlsService.getMasterPlaylist(id, true, true, SubtitleFormat.WEBVTT).contains("stream_video_copy.m3u8"));
    }

    @Test
    void getMasterPlaylistRefusesToBurnInWhatIsNoSubtitleOfTheFile() {
        UUID id = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080),
                audioStream(1, "eng", "English"));
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        UUID notASubtitle = UUID.randomUUID();

        assertThrows(IllegalArgumentException.class, () -> hlsService.getMasterPlaylist(id, true, true,
                SubtitleFormat.WEBVTT, false, false, false, notASubtitle));
        verify(messageSender, never()).sendTranscodeRequested(any(), any());
    }

    @Test
    void getMasterPlaylistRefusesTextOnAnFfmpegWithoutLibass() {
        UUID id = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080),
                subtitleStream(subtitleId, 2, "nld", "Nederlands"));
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        BurnInSupport support = mock(BurnInSupport.class);
        when(support.text()).thenReturn(false);
        playbackSubtitles.setBurnInSupport(support);

        assertThrows(BurnInUnavailableException.class, () -> hlsService.getMasterPlaylist(id, true, true,
                SubtitleFormat.WEBVTT, false, false, false, subtitleId));
        verify(messageSender, never()).sendTranscodeRequested(any(), any());
    }

    @Test
    void aBurnInMasterRequestCarriesTheSubtitleToTheTranscodingNode() {
        UUID id = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        ReflectionTestUtils.setField(hlsService, "masterPlaylistTimeoutMs", 100L);
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080),
                subtitleStream(subtitleId, 2, "nld", "Nederlands"));
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));

        assertThrows(IOException.class, () -> hlsService.getMasterPlaylist(id, true, true,
                SubtitleFormat.WEBVTT, false, false, false, subtitleId));

        var sent = org.mockito.ArgumentCaptor.forClass(app.ister.core.eventdata.TranscodeRequestedData.class);
        verify(messageSender, atLeastOnce()).sendTranscodeRequested(sent.capture(), any());
        assertEquals(subtitleId, sent.getValue().getBurnSubtitleStreamId());
    }

    @Test
    void startPassWithABurnLabelDrawsTheSubtitleIntoThatQuality() throws Exception {
        UUID id = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        MediaFileStreamEntity pgs = subtitleStream(subtitleId, 3, "eng", "English");
        ReflectionTestUtils.setField(pgs, "codecType", StreamCodecType.SUBTITLE);
        ReflectionTestUtils.setField(pgs, "codecName", "hdmv_pgs_subtitle");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080), pgs);
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        lenient().when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0)));
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        lenient().when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        lenient().when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());
        String label = BurnIn.label(VideoQuality.Q720P, subtitleId);
        String passKey = id + "_video_" + label;

        hlsService.startPass(TranscodePassRequestedData.builder()
                .eventType(EventType.TRANSCODE_PASS_REQUESTED)
                .mediaFileId(id)
                .passKey(passKey)
                .passCategory("video")
                .qualityLabel(label)
                .build());

        CompletableFuture<Void> passFuture = transcodeService.getActiveFuture(passKey);
        if (passFuture != null) passFuture.get(5, TimeUnit.SECONDS);
        var output = org.mockito.ArgumentCaptor.forClass(com.github.kokorin.jaffree.ffmpeg.Output.class);
        verify(ffmpegMock, timeout(5000)).addOutput(output.capture());
        String arguments = String.join(" ", output.getValue().buildArguments());
        assertTrue(arguments.contains("[0:3]scale=1920:-2[burn];[0:v:0][burn]overlay"), arguments);
        assertTrue(arguments.contains("-map [v]"), arguments);
        assertTrue(arguments.contains("seg_video_" + label + "_"), arguments);
    }

    @Test
    void startPassRefusesABurnLabelOfAStreamThatIsNoSubtitle() {
        UUID id = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080));
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        lenient().when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0)));
        String label = BurnIn.label(VideoQuality.Q480P, UUID.randomUUID());
        TranscodePassRequestedData data = TranscodePassRequestedData.builder()
                .eventType(EventType.TRANSCODE_PASS_REQUESTED)
                .mediaFileId(id)
                .passKey(id + "_video_" + label)
                .passCategory("video")
                .qualityLabel(label)
                .build();

        assertThrows(IllegalStateException.class, () -> hlsService.startPass(data));
    }

    // ========== getMasterPlaylist edge cases ==========

    @Test
    void getMasterPlaylistThrowsWhenMediaHasNoStreams() {
        UUID id = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv");
        mediaFile.setDirectoryEntity(DirectoryEntity.builder().name("dir").path("/").directoryType(DirectoryType.LIBRARY)
                .nodeEntity(NodeEntity.builder().name(LOCAL_NODE_NAME).url("http://localhost").build()).build());
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));

        assertThrows(IOException.class,
                () -> hlsService.getMasterPlaylist(id, true, false, SubtitleFormat.WEBVTT));
    }

    @Test
    void getMasterPlaylistTimeoutThrowsIOException() {
        UUID id = UUID.randomUUID();
        ReflectionTestUtils.setField(hlsService, "masterPlaylistTimeoutMs", 100L);
        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream, audioStream);
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));

        // Do not call generateAllPlaylists, so the cache file never appears
        assertThrows(IOException.class,
                () -> hlsService.getMasterPlaylist(id, true, false, SubtitleFormat.WEBVTT));
        // Sent once on cache miss, re-sent once after the first wait times out
        verify(messageSender, times(2)).sendTranscodeRequested(any(), any());
    }

    @Test
    void getMasterPlaylistFailsFastWhenNoTranscodeQueueExists() {
        UUID id = UUID.randomUUID();
        // A long timeout: the point is that we never start waiting for it.
        ReflectionTestUtils.setField(hlsService, "masterPlaylistTimeoutMs", 60_000L);
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream(0, 1920, 1080));
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        // No node declared a transcode queue for this directory, so the event would be dropped.
        when(amqpAdmin.getQueueProperties(anyString())).thenReturn(null);

        assertThrows(IOException.class,
                () -> hlsService.getMasterPlaylist(id, true, false, SubtitleFormat.WEBVTT));
        verify(messageSender, never()).sendTranscodeRequested(any(), any());
    }

    @Test
    void getMasterPlaylistDeletesAndRegeneratesStaleCache() throws IOException {
        UUID id = UUID.randomUUID();
        ReflectionTestUtils.setField(hlsService, "masterPlaylistTimeoutMs", 100L);
        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream, audioStream);
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));

        // Write a stale cache file (no #EXT-X-MEDIA or #EXT-X-STREAM-INF)
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);
        String cacheFilename = "master_d1_t0_sWEBVTT.m3u8";
        Path cacheFile = cacheDir.resolve(cacheFilename);
        Files.writeString(cacheFile, "#EXTM3U\n# empty/stale\n");

        // Should delete stale file and send TRANSCODE_REQUESTED, then timeout
        assertThrows(IOException.class,
                () -> hlsService.getMasterPlaylist(id, true, false, SubtitleFormat.WEBVTT));

        assertFalse(Files.exists(cacheFile), "Stale cache file should be deleted");
        // Sent once on cache miss, re-sent once after the first wait times out
        verify(messageSender, times(2)).sendTranscodeRequested(any(), any());
    }

    @Test
    void getMasterPlaylistRegeneratesMasterOfOldGeneration() throws IOException {
        UUID id = UUID.randomUUID();
        ReflectionTestUtils.setField(hlsService, "masterPlaylistTimeoutMs", 100L);
        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream, audioStream);
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));

        // A complete-looking master written before the MASTER_TAG generation (still
        // advertising SRT renditions) must not be served from cache.
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);
        Path cacheFile = cacheDir.resolve("master_d1_t0_sSRT.m3u8");
        Files.writeString(cacheFile, """
                #EXTM3U
                #EXT-X-VERSION:6

                #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="subs",URI="stream_sub_x_srt.m3u8"
                #EXT-X-STREAM-INF:BANDWIDTH=1
                stream_video_copy.m3u8
                """);

        assertThrows(IOException.class,
                () -> hlsService.getMasterPlaylist(id, true, false, SubtitleFormat.SRT));

        assertFalse(Files.exists(cacheFile), "Old-generation master should be deleted");
        verify(messageSender, times(2)).sendTranscodeRequested(any(), any());
    }

    // ========== getVideoSegment sends TRANSCODE_PASS_REQUESTED ==========

    @Test
    void getVideoSegmentSendsTranscodePassRequestedWhenNoActivePass() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);
        Path segFile = cacheDir.resolve("seg_video_720p_00000.ts");

        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream);
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));

        // Write the segment after a short delay to simulate FFmpeg producing it externally
        CompletableFuture.delayedExecutor(200, TimeUnit.MILLISECONDS).execute(() -> {
            try { Files.writeString(segFile, "segment-data"); } catch (IOException _) { /* test writer failure surfaces as a missing segment, asserted below */ }
        });

        // No pass is active — getVideoSegment must send TRANSCODE_PASS_REQUESTED
        Path result = hlsService.getVideoSegment(id, "seg_video_720p_00000.ts");

        assertNotNull(result);
        verify(messageSender).sendTranscodePassRequested(any(), any());
    }

    // ========== getMasterPlaylist wait path ==========

    @Test
    void getMasterPlaylistWaitsForFileToAppear() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);
        Path cacheFile = cacheDir.resolve("master_d1_t0_sWEBVTT.m3u8");
        String masterContent = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=3000000\nstream.m3u8\n";

        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", videoStream);
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));

        ReflectionTestUtils.setField(hlsService, "masterPlaylistTimeoutMs", 2000L);

        CompletableFuture.delayedExecutor(200, TimeUnit.MILLISECONDS).execute(() -> {
            try { Files.writeString(cacheFile, masterContent); } catch (IOException _) { /* test writer failure surfaces as a missing segment, asserted below */ }
        });

        String result = hlsService.getMasterPlaylist(id, true, false, SubtitleFormat.WEBVTT);

        assertEquals(masterContent, result);
        verify(messageSender).sendTranscodeRequested(any(), any());
    }

    // ========== startPass ==========

    @Test
    void startPassVideoCategoryStartsPass() throws Exception {
        UUID id = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv");
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        lenient().when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0)));
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        lenient().when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        lenient().when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        TranscodePassRequestedData data = TranscodePassRequestedData.builder()
                .eventType(EventType.TRANSCODE_PASS_REQUESTED)
                .mediaFileId(id)
                .passKey(id + "_video_720p")
                .passCategory("video")
                .qualityLabel("720p")
                .build();

        hlsService.startPass(data);

        verify(mediaFileRepository, atLeastOnce()).findById(id);
        // The keyframe scan (minutes, for a large film) runs between two transactions, never
        // inside the one the pass is started in: that would hold a connection all that time.
        var order = inOrder(transactionManager, ffprobeService);
        order.verify(transactionManager).commit(any());
        order.verify(ffprobeService).getVideoTiming("/test/video.mkv");
        order.verify(transactionManager).getTransaction(any());
        // Await the async pass so it cannot race @TempDir cleanup
        CompletableFuture<Void> passFuture = transcodeService.getActiveFuture(id + "_video_720p");
        if (passFuture != null) passFuture.get(5, TimeUnit.SECONDS);
    }

    @Test
    void startPassAudioCategoryStartsPass() throws Exception {
        UUID id = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv");
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        lenient().when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0)));
        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        lenient().when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        lenient().when(ffmpegMock.executeAsync()).thenReturn(completedFFmpegFuture());

        TranscodePassRequestedData data = TranscodePassRequestedData.builder()
                .eventType(EventType.TRANSCODE_PASS_REQUESTED)
                .mediaFileId(id)
                .passKey(id + "_audio_1_192k")
                .passCategory("audio")
                .qualityLabel("192k")
                .audioStreamIndex(1)
                .build();

        hlsService.startPass(data);

        verify(mediaFileRepository, atLeastOnce()).findById(id);
        // Await the async pass so it cannot race @TempDir cleanup
        CompletableFuture<Void> passFuture = transcodeService.getActiveFuture(id + "_audio_1_192k");
        if (passFuture != null) passFuture.get(5, TimeUnit.SECONDS);
    }

    // ========== startPass remote path ==========

    private MediaFileEntity remoteMediaFileEntity(UUID id) {
        NodeEntity remoteNode = NodeEntity.builder().name("remote-node").url("http://remote:8080").build();
        DirectoryEntity directory = DirectoryEntity.builder()
                .name("remote-dir").path("/remote")
                .directoryType(DirectoryType.LIBRARY).nodeEntity(remoteNode).build();
        MediaFileEntity entity = MediaFileEntity.builder()
                .path("/remote/video.mkv").size(0)
                .directoryEntityId(UUID.randomUUID())
                .mediaFileStreamEntity(List.of()).build();
        entity.setDirectoryEntity(directory);
        ReflectionTestUtils.setField(entity, "id", id);
        return entity;
    }

    @Test
    void startPassRemoteFileWatcherExitsOnMissingCacheDir() throws Exception {
        UUID id = UUID.randomUUID();
        String passKey = id + "_video_720p";

        HlsTranscodeService mockTs = mock(HlsTranscodeService.class);
        ReflectionTestUtils.setField(hlsService, "transcodeService", mockTs);
        ReflectionTestUtils.setField(uploadCoordinator, "transcodeService", mockTs);
        when(mockTs.getActiveFuture(passKey)).thenReturn(CompletableFuture.completedFuture(null));
        when(nodeTokenManager.getDownloadToken()).thenReturn("test-token");
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(remoteMediaFileEntity(id)));

        ExecutorService syncExecutor = Executors.newSingleThreadExecutor();
        ReflectionTestUtils.setField(uploadCoordinator, "watcherExecutor", syncExecutor);

        TranscodePassRequestedData data = TranscodePassRequestedData.builder()
                .eventType(EventType.TRANSCODE_PASS_REQUESTED)
                .mediaFileId(id).passKey(passKey)
                .passCategory("video").qualityLabel("720p").build();

        hlsService.startPass(data);
        syncExecutor.shutdown();
        assertTrue(syncExecutor.awaitTermination(5, TimeUnit.SECONDS));

        // cacheDir doesn't exist → scanAndUploadBatch exits via NoSuchFileException → no uploads
        verify(remoteNodeClient, never()).uploadFile(any(), any(), any());
    }

    @Test
    void startPassRemoteWatcherUploadsStableSegments() throws Exception {
        UUID id = UUID.randomUUID();
        String passKey = id + "_video_720p";

        HlsTranscodeService mockTs = mock(HlsTranscodeService.class);
        ReflectionTestUtils.setField(hlsService, "transcodeService", mockTs);
        ReflectionTestUtils.setField(uploadCoordinator, "transcodeService", mockTs);
        when(mockTs.getActiveFuture(passKey)).thenReturn(CompletableFuture.completedFuture(null));
        when(nodeTokenManager.getDownloadToken()).thenReturn("test-token");
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(remoteMediaFileEntity(id)));

        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);
        Path segFile = cacheDir.resolve("seg_video_720p_00000.ts");
        Files.writeString(segFile, "ts-data");
        when(mockTs.stableSegmentOrNull(segFile)).thenReturn(segFile);

        ExecutorService syncExecutor = Executors.newSingleThreadExecutor();
        ReflectionTestUtils.setField(uploadCoordinator, "watcherExecutor", syncExecutor);

        TranscodePassRequestedData data = TranscodePassRequestedData.builder()
                .eventType(EventType.TRANSCODE_PASS_REQUESTED)
                .mediaFileId(id).passKey(passKey)
                .passCategory("video").qualityLabel("720p").build();

        hlsService.startPass(data);
        syncExecutor.shutdown();
        assertTrue(syncExecutor.awaitTermination(5, TimeUnit.SECONDS));

        verify(remoteNodeClient).uploadFile("http://remote:8080", id, segFile);
    }

    @Test
    void startPassRemoteWatcherHandlesUploadIOException() throws Exception {
        UUID id = UUID.randomUUID();
        String passKey = id + "_video_720p";

        HlsTranscodeService mockTs = mock(HlsTranscodeService.class);
        ReflectionTestUtils.setField(hlsService, "transcodeService", mockTs);
        ReflectionTestUtils.setField(uploadCoordinator, "transcodeService", mockTs);
        when(mockTs.getActiveFuture(passKey)).thenReturn(CompletableFuture.completedFuture(null));
        when(nodeTokenManager.getDownloadToken()).thenReturn("test-token");
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(remoteMediaFileEntity(id)));

        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);
        Path segFile = cacheDir.resolve("seg_video_720p_00000.ts");
        Files.writeString(segFile, "ts-data");
        when(mockTs.stableSegmentOrNull(segFile)).thenReturn(segFile);
        // First upload throws, second succeeds → loop terminates after second iteration
        doThrow(new IOException("upload failed")).doNothing()
                .when(remoteNodeClient).uploadFile(any(), any(), eq(segFile));

        ExecutorService syncExecutor = Executors.newSingleThreadExecutor();
        ReflectionTestUtils.setField(uploadCoordinator, "watcherExecutor", syncExecutor);

        TranscodePassRequestedData data = TranscodePassRequestedData.builder()
                .eventType(EventType.TRANSCODE_PASS_REQUESTED)
                .mediaFileId(id).passKey(passKey)
                .passCategory("video").qualityLabel("720p").build();

        hlsService.startPass(data);
        syncExecutor.shutdown();
        assertTrue(syncExecutor.awaitTermination(5, TimeUnit.SECONDS));

        verify(remoteNodeClient, times(2)).uploadFile(any(), any(), eq(segFile));
    }

    // ========== getAudioSegment transcoded path ==========

    @Test
    void getAudioSegmentTranscodedSendsTranscodePassRequested() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);
        Path segFile = cacheDir.resolve("seg_audio_1_192k_00000.ts");

        MediaFileStreamEntity audio = audioStream(1, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", audio);
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));

        CompletableFuture.delayedExecutor(200, TimeUnit.MILLISECONDS).execute(() -> {
            try { Files.writeString(segFile, "audio-segment-data"); } catch (IOException _) { /* test writer failure surfaces as a missing segment, asserted below */ }
        });

        Path result = hlsService.getAudioSegment(id, "seg_audio_1_192k_00000.ts");

        assertNotNull(result);
        verify(messageSender).sendTranscodePassRequested(any(), any());
    }

    // ========== Pre-transcoded cache-hit (done marker) ==========

    @Test
    void getVideoSegmentServesCompletedPassFromDiskWithoutRestartingPass() throws Exception {
        // A file the pre-transcoder finished: done marker + segments on disk, but no in-memory
        // pass record (e.g. after a restart). Playback must serve from cache, not re-encode.
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);
        Path segFile = cacheDir.resolve("seg_video_720p_00000.ts");
        Files.writeString(segFile, "video-segment-data");
        Files.writeString(cacheDir.resolve("done_seg_video_720p_"), "");

        Path result = hlsService.getVideoSegment(id, "seg_video_720p_00000.ts");

        assertEquals(segFile, result);
        verify(messageSender, never()).sendTranscodePassRequested(any(), any());
        verify(mediaFileRepository, never()).findById(any());
        verify(jaffree, never()).getFFMPEG();
    }

    @Test
    void getAudioSegmentServesCompletedPassFromDiskWithoutRestartingPass() throws Exception {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);
        Path segFile = cacheDir.resolve("seg_audio_1_192k_00000.ts");
        Files.writeString(segFile, "audio-segment-data");
        Files.writeString(cacheDir.resolve("done_seg_audio_1_192k_"), "");

        Path result = hlsService.getAudioSegment(id, "seg_audio_1_192k_00000.ts");

        assertEquals(segFile, result);
        verify(messageSender, never()).sendTranscodePassRequested(any(), any());
        verify(mediaFileRepository, never()).findById(any());
        verify(jaffree, never()).getFFMPEG();
    }

    @Test
    void getVideoSegmentWithDoneMarkerButMissingSegmentStillRequestsPass() throws Exception {
        // Done marker present but the requested segment is gone: not a cache-hit — the pass
        // must be (re)requested so the missing segment is regenerated.
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);
        Files.writeString(cacheDir.resolve("done_seg_video_720p_"), "");
        Path segFile = cacheDir.resolve("seg_video_720p_00000.ts");

        MediaFileStreamEntity video = videoStream(0, 1920, 1080);
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", video);
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));

        CompletableFuture.delayedExecutor(200, TimeUnit.MILLISECONDS).execute(() -> {
            try { Files.writeString(segFile, "video-segment-data"); } catch (IOException _) { /* surfaces as a missing segment below */ }
        });

        Path result = hlsService.getVideoSegment(id, "seg_video_720p_00000.ts");

        assertNotNull(result);
        verify(messageSender).sendTranscodePassRequested(any(), any());
    }

    // ========== getSrtSubtitle embedded path ==========

    @Test
    void getSrtSubtitleEmbeddedExtractsFromMedia() throws Exception {
        UUID mediaFileId = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(mediaFileId.toString());
        Files.createDirectories(cacheDir);

        MediaFileStreamEntity subtitleStream = MediaFileStreamEntity.builder()
                .codecType(StreamCodecType.SUBTITLE)
                .codecName("subrip")
                .streamIndex(2)
                .path("")
                .width(0).height(0)
                .build();
        ReflectionTestUtils.setField(subtitleStream, "id", subtitleId);

        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv");
        when(mediaFileRepository.findById(mediaFileId)).thenReturn(Optional.of(mediaFile));
        when(mediaFileStreamRepository.findById(subtitleId)).thenReturn(Optional.of(subtitleStream));

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        doAnswer(inv -> {
            Files.writeString(cacheDir.resolve("sub_" + subtitleId + ".srt"),
                    "1\n00:00:01,000 --> 00:00:03,000\nHello\n\n");
            return null;
        }).when(ffmpegMock).execute();

        Path result = hlsService.getSrtSubtitle(mediaFileId, "sub_" + subtitleId + ".srt");

        assertNotNull(result);
        assertTrue(result.toString().endsWith("_offset_g" + HlsSubtitleService.SUBTITLE_GENERATION + ".srt"));
    }

    // ========== generateAllPlaylists SRT subtitle format ==========

    @Test
    void generateAllPlaylistsWithSrtSubtitleFormat() throws IOException {
        UUID id = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        MediaFileStreamEntity video = videoStream(0, 1920, 1080);
        MediaFileStreamEntity audio = audioStream(1, "eng", "English");
        MediaFileStreamEntity sub = subtitleStream(subtitleId, 2, "eng", "English");
        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv", video, audio, sub);
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.SRT);

        Path subPlaylist = tempDir.resolve(id.toString()).resolve("stream_sub_" + subtitleId + "_srt.m3u8");
        assertTrue(Files.exists(subPlaylist));
        assertTrue(Files.readString(subPlaylist).contains("sub_" + subtitleId + ".srt"));
    }

    // ========== getSubtitleSegment with embedded subtitle ==========

    @Test
    void getSubtitleSegmentWithEmbeddedSubtitleExtractsViafFmpeg() throws IOException {
        UUID mediaFileId = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(mediaFileId.toString());
        Files.createDirectories(cacheDir);

        MediaFileStreamEntity subtitleStream = MediaFileStreamEntity.builder()
                .codecType(StreamCodecType.SUBTITLE)
                .codecName("subrip")
                .streamIndex(2)
                .path("")
                .width(0).height(0)
                .build();
        ReflectionTestUtils.setField(subtitleStream, "id", subtitleId);

        when(mediaFileStreamRepository.findById(subtitleId)).thenReturn(Optional.of(subtitleStream));
        when(mediaFileRepository.findById(mediaFileId)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        FFmpeg ffmpegMock = mock(FFmpeg.class, RETURNS_SELF);
        when(jaffree.getFFMPEG()).thenReturn(ffmpegMock);
        doAnswer(inv -> {
            Files.writeString(cacheDir.resolve("sub_" + subtitleId + ".srt"),
                    "1\n00:00:01,000 --> 00:00:03,000\nHello\n\n");
            return null;
        }).when(ffmpegMock).execute();

        String vtt = hlsService.getSubtitleSegment(mediaFileId,
                String.format("seg_sub_%s_00000.vtt", subtitleId));

        assertTrue(vtt.startsWith("WEBVTT"));
        assertTrue(vtt.contains("Hello"));
    }

    @Test
    void getSubtitleSegmentWithEmbeddedSubtitleUsesCachedSrtFile() throws IOException {
        UUID mediaFileId = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(mediaFileId.toString());
        Files.createDirectories(cacheDir);
        // Pre-create the SRT file — extractEmbeddedSubtitleToSrt should return it without running FFmpeg
        Files.writeString(cacheDir.resolve("sub_" + subtitleId + ".srt"),
                "1\n00:00:01,000 --> 00:00:03,000\nCached\n\n");

        MediaFileStreamEntity subtitleStream = MediaFileStreamEntity.builder()
                .codecType(StreamCodecType.SUBTITLE)
                .codecName("subrip")
                .streamIndex(2)
                .path("")
                .width(0).height(0)
                .build();
        ReflectionTestUtils.setField(subtitleStream, "id", subtitleId);

        when(mediaFileStreamRepository.findById(subtitleId)).thenReturn(Optional.of(subtitleStream));
        when(mediaFileRepository.findById(mediaFileId)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        String vtt = hlsService.getSubtitleSegment(mediaFileId,
                String.format("seg_sub_%s_00000.vtt", subtitleId));

        assertTrue(vtt.contains("Cached"));
        verify(jaffree, never()).getFFMPEG();
    }

    @Test
    void getSubtitleSegmentParsesEdgeCaseSrtFormats() throws IOException {
        UUID mediaFileId = UUID.randomUUID();
        UUID subtitleId = UUID.randomUUID();
        Path srtFile = tempDir.resolve("edge.srt");
        // SRT with: unexpected non-blank line, no-millisecond timestamp, invalid timestamp
        Files.writeString(srtFile, """
                Unexpected line
                1
                00:00:01 --> 00:00:03
                NoMilliseconds

                bad-ts --> 00:00:05
                BadEntry

                """);

        MediaFileStreamEntity subtitleStream = MediaFileStreamEntity.builder()
                .codecType(StreamCodecType.EXTERNAL_SUBTITLE)
                .codecName("srt")
                .path(srtFile.toString())
                .width(0).height(0)
                .build();
        ReflectionTestUtils.setField(subtitleStream, "id", subtitleId);

        when(mediaFileStreamRepository.findById(subtitleId)).thenReturn(Optional.of(subtitleStream));
        when(mediaFileRepository.findById(mediaFileId)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        String vtt = hlsService.getSubtitleSegment(mediaFileId,
                String.format("seg_sub_%s_00000.vtt", subtitleId));

        assertTrue(vtt.startsWith("WEBVTT"));
        assertTrue(vtt.contains("NoMilliseconds"));
        assertFalse(vtt.contains("BadEntry"));
    }

    // ========== generateAllPlaylists audio-only (synthetic keyframes) ==========

    @Test
    void generateAllPlaylistsAudioOnlyBuildsSyntheticKeyframes() throws IOException {
        UUID id = UUID.randomUUID();
        MediaFileStreamEntity audio = audioStream(0, "eng", "English");
        // No video stream → synthetic keyframes, and the keyframe probe is skipped entirely
        MediaFileEntity mediaFile = mediaFileEntity("/test/audio.flac", audio);
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getTotalDuration("/test/audio.flac")).thenReturn(30.0);

        hlsService.generateAllPlaylists(id, false, true, SubtitleFormat.WEBVTT);

        Path cacheFile = tempDir.resolve(id.toString()).resolve("master_d0_t1_sWEBVTT.m3u8");
        assertTrue(Files.exists(cacheFile));
        verify(ffprobeService, never()).getVideoTiming(any());
    }

    @Test
    void generateAllPlaylistsAudioOnlyWritesAllMasterVariants() throws IOException {
        UUID id = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFileEntity("/test/audio.flac", audioStream(0, "eng", "English"));
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));
        when(ffprobeService.getTotalDuration("/test/audio.flac")).thenReturn(30.0);

        hlsService.generateAllPlaylists(id, false, true, SubtitleFormat.WEBVTT);

        // Every direct/transcode/subtitle-format combination is a cache hit for audio-only files.
        for (String variant : List.of("d1_t0", "d0_t1", "d1_t1")) {
            for (SubtitleFormat format : SubtitleFormat.values()) {
                assertTrue(Files.exists(tempDir.resolve(id.toString())
                                .resolve("master_" + variant + "_s" + format.name() + ".m3u8")),
                        "expected master variant " + variant + "/" + format);
            }
        }
    }

    @Test
    void generateAllPlaylistsAudioOnlySeedsDurationFromDatabase() throws IOException {
        UUID id = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFileEntity("/test/audio.flac", audioStream(0, "eng", "English"));
        mediaFile.setDurationInMilliseconds(30_000);
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));

        hlsService.generateAllPlaylists(id, false, true, SubtitleFormat.WEBVTT);

        // Duration came from the entity, so no ffprobe at all ran for this file.
        verify(ffprobeService, never()).getTotalDuration(any());
        verify(ffprobeService, never()).getVideoTiming(any());
        assertTrue(Files.exists(tempDir.resolve(id.toString()).resolve("master_d0_t1_sWEBVTT.m3u8")));
    }

    // ========== generateAllPlaylists remote upload IOException ==========

    @Test
    void generateAllPlaylistsSwallowsIOExceptionOnPlaylistUpload() throws IOException {
        UUID id = UUID.randomUUID();
        MediaFileStreamEntity videoStream = videoStream(0, 1920, 1080);
        MediaFileStreamEntity audioStream = audioStream(1, "eng", "English");
        NodeEntity remoteNode = NodeEntity.builder().name("remote-node").url("http://remote:8080").build();
        DirectoryEntity directory = DirectoryEntity.builder()
                .name("remote-dir").path("/remote")
                .directoryType(DirectoryType.LIBRARY).nodeEntity(remoteNode).build();
        MediaFileEntity remoteFile = MediaFileEntity.builder()
                .path("/remote/video.mkv").size(0)
                .directoryEntityId(UUID.randomUUID())
                .mediaFileStreamEntity(List.of(videoStream, audioStream)).build();
        remoteFile.setDirectoryEntity(directory);
        ReflectionTestUtils.setField(remoteFile, "id", id);

        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(remoteFile));
        when(nodeTokenManager.getDownloadToken()).thenReturn("token");
        String remoteUrl = "http://remote:8080/mediaFile/" + id + "/download?token=token";
        when(ffprobeService.getVideoTiming(remoteUrl)).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration(remoteUrl)).thenReturn(10.0);
        doThrow(new IOException("upload failed")).when(remoteNodeClient).uploadFile(any(), any(), any());

        assertDoesNotThrow(() -> hlsService.generateAllPlaylists(id, true, false, SubtitleFormat.WEBVTT));
        verify(remoteNodeClient, atLeastOnce()).uploadFile(eq("http://remote:8080"), eq(id), any());
    }

    // ========== watcherExecutor thread factory ==========

    @Test
    void watcherExecutorUsesCustomThreadFactory() throws Exception {
        ExecutorService executor = (ExecutorService) ReflectionTestUtils.getField(uploadCoordinator, "watcherExecutor");
        CountDownLatch latch = new CountDownLatch(1);
        AtomicBoolean isDaemon = new AtomicBoolean(false);
        executor.submit(() -> {
            isDaemon.set(Thread.currentThread().isDaemon());
            latch.countDown();
        });
        assertTrue(latch.await(2, TimeUnit.SECONDS));
        assertTrue(isDaemon.get());
    }

    // ========== Passes already completed on disk ==========

    @Test
    void startAllPassesSkipsPassesThatCompletedOnDisk() throws IOException {
        UUID id = UUID.randomUUID();
        Path cacheDir = Files.createDirectories(tempDir.resolve(id.toString()));
        for (String prefix : List.of("done_seg_video_720p_", "done_seg_video_480p_",
                "done_seg_audio_1_192k_", "done_seg_audio_1_64k_")) {
            Files.writeString(cacheDir.resolve(prefix), "");
        }

        MediaFileEntity mediaFile = mediaFileEntity("/test/video.mkv",
                videoStream(0, 1920, 1080), audioStream(1, "eng", "English"));
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));

        hlsService.startAllPasses(id, false, true);

        // Every pass already wrote its done marker — no FFmpeg is started at all.
        verify(jaffree, never()).getFFMPEG();
    }

    @Test
    void getVideoSegmentServesStableSegmentWithoutRequestingAPass() throws IOException {
        UUID id = UUID.randomUUID();
        Path cacheDir = Files.createDirectories(tempDir.resolve(id.toString()));
        Path segment = cacheDir.resolve("seg_video_720p_00000.ts");
        Files.writeString(segment, "video-data");

        Path result = hlsService.getVideoSegment(id, "seg_video_720p_00000.ts");

        assertEquals(segment, result);
        verify(messageSender, never()).sendTranscodePassRequested(any(), any());
        verify(jaffree, never()).getFFMPEG();
    }

    // ========== Audio-only stream playlist ==========

    @Test
    void getStreamPlaylistForAudioOnlyFileUsesSyntheticKeyframes() throws IOException {
        UUID id = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFileEntity("/test/audio.flac", audioStream(0, "eng", "English"));
        mediaFile.setDurationInMilliseconds(25_000);
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFile));

        String playlist = hlsService.getStreamPlaylist(id, "stream_audio_0_192k.m3u8");

        // Synthetic 10s grid: 0-10, 10-20, 20-25
        assertTrue(playlist.contains("seg_audio_0_192k_00000.ts"));
        assertTrue(playlist.contains("seg_audio_0_192k_00002.ts"));
        verify(ffprobeService, never()).getVideoTiming(any());
        verify(ffprobeService, never()).getTotalDuration(any());
    }

    // ========== Helpers ==========

    private MediaFileEntity mediaFileEntity(String path, MediaFileStreamEntity... streams) {
        NodeEntity node = NodeEntity.builder()
                .name(LOCAL_NODE_NAME)
                .url("http://localhost:8080")
                .build();
        DirectoryEntity directory = DirectoryEntity.builder()
                .name("test-dir")
                .path("/test")
                .directoryType(DirectoryType.LIBRARY)
                .nodeEntity(node)
                .build();
        MediaFileEntity entity = MediaFileEntity.builder()
                .path(path)
                .size(0)
                .directoryEntityId(UUID.randomUUID())
                .mediaFileStreamEntity(List.of(streams))
                .build();
        entity.setDirectoryEntity(directory);
        return entity;
    }

    private MediaFileStreamEntity videoStream(int index, int width, int height) {
        return MediaFileStreamEntity.builder()
                .streamIndex(index)
                .codecType(StreamCodecType.VIDEO)
                .codecName("h264")
                .width(width).height(height)
                .path("")
                .build();
    }

    private MediaFileStreamEntity audioStream(int index, String language, String title) {
        return MediaFileStreamEntity.builder()
                .streamIndex(index)
                .codecType(StreamCodecType.AUDIO)
                .codecName("aac")
                .width(0).height(0)
                .language(language)
                .title(title)
                .path("")
                .build();
    }

    private MediaFileStreamEntity subtitleStream(UUID id, int index, String language, String title) {
        MediaFileStreamEntity stream = MediaFileStreamEntity.builder()
                .streamIndex(index)
                .codecType(StreamCodecType.EXTERNAL_SUBTITLE)
                .codecName("srt")
                .width(0).height(0)
                .language(language)
                .title(title)
                .path("")
                .build();
        ReflectionTestUtils.setField(stream, "id", id);
        return stream;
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

    @Test
    void aCachedPlaylistFromBeforeTheGridWasTrimmedIsRegenerated() throws IOException {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);
        // A playlist as it was written before the grid carried a generation tag,
        // promising one segment more than the pass could write.
        Files.writeString(cacheDir.resolve("stream_video_720p.m3u8"), """
                #EXTM3U
                #EXT-X-VERSION:6
                #EXTINF:5.000000,
                seg_video_720p_00000.ts
                #EXTINF:5.000000,
                seg_video_720p_00001.ts
                #EXT-X-ENDLIST
                """);
        when(mediaFileRepository.findById(id)).thenReturn(Optional.of(mediaFileEntity("/test/video.mkv")));
        when(ffprobeService.getVideoTiming("/test/video.mkv")).thenReturn(timing(List.of(0.0, 5.0)));
        when(ffprobeService.getTotalDuration("/test/video.mkv")).thenReturn(10.0);

        String playlist = hlsService.getStreamPlaylist(id, "stream_video_720p.m3u8");

        assertTrue(playlist.contains("#EXT-X-ISTER-GRID:"), "the stale playlist should have been rebuilt");
    }

    @Test
    void aCurrentPlaylistIsServedFromCacheUntouched() throws IOException {
        UUID id = UUID.randomUUID();
        Path cacheDir = tempDir.resolve(id.toString());
        Files.createDirectories(cacheDir);
        String cached = """
                #EXTM3U
                #EXT-X-VERSION:6
                #EXT-X-ISTER-GRID:3
                #EXTINF:5.000000,
                seg_video_720p_00000.ts
                #EXT-X-ENDLIST
                """;
        Files.writeString(cacheDir.resolve("stream_video_720p.m3u8"), cached);

        assertEquals(cached, hlsService.getStreamPlaylist(id, "stream_video_720p.m3u8"));
    }
}
