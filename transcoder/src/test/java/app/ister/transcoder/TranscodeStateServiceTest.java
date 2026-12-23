package app.ister.transcoder;

import app.ister.core.status.PlaybackSessionRegistry;
import app.ister.core.storage.ObjectStat;
import app.ister.core.storage.TmpStore;
import app.ister.core.storage.TmpStoreProvider;
import app.ister.transcoder.TranscodeStateService.FileState;
import app.ister.transcoder.TranscodeStateService.RenditionState;
import app.ister.transcoder.TranscodeStateService.SegmentRange;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Instant;
import java.util.List;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;
import java.util.stream.Collectors;
import java.util.stream.IntStream;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyString;
import static org.mockito.Mockito.CALLS_REAL_METHODS;
import static org.mockito.Mockito.doReturn;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.when;

/** Against real files in a tmp directory, read by the transcode service's own file helpers. */
class TranscodeStateServiceTest {

    @TempDir
    Path tmpDir;

    private final UUID mediaFileId = UUID.randomUUID();
    private final HlsTranscodeService transcodeService = mock(HlsTranscodeService.class, CALLS_REAL_METHODS);
    private final TmpStoreProvider tmpStoreProvider = mock(TmpStoreProvider.class);
    private final PlaybackSessionRegistry sessions = mock(PlaybackSessionRegistry.class);
    private TranscodeStateService service;

    @BeforeEach
    void setUp() {
        // The file helpers are pure; only the in-memory pass bookkeeping is absent on the mock.
        doReturn(Set.of()).when(transcodeService).activeStarts(anyString());
        when(tmpStoreProvider.shared()).thenReturn(Optional.empty());
        when(sessions.viewersOf(any())).thenReturn(List.of());
        service = new TranscodeStateService(transcodeService, tmpStoreProvider, sessions, tmpDir.toString(), "node-a");
    }

    private Path cacheDir() throws IOException {
        return Files.createDirectories(tmpDir.resolve(mediaFileId.toString()));
    }

    private static void playlist(Path dir, String rendition, int segments, boolean seekable) throws IOException {
        StringBuilder content = new StringBuilder("#EXTM3U\n");
        if (seekable) {
            content.append(HlsPlaylistBuilder.SEEK_TAG).append("\n");
        }
        for (int i = 0; i < segments; i++) {
            content.append("#EXTINF:6.0,\nseg_").append(rendition).append("_").append(i).append(".ts\n");
        }
        Files.writeString(dir.resolve("stream_" + rendition + ".m3u8"), content.append("#EXT-X-ENDLIST\n"));
    }

    private static void segments(Path dir, String rendition, int... indexes) throws IOException {
        for (int index : indexes) {
            Files.write(PassWorkDir.segmentPath(dir, "seg_" + rendition + "_", index), new byte[]{1});
        }
    }

    private static RenditionState rendition(FileState state, String name) {
        return state.renditions().stream().filter(r -> r.rendition().equals(name)).findFirst().orElseThrow();
    }

    @Test
    void aFileThatWasNeverRequestedHasNothing() {
        FileState state = service.stateOf(mediaFileId);

        assertFalse(state.localFiles());
        assertFalse(state.sharedTmp());
        assertFalse(state.masterPlaylist());
        assertNull(state.legacyTiming());
        assertTrue(state.renditions().isEmpty());
        assertEquals("node-a", state.nodeName());
    }

    @Test
    void renditionsShowWhatIsThereAndTheHoles() throws IOException {
        Path dir = cacheDir();
        Files.writeString(dir.resolve("master.m3u8"), "#EXTM3U\n");
        playlist(dir, "video_720p", 10, true);
        segments(dir, "video_720p", 0, 1, 2, 6, 7);
        playlist(dir, "audio_1_192k", 3, false);
        segments(dir, "audio_1_192k", 0, 1, 2);
        Files.writeString(dir.resolve("done_seg_audio_1_192k_"), "");
        doReturn(Set.of(8)).when(transcodeService).activeStarts(mediaFileId + "_video_720p");

        FileState state = service.stateOf(mediaFileId);

        assertTrue(state.localFiles());
        assertTrue(state.masterPlaylist());
        assertEquals(2, state.renditions().size());
        RenditionState video = rendition(state, "video_720p");
        assertTrue(video.seekable());
        assertFalse(video.done());
        assertEquals(10, video.segmentsAdvertised());
        assertEquals(5, video.segmentsPresent());
        assertNull(video.segmentsShared());
        assertEquals(List.of(new SegmentRange(3, 5), new SegmentRange(8, 9)), video.missing());
        assertEquals(List.of(8), video.activeStarts());
        RenditionState audio = rendition(state, "audio_1_192k");
        assertFalse(audio.seekable());
        assertTrue(audio.done());
        assertTrue(audio.missing().isEmpty());
    }

    @Test
    void theLegacyTimingMarkerTellsWhyRangePassesAreOff() throws IOException {
        Files.writeString(cacheDir().resolve(HlsTranscodeService.LEGACY_TIMING_MARKER), "segment 40 starts at 241.2, expected 240.0\n");

        assertEquals("segment 40 starts at 241.2, expected 240.0", service.stateOf(mediaFileId).legacyTiming());
    }

    @Test
    void theSharedStoreIsCountedNextToTheLocalDirectoryAndMayBeDown() throws IOException {
        TmpStore shared = mock(TmpStore.class);
        when(tmpStoreProvider.shared()).thenReturn(Optional.of(shared));
        when(shared.list(mediaFileId)).thenReturn(List.of(
                new ObjectStat("seg_video_720p_0.ts", 1, Instant.now(), null, null),
                new ObjectStat("seg_video_720p_1.ts", 1, Instant.now(), null, null),
                new ObjectStat("stream_video_720p.m3u8", 1, Instant.now(), null, null),
                new ObjectStat("seg_video_1080p_0.ts", 1, Instant.now(), null, null)));

        FileState state = service.stateOf(mediaFileId);

        assertTrue(state.sharedTmp());
        assertFalse(state.localFiles());
        assertEquals(2, rendition(state, "video_720p").segmentsShared());
        assertEquals(0, rendition(state, "video_720p").segmentsPresent());
        assertNull(rendition(state, "video_720p").segmentsAdvertised(), "no local playlist to count");
        assertEquals(1, rendition(state, "video_1080p").segmentsShared());

        when(shared.list(mediaFileId)).thenThrow(new IllegalStateException("s3 down"));
        assertTrue(service.stateOf(mediaFileId).renditions().isEmpty());
    }

    @Test
    void missingRangesAreCapped() {
        Set<Integer> everyOther = IntStream.range(0, 200).filter(i -> i % 2 == 0).boxed().collect(Collectors.toSet());

        List<SegmentRange> holes = TranscodeStateService.missing(everyOther, 200);

        assertEquals(TranscodeStateService.MAX_MISSING_RANGES, holes.size());
        assertEquals(new SegmentRange(1, 1), holes.getFirst());
        assertEquals(List.of(new SegmentRange(0, 3)), TranscodeStateService.missing(Set.of(), 4));
        assertTrue(TranscodeStateService.missing(Set.of(0, 1), 2).isEmpty());
    }
}
