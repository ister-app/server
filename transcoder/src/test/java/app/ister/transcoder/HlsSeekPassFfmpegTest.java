package app.ister.transcoder;

import app.ister.core.utils.Jaffree;
import app.ister.transcoder.HlsTranscodeService.PassRange;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.springframework.test.util.ReflectionTestUtils;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.concurrent.TimeUnit;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

/**
 * Runs the real FFmpeg and holds a pass that starts halfway a file against one that started at
 * the beginning: for the segments both wrote, every packet must carry the same timestamp.
 * <p>
 * That equality is the whole basis of range passes. A viewer who resumes at minute sixty gets a
 * pass that begins there, and later plays on into segments some other pass produced; if the two
 * disagree by even one audio frame, that seam is audible — and with a per-segment encoder it
 * used to be audible at <i>every</i> segment.
 * <p>
 * Not named {@code *IntegrationTest}: on an FFmpeg older than 9 these tests skip, and
 * {@code ci/check-integration-tests.sh} fails a build in which such a class did not run. The CI
 * job {@code transcoder-ffmpeg} runs them on the FFmpeg the images ship and does not let them skip.
 */
class HlsSeekPassFfmpegTest {

    /** Timestamps come through MPEG-TS's 90 kHz clock; two passes may round a tick apart. */
    private static final double TICK = 2.0 / 90000;

    /**
     * Matroska stores timestamps in whole milliseconds, while FFmpeg times a copied audio stream
     * by adding up frame durations from the first packet it read. A pass that starts halfway
     * takes its first timestamp from the container, so it can sit up to half a millisecond
     * off the running count of a pass from zero — a fiftieth of one audio frame.
     */
    private static final double MATROSKA_ROUNDING = 0.001;

    private static final int HALFWAY = 5;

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

    private static PassRange from(int start) {
        return new PassRange(start, Integer.MAX_VALUE);
    }

    private void assertSameSegmentsFrom(int start, String prefix, int segmentCount) throws IOException {
        assertSameSegmentsFrom(start, prefix, segmentCount, TICK);
    }

    private void assertSameSegmentsFrom(int start, String prefix, int segmentCount, double tolerance) throws IOException {
        List<String> halfway = FfmpegTestMedia.segments(fromHalfway, prefix);
        assertEquals(segmentCount - start, halfway.size(),
                "the pass from segment " + start + " must write exactly the segments from there: " + halfway);
        for (int i = start; i < segmentCount; i++) {
            String name = String.format("%s%05d.ts", prefix, i);
            assertTrue(halfway.contains(name), name + " missing from the pass that started halfway");
            List<Double> expected = FfmpegTestMedia.packetTimes(jaffree, fromZero.resolve(name));
            List<Double> actual = FfmpegTestMedia.packetTimes(jaffree, fromHalfway.resolve(name));
            assertEquals(expected.size(), actual.size(), "packet count of " + name);
            for (int p = 0; p < expected.size(); p++) {
                assertEquals(expected.get(p), actual.get(p), tolerance, "packet " + p + " of " + name);
            }
        }
    }

    @Test
    void reEncodedVideoFromHalfwayMatchesThePassFromZero() throws IOException {
        Path src = matroska();
        int count = service.gridFor(src.toString(), StreamRole.videoEncode()).segmentCount();

        service.startVideoPass(src.toString(), fromZero, VideoQuality.Q480P);
        service.startVideoPass(src.toString(), fromHalfway, VideoQuality.Q480P, false, from(HALFWAY));

        assertTrue(count > HALFWAY + 2, "expected the file to cut into more segments, got " + count);
        assertEquals(count, FfmpegTestMedia.segments(fromZero, "seg_video_480p_").size());
        assertSameSegmentsFrom(HALFWAY, "seg_video_480p_", count);
    }

