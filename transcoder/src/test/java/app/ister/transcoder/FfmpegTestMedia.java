package app.ister.transcoder;

import app.ister.core.utils.BackgroundFfmpeg;
import app.ister.core.utils.Jaffree;
import com.github.kokorin.jaffree.LogLevel;
import com.github.kokorin.jaffree.ffmpeg.UrlInput;
import com.github.kokorin.jaffree.ffmpeg.UrlOutput;
import com.github.kokorin.jaffree.ffprobe.FFprobeResult;
import org.springframework.test.util.ReflectionTestUtils;

import java.io.IOException;
import java.io.OutputStream;
import java.io.UncheckedIOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.stream.Stream;

/**
 * Shared plumbing of the tests that run the real FFmpeg (it must be on PATH, as in CI): a
 * transcode service wired to it, synthetic sources, and readers for what a pass wrote.
 */
final class FfmpegTestMedia {

    static final String FFMPEG_DIR = "/usr/bin";

    private FfmpegTestMedia() {
    }

    static boolean ffmpegInstalled() {
        return Files.exists(Path.of(FFMPEG_DIR, "ffmpeg"));
    }

    /**
     * Whether the installed FFmpeg can run passes that begin halfway. The tests of those skip on
     * an older one — unless {@code ISTER_REQUIRE_SEEK_TESTS} is set, as it is in the CI job that
     * runs on the FFmpeg the released image ships: there a skip would mean nothing was tested.
     */
    static boolean supportsSeekPasses(Jaffree jaffree) {
        boolean supported = jaffree.ffmpegMajorVersion() >= HlsTranscodeService.MIN_SEEK_FFMPEG_MAJOR;
        if (!supported && System.getenv("ISTER_REQUIRE_SEEK_TESTS") != null) {
            throw new IllegalStateException("FFmpeg " + jaffree.ffmpegMajorVersion()
                    + " cannot run the seek tests this job exists for");
        }
        return supported;
    }

    static Jaffree jaffree() {
        Jaffree jaffree = new Jaffree();
        ReflectionTestUtils.setField(jaffree, "dirOfFFmpeg", FFMPEG_DIR);
        return jaffree;
    }

    /**
     * Ends the passes that copy a stream, which run outside {@code transcodeExecutor}: like
     * those, they must not outlive a test and write into a directory JUnit is deleting.
     */
    static void stopCopyPasses(HlsTranscodeService service) throws InterruptedException {
        if (service.copyExecutor == null) return;
        service.copyExecutor.shutdown();
        if (!service.copyExecutor.awaitTermination(20, java.util.concurrent.TimeUnit.SECONDS)) {
            service.copyExecutor.shutdownNow();
        }
    }

    /** A transcode service on the real FFmpeg, with {@code tmpDir} as its tmp root. */
    static HlsTranscodeService service(Jaffree jaffree, Path tmpDir) {
        // BackgroundFfmpeg not initialised: no nice wrapper, every pass runs the real ffmpeg
        HlsTranscodeService service = new HlsTranscodeService(jaffree, new FfprobeService(jaffree), new BackgroundFfmpeg());
        ReflectionTestUtils.setField(service, "tmpDir", tmpDir.toString());
        ReflectionTestUtils.setField(service, "segmentTimeoutMs", 60000L);
        ReflectionTestUtils.setField(service, "hwaccelProperty", "none");
        ReflectionTestUtils.setField(service, "maxConcurrentFiles", 2);
        ReflectionTestUtils.setField(service, "maxConcurrentPasses", 4);
        ReflectionTestUtils.setField(service, "maxBackgroundFiles", 10);
        ReflectionTestUtils.setField(service, "maxBackgroundPasses", 4);
        ReflectionTestUtils.setField(service, "passTimeoutMultiplier", 4.0);
        ReflectionTestUtils.setField(service, "passTimeoutMinSeconds", 120L);
        ReflectionTestUtils.setField(service, "passStallTimeoutSeconds", 60L);
        ReflectionTestUtils.setField(service, "cacheRetentionHours", 2L);
        service.init();
        return service;
    }

    /**
     * h264 with a 2 s GOP and an AC-3 (MPEG-TS-native) track, video and audio of independent
     * length — mkv routinely carries an audio track that stops before the video does.
     */
    static Path source(Jaffree jaffree, Path dir, double videoSeconds, double audioSeconds, String name) {
        return source(jaffree, dir, videoSeconds, audioSeconds, name, "ac3", 0);
    }

