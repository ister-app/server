package app.ister.transcoder;

import app.ister.core.utils.Jaffree;
import app.ister.transcoder.HlsTranscodeService.PassRange;
import com.github.kokorin.jaffree.LogLevel;
import com.github.kokorin.jaffree.ffmpeg.UrlInput;
import com.github.kokorin.jaffree.ffmpeg.UrlOutput;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.concurrent.TimeUnit;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

/** The colours of an HDR file in the re-encoded variants, on the real FFmpeg. */
class ToneMapFfmpegTest {

    private static final Pattern SATURATION = Pattern.compile("SATAVG=([0-9.]+)");

    @TempDir
    Path tempDir;

    private HlsTranscodeService service;
    private Jaffree jaffree;

    @BeforeEach
    void setUp() {
        assumeTrue(FfmpegTestMedia.ffmpegInstalled(), "ffmpeg not installed");
        jaffree = FfmpegTestMedia.jaffree();
        for (String filter : ToneMap.NEEDED_FILTERS) {
            assumeTrue(jaffree.hasFilter(filter), "this FFmpeg has no " + filter);
        }
        service = FfmpegTestMedia.service(jaffree, tempDir);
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

    /** Four seconds of about the red of 100 nits, by the numbers HDR10 keeps it as: a dull brown to who reads it as BT.709. */
    private Path hdr() {
        Path file = tempDir.resolve("hdr.mkv");
        jaffree.getFFMPEG()
                .addInput(UrlInput.fromUrl("color=c=0x734A2B:size=640x360:rate=24:duration=4").setFormat("lavfi"))
                .addOutput(UrlOutput.toPath(file)
                        .addArguments("-vf", "scale=out_color_matrix=bt2020:out_range=tv,format=yuv420p10le,"
                                + "setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc:range=tv")
                        .addArguments("-c:v", "libx264").addArguments("-preset", "ultrafast")
                        .addArguments("-g", "48").addArguments("-keyint_min", "48"))
                .setOverwriteOutput(true).setLogLevel(LogLevel.ERROR).execute();
        return file;
    }

    @Test
    void hdrIsFoundWhereOnlyThePictureSaysIt() {
        Path file = tempDir.resolve("picture.mkv");
        jaffree.getFFMPEG()
                .addInput(UrlInput.fromUrl("color=c=red:size=320x180:rate=24:duration=1").setFormat("lavfi"))
                .addOutput(UrlOutput.toPath(file).addArguments("-pix_fmt", "yuv420p10le")
                        .addArguments("-c:v", "libx265").addArguments("-x265-params",
                                "log-level=error:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc")
                        .addArguments("-colorspace", "bt2020nc"))
                .setOverwriteOutput(true).setLogLevel(LogLevel.ERROR).execute();

        assertEquals("smpte2084", new FfprobeService(jaffree).getColorTransfer(file.toString()));
    }

    /** The mean saturation of the first picture of {@code video}. */
    private static double saturation(Path video) throws IOException, InterruptedException {
        Process process = new ProcessBuilder(FfmpegTestMedia.FFMPEG_DIR + "/ffmpeg", "-v", "error", "-i", video.toString(),
                "-frames:v", "1", "-vf", "signalstats,metadata=print:file=-", "-f", "null", "-")
                .redirectErrorStream(true).start();
        String told = new String(process.getInputStream().readAllBytes(), StandardCharsets.UTF_8);
        process.waitFor();
        Matcher matcher = SATURATION.matcher(told);
        assertTrue(matcher.find(), told);
        return Double.parseDouble(matcher.group(1));
    }

    @Test
    void hdrKeepsItsColoursWhenItIsReEncoded() throws Exception {
        Path source = hdr();
        assertEquals("smpte2084", new FfprobeService(jaffree).getColorTransfer(source.toString()));
        Path cacheDir = tempDir.resolve("cache");

        service.startVideoPass(source.toString(), cacheDir, VideoQuality.Q480P, false, PassRange.whole());

        Path segment = cacheDir.resolve("seg_video_480p_00000.ts");
        assertTrue(Files.exists(segment));
        double shown = saturation(segment);
        double untouched = saturation(source) / 4; // the source counts in 10 bits
        assertTrue(shown > untouched * 1.3, "saturation " + shown + ", without tone mapping " + untouched);
    }

    @Test
    void onlyHdrIsToneMapped() {
        assertNull(ToneMap.filterFor(null));
        assertNull(ToneMap.filterFor(""));
        assertNull(ToneMap.filterFor("bt709"));
        assertTrue(ToneMap.filterFor("arib-std-b67").contains("tin=arib-std-b67"));
    }

    @Test
    void everyBackendEndsInWhatItsEncoderTakes() {
        assertTrue(HardwareAccel.NONE.toneMappedScaleFilter("1280:720", "MAP").matches("scale=1280:720,MAP,format=yuv420p"));
        assertTrue(HardwareAccel.VAAPI.toneMappedScaleFilter("1280:720", "MAP").endsWith("MAP,format=nv12,hwupload"));
        String cuda = HardwareAccel.NVDEC.toneMappedScaleFilter("1280:720", "MAP");
        assertTrue(cuda.startsWith("scale_cuda=1280:720:format=p010le,hwdownload") && cuda.endsWith("MAP,format=nv12"), cuda);
        assertEquals("scale=1280:720,MAP,format=nv12", HardwareAccel.NVDEC.toneMappedSoftwareScaleFilter("1280:720", "MAP"));
    }
}
