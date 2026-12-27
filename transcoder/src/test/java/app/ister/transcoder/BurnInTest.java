package app.ister.transcoder;

import app.ister.core.entity.MediaFileStreamEntity;
import app.ister.core.enums.StreamCodecType;
import org.junit.jupiter.api.Test;
import org.springframework.test.util.ReflectionTestUtils;

import java.nio.file.Path;
import java.util.List;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

class BurnInTest {

    private static final UUID STREAM = UUID.fromString("0b6b0c57-6f5c-4c0e-9c56-3f2a1d0e9a11");

    @Test
    void theLabelCarriesTheQualityAndTheStream() {
        String label = BurnIn.label(VideoQuality.Q720P, STREAM);

        assertEquals("720p-burn-" + STREAM, label);
        assertTrue(BurnIn.isBurnLabel(label));
        assertEquals(VideoQuality.Q720P, BurnIn.qualityOf(label));
        assertEquals(STREAM, BurnIn.streamIdOf(label));
        // Segment names are split on underscores, with the label as one part.
        assertFalse(label.contains("_"));
        assertEquals(label, ("seg_video_" + label + "_00012").split("_")[2]);
    }

    @Test
    void anOrdinaryLabelIsNoBurnLabel() {
        assertFalse(BurnIn.isBurnLabel("720p"));
        assertFalse(BurnIn.isBurnLabel(null));
        assertEquals(VideoQuality.Q480P, BurnIn.qualityOf("480p"));
        assertNull(BurnIn.streamIdOf("480p"));
    }

    @Test
    void aCopiedVideoCannotCarryASubtitle() {
        String label = "copy-burn-" + STREAM;

        assertThrows(IllegalArgumentException.class, () -> BurnIn.qualityOf(label));
    }

    @Test
    void aStreamThatIsNoSubtitleOfTheFileResolvesToNothing() {
        MediaFileStreamEntity audio = stream(STREAM, 1, StreamCodecType.AUDIO, "aac");

        assertNull(BurnIn.resolve(List.of(audio), STREAM));
        assertNull(BurnIn.resolve(List.of(audio), UUID.randomUUID()));
    }

    @Test
    void anEmbeddedSubtitleResolvesToItself() {
        MediaFileStreamEntity pgs = stream(STREAM, 3, StreamCodecType.SUBTITLE, "hdmv_pgs_subtitle");

        assertSame(pgs, BurnIn.resolve(List.of(pgs), STREAM));
    }

    @Test
    void anSrtExtractedFromAStyledStreamStandsForThatStream() {
        MediaFileStreamEntity ass = stream(UUID.randomUUID(), 2, StreamCodecType.SUBTITLE, "ass");
        MediaFileStreamEntity extracted = stream(STREAM, 2, StreamCodecType.EXTERNAL_SUBTITLE, "srt");

        assertSame(ass, BurnIn.resolve(List.of(ass, extracted), STREAM));
    }

    @Test
    void anSrtBesideTheFileIsBurnedInAsItIs() {
        MediaFileStreamEntity embedded = stream(UUID.randomUUID(), 2, StreamCodecType.SUBTITLE, "subrip");
        MediaFileStreamEntity sidecar = stream(STREAM, 0, StreamCodecType.EXTERNAL_SUBTITLE, "srt");
        MediaFileStreamEntity extracted = stream(UUID.randomUUID(), 2, StreamCodecType.EXTERNAL_SUBTITLE, "srt");

        assertSame(sidecar, BurnIn.resolve(List.of(embedded, sidecar, extracted), STREAM));
        // Plain text has no styling to go back to the embedded stream for.
        assertSame(extracted, BurnIn.resolve(List.of(embedded, sidecar, extracted), extracted.getId()));
    }

    @Test
    void textFromTheStartNeedsNoClockCorrection() {
        assertEquals("subtitles=filename=/tmp/x/burn.mkv", BurnIn.textFilter(Path.of("/tmp/x/burn.mkv"), Double.NaN));
        assertEquals("subtitles=filename=/tmp/x/burn.mkv", BurnIn.textFilter(Path.of("/tmp/x/burn.mkv"), 0));
    }

    @Test
    void textFromHalfwayPutsTheClockForwardForLibassAndBackBehindIt() {
        assertEquals("setpts=PTS+round(120.500000/TB),subtitles=filename=/tmp/x/burn.mkv,setpts=PTS-round(120.500000/TB)",
                BurnIn.textFilter(Path.of("/tmp/x/burn.mkv"), 120.5));
    }

    @Test
    void aPathIsEscapedForTheOptionListAndForTheGraph() {
        assertEquals("/a\\\\:b/it\\\\\\'s \\[x\\]\\, y\\;z", BurnIn.escape("/a:b/it's [x], y;z"));
        assertEquals("C\\\\\\\\tmp", BurnIn.escape("C\\tmp"));
    }

    @Test
    void aBitmapSubtitleIsFittedToTheWidthOfTheVideoAndCentred() {
        BurnIn.Source source = new BurnIn.Source(STREAM, true, 3, 1920);

        assertEquals("[0:3]scale=1920:-2[burn];[0:v:0][burn]overlay=x=(W-w)/2:y=(H-h)/2:eof_action=pass,"
                        + "scale=1280:720,format=yuv420p[v]",
                BurnIn.bitmapFilterGraph(source, HardwareAccel.NONE.softwareScaleFilter("1280:720")));
    }

    @Test
    void aBitmapSubtitleOfAVideoOfUnknownWidthKeepsItsCanvas() {
        BurnIn.Source source = new BurnIn.Source(STREAM, true, 4, null);

        assertEquals("[0:v:0][0:4]overlay=x=(W-w)/2:y=(H-h)/2:eof_action=pass,scale=854:480,format=nv12,hwupload[v]",
                BurnIn.bitmapFilterGraph(source, HardwareAccel.VAAPI.softwareScaleFilter("854:480")));
    }

    private static MediaFileStreamEntity stream(UUID id, int index, StreamCodecType type, String codec) {
        MediaFileStreamEntity stream = MediaFileStreamEntity.builder()
                .streamIndex(index)
                .codecType(type)
                .codecName(codec)
                .width(0).height(0)
                .path("")
                .build();
        ReflectionTestUtils.setField(stream, "id", id);
        return stream;
    }
}