    /**
     * @param audioCodec the audio encoder, e.g. {@code ac3} or {@code aac}
     * @param bFrames    consecutive B-frames; with any, decode order differs from display order
     */
    static Path source(Jaffree jaffree, Path dir, double videoSeconds, double audioSeconds, String name,
                       String audioCodec, int bFrames) {
        Path src = dir.resolve(name);
        jaffree.getFFMPEG()
                .addInput(UrlInput.fromUrl("testsrc2=size=640x360:rate=24:duration=" + videoSeconds)
                        .setFormat("lavfi"))
                .addInput(UrlInput.fromUrl("sine=frequency=440:duration=" + audioSeconds)
                        .setFormat("lavfi"))
                .addOutput(UrlOutput.toPath(src)
                        .addArguments("-c:v", "libx264")
                        .addArguments("-preset", "ultrafast")
                        .addArguments("-bf", String.valueOf(bFrames))
                        .addArguments("-g", "48")
                        .addArguments("-keyint_min", "48")
                        .addArguments("-c:a", audioCodec)
                        .addArguments("-b:a", "192k"))
                .setOverwriteOutput(true)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        return src;
    }

    /** Pixel format of the first video stream, e.g. {@code yuv420p} or {@code yuv420p10le}. */
    static String pixelFormat(Jaffree jaffree, Path file, String format) {
        var probe = jaffree.getFFPROBE()
                .setShowStreams(true)
                .setSelectStreams(com.github.kokorin.jaffree.StreamType.VIDEO)
                .setInput(file)
                .setLogLevel(LogLevel.ERROR);
        if (format != null) probe.setFormat(format);
        var streams = probe.execute().getStreams();
        return streams.isEmpty() ? null : streams.getFirst().getPixFmt();
    }

    /** Re-encodes the audio of {@code source} to Dolby TrueHD; the video is copied. */
    static Path trueHd(Jaffree jaffree, Path source, Path target) {
        jaffree.getFFMPEG()
                .addInput(UrlInput.fromPath(source))
                .addOutput(UrlOutput.toPath(target)
                        .addArguments("-c:v", "copy")
                        .addArguments("-c:a", "truehd")
                        .addArguments("-ac", "2")
                        // FFmpeg still calls its TrueHD encoder experimental.
                        .addArguments("-strict", "experimental"))
                .setOverwriteOutput(true)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        return target;
    }

    /** The video of {@code source} beside made-up sound of the given codec and channel layout. */
    static Path withSound(Jaffree jaffree, Path source, Path target, String codec, String layout) {
        jaffree.getFFMPEG()
                .addInput(UrlInput.fromPath(source))
                .addInput(UrlInput.fromUrl("anoisesrc=r=48000:d=20:a=0.1,aformat=channel_layouts=" + layout).setFormat("lavfi"))
                .addOutput(UrlOutput.toPath(target)
                        .addArguments("-map", "0:v")
                        .addArguments("-map", "1:a")
                        .addArguments("-c:v", "copy")
                        .addArguments("-c:a", codec)
                        .addArguments("-strict", "experimental"))
                .setOverwriteOutput(true)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        return target;
    }

    /** Re-encodes the audio of {@code source}, whose start is kept; the video is copied. */
    static Path withCodec(Jaffree jaffree, Path source, Path target, String codec) {
        jaffree.getFFMPEG()
                .addInput(UrlInput.fromPath(source))
                .addOutput(UrlOutput.toPath(target).addArguments("-c:v", "copy").addArguments("-c:a", codec))
                .setOverwriteOutput(true)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        return target;
    }

    /** Number of channels of the first audio stream. */
    static int channels(Jaffree jaffree, Path file) {
        return jaffree.getFFPROBE()
                .setShowStreams(true)
                .setSelectStreams(com.github.kokorin.jaffree.StreamType.AUDIO)
                .setInput(file)
                .setLogLevel(LogLevel.ERROR)
                .execute()
                .getStreams().getFirst().getChannels();
    }

    /** Codec of the first audio stream, e.g. {@code truehd}. */
    static String audioCodec(Jaffree jaffree, Path file) {
        var streams = jaffree.getFFPROBE()
                .setShowStreams(true)
                .setSelectStreams(com.github.kokorin.jaffree.StreamType.AUDIO)
                .setInput(file)
                .setLogLevel(LogLevel.ERROR)
                .execute()
                .getStreams();
        return streams.isEmpty() ? null : streams.getFirst().getCodecName();
    }

