package app.ister.transcoder;

import app.ister.core.entity.MediaFileStreamEntity;
import org.junit.jupiter.api.Test;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;

class HlsCodecsTest {

    private static MediaFileStreamEntity video(String codec) {
        return MediaFileStreamEntity.builder().codecName(codec).width(1920).height(1080).build();
    }

    @Test
    void h264IsNamedByItsProfileAndLevel() {
        MediaFileStreamEntity stream = video("h264");
        stream.setProfile("High");
        stream.setLevel(41);
        assertEquals("avc1.640029", HlsCodecs.video(stream));
        stream.setProfile("Main");
        stream.setLevel(31);
        assertEquals("avc1.4D001F", HlsCodecs.video(stream));
    }

    @Test
    void h264WithoutAKnownProfileOrLevelGetsTheNameOfWhatTheServerEncodes() {
        MediaFileStreamEntity stream = video("h264");
        assertEquals(HlsCodecs.ENCODED_VIDEO, HlsCodecs.video(stream));
        stream.setProfile("Something New");
        stream.setLevel(41);
        assertEquals(HlsCodecs.ENCODED_VIDEO, HlsCodecs.video(stream));
        stream.setProfile("High");
        stream.setLevel(0);
        assertEquals(HlsCodecs.ENCODED_VIDEO, HlsCodecs.video(stream));
    }

    @Test
    void hevcIsNamedByItsProfileAndLevel() {
        MediaFileStreamEntity stream = video("hevc");
        stream.setProfile("Main 10");
        stream.setLevel(150);
        assertEquals("hvc1.2.4.L150.B0", HlsCodecs.video(stream));
        stream.setProfile("Main");
        assertEquals("hvc1.1.6.L150.B0", HlsCodecs.video(stream));
        stream.setProfile("Rext");
        assertEquals("hvc1.4.10.L150.B0", HlsCodecs.video(stream));
    }

    @Test
    void hevcWithoutAStoredProfileOrLevelIsNamedByItsDepthAndSize() {
        MediaFileStreamEntity stream = video("hevc");
        assertEquals("hvc1.1.6.L123.B0", HlsCodecs.video(stream));
        MediaFileStreamEntity large = MediaFileStreamEntity.builder().codecName("hevc").width(3840).height(2160).build();
        large.setPixFmt("yuv420p10le");
        assertEquals("hvc1.2.4.L153.B0", HlsCodecs.video(large));
        large.setLevel(-1);
        assertEquals("hvc1.2.4.L153.B0", HlsCodecs.video(large));
    }

    @Test
    void aPictureThatIsDolbyVisionOnlyIsNamedAsDolbyVision() {
        MediaFileStreamEntity stream = video("hevc");
        stream.setDvProfile(5);
        stream.setDvLevel(9);
        assertEquals("dvh1.05.09", HlsCodecs.video(stream));
        assertEquals("dvh1", HlsCodecs.fmp4Tag(stream));
        stream.setDvLevel(null);
        assertEquals("dvh1.05.06", HlsCodecs.video(stream));
        stream.setPixFmt("yuv420p10le");
        assertEquals("PQ", HlsCodecs.range(stream));
    }

    @Test
    void theOtherVideoCodecsHaveAFixedNameOrNone() {
        assertEquals("mp4v.61", HlsCodecs.video(video("mpeg2video")));
        assertEquals("mp4v.20.9", HlsCodecs.video(video("MPEG4")));
        assertEquals("vc-1", HlsCodecs.video(video("vc1")));
        assertNull(HlsCodecs.video(video("theora")));
        assertNull(HlsCodecs.video(video(null)));
    }

    @Test
    void audioThatIsPassedOnKeepsItsNameAndEverythingElseIsAac() {
        assertEquals("ac-3", HlsCodecs.audio(video("ac3"), AudioQuality.COPY));
        assertEquals("ec-3", HlsCodecs.audio(video("EAC3"), AudioQuality.COPY_FMP4));
        assertEquals(HlsCodecs.AAC, HlsCodecs.audio(video("ac3"), AudioQuality.Q192K));
        assertEquals("ac-3", HlsCodecs.audio(video("dts"), AudioQuality.AC3));
        assertEquals(HlsCodecs.AAC, HlsCodecs.audio(video("flac"), AudioQuality.COPY));
        assertEquals(HlsCodecs.AAC, HlsCodecs.audio(video(null), AudioQuality.COPY));
    }

