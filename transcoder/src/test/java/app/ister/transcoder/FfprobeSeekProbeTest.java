package app.ister.transcoder;

import app.ister.core.utils.Jaffree;
import com.github.kokorin.jaffree.LogLevel;
import com.github.kokorin.jaffree.ffmpeg.UrlInput;
import com.github.kokorin.jaffree.ffmpeg.UrlOutput;
import com.github.kokorin.jaffree.ffprobe.FFprobeResult;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.springframework.test.util.ReflectionTestUtils;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.attribute.PosixFilePermissions;
import java.time.Duration;
import java.util.Map;

import static org.awaitility.Awaitility.await;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTimeoutPreemptively;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

/**
 * The probes that seek into a file: what they answer on a real file with several audio streams,
 * and that one that does not come back is stopped.
 */
class FfprobeSeekProbeTest {

    @TempDir
    Path tempDir;

    /** Video of 20 s, a first audio stream that runs as long and a second one that stops at 12 s. */
    private Path twoAudioStreams(Jaffree jaffree) {
        Path source = tempDir.resolve("two-audio.mkv");
        jaffree.getFFMPEG()
                .addInput(UrlInput.fromUrl("testsrc2=s=320x180:r=25").setFormat("lavfi").setDuration(20_000))
                .addInput(UrlInput.fromUrl("sine=f=440").setFormat("lavfi").setDuration(20_000))
                .addInput(UrlInput.fromUrl("sine=f=880").setFormat("lavfi").setDuration(12_000))
                .addOutput(UrlOutput.toPath(source)
                        .addArguments("-map", "0").addArguments("-map", "1").addArguments("-map", "2")
                        .addArguments("-c:v", "libx264").addArguments("-preset", "ultrafast")
                        .addArguments("-g", "50")
                        .addArguments("-c:a", "ac3"))
                .setOverwriteOutput(true)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        return source;
    }

    @Test
    void measuresTheEndOfEveryStreamInOneProbe() {
        assumeTrue(FfmpegTestMedia.ffmpegInstalled());
        Jaffree jaffree = FfmpegTestMedia.jaffree();
        Path source = twoAudioStreams(jaffree);
        FfprobeService service = new FfprobeService(jaffree);

        // Asked for the way the playlist code does: the last 30 seconds of the file.
        Map<Integer, Double> ends = service.getStreamEnds(source.toString(), 20.0);

        assertEquals(20.0, ends.get(0), 0.05);
        assertEquals(20.0, ends.get(1), 0.05);
        assertEquals(12.0, ends.get(2), 0.05);
    }

    /** The seek lands on the keyframe before the window, here ten seconds before it. */
    @Test
    void measuresTheRealEndAlsoWhenTheKeyframesAreFarApart() {
        assumeTrue(FfmpegTestMedia.ffmpegInstalled());
        Jaffree jaffree = FfmpegTestMedia.jaffree();
        Path source = tempDir.resolve("far-apart.mkv");
        jaffree.getFFMPEG()
                .addInput(UrlInput.fromUrl("testsrc2=s=320x180:r=25").setFormat("lavfi").setDuration(60_000))
                .addInput(UrlInput.fromUrl("sine=f=440").setFormat("lavfi").setDuration(60_000))
                .addOutput(UrlOutput.toPath(source)
                        .addArguments("-c:v", "libx264").addArguments("-preset", "ultrafast")
                        .addArguments("-g", "500").addArguments("-sc_threshold", "0")
                        .addArguments("-c:a", "ac3"))
                .setOverwriteOutput(true)
                .setLogLevel(LogLevel.ERROR)
                .execute();

        Map<Integer, Double> ends = new FfprobeService(jaffree).getStreamEnds(source.toString(), 60.0);

        assertEquals(60.0, ends.get(1), 0.05);
    }

    @Test
    void aStreamThatEndedBeforeTheWindowIsSimplyAbsent() {
        assumeTrue(FfmpegTestMedia.ffmpegInstalled());
        Jaffree jaffree = FfmpegTestMedia.jaffree();
        Path source = twoAudioStreams(jaffree);
        FfprobeService service = new FfprobeService(jaffree);

        // A container duration that puts the window at 15 s: the second audio stream stopped at 12.
        Map<Integer, Double> ends = service.getStreamEnds(source.toString(), 45.0);

        assertEquals(20.0, ends.get(1), 0.05);
        assertTrue(!ends.containsKey(2), () -> "stream 2 ended at 12 s, got " + ends);
    }

