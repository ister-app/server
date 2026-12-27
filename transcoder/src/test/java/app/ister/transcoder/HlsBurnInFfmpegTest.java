package app.ister.transcoder;

import app.ister.core.utils.Jaffree;
import app.ister.transcoder.HlsTranscodeService.BurnInRequest;
import app.ister.transcoder.HlsTranscodeService.PassRange;
import app.ister.transcoder.bitmapsub.PgsStreamBuilder;
import com.github.kokorin.jaffree.LogLevel;
import com.github.kokorin.jaffree.ffmpeg.UrlInput;
import com.github.kokorin.jaffree.ffmpeg.UrlOutput;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.TimeUnit;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

/**
 * Burned-in subtitles on the real FFmpeg: the subtitle is in the picture at the right time, also
 * in a pass that begins halfway, and such a pass still writes the segments a pass from zero does.
 * <p>
 * The source is plain grey, so a picture with a subtitle in it is told from one without by its
 * brightest pixel. The first picture of segment {@code i} sits at {@code 2 i} seconds.
 * <p>
 * Not named {@code *IntegrationTest} for the reason given in {@link HlsSeekPassFfmpegTest}.
 */
class HlsBurnInFfmpegTest {

    private static final double TICK = 2.0 / 90000;
    private static final int HALFWAY = 5;
    private static final int ASS_STREAM = 2;
    private static final int PGS_STREAM = 3;

    /** Luma of the grey background is about 126; yellow text and a white rectangle are far above. */
    private static final int SUBTITLE_LUMA = 180;

    @TempDir
    Path tempDir;

    private HlsTranscodeService service;
    private Jaffree jaffree;
    private Path fromZero;
    private Path fromHalfway;
    private final UUID streamId = UUID.randomUUID();
    private final String prefix = "seg_video_" + BurnIn.label(VideoQuality.Q480P, streamId) + "_";

