package app.ister.transcoder;

import app.ister.core.utils.Jaffree;
import com.github.kokorin.jaffree.LogLevel;
import com.github.kokorin.jaffree.ffprobe.Packet;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.io.IOException;
import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.concurrent.TimeUnit;
import java.util.stream.Stream;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

/**
 * Runs the real FFmpeg passes (ffmpeg must be on PATH, as in CI) and verifies that the
 * produced segments concatenate into a clean MPEG-TS stream: an HLS client reads them
 * back to back, and any packet flagged corrupt at a segment boundary is a decode hiccup
 * every few seconds of playback. Regression test for the unterminated final PES packet
 * the segment muxer emits without {@code omit_video_pes_length=0}.
 */
class HlsSegmentBoundaryIntegrationTest {

    @TempDir
    Path tempDir;

    private HlsTranscodeService service;
    private Jaffree jaffree;

    @BeforeEach
    void setUp() {
        // Skip (reported as such) rather than fail on a machine without ffmpeg; CI installs it.
        assumeTrue(FfmpegTestMedia.ffmpegInstalled(), "ffmpeg not installed");
        jaffree = FfmpegTestMedia.jaffree();
        service = FfmpegTestMedia.service(jaffree, tempDir);
    }

    @AfterEach
    void tearDown() throws InterruptedException {
        FfmpegTestMedia.stopCopyPasses(service);
        service.transcodeExecutor.shutdown();
        if (!service.transcodeExecutor.awaitTermination(10, TimeUnit.SECONDS)) {
            service.transcodeExecutor.shutdownNow();
        }
    }

    /** 12s of 2s-GOP h264 with an AC-3 (MPEG-TS-native) audio track. */
    private Path generateSource() {
        return generateSource(12.0, 12.0, "src.mkv");
    }

    private Path generateSource(double videoSeconds, double audioSeconds, String name) {
        return FfmpegTestMedia.source(jaffree, tempDir, videoSeconds, audioSeconds, name);
    }

    private Path concatenate(String prefix) throws IOException {
        // The name must not match the prefix filter below, or it would append itself forever.
        Path all = tempDir.resolve("concat_" + prefix + "result");
        try (OutputStream out = Files.newOutputStream(all);
             Stream<Path> files = Files.list(tempDir)) {
            files.filter(p -> p.getFileName().toString().startsWith(prefix)
                            && p.getFileName().toString().endsWith(".ts"))
                    .sorted()
                    .forEach(p -> {
                        try {
                            Files.copy(p, out);
                        } catch (IOException e) {
                            throw new java.io.UncheckedIOException(e);
                        }
                    });
        }
        return all;
    }

    private List<Packet> packetsOf(Path tsFile) {
        return jaffree.getFFPROBE()
                .setShowPackets(true)
                .setInput(tsFile)
                .setLogLevel(LogLevel.ERROR)
                .execute()
                .getPackets();
    }

    private void assertNoCorruptPackets(Path concatenated) {
        List<Packet> packets = packetsOf(concatenated);
        assertFalse(packets.isEmpty(), "expected packets in " + concatenated);
        List<Packet> corrupt = packets.stream()
                .filter(p -> p.getFlags() != null && p.getFlags().contains("C"))
                .toList();
        assertTrue(corrupt.isEmpty(), () -> corrupt.size()
                + " corrupt-flagged packets at segment boundaries, first at dts_time="
                + corrupt.getFirst().getDtsTime());
    }

    @Test
    void copyVideoSegmentsConcatenateWithoutCorruptPackets() throws IOException {
        Path src = generateSource();

        service.startVideoPass(src.toString(), tempDir, VideoQuality.COPY);

        try (Stream<Path> files = Files.list(tempDir)) {
            assertTrue(files.anyMatch(p -> p.getFileName().toString().equals("seg_video_copy_00001.ts")),
                    "expected the copy pass to produce multiple segments");
        }
        assertNoCorruptPackets(concatenate("seg_video_copy_"));
    }

    @Test
    void copyAudioSegmentsConcatenateWithoutCorruptPackets() throws IOException {
        Path src = generateSource();

        // Stream index 1 is the AC-3 audio track; MPEG-TS-native, so the pass stream-copies it.
        service.startAudioPass(src.toString(), tempDir, 1, AudioQuality.COPY, "ac3");

        try (Stream<Path> files = Files.list(tempDir)) {
            assertTrue(files.anyMatch(p -> p.getFileName().toString().equals("seg_audio_1_copy_00001.ts")),
                    "expected the copy audio pass to produce multiple segments");
        }
        assertNoCorruptPackets(concatenate("seg_audio_1_copy_"));
    }

    /** Number of segment URIs a playlist advertises for {@code prefix}. */
    private long advertised(SegmentGrid grid) {
        return grid.segmentCount();
    }

    private long produced(String prefix) throws IOException {
        try (Stream<Path> files = Files.list(tempDir)) {
            return files.filter(p -> p.getFileName().toString().startsWith(prefix)
                            && p.getFileName().toString().endsWith(".ts"))
                    .count();
        }
    }

    @Test
    void audioEndingBeforeTheVideoIsNotAdvertisedPastItsOwnEnd() throws IOException {
        // Video runs to 12s, audio stops at 9.3s. The cut grid (0,2,…,10) comes
        // from the video keyframes, so the cut at 10s lands past the end of the
        // audio and FFmpeg writes nothing for it — while the playlist used to
        // promise that segment anyway, which is a permanent 503 for the client.
        Path src = generateSource(12.0, 9.3, "short-audio.mkv");

        service.startAudioPass(src.toString(), tempDir, 1, AudioQuality.COPY, "ac3");

        SegmentGrid grid = service.gridFor(src.toString(), StreamRole.audio(1));
        assertEquals(produced("seg_audio_1_copy_"), advertised(grid),
                "the playlist must advertise exactly the segments the pass wrote");
    }

    @Test
    void copyVideoIsNotAdvertisedPastWhereTheStreamCopyEnds() throws IOException {
        Path src = generateSource();

        service.startVideoPass(src.toString(), tempDir, VideoQuality.COPY);

        SegmentGrid grid = service.gridFor(src.toString(), StreamRole.videoCopy());
        assertEquals(produced("seg_video_copy_"), advertised(grid),
                "the playlist must advertise exactly the segments the pass wrote");
    }

    @Test
    void aHealthyFileKeepsEverySegment() throws IOException {
        // The other side of the coin: trimming must not eat a real segment.
        Path src = generateSource();

        service.startVideoPass(src.toString(), tempDir, VideoQuality.Q480P);

        SegmentGrid grid = service.gridFor(src.toString(), StreamRole.videoEncode());
        assertEquals(produced("seg_video_480p_"), advertised(grid));
        assertTrue(grid.segmentCount() >= 6, "expected a 12s file to cut into several segments");
    }

    @Test
    void transcodedVideoSegmentsConcatenateWithoutCorruptPackets() throws IOException {
        Path src = generateSource();

        service.startVideoPass(src.toString(), tempDir, VideoQuality.Q480P);

        assertNoCorruptPackets(concatenate("seg_video_480p_"));
    }
}