    @Test
    void dolbyVisionOverAPictureEveryPlayerShowsIsSupplemental() {
        MediaFileStreamEntity stream = video("hevc");
        assertNull(HlsCodecs.supplemental(stream));
        stream.setDvProfile(8);
        assertNull(HlsCodecs.supplemental(stream), "which picture lies under it is not known");
        stream.setDvLevel(6);
        stream.setDvCompatibility(1);
        assertEquals("dvh1.08.06/db1p", HlsCodecs.supplemental(stream));
        stream.setDvCompatibility(2);
        assertEquals("dvh1.08.06/db2g", HlsCodecs.supplemental(stream));
        stream.setDvCompatibility(4);
        assertEquals("dvh1.08.06/db4h", HlsCodecs.supplemental(stream));
        stream.setDvCompatibility(6);
        assertNull(HlsCodecs.supplemental(stream));
        MediaFileStreamEntity h264 = video("h264");
        h264.setDvProfile(8);
        h264.setDvCompatibility(1);
        assertNull(HlsCodecs.supplemental(h264));
    }

    @Test
    void theRangeFollowsTheTransferOfTheColours() {
        MediaFileStreamEntity stream = video("hevc");
        assertNull(HlsCodecs.range(stream), "not analysed yet");
        stream.setPixFmt("yuv420p10le");
        assertEquals("SDR", HlsCodecs.range(stream));
        stream.setColorTransfer("smpte2084");
        assertEquals("PQ", HlsCodecs.range(stream));
        stream.setColorTransfer("arib-std-b67");
        assertEquals("HLG", HlsCodecs.range(stream));
    }

    @Test
    void theFrameRateIsGivenWhenItIsKnown() {
        MediaFileStreamEntity stream = video("h264");
        assertNull(HlsCodecs.frameRate(stream));
        stream.setFrameRate(0.0);
        assertNull(HlsCodecs.frameRate(stream));
        stream.setFrameRate(23.976);
        assertEquals("23.976", HlsCodecs.frameRate(stream));
    }

    @Test
    void av1IsNamedByItsProfileLevelAndDepth() {
        MediaFileStreamEntity stream = video("av1");
        assertEquals("av01.0.09M.08", HlsCodecs.video(stream), "not analysed yet");
        stream.setProfile("Main");
        stream.setLevel(12);
        stream.setPixFmt("yuv420p10le");
        assertEquals("av01.0.12M.10", HlsCodecs.video(stream));
        stream.setLevel(0);
        assertEquals("av01.0.00M.10", HlsCodecs.video(stream), "level 2.0 is index 0");
        stream.setProfile("High");
        stream.setLevel(-99);
        assertEquals("av01.1.09M.10", HlsCodecs.video(stream));
    }

    @Test
    void vp9IsNamedByTheLevelItsSizeAndRateAskFor() {
        MediaFileStreamEntity stream = video("vp9");
        assertEquals("vp09.00.40.08", HlsCodecs.video(stream), "not analysed yet");
        stream.setProfile("Profile 0");
        stream.setLevel(-99);
        stream.setFrameRate(60.0);
        assertEquals("vp09.00.41.08", HlsCodecs.video(stream));
        MediaFileStreamEntity large = MediaFileStreamEntity.builder().codecName("vp9").width(3840).height(2160).build();
        large.setProfile("Profile 2");
        large.setPixFmt("yuv420p10le");
        large.setFrameRate(23.976);
        assertEquals("vp09.02.50.10", HlsCodecs.video(large));
        large.setFrameRate(60.0);
        assertEquals("vp09.02.51.10", HlsCodecs.video(large));
        large.setLevel(52);
        assertEquals("vp09.02.52.10", HlsCodecs.video(large));
    }

    @Test
    void av1InDolbyVisionIsOnlyPassedOnWithAnOrdinaryPictureUnderIt() {
        MediaFileStreamEntity stream = video("av1");
        assertEquals("av01", HlsCodecs.fmp4Tag(stream));
        stream.setDvProfile(10);
        assertNull(HlsCodecs.fmp4Tag(stream));
        stream.setDvCompatibility(0);
        assertNull(HlsCodecs.fmp4Tag(stream));
        stream.setDvCompatibility(1);
        assertEquals("av01", HlsCodecs.fmp4Tag(stream));
    }

    @Test
    void fragmentedMp4TakesWhatPlayersReadOutOfIt() {
        assertEquals("vp09", HlsCodecs.fmp4Tag(video("VP9")));
        assertEquals("avc1", HlsCodecs.fmp4Tag(video("h264")));
        assertEquals("hvc1", HlsCodecs.fmp4Tag(video("hevc")));
        assertNull(HlsCodecs.fmp4Tag(video("mpeg2video")));
        assertNull(HlsCodecs.fmp4Tag(video(null)));
    }
}
