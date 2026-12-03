package app.ister.transcoder;

import org.junit.jupiter.api.Test;

import java.util.List;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * The arithmetic of the recipes. That FFmpeg really does what they assume is established by
 * {@code HlsSeekPassFfmpegTest}; here the numbers themselves are pinned.
 */
class SeekRecipeTest {

    private static final double EPS = 1e-9;
    private static final SegmentGrid GRID = new SegmentGrid(List.of(0.0, 2.0, 4.0, 6.0, 8.0), 10.0);
    private static final double FRAME = 1024.0 / 48000.0;

    @Test
    void videoFromZeroReadsFromTheStartAndCutsRelativeToItsFirstPacket() {
        SeekRecipe recipe = SeekRecipe.video(GRID, 0, false, 0.0);

        assertFalse(recipe.seeks());
        assertTrue(Double.isNaN(recipe.initialOffset()));
        assertEquals(List.of(2.0, 4.0, 6.0, 8.0), recipe.segmentTimes());
        assertEquals(List.of(2.0, 4.0, 6.0, 8.0), recipe.forceKeyFrames());
        assertEquals(0, recipe.startNumber());
        assertEquals(0, recipe.firstValidIndex());
    }

    @Test
    void videoFromHalfwaySeeksToTheGridTimeAndPutsTheTimelineBack() {
        SeekRecipe recipe = SeekRecipe.video(GRID, 2, false, 0.0);

        assertEquals(4.0, recipe.seekTo(), EPS);
        assertEquals(4.0, recipe.initialOffset(), EPS, "-ss rebases to zero; the offset restores source time");
        assertEquals(List.of(2.0, 4.0), recipe.segmentTimes(), "measured from the first packet written");
        assertEquals(List.of(2.0, 4.0), recipe.forceKeyFrames());
        assertEquals(2, recipe.startNumber());
        assertEquals(2, recipe.firstValidIndex());
        assertEquals(4.0, recipe.expectedFirstPts(), EPS);
        assertFalse(recipe.dropPriorPackets(), "a decoder drops what precedes the seek point by itself");
    }

    @Test
    void copiedVideoDropsThePacketsBeforeTheSeekPointAndForcesNoKeyframes() {
        SeekRecipe recipe = SeekRecipe.video(GRID, 3, true, 0.0);

        assertTrue(recipe.dropPriorPackets());
        assertNull(recipe.forceKeyFrames());
        assertEquals(List.of(2.0), recipe.segmentTimes());
    }

    @Test
    void theLastSegmentNeedsNoCutAtAll() {
        SeekRecipe recipe = SeekRecipe.video(GRID, 4, false, 0.0);

        assertTrue(recipe.segmentTimes().isEmpty());
        assertEquals(4, recipe.startNumber());
    }

    @Test
    void copiedAudioCutsRelativeToThePacketItStartsOn() {
        // The first packet at or after 4.0 - 0.05 happens to sit at 3.968.
        SeekRecipe recipe = SeekRecipe.audioCopy(GRID, 2, 3.968);

        assertEquals(3.968, recipe.seekTo(), EPS);
        assertEquals(3.968, recipe.initialOffset(), EPS);
        assertTrue(recipe.dropPriorPackets());
        assertEquals(6.0 - 3.968, recipe.segmentTimes().get(0), EPS);
        assertEquals(8.0 - 3.968, recipe.segmentTimes().get(1), EPS);
        assertEquals(3.968, recipe.expectedFirstPts(), EPS);
    }

    @Test
    void copiedAudioFromZeroCutsRelativeToTheStreamsFirstPacket() {
        SeekRecipe recipe = SeekRecipe.audioCopy(GRID, 0, -0.005);

        assertFalse(recipe.seeks());
        assertEquals(2.005, recipe.segmentTimes().getFirst(), EPS);
    }

    @Test
    void encodedAudioFromZeroCountsThePrimingPacketAsTheFirstOneWritten() {
        SeekRecipe recipe = SeekRecipe.aacEncode(GRID, 0, 0.0);

        assertFalse(recipe.seeks());
        assertEquals(2.0 + FRAME, recipe.segmentTimes().getFirst(), EPS);
        assertEquals(-FRAME, recipe.expectedFirstPts(), EPS);
    }

    @Test
    void theFirstKeptAacFrameIsTheFirstOnTheEncodersGridAtOrAfterTheCutThreshold() {
        // Threshold 3.95 s = frame 185.16 → frame 186.
        assertEquals(186 * FRAME, SeekRecipe.firstAacFrame(4.0, 0.0), EPS);
        // The grid is counted from where the stream starts, not from zero.
        double origin = 0.337;
        double frames = Math.ceil((3.95 - origin) / FRAME);
        assertEquals(origin + frames * FRAME, SeekRecipe.firstAacFrame(4.0, origin), EPS);
    }

    @Test
    void aFrameExactlyOnTheThresholdIsKept() {
        double threshold = 100 * FRAME;
        assertEquals(threshold, SeekRecipe.firstAacFrame(threshold + SeekRecipe.CUT_TOLERANCE, 0.0), EPS);
    }

    @Test
    void encodedAudioFromHalfwayDecodesAFewFramesEarlyIntoAThrowawaySegment() {
        SeekRecipe recipe = SeekRecipe.aacEncode(GRID, 2, 0.0);
        double firstKept = 186 * FRAME;
        double decodeFrom = firstKept - SeekRecipe.AAC_WARM_UP_FRAMES * FRAME;
        double firstWritten = decodeFrom - FRAME; // the priming packet

        assertEquals(decodeFrom, recipe.seekTo(), EPS);
        assertEquals(decodeFrom, recipe.initialOffset(), EPS);
        assertEquals(1, recipe.startNumber(), "the warm-up lands in segment k-1");
        assertEquals(2, recipe.firstValidIndex(), "which is not this pass's to deliver");
        assertEquals(firstKept, recipe.expectedFirstPts(), EPS);
        assertNull(recipe.forceKeyFrames());

        // First cut: the muxer starts segment 2 at the first packet at or after (time - tolerance),
        // which must be the first kept frame and not the warm-up frame before it.
        double firstCut = firstWritten + recipe.segmentTimes().getFirst() - SeekRecipe.CUT_TOLERANCE;
        assertTrue(firstCut > firstKept - FRAME && firstCut <= firstKept,
                "cut at " + firstCut + " must fall between the last warm-up frame and " + firstKept);
        // The cuts after it are the grid's own.
        assertEquals(6.0 - firstWritten, recipe.segmentTimes().get(1), EPS);
        assertEquals(8.0 - firstWritten, recipe.segmentTimes().get(2), EPS);
        assertEquals(3, recipe.segmentTimes().size());
    }

    @Test
    void timesAreFormattedWithMicrosecondsAndADotWhateverTheLocale() {
        assertEquals("2.000000,4.123457", SeekRecipe.format(List.of(2.0, 4.1234567)));
        assertEquals("-0.021333", SeekRecipe.format(-FRAME));
    }
}
