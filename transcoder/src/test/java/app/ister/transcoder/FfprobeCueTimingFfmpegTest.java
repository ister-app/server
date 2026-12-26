package app.ister.transcoder;

import app.ister.core.utils.Jaffree;
import com.github.kokorin.jaffree.LogLevel;
import com.github.kokorin.jaffree.ffmpeg.UrlInput;
import com.github.kokorin.jaffree.ffmpeg.UrlOutput;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.springframework.test.util.ReflectionTestUtils;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

/**
 * The grid a Matroska file's own index gives, against the one a scan of every video packet
 * gives: on the real ffprobe and mkvextract, because what is tested is that they agree.
 */
class FfprobeCueTimingFfmpegTest {

    private static final String MKVEXTRACT = "/usr/bin/mkvextract";

    @TempDir
    Path tempDir;

    private Jaffree jaffree;
    private FfprobeService service;

    @BeforeEach
    void setUp() {
        assumeTrue(FfmpegTestMedia.ffmpegInstalled(), "ffmpeg not installed");
        assumeTrue(Files.isExecutable(Path.of(MKVEXTRACT)), "mkvextract not installed");
        jaffree = FfmpegTestMedia.jaffree();
        service = new FfprobeService(jaffree);
    }

    /** Video of {@code seconds} with a keyframe every {@code gop} frames at 25 fps; the audio comes first when asked. */
    private Path film(String name, int seconds, int gop, boolean audioFirst) {
        Path source = tempDir.resolve(name);
        jaffree.getFFMPEG()
                .addInput(UrlInput.fromUrl("testsrc2=s=320x180:r=25").setFormat("lavfi").setDuration(seconds * 1000L))
                .addInput(UrlInput.fromUrl("sine=f=440").setFormat("lavfi").setDuration(seconds * 1000L))
                .addOutput(UrlOutput.toPath(source)
                        .addArguments("-map", audioFirst ? "1" : "0").addArguments("-map", audioFirst ? "0" : "1")
                        .addArguments("-c:v", "libx264").addArguments("-preset", "ultrafast")
                        .addArguments("-bf", "2")
                        .addArguments("-g", String.valueOf(gop)).addArguments("-keyint_min", String.valueOf(gop))
                        .addArguments("-sc_threshold", "0")
                        .addArguments("-c:a", "ac3"))
                .setOverwriteOutput(true)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        return source;
    }

    @Test
    void theCuesGiveTheGridOfTheScan() {
        String film = film("film.mkv", 60, 25, false).toString();

        FfprobeService.VideoTiming fromCues = service.cueVideoTiming(film);

        assertNotNull(fromCues, "a file FFmpeg wrote has a cue for every keyframe");
        assertEquals(service.scanVideoTiming(film), fromCues);
        assertEquals(fromCues, service.getVideoTiming(film));
        assertTrue(fromCues.cutCandidates().size() >= 29, "a cut every two seconds: " + fromCues.cutCandidates());
    }

    @Test
    void theVideoNeedNotBeTheFirstTrack() {
        String film = film("audio-first.mkv", 30, 25, true).toString();

        assertEquals(service.scanVideoTiming(film), service.cueVideoTiming(film));
    }

    @Test
    void cuesThatAreFarApartMeanTheScan() {
        // A keyframe every 20 s: cut on those, a viewer who seeks waits for 20 s of video.
        String film = film("long-gop.mkv", 60, 500, false).toString();

        assertNull(service.cueVideoTiming(film));
        assertEquals(service.scanVideoTiming(film), service.getVideoTiming(film));
    }

    @Test
    void aFileThatIsNotMatroskaIsScanned() {
        String film = film("film.mp4", 10, 25, false).toString();

        assertFalse(MatroskaCues.isLocalMatroska(film));
        assertNull(service.cueVideoTiming(film));
        assertFalse(MatroskaCues.isLocalMatroska("https://node/mediaFile/1/download?token=x"));
        assertFalse(MatroskaCues.isLocalMatroska(tempDir.resolve("gone.mkv").toString()));
    }

    @Test
    void withoutMkvextractEveryFileIsScanned() {
        String film = film("film.mkv", 10, 25, false).toString();
        ReflectionTestUtils.setField(service, "mkvextractPath", tempDir.resolve("no-mkvextract").toString());

        assertNull(service.cueVideoTiming(film));
        assertEquals(service.scanVideoTiming(film), service.getVideoTiming(film));
        ReflectionTestUtils.setField(service, "mkvextractPath", "");
        assertNull(service.cueVideoTiming(film));
    }

    @Test
    void readsTheCueTimesMkvextractWrites() {
        long[] cues = MatroskaCues.parse(List.of(
                "timestamp=00:00:00.000000000 duration=- cluster_position=7560 relative_position=-",
                "timestamp=00:20:08.600000000 duration=- cluster_position=726912229 relative_position=-",
                "timestamp=00:00:00.480000000 duration=- cluster_position=68109 relative_position=-",
                "timestamp=00:00:00.480000000 duration=- cluster_position=68109 relative_position=3",
                "timestamp=01:00:00.041708333 duration=- cluster_position=1 relative_position=-",
                "something else"));

        assertArrayEquals(new long[]{0, 480_000, 1_208_600_000L, 3_600_041_708L}, cues);
        assertEquals(1_208_120_000L, MatroskaCues.longestGap(new long[]{0, 480_000, 1_208_600_000L}));
        assertEquals(0, MatroskaCues.longestGap(new long[]{5}));
    }
}
