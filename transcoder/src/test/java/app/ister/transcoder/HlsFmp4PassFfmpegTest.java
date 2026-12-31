package app.ister.transcoder;

import app.ister.core.utils.Jaffree;
import app.ister.transcoder.HlsTranscodeService.PassRange;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.CsvSource;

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

    @ParameterizedTest
    @CsvSource({"libsvtav1, av01, av1", "libvpx-vp9, vp09, vp9"})
    void whatMpegTsCannotHoldKeepsItsTimesAndColours(String encoder, String tag, String codec) throws IOException {
        assumeTrue(FfmpegTestMedia.hasEncoder(encoder), encoder + " not in this FFmpeg");
        Path src = FfmpegTestMedia.modern(jaffree, tempDir.resolve(codec + ".mkv"), encoder);
        int count = service.gridFor(src.toString(), StreamRole.videoCopy()).segmentCount();
        assertTrue(count > HALFWAY + 1, "expected more segments, got " + count);
        Path init = tempDir.resolve("init.mp4");

        service.generateFmp4Init(src.toString(), init, tag);
        service.startFmp4VideoPass(src.toString(), fromZero, tag, false, PassRange.whole());
        service.startFmp4VideoPass(src.toString(), fromHalfway, tag, false, new PassRange(HALFWAY, Integer.MAX_VALUE));

        assertEquals(count, segments(fromZero).size());
        assertEquals(count - HALFWAY, segments(fromHalfway).size());
        for (String name : segments(fromHalfway)) {
            assertArrayEquals(Files.readAllBytes(fromZero.resolve(name)), Files.readAllBytes(fromHalfway.resolve(name)), name);
        }

        Path whole = assembled(fromZero, init);
        var video = jaffree.getFFPROBE().setShowStreams(true).setInput(whole).execute().getStreams().getFirst();
        assertEquals(codec, video.getCodecName());
        assertEquals("yuv420p10le", video.getPixFmt());
        assertEquals("smpte2084", video.getColorTransfer());
        assertEquals("bt2020", video.getColorPrimaries());
        assertEquals(480, FfmpegTestMedia.decodableFrames(jaffree, whole, null));
        List<Double> times = sorted(FfmpegTestMedia.packetTimes(jaffree, whole));
        assertEquals(480, times.size());
        for (int i = 0; i < times.size(); i++) {
            // Matroska rounds to whole milliseconds.
            assertEquals(i / 24.0 + SeekRecipe.MPEGTS_OFFSET, times.get(i), 0.0011, "picture " + i);
        }
    }

    /** The sound of a source in E-AC-3, which a browser reads out of fragmented MP4 only. */
    private static final String SOUND = "seg_audio_1_fmp4_";

    private List<Double> soundOf(Path dir, String segment, Path init) throws IOException {
        Path whole = tempDir.resolve("whole-" + segment + ".mp4");
        try (OutputStream out = Files.newOutputStream(whole)) {
            Files.copy(init, out);
            Files.copy(dir.resolve(segment), out);
        }
        assertEquals("eac3", FfmpegTestMedia.audioCodec(jaffree, whole));
        return FfmpegTestMedia.packetTimes(jaffree, whole);
    }

    @Test
    void theSoundSitsWhereItDoesInMpegTsWhereverThePassBegan() throws IOException {
        Path src = FfmpegTestMedia.withSound(jaffree, matroska(), tempDir.resolve("eac3.mkv"), "eac3", "5.1");
        int count = service.gridFor(src.toString(), StreamRole.audio(1)).segmentCount();
        Path init = tempDir.resolve("init-audio.mp4");
        service.generateFmp4AudioInit(src.toString(), init, 1);
        // With the header beside it, as when a player asked for it, a pass checks its own timing.
        Files.copy(init, fromZero.resolve(SOUND + "init.mp4"));
        Files.copy(init, fromHalfway.resolve(SOUND + "init.mp4"));

        service.startAudioPass(src.toString(), fromZero, 1, AudioQuality.COPY, "eac3");
        service.startAudioPass(src.toString(), fromZero, 1, AudioQuality.COPY_FMP4, "eac3");
        service.startAudioPass(src.toString(), fromHalfway, 1, AudioQuality.COPY_FMP4, "eac3", false,
                new PassRange(HALFWAY, Integer.MAX_VALUE));

        for (int i = 0; i < count; i++) {
            String name = String.format("%s%05d.m4s", SOUND, i);
            List<Double> ts = FfmpegTestMedia.packetTimes(jaffree, fromZero.resolve(String.format("seg_audio_1_copy_%05d.ts", i)));
            List<Double> mp4 = soundOf(fromZero, name, init);
            assertEquals(ts.size(), mp4.size(), "packets of segment " + i);
            for (int p = 0; p < ts.size(); p++) {
                assertEquals(ts.get(p), mp4.get(p), 0.001, "packet " + p + " of segment " + i);
            }
            assertEquals(i >= HALFWAY, Files.exists(fromHalfway.resolve(name)), name);
            if (i >= HALFWAY) {
                List<Double> halfway = soundOf(fromHalfway, name, init);
                assertEquals(mp4.size(), halfway.size(), "packets of segment " + i + " from halfway");
                assertEquals(mp4.getFirst(), halfway.getFirst(), 0.001, "start of segment " + i + " from halfway");
            }
        }
    }
}