    @Test
    void copiedVideoFromHalfwayMatchesThePassFromZero() throws IOException {
        Path src = matroska();
        int count = service.gridFor(src.toString(), StreamRole.videoCopy()).segmentCount();

        service.startVideoPass(src.toString(), fromZero, VideoQuality.COPY);
        service.startVideoPass(src.toString(), fromHalfway, VideoQuality.COPY, false, from(HALFWAY));

        assertEquals(count, FfmpegTestMedia.segments(fromZero, "seg_video_copy_").size());
        assertSameSegmentsFrom(HALFWAY, "seg_video_copy_", count);
    }

    @Test
    void reEncodedAudioFromHalfwayMatchesThePassFromZero() throws IOException {
        Path src = matroska();
        int count = service.gridFor(src.toString(), StreamRole.audio(1)).segmentCount();

        service.startAudioPass(src.toString(), fromZero, 1, AudioQuality.Q192K, "ac3");
        service.startAudioPass(src.toString(), fromHalfway, 1, AudioQuality.Q192K, "ac3", false, from(HALFWAY));

        assertEquals(count, FfmpegTestMedia.segments(fromZero, "seg_audio_1_192k_").size());
        // Exactly the segments from HALFWAY: the warm-up frames in front must not surface as a segment.
        assertSameSegmentsFrom(HALFWAY, "seg_audio_1_192k_", count);
    }

    @Test
    void copiedAudioFromHalfwayMatchesThePassFromZero() throws IOException {
        Path src = matroska();
        int count = service.gridFor(src.toString(), StreamRole.audio(1)).segmentCount();

        service.startAudioPass(src.toString(), fromZero, 1, AudioQuality.COPY, "ac3");
        service.startAudioPass(src.toString(), fromHalfway, 1, AudioQuality.COPY, "ac3", false, from(HALFWAY));

        assertEquals(count, FfmpegTestMedia.segments(fromZero, "seg_audio_1_copy_").size());
        assertSameSegmentsFrom(HALFWAY, "seg_audio_1_copy_", count, MATROSKA_ROUNDING);
    }

    @Test
    void copiedTrueHdStaysTrueHdAndMatchesFromHalfway() throws IOException {
        // TrueHD is what a receiver decodes itself: it has to reach the player as it is.
        Path src = FfmpegTestMedia.trueHd(jaffree, matroska(), tempDir.resolve("truehd.mkv"));
        int count = service.gridFor(src.toString(), StreamRole.audio(1)).segmentCount();

        service.startAudioPass(src.toString(), fromZero, 1, AudioQuality.COPY, "truehd");
        service.startAudioPass(src.toString(), fromHalfway, 1, AudioQuality.COPY, "truehd", false, from(HALFWAY));

        List<String> segments = FfmpegTestMedia.segments(fromZero, "seg_audio_1_copy_");
        assertEquals(count, segments.size());
        assertEquals("truehd", FfmpegTestMedia.audioCodec(jaffree, fromZero.resolve(segments.getFirst())));
        assertSameSegmentsFrom(HALFWAY, "seg_audio_1_copy_", count, MATROSKA_ROUNDING);
    }

    @Test
    void audioThatStartsLaterThanTheVideoKeepsItsOffsetFromHalfway() throws IOException {
        // The audio track begins a third of a second into the file. Both the encoder's frame
        // grid and the A/V offset hang on that start; a pass from halfway must reproduce both.
        Path src = FfmpegTestMedia.remux(jaffree, matroska(), tempDir.resolve("late.mkv"), 0.337);
        int count = service.gridFor(src.toString(), StreamRole.audio(1)).segmentCount();

        service.startAudioPass(src.toString(), fromZero, 1, AudioQuality.Q192K, "ac3");
        service.startAudioPass(src.toString(), fromHalfway, 1, AudioQuality.Q192K, "ac3", false, from(HALFWAY));
        assertSameSegmentsFrom(HALFWAY, "seg_audio_1_192k_", count);

        double firstAudio = FfmpegTestMedia.packetTimes(jaffree, fromZero.resolve("seg_audio_1_192k_00000.ts")).get(1);
        assertEquals(0.337 + SeekRecipe.MPEGTS_OFFSET, firstAudio, 0.002,
                "the audio must stay as late as it is in the source");
    }

