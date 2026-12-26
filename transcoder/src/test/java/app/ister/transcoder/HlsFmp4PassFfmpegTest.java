package app.ister.transcoder;

import app.ister.core.utils.Jaffree;
import app.ister.transcoder.HlsTranscodeService.PassRange;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.io.IOException;
import java.io.OutputStream;
import java.nio.channels.FileChannel;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.TimeUnit;
import java.util.stream.Stream;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

/**
 * Runs the real FFmpeg and holds the copied video in fragmented MP4 against the same video in
 * MPEG-TS. The two are one rendition in two containers: a player takes the pictures from the
 * one and the sound from the MPEG-TS audio renditions, so every picture must sit at the very
 * moment it has in MPEG-TS, whichever segment the pass began at.
 * <p>
 * Not named {@code *IntegrationTest} for the reason given in {@link HlsSeekPassFfmpegTest}.
 */
class HlsFmp4PassFfmpegTest {

    /** MPEG-TS rounds to its 90 kHz clock, MP4 keeps the time base of the stream. */
    private static final double TICK = 2.0 / 90000;
    private static final int HALFWAY = 5;
    private static final String PREFIX = "seg_video_fmp4_";

    @TempDir
    Path tempDir;

    private HlsTranscodeService service;
    private Jaffree jaffree;
    private Path fromZero;
    private Path fromHalfway;

    @BeforeEach
    void setUp() throws IOException {
        assumeTrue(FfmpegTestMedia.ffmpegInstalled(), "ffmpeg not installed");
        jaffree = FfmpegTestMedia.jaffree();
        assumeTrue(FfmpegTestMedia.supportsSeekPasses(jaffree), "passes that begin halfway need FFmpeg 9 or newer");
        service = FfmpegTestMedia.service(jaffree, tempDir);
        fromZero = Files.createDirectory(tempDir.resolve("from-zero"));
        fromHalfway = Files.createDirectory(tempDir.resolve("from-halfway"));
    }

    @AfterEach
    void tearDown() throws InterruptedException {
        if (service == null) return;
        FfmpegTestMedia.stopCopyPasses(service);
        service.transcodeExecutor.shutdown();
        if (!service.transcodeExecutor.awaitTermination(10, TimeUnit.SECONDS)) {
            service.transcodeExecutor.shutdownNow();
        }
    }

    /** 20 s, 2 s GOPs, B-frames (so decode order differs from display order), AC-3 audio. */
    private Path matroska() {
        return FfmpegTestMedia.source(jaffree, tempDir, 20.0, 20.0, "src.mkv", "ac3", 2);
    }

    private static List<String> segments(Path dir) throws IOException {
        try (Stream<Path> files = Files.list(dir)) {
            return files.map(p -> p.getFileName().toString())
                    .filter(name -> name.startsWith(PREFIX) && name.endsWith(".m4s"))
                    .sorted()
                    .toList();
        }
    }

    /** The initialization segment and the segments behind it: what a player reads. */
    private Path assembled(Path dir, Path init) throws IOException {
        Path all = dir.resolve("assembled.mp4");
        try (OutputStream out = Files.newOutputStream(all)) {
            Files.copy(init, out);
            for (String name : segments(dir)) {
                Files.copy(dir.resolve(name), out);
            }
        }
        return all;
    }

    private static List<Double> sorted(List<Double> times) {
        List<Double> sorted = new ArrayList<>(times);
        Collections.sort(sorted);
        return sorted;
    }

    @Test
    void thePicturesSitWhereTheyDoInMpegTs() throws IOException {
        Path src = matroska();
        int count = service.gridFor(src.toString(), StreamRole.videoCopy()).segmentCount();
        Path init = tempDir.resolve("init.mp4");

        service.startVideoPass(src.toString(), fromZero, VideoQuality.COPY);
        service.startFmp4VideoPass(src.toString(), fromZero, "avc1", false, PassRange.whole());
        service.generateFmp4Init(src.toString(), init, "avc1");

        assertEquals(count, segments(fromZero).size());
        List<Double> ts = sorted(FfmpegTestMedia.packetTimes(jaffree,
                FfmpegTestMedia.concatenate(fromZero, "seg_video_copy_")));
        List<Double> mp4 = sorted(FfmpegTestMedia.packetTimes(jaffree, assembled(fromZero, init)));
        assertEquals(ts.size(), mp4.size(), "pictures in MPEG-TS and in fragmented MP4");
        for (int i = 0; i < ts.size(); i++) {
            assertEquals(ts.get(i), mp4.get(i), TICK, "picture " + i);
        }
    }

    @Test
    void aSegmentHoldsNoHeaderOfItsOwn() throws IOException {
        Path src = matroska();

        service.startFmp4VideoPass(src.toString(), fromZero, "avc1", false, PassRange.whole());

        for (String name : segments(fromZero)) {
            try (FileChannel file = FileChannel.open(fromZero.resolve(name))) {
                assertEquals(0, PassWorkDir.headerLength(file), name + " must begin with its moof");
                assertTrue(file.size() > 8, name + " is empty");
            }
        }
    }

    @Test
    void aPassFromHalfwayWritesTheVerySegmentsOfThePassFromZero() throws IOException {
        Path src = matroska();
        int count = service.gridFor(src.toString(), StreamRole.videoCopy()).segmentCount();

        service.startFmp4VideoPass(src.toString(), fromZero, "avc1", false, PassRange.whole());
        service.startFmp4VideoPass(src.toString(), fromHalfway, "avc1", false, new PassRange(HALFWAY, Integer.MAX_VALUE));

        assertTrue(count > HALFWAY + 2, "expected the file to cut into more segments, got " + count);
        List<String> halfway = segments(fromHalfway);
        assertEquals(count - HALFWAY, halfway.size(), "the pass from halfway must write exactly the segments from there: " + halfway);
        for (String name : halfway) {
            assertArrayEquals(Files.readAllBytes(fromZero.resolve(name)), Files.readAllBytes(fromHalfway.resolve(name)), name);
        }
    }
}