    @Test
    void findsHalfwayTheSamePacketAsAReadFromTheStart() {
        assumeTrue(FfmpegTestMedia.ffmpegInstalled());
        Jaffree jaffree = FfmpegTestMedia.jaffree();
        Path source = twoAudioStreams(jaffree);
        FfprobeService service = new FfprobeService(jaffree);

        for (int stream : new int[]{1, 2}) {
            for (double position : new double[]{3.0, 7.013, 11.5}) {
                assertEquals(firstPacketByReadingEverything(jaffree, source, stream, position),
                        service.firstPacketAtOrAfter(source.toString(), stream, position), 1e-6,
                        "stream " + stream + " at " + position);
            }
        }
        // Past the end of the short stream there is no packet left.
        assertTrue(Double.isNaN(service.firstPacketAtOrAfter(source.toString(), 2, 15.0)));
    }

    /** The reference: every packet of the stream from the first byte on, no seek involved. */
    private static double firstPacketByReadingEverything(Jaffree jaffree, Path source, int stream, double atOrAfter) {
        FFprobeResult result = jaffree.getFFPROBE()
                .setShowEntries("packet=pts,pts_time:stream=index,time_base")
                .setSelectStreams(String.valueOf(stream))
                .setInput(source.toString())
                .setLogLevel(LogLevel.ERROR)
                .execute();
        FfprobeService.TimeBase timeBase = FfprobeService.parseTimeBase(result.getStreams().getFirst().getTimeBase());
        return result.getPackets().stream()
                .mapToDouble(p -> FfprobeService.exactSeconds(p.getPts(), p.getPtsTime(), timeBase))
                .filter(pts -> pts >= atOrAfter - 1e-7)
                .min().orElse(Double.NaN);
    }

    @Test
    void aProbeThatDoesNotComeBackIsStopped() throws IOException {
        Path sleep = Path.of("/usr/bin/sleep");
        assumeTrue(Files.isExecutable(sleep) && Files.isExecutable(Path.of("/bin/sh")));
        // An "ffprobe" that hangs the way a full read of a 70 GB file does.
        Path pidFile = tempDir.resolve("pid");
        Path fake = tempDir.resolve("ffprobe");
        Files.writeString(fake, "#!/bin/sh\necho $$ > '" + pidFile + "'\nexec " + sleep + " 120\n");
        Files.setPosixFilePermissions(fake, PosixFilePermissions.fromString("rwx------"));
        Jaffree jaffree = new Jaffree();
        ReflectionTestUtils.setField(jaffree, "dirOfFFmpeg", tempDir.toString());
        FfprobeService service = new FfprobeService(jaffree);
        ReflectionTestUtils.setField(service, "seekProbeTimeoutMs", 500L);

        // The end of a stream is an optimisation: without it the playlist is just not trimmed.
        assertEquals(Map.of(), assertTimeoutPreemptively(Duration.ofSeconds(20),
                () -> service.getStreamEnds("/media/film.mkv", 7200.0)));
        long firstPid = awaitPid(pidFile);
        await().atMost(Duration.ofSeconds(10)).until(() -> !isAlive(firstPid));

        // Where a pass begins is not: that has to fail, not guess.
        Files.delete(pidFile);
        assertTimeoutPreemptively(Duration.ofSeconds(20), () -> assertThrows(IllegalStateException.class,
                () -> service.firstPacketAtOrAfter("/media/film.mkv", 2, 3600.0)));
        long secondPid = awaitPid(pidFile);
        await().atMost(Duration.ofSeconds(10)).until(() -> !isAlive(secondPid));
    }

    private static long awaitPid(Path pidFile) {
        await().atMost(Duration.ofSeconds(10)).until(() -> Files.exists(pidFile) && !Files.readString(pidFile).isBlank());
        try {
            return Long.parseLong(Files.readString(pidFile).trim());
        } catch (IOException e) {
            throw new java.io.UncheckedIOException(e);
        }
    }

    private static boolean isAlive(long pid) {
        return ProcessHandle.of(pid).map(ProcessHandle::isAlive).orElse(false);
    }
}