    @Test
    void surroundSoundBecomesAc3WithItsChannelsAndMatchesFromHalfway() throws IOException {
        Path src = FfmpegTestMedia.withSound(jaffree, matroska(), tempDir.resolve("surround.mkv"), "truehd", "5.1");
        int count = service.gridFor(src.toString(), StreamRole.audio(1)).segmentCount();

        service.startAudioPass(src.toString(), fromZero, 1, AudioQuality.AC3, "truehd");
        service.startAudioPass(src.toString(), fromHalfway, 1, AudioQuality.AC3, "truehd", false, from(HALFWAY));

        Path first = fromZero.resolve("seg_audio_1_ac3_00000.ts");
        assertEquals("ac3", FfmpegTestMedia.audioCodec(jaffree, first));
        assertEquals(6, FfmpegTestMedia.channels(jaffree, first));
        assertEquals(count, FfmpegTestMedia.segments(fromZero, "seg_audio_1_ac3_").size());
        // Exactly the segments from HALFWAY: the warm-up frames in front must not surface as a segment.
        assertSameSegmentsFrom(HALFWAY, "seg_audio_1_ac3_", count);
        assertFalse(Files.exists(fromHalfway.resolve(HlsTranscodeService.LEGACY_TIMING_MARKER)));
    }

    @Test
    void ac3KeepsStereoAndBringsSevenOneDownToFiveOne() {
        for (var expected : java.util.Map.of("stereo", 2, "7.1", 6).entrySet()) {
            Path src = FfmpegTestMedia.withSound(jaffree, matroska(), tempDir.resolve(expected.getKey() + ".mkv"),
                    "pcm_s16le", expected.getKey());
            Path dir = tempDir.resolve("out-" + expected.getKey());
            service.startAudioPass(src.toString(), dir, 1, AudioQuality.AC3, "pcm_s16le");
            assertEquals(expected.getValue(), FfmpegTestMedia.channels(jaffree, dir.resolve("seg_audio_1_ac3_00000.ts")));
        }
    }

    @Test
    void ac3ThatStartsLaterThanTheVideoKeepsItsOffsetFromHalfway() throws IOException {
        // Not twenty seconds: that is exactly 625 frames, and one sample of rounding in the
        // container then decides whether the encoder closes with one more.
        Path plain = FfmpegTestMedia.source(jaffree, tempDir, 20.0, 19.71, "plain.mkv", "ac3", 2);
        Path src = FfmpegTestMedia.remux(jaffree, plain, tempDir.resolve("late-ac3.mkv"), 0.337);
        Path other = FfmpegTestMedia.withCodec(jaffree, src, tempDir.resolve("late-flac.mkv"), "flac");
        int count = service.gridFor(other.toString(), StreamRole.audio(1)).segmentCount();

        service.startAudioPass(other.toString(), fromZero, 1, AudioQuality.AC3, "flac");
        service.startAudioPass(other.toString(), fromHalfway, 1, AudioQuality.AC3, "flac", false, from(HALFWAY));

        assertSameSegmentsFrom(HALFWAY, "seg_audio_1_ac3_", count);
    }

    @Test
    void aacInMp4IsCopiedFromHalfwayOnTheSamePackets() throws IOException {
        // AAC is the codec the transcode qualities target, so it is stream-copied; MP4 stores
        // its timestamps in 1/sample-rate units rather than milliseconds.
        Path src = FfmpegTestMedia.source(jaffree, tempDir, 20.0, 20.0, "src.mp4", "aac", 2);
        int count = service.gridFor(src.toString(), StreamRole.audio(1)).segmentCount();

        service.startAudioPass(src.toString(), fromZero, 1, AudioQuality.Q192K, "aac");
        service.startAudioPass(src.toString(), fromHalfway, 1, AudioQuality.Q192K, "aac", false, from(HALFWAY));
        assertSameSegmentsFrom(HALFWAY, "seg_audio_1_192k_", count);

        service.startVideoPass(src.toString(), fromZero, VideoQuality.COPY);
        service.startVideoPass(src.toString(), fromHalfway, VideoQuality.COPY, false, from(HALFWAY));
        assertSameSegmentsFrom(HALFWAY, "seg_video_copy_",
                service.gridFor(src.toString(), StreamRole.videoCopy()).segmentCount());
    }