    @BeforeEach
    void setUp() throws IOException {
        assumeTrue(FfmpegTestMedia.ffmpegInstalled(), "ffmpeg not installed");
        jaffree = FfmpegTestMedia.jaffree();
        assumeTrue(FfmpegTestMedia.supportsSeekPasses(jaffree), "passes that begin halfway need FFmpeg 9 or newer");
        // Like the seek tests: where the released FFmpeg is tested, a skip would mean nothing was.
        if (System.getenv("ISTER_REQUIRE_SEEK_TESTS") != null && !jaffree.hasFilter("subtitles")) {
            throw new IllegalStateException("The FFmpeg of the images must have libass (the subtitles filter)");
        }
        assumeTrue(jaffree.hasFilter("subtitles"), "this FFmpeg was built without libass");
        service = FfmpegTestMedia.service(jaffree, tempDir);
        fromZero = Files.createDirectory(tempDir.resolve("from-zero"));
        // What a filter graph trips over when a path is not escaped for it.
        fromHalfway = Files.createDirectory(tempDir.resolve("from [halfway], it's: odd"));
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

    private static final String CUES_ASS = """
            [Script Info]
            ScriptType: v4.00+
            PlayResX: 640
            PlayResY: 360

            [V4+ Styles]
            Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
            Style: Default,Sans,60,&H0000FFFF,&H000000FF,&H00000000,&H00000000,1,0,0,0,100,100,0,0,1,2,0,8,10,10,10,1

            [Events]
            Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
            Dialogue: 0,0:00:09.00,0:00:13.00,Default,,0,0,0,,HELLO HELLO
            Dialogue: 0,0:00:16.50,0:00:19.90,Default,,0,0,0,,AGAIN AGAIN
            """;

    private static final String CUES_SRT = """
            1
            00:00:09,000 --> 00:00:13,000
            <font color="#ffff00">HELLO HELLO</font>

            2
            00:00:16,500 --> 00:00:19,900
            <font color="#ffff00">AGAIN AGAIN</font>
            """;

    /**
     * 20 s of grey with 2 s GOPs, a tone, an ASS subtitle (stream 2) and a PGS subtitle
     * (stream 3). Both show something from 9 to 13 s and from 16.5 s on.
     */
    private Path source() throws IOException {
        Path ass = Files.writeString(tempDir.resolve("cues.ass"), CUES_ASS);
        byte[] pgs = new PgsStreamBuilder(640, 360)
                .clear(0) // so the stream starts at zero, like the film
                .show(9000, 100, 250, 300, 60, 235, 128, 128, 255)
                .clear(13000)
                .show(16500, 100, 40, 300, 60, 235, 128, 128, 255)
                .clear(19900)
                .build();
        Path sup = Files.write(tempDir.resolve("cues.sup"), pgs);
        Path src = tempDir.resolve("src.mkv");
        jaffree.getFFMPEG()
                .addInput(UrlInput.fromUrl("color=c=gray:size=640x360:rate=24:duration=20").setFormat("lavfi"))
                .addInput(UrlInput.fromUrl("sine=frequency=440:duration=20").setFormat("lavfi"))
                .addInput(UrlInput.fromPath(ass))
                .addInput(UrlInput.fromPath(sup))
                .addOutput(UrlOutput.toPath(src)
                        .addArguments("-map", "0").addArguments("-map", "1")
                        .addArguments("-map", "2").addArguments("-map", "3")
                        .addArguments("-c:v", "libx264")
                        .addArguments("-preset", "ultrafast")
                        .addArguments("-g", "48")
                        .addArguments("-keyint_min", "48")
                        .addArguments("-c:a", "ac3")
                        .addArguments("-c:s:0", "ass")
                        .addArguments("-c:s:1", "copy"))
                .setOverwriteOutput(true)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        return src;
    }

    private static PassRange from(int start) {
        return new PassRange(start, Integer.MAX_VALUE);
    }

    private BurnInRequest text(String externalSrt) {
        return new BurnInRequest(new BurnIn.Source(streamId, false, ASS_STREAM, 640), externalSrt);
    }

    private BurnInRequest bitmap() {
        return new BurnInRequest(new BurnIn.Source(streamId, true, PGS_STREAM, 640), null);
    }

    /** Whether the first picture of a segment has something bright in it. */
    private boolean subtitleIn(Path dir, int segment) throws IOException {
        Path file = dir.resolve(String.format("%s%05d.ts", prefix, segment));
        Process process = new ProcessBuilder(Path.of(FfmpegTestMedia.FFMPEG_DIR, "ffmpeg").toString(),
                "-v", "error", "-i", file.toString(), "-frames:v", "1",
                "-vf", "signalstats,metadata=print:key=lavfi.signalstats.YMAX:file=-", "-f", "null", "-")
                .redirectErrorStream(true)
                .start();
        String output;
        try (var reader = process.inputReader()) {
            output = String.join("\n", reader.lines().toList());
        }
        Matcher matcher = Pattern.compile("YMAX=(\\d+)").matcher(output);
        assertTrue(matcher.find(), "no brightness measured for " + file + ": " + output);
        return Integer.parseInt(matcher.group(1)) > SUBTITLE_LUMA;
    }

    private void assertSameTimesFrom(int start, int segmentCount) throws IOException {
        List<String> halfway = FfmpegTestMedia.segments(fromHalfway, prefix);
        assertEquals(segmentCount - start, halfway.size(),
                "the pass from segment " + start + " must write exactly the segments from there: " + halfway);
        for (int i = start; i < segmentCount; i++) {
            String name = String.format("%s%05d.ts", prefix, i);
            List<Double> expected = FfmpegTestMedia.packetTimes(jaffree, fromZero.resolve(name));
            List<Double> actual = FfmpegTestMedia.packetTimes(jaffree, fromHalfway.resolve(name));
            assertEquals(expected.size(), actual.size(), "packet count of " + name);
            for (int p = 0; p < expected.size(); p++) {
                assertEquals(expected.get(p), actual.get(p), TICK, "packet " + p + " of " + name);
            }
        }
    }

    @Test
    void embeddedTextIsInThePictureWhenItsCueIs() throws IOException {
        Path src = source();
        int count = service.gridFor(src.toString(), StreamRole.videoEncode()).segmentCount();
        assertEquals(10, count);

        service.startBurnInVideoPass(src.toString(), fromZero, VideoQuality.Q480P, text(null), false, PassRange.whole());

        assertEquals(count, FfmpegTestMedia.segments(fromZero, prefix).size());
        assertFalse(subtitleIn(fromZero, 0));
        assertFalse(subtitleIn(fromZero, 4));
        assertTrue(subtitleIn(fromZero, 5), "10 s lies in the cue from 9 to 13 s");
        assertTrue(subtitleIn(fromZero, 6));
        assertFalse(subtitleIn(fromZero, 7));
        assertTrue(subtitleIn(fromZero, 9), "18 s lies in the cue from 16.5 s on");
    }

    @Test
    void embeddedTextFromHalfwayMatchesThePassFromZero() throws IOException {
        Path src = source();
        int count = service.gridFor(src.toString(), StreamRole.videoEncode()).segmentCount();

        service.startBurnInVideoPass(src.toString(), fromZero, VideoQuality.Q480P, text(null), false, PassRange.whole());
        service.startBurnInVideoPass(src.toString(), fromHalfway, VideoQuality.Q480P, text(null), false, from(HALFWAY));

        assertSameTimesFrom(HALFWAY, count);
        // The cue the pass begins in the middle of is there from its first picture on.
        assertTrue(subtitleIn(fromHalfway, 5));
        assertTrue(subtitleIn(fromHalfway, 6));
        assertFalse(subtitleIn(fromHalfway, 7));
        assertTrue(subtitleIn(fromHalfway, 9));
    }

    @Test
    void externalSrtIsBurnedInFromACopyInTheCacheDir() throws IOException {
        Path src = source();
        Path srt = Files.writeString(
                Files.createDirectory(tempDir.resolve("Show (2018), it's [here]")).resolve("s01e01.nl.srt"), CUES_SRT);

        service.startBurnInVideoPass(src.toString(), fromHalfway, VideoQuality.Q480P, text(srt.toString()), false,
                from(HALFWAY));

        assertTrue(Files.exists(fromHalfway.resolve("burn_" + streamId + ".srt")));
        assertTrue(subtitleIn(fromHalfway, 5));
        assertFalse(subtitleIn(fromHalfway, 7));
        assertTrue(subtitleIn(fromHalfway, 9));
    }

    @Test
    void bitmapSubtitleIsInThePictureWhenItsCueIs() throws IOException {
        Path src = source();
        int count = service.gridFor(src.toString(), StreamRole.videoEncode()).segmentCount();

        service.startBurnInVideoPass(src.toString(), fromZero, VideoQuality.Q480P, bitmap(), false, PassRange.whole());

        assertEquals(count, FfmpegTestMedia.segments(fromZero, prefix).size());
        assertFalse(subtitleIn(fromZero, 4));
        assertTrue(subtitleIn(fromZero, 5));
        assertTrue(subtitleIn(fromZero, 6));
        assertFalse(subtitleIn(fromZero, 7));
        assertTrue(subtitleIn(fromZero, 9));
    }

    @Test
    void bitmapSubtitleFromHalfwayMatchesThePassFromZero() throws IOException {
        Path src = source();
        int count = service.gridFor(src.toString(), StreamRole.videoEncode()).segmentCount();

        service.startBurnInVideoPass(src.toString(), fromZero, VideoQuality.Q480P, bitmap(), false, PassRange.whole());
        service.startBurnInVideoPass(src.toString(), fromHalfway, VideoQuality.Q480P, bitmap(), false, from(HALFWAY));

        assertSameTimesFrom(HALFWAY, count);
        // The picture that was already on screen where the pass begins is not known to it (the
        // same as in any player after a seek); every picture that begins after that is there.
        assertFalse(subtitleIn(fromHalfway, 7));
        assertTrue(subtitleIn(fromHalfway, 9));
    }
}