    /**
     * 20 s of HDR10-coloured video in AV1 or VP9 with ten bits per sample and 2 s GOPs, beside
     * AC-3. VP9 looks ahead, by which it holds pictures that are never shown.
     */
    static Path modern(Jaffree jaffree, Path target, String encoder) {
        UrlOutput output = UrlOutput.toPath(target)
                .addArguments("-c:v", encoder)
                .addArguments("-pix_fmt", "yuv420p10le")
                .addArguments("-g", "48")
                .addArguments("-c:a", "ac3");
        if (encoder.equals("libvpx-vp9")) {
            output.addArguments("-b:v", "500k").addArguments("-cpu-used", "8").addArguments("-deadline", "realtime")
                    .addArguments("-lag-in-frames", "25").addArguments("-auto-alt-ref", "1");
        } else {
            output.addArguments("-preset", "12");
        }
        jaffree.getFFMPEG()
                .addInput(UrlInput.fromUrl("testsrc2=size=640x360:rate=24:duration=20,"
                        + "setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc").setFormat("lavfi"))
                .addInput(UrlInput.fromUrl("sine=frequency=440:duration=20").setFormat("lavfi"))
                .addOutput(output)
                .setOverwriteOutput(true)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        return target;
    }

    static boolean hasEncoder(String name) throws IOException {
        Process process = new ProcessBuilder(Path.of(FFMPEG_DIR, "ffmpeg").toString(), "-hide_banner", "-encoders")
                .redirectError(ProcessBuilder.Redirect.DISCARD).start();
        try (var out = process.getInputStream()) {
            return new String(out.readAllBytes(), java.nio.charset.StandardCharsets.UTF_8).contains(" " + name + " ");
        }
    }

    /** Re-encodes the video of {@code source} with ten bits per sample; the audio is copied. */
    static Path tenBit(Jaffree jaffree, Path source, Path target) {
        jaffree.getFFMPEG()
                .addInput(UrlInput.fromPath(source))
                .addOutput(UrlOutput.toPath(target)
                        .addArguments("-c:v", "libx264")
                        .addArguments("-preset", "ultrafast")
                        .addArguments("-pix_fmt", "yuv420p10le")
                        .addArguments("-g", "48")
                        .addArguments("-c:a", "copy"))
                .setOverwriteOutput(true)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        return target;
    }

    /** Remuxes {@code source} with its audio delayed, or into another container, without re-encoding. */
    static Path remux(Jaffree jaffree, Path source, Path target, double audioDelaySeconds) {
        var ffmpeg = jaffree.getFFMPEG().addInput(UrlInput.fromPath(source));
        UrlOutput output = UrlOutput.toPath(target).addArguments("-c", "copy");
        if (audioDelaySeconds > 0) {
            ffmpeg.addInput(UrlInput.fromPath(source).addArguments("-itsoffset", String.valueOf(audioDelaySeconds)));
            output.addArguments("-map", "0:v").addArguments("-map", "1:a");
        }
        ffmpeg.addOutput(output).setOverwriteOutput(true).setLogLevel(LogLevel.ERROR).execute();
        return target;
    }

    /** Presentation timestamps (seconds, exact) of every packet in a file, in file order. */
    static List<Double> packetTimes(Jaffree jaffree, Path file) {
        FFprobeResult result = jaffree.getFFPROBE()
                .setShowEntries("packet=pts,pts_time:stream=index,time_base")
                .setInput(file)
                .setLogLevel(LogLevel.ERROR)
                .execute();
        FfprobeService.TimeBase timeBase = result.getStreams().isEmpty() ? null
                : FfprobeService.parseTimeBase(result.getStreams().getFirst().getTimeBase());
        List<Double> times = new ArrayList<>();
        for (var packet : result.getPackets()) {
            times.add(FfprobeService.exactSeconds(packet.getPts(), packet.getPtsTime(), timeBase));
        }
        return times;
    }

    /** Names of the segments with {@code prefix} in {@code dir}, in index order. */
    static List<String> segments(Path dir, String prefix) throws IOException {
        try (Stream<Path> files = Files.list(dir)) {
            return files.map(p -> p.getFileName().toString())
                    .filter(name -> name.startsWith(prefix) && name.endsWith(".ts"))
                    .sorted()
                    .toList();
        }
    }

    /** All segments with {@code prefix} glued together the way a player reads them. */
    static Path concatenate(Path dir, String prefix) throws IOException {
        // The name must not match the prefix filter, or it would append itself forever.
        Path all = dir.resolve("concat_" + prefix + "result");
        try (OutputStream out = Files.newOutputStream(all)) {
            for (String name : segments(dir, prefix)) {
                Files.copy(dir.resolve(name), out);
            }
        } catch (UncheckedIOException e) {
            throw e.getCause();
        }
        return all;
    }

    /** Number of frames FFmpeg can decode from a file. */
    static long decodableFrames(Jaffree jaffree, Path file, String format) {
        var probe = jaffree.getFFPROBE()
                .setCountFrames(true)
                .setShowEntries("stream=nb_read_frames")
                .setInput(file)
                .setLogLevel(LogLevel.ERROR);
        if (format != null) probe.setFormat(format);
        var streams = probe.execute().getStreams();
        return streams.isEmpty() || streams.getFirst().getNbReadFrames() == null ? 0 : streams.getFirst().getNbReadFrames();
    }
}