    @Test
    void copiedVideoAndAudioShareOneTimeline() {
        // No pass shifts its timestamps, so the first video frame and the first audio packet
        // sit where the source has them. FFmpeg's own handling moved the video of a file with
        // B-frames ~80 ms behind its audio, each pass normalising by a different amount.
        Path src = matroska();

        service.startVideoPass(src.toString(), fromZero, VideoQuality.COPY);
        service.startAudioPass(src.toString(), fromZero, 1, AudioQuality.COPY, "ac3");

        double firstVideo = FfmpegTestMedia.packetTimes(jaffree, fromZero.resolve("seg_video_copy_00000.ts")).getFirst();
        double firstAudio = FfmpegTestMedia.packetTimes(jaffree, fromZero.resolve("seg_audio_1_copy_00000.ts")).getFirst();
        assertEquals(SeekRecipe.MPEGTS_OFFSET, firstVideo, 0.001);
        assertEquals(SeekRecipe.MPEGTS_OFFSET, firstAudio, 0.01);
    }

    @Test
    void aPassStopsAtASegmentThatIsAlreadyThereAndTheGapsFillUpToACompleteRendition() throws IOException {
        Path src = matroska();
        SegmentGrid grid = service.gridFor(src.toString(), StreamRole.videoEncode());
        int count = grid.segmentCount();
        String prefix = "seg_video_480p_";
        Files.writeString(fromHalfway.resolve("stream_video_480p.m3u8"),
                new HlsPlaylistBuilder().buildStreamPlaylist("stream_video_480p.m3u8", grid.starts(), grid.end()));

        // A viewer resumes at segment 7, another one at 3, and only then somebody starts at 0.
        service.startVideoPass(src.toString(), fromHalfway, VideoQuality.Q480P, false, from(7));
        assertEquals(count - 7, FfmpegTestMedia.segments(fromHalfway, prefix).size());
        assertFalse(service.hasDoneMarker(fromHalfway, prefix), "a rendition with holes is not done");

        service.startVideoPass(src.toString(), fromHalfway, VideoQuality.Q480P, false, from(3));
        assertEquals(count - 3, FfmpegTestMedia.segments(fromHalfway, prefix).size(),
                "the pass from 3 must stop where the one from 7 began");

        service.startVideoPass(src.toString(), fromHalfway, VideoQuality.Q480P, false, from(0));
        assertEquals(count, FfmpegTestMedia.segments(fromHalfway, prefix).size());
        assertTrue(service.hasDoneMarker(fromHalfway, prefix), "every segment exists, so the rendition is done");
        try (var leftovers = Files.list(fromHalfway)) {
            assertTrue(leftovers.noneMatch(p -> p.getFileName().toString().startsWith(PassWorkDir.DIR_PREFIX)),
                    "no work dir may outlive its pass");
        }

        // Three passes, one stream: it must read back exactly like the one-pass rendition.
        service.startVideoPass(src.toString(), fromZero, VideoQuality.Q480P);
        List<Double> onePass = FfmpegTestMedia.packetTimes(jaffree, FfmpegTestMedia.concatenate(fromZero, prefix));
        List<Double> assembled = FfmpegTestMedia.packetTimes(jaffree, FfmpegTestMedia.concatenate(fromHalfway, prefix));
        assertEquals(onePass.size(), assembled.size(), "frames across the seams");
        for (int i = 0; i < onePass.size(); i++) {
            assertEquals(onePass.get(i), assembled.get(i), TICK, "packet " + i);
        }
        assertEquals(FfmpegTestMedia.decodableFrames(jaffree, src, null),
                FfmpegTestMedia.decodableFrames(jaffree, FfmpegTestMedia.concatenate(fromHalfway, prefix), "mpegts"),
                "every source frame must decode from the assembled stream");
    }

    /**
     * A stream copy runs far ahead of the 100 ms in which its segments are collected: by the time
     * it is told to stop at the segment that was already there, FFmpeg is dozens of segments
     * further. It must be gone before its work directory is removed, or it keeps writing into the
     * directory that is being deleted. That race was seen in production (a work dir with four
     * segments left) and does not show on a fast local disk, so this test guards the outcome
     * without being able to provoke the cause.
     */
    @Test
    void aFastCopyPassThatIsStoppedLeavesNoWorkDirBehind() throws IOException {
        Path src = matroska();
        int count = service.gridFor(src.toString(), StreamRole.audio(1)).segmentCount();
        String prefix = "seg_audio_1_copy_";

        for (int round = 0; round < 5; round++) {
            Path dir = Files.createDirectories(fromHalfway.resolve("round" + round));
            service.startAudioPass(src.toString(), dir, 1, AudioQuality.COPY, "ac3", false, from(HALFWAY));
            service.startAudioPass(src.toString(), dir, 1, AudioQuality.COPY, "ac3", false, from(0));

            assertEquals(count, FfmpegTestMedia.segments(dir, prefix).size());
            try (var leftovers = Files.list(dir)) {
                assertTrue(leftovers.noneMatch(p -> p.getFileName().toString().startsWith(PassWorkDir.DIR_PREFIX)),
                        "no work dir may outlive its pass (round " + round + ")");
            }
        }
    }

    @Test
    void aTenBitSourceIsTranscodedToEightBit() {
        // The master playlist announces plain High profile; a High 10 stream under that label
        // is one many hardware decoders show as a black or green picture.
        Path src = FfmpegTestMedia.tenBit(jaffree, matroska(), tempDir.resolve("ten-bit.mkv"));
        assumeTrue("yuv420p10le".equals(FfmpegTestMedia.pixelFormat(jaffree, src, null)),
                "this libx264 build cannot encode a 10-bit test source");

        service.startVideoPass(src.toString(), fromZero, VideoQuality.Q480P);

        assertEquals("yuv420p",
                FfmpegTestMedia.pixelFormat(jaffree, fromZero.resolve("seg_video_480p_00000.ts"), "mpegts"));
    }

    @Test
    void anMpegTsSourceIsAlwaysProducedFromItsFirstSegment() {
        // MPEG-TS seeks and reports its start differently; such a file keeps the from-zero pass.
        Path src = FfmpegTestMedia.remux(jaffree, matroska(), tempDir.resolve("src.ts"), 0);

        assertFalse(service.isSeekable(src.toString(), fromHalfway));
        service.startVideoPass(src.toString(), fromHalfway, VideoQuality.Q480P, false, from(HALFWAY));

        assertTrue(Files.exists(fromHalfway.resolve("seg_video_480p_00000.ts")),
                "a file that cannot be entered halfway must be produced from zero");
        assertTrue(service.hasDoneMarker(fromHalfway, "seg_video_480p_"));
    }

    @Test
    void withSeekStartVideoTheAudioStartsAtZeroButVideoDoesNot() {
        ReflectionTestUtils.setField(service, "seekStart", "video");
        Path src = matroska();

        service.startAudioPass(src.toString(), fromHalfway, 1, AudioQuality.Q192K, "ac3", false, from(HALFWAY));
        service.startVideoPass(src.toString(), fromHalfway, VideoQuality.Q480P, false, from(HALFWAY));

        assertTrue(Files.exists(fromHalfway.resolve("seg_audio_1_192k_00000.ts")));
        assertFalse(Files.exists(fromHalfway.resolve("seg_video_480p_00000.ts")));
        assertTrue(Files.exists(fromHalfway.resolve(String.format("seg_video_480p_%05d.ts", HALFWAY))));
    }

    @Test
    void withSeekStartOffEveryPassStartsAtZero() {
        ReflectionTestUtils.setField(service, "seekStart", "off");
        Path src = matroska();

        service.startVideoPass(src.toString(), fromHalfway, VideoQuality.Q480P, false, from(HALFWAY));

        assertTrue(Files.exists(fromHalfway.resolve("seg_video_480p_00000.ts")));
    }
}
