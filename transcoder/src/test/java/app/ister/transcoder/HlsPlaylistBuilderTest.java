package app.ister.transcoder;

import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MediaFileStreamEntity;
import app.ister.core.enums.StreamCodecType;
import app.ister.core.enums.SubtitleFormat;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.test.util.ReflectionTestUtils;

import java.util.List;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.*;

class HlsPlaylistBuilderTest {

    private HlsPlaylistBuilder builder;

    @BeforeEach
    void setUp() {
        builder = new HlsPlaylistBuilder();
    }

    // ========== buildMasterPlaylist ==========

    @Test
    void buildMasterPlaylistDirectOnlyContainsCopyVariant() {
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", "English"));
        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        assertTrue(result.contains("#EXTM3U"));
        assertTrue(result.contains("stream_video_copy.m3u8"));
        assertFalse(result.contains("stream_video_720p.m3u8"));
        assertFalse(result.contains("stream_video_480p.m3u8"));
        assertTrue(result.contains("audio-copy"));
    }

    @Test
    void buildMasterPlaylistTranscodeOnlyContains720pAnd480p() {
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", "English"));
        String result = builder.buildMasterPlaylist(mediaFile, false, true, SubtitleFormat.WEBVTT);

        assertFalse(result.contains("stream_video_copy.m3u8"));
        assertTrue(result.contains("stream_video_720p.m3u8"));
        assertTrue(result.contains("stream_video_480p.m3u8"));
        // 720p and 480p share the same audio group (192k)
        assertTrue(result.contains("audio-192k"));
        assertFalse(result.contains("audio-64k"));
    }

    @Test
    void buildMasterPlaylistWithABurnedInSubtitleHoldsTheReEncodedVariantsOnly() {
        UUID subtitleId = UUID.randomUUID();
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", "English"),
                subtitleStream(subtitleId, 2, "nld", "Nederlands", "subrip", StreamCodecType.SUBTITLE));

        // direct, convertAudio and fmp4 have no meaning beside a subtitle in the picture
        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT, false, true, true,
                subtitleId);

        assertTrue(result.contains(HlsPlaylistBuilder.BURN_IN_TAG + subtitleId));
        assertTrue(result.contains("stream_video_720p-burn-" + subtitleId + ".m3u8"));
        assertTrue(result.contains("stream_video_480p-burn-" + subtitleId + ".m3u8"));
        assertFalse(result.contains("stream_video_copy"));
        assertFalse(result.contains("stream_video_fmp4"));
        assertFalse(result.contains("stream_video_720p.m3u8"));
        // The subtitle is in the picture: none is offered beside it.
        assertFalse(result.contains("TYPE=SUBTITLES"));
        assertFalse(result.contains("SUBTITLES=\"subs\""));
        // The sound is that of the ordinary re-encoded variants.
        assertTrue(result.contains("stream_audio_1_192k.m3u8"));
        assertEquals(2, result.split("AUDIO=\"audio-192k\"", -1).length - 1);
    }

    @Test
    void theStreamPlaylistOfABurnedInVariantNamesItsOwnSegments() {
        String label = BurnIn.label(VideoQuality.Q720P, UUID.randomUUID());
        String name = "stream_video_" + label + ".m3u8";

        String result = builder.buildStreamPlaylist(name, List.of(0.0, 5.0), 10.0);

        assertTrue(result.contains("seg_video_" + label + "_00001.ts"));
        assertEquals(StreamRole.videoEncode(), HlsPlaylistBuilder.roleOf(name));
    }

    @Test
    void buildMasterPlaylistCopyAudioGivesTheReEncodedVariantsTheCopyGroup() {
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", "English"));
        String result = builder.buildMasterPlaylist(mediaFile, false, true, SubtitleFormat.SRT, true);

        assertFalse(result.contains("stream_video_copy.m3u8"));
        assertTrue(result.contains("stream_video_720p.m3u8"));
        assertTrue(result.contains("stream_video_480p.m3u8"));
        // The audio is the one of the file, for a receiver to decode: no AAC group is offered.
        assertTrue(result.contains("stream_audio_1_copy.m3u8"));
        assertTrue(result.contains("DEFAULT=YES"));
        assertFalse(result.contains("audio-192k"));
        assertEquals(2, result.split("AUDIO=\"audio-copy\"", -1).length - 1);
    }

    @Test
    void buildMasterPlaylistConvertAudioGivesTheCopyVariantTheAacGroup() {
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", "English"));
        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.SRT, false, true);

        // The picture is the one of the file; only the sound is converted, for a player that
        // cannot decode what the file holds.
        assertTrue(result.contains("stream_video_copy.m3u8"));
        assertFalse(result.contains("stream_video_720p.m3u8"));
        assertTrue(result.contains("stream_audio_1_192k.m3u8"));
        assertTrue(result.contains("DEFAULT=YES"));
        assertFalse(result.contains("audio-copy"));
        assertEquals(1, result.split("AUDIO=\"audio-192k\"", -1).length - 1);
    }

    @Test
    void buildMasterPlaylistConvertAudioWithBothKeepsOneAacGroup() {
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", "English"));
        String result = builder.buildMasterPlaylist(mediaFile, true, true, SubtitleFormat.SRT, false, true);

        assertEquals(1, result.split("#EXT-X-MEDIA:TYPE=AUDIO", -1).length - 1);
        assertEquals(3, result.split("AUDIO=\"audio-192k\"", -1).length - 1);
        assertFalse(result.contains("audio-copy"));
    }

    @Test
    void buildMasterPlaylistConvertAudioChangesNothingWithoutDirectOrVideo() {
        MediaFileEntity video = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", "English"));
        assertEquals(builder.buildMasterPlaylist(video, false, true, SubtitleFormat.SRT),
                builder.buildMasterPlaylist(video, false, true, SubtitleFormat.SRT, false, true));

        MediaFileEntity sound = mediaFile(audioStream(0, "eng", "English"));
        assertEquals(builder.buildMasterPlaylist(sound, true, true, SubtitleFormat.SRT),
                builder.buildMasterPlaylist(sound, true, true, SubtitleFormat.SRT, false, true));
    }

    @Test
    void buildMasterPlaylistCopyAudioWithBothKeepsOneCopyGroup() {
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", "English"));
        String result = builder.buildMasterPlaylist(mediaFile, true, true, SubtitleFormat.SRT, true);

        assertEquals(1, result.split("#EXT-X-MEDIA:TYPE=AUDIO", -1).length - 1);
        assertEquals(3, result.split("AUDIO=\"audio-copy\"", -1).length - 1);
        assertFalse(result.contains("audio-192k"));
    }

    @Test
    void buildMasterPlaylistCopyAudioChangesNothingWithoutVideo() {
        MediaFileEntity mediaFile = mediaFile(audioStream(0, "eng", "English"));

        assertEquals(builder.buildMasterPlaylist(mediaFile, false, true, SubtitleFormat.SRT, false),
                builder.buildMasterPlaylist(mediaFile, false, true, SubtitleFormat.SRT, true));
    }

    @Test
    void buildMasterPlaylistBothContainsAllVariants() {
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", "English"));
        String result = builder.buildMasterPlaylist(mediaFile, true, true, SubtitleFormat.WEBVTT);

        assertTrue(result.contains("stream_video_copy.m3u8"));
        assertTrue(result.contains("stream_video_720p.m3u8"));
        assertTrue(result.contains("stream_video_480p.m3u8"));
    }

    @Test
    void buildMasterPlaylistIncludesTextSubtitles() {
        UUID subId = UUID.randomUUID();
        MediaFileStreamEntity sub = subtitleStream(subId, 2, "nld", "Nederlands", "subrip", StreamCodecType.SUBTITLE);
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", null), sub);

        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        assertTrue(result.contains("TYPE=SUBTITLES"));
        assertTrue(result.contains("GROUP-ID=\"subs\""));
        assertTrue(result.contains("stream_sub_" + subId + "_webvtt.m3u8"));
        assertTrue(result.contains("SUBTITLES=\"subs\""));
        assertTrue(result.contains("LANGUAGE=\"nld\""));
    }

    @Test
    void buildMasterPlaylistExcludesImageSubtitles() {
        UUID subId = UUID.randomUUID();
        MediaFileStreamEntity imgSub = subtitleStream(subId, 2, "nld", "NL", "dvd_subtitle", StreamCodecType.SUBTITLE);
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", null), imgSub);

        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        assertFalse(result.contains("TYPE=SUBTITLES"));
        assertFalse(result.contains("SUBTITLES=\"subs\""));
    }

    @Test
    void buildMasterPlaylistSrtSubtitleFormat() {
        UUID subId = UUID.randomUUID();
        MediaFileStreamEntity sub = subtitleStream(subId, 2, "eng", "English", "subrip", StreamCodecType.SUBTITLE);
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", null), sub);

        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.SRT);

        // Native players side-load sub_{id}.srt themselves; ffmpeg rejects .srt
        // as an HLS segment, so the renditions are not advertised.
        assertFalse(result.contains("TYPE=SUBTITLES"));
        assertFalse(result.contains("SUBTITLES=\"subs\""));
        assertFalse(result.contains("_srt.m3u8"));
        assertTrue(result.contains("#EXT-X-STREAM-INF"));
    }

    @Test
    void buildMasterPlaylistCarriesMasterGenerationTag() {
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", null));

        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        assertTrue(result.contains(HlsPlaylistBuilder.MASTER_TAG));
    }

    @Test
    void buildMasterPlaylistExternalSubtitleIsIncluded() {
        UUID subId = UUID.randomUUID();
        MediaFileStreamEntity extSub = subtitleStream(subId, -1, "eng", "English", "srt", StreamCodecType.EXTERNAL_SUBTITLE);
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", null), extSub);

        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        assertTrue(result.contains("TYPE=SUBTITLES"));
    }

    @Test
    void buildMasterPlaylistDropsEmbeddedSubtitleWhenExtractedCopyExists() {
        UUID embeddedId = UUID.randomUUID();
        UUID extractedId = UUID.randomUUID();
        MediaFileStreamEntity embedded = subtitleStream(embeddedId, 2, "eng", null, "subrip", StreamCodecType.SUBTITLE);
        MediaFileStreamEntity extracted = subtitleStream(extractedId, 2, "eng", null, "subtitle srt", StreamCodecType.EXTERNAL_SUBTITLE);
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", null), embedded, extracted);

        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        assertTrue(result.contains("stream_sub_" + extractedId + "_webvtt.m3u8"));
        assertFalse(result.contains("stream_sub_" + embeddedId + "_webvtt.m3u8"));
    }

    @Test
    void buildMasterPlaylistKeepsEmbeddedSubtitleWithDifferentIndexThanExternal() {
        UUID embeddedId = UUID.randomUUID();
        UUID externalId = UUID.randomUUID();
        MediaFileStreamEntity embedded = subtitleStream(embeddedId, 2, "eng", null, "subrip", StreamCodecType.SUBTITLE);
        MediaFileStreamEntity external = subtitleStream(externalId, 3, "nld", null, "subtitle srt", StreamCodecType.EXTERNAL_SUBTITLE);
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", null), embedded, external);

        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        assertTrue(result.contains("stream_sub_" + embeddedId + "_webvtt.m3u8"));
        assertTrue(result.contains("stream_sub_" + externalId + "_webvtt.m3u8"));
    }

    @Test
    void buildMasterPlaylistSubtitleFallsBackToLangWhenNoTitle() {
        UUID subId = UUID.randomUUID();
        MediaFileStreamEntity sub = subtitleStream(subId, 2, "nld", null, "subrip", StreamCodecType.SUBTITLE);
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", null), sub);

        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        assertTrue(result.contains("NAME=\"nld\""));
    }

    @Test
    void buildMasterPlaylistFallsBackToUndForNullLanguage() {
        UUID subId = UUID.randomUUID();
        MediaFileStreamEntity sub = subtitleStream(subId, 2, null, null, "subrip", StreamCodecType.SUBTITLE);
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", null), sub);

        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        assertTrue(result.contains("LANGUAGE=\"und\""));
    }

    @Test
    void buildMasterPlaylistUsesSourceResolutionForCopyVariant() {
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1280, 720), audioStream(1, "eng", null));
        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        assertTrue(result.contains("RESOLUTION=1280x720"));
    }

    @Test
    void buildMasterPlaylistNoVideoStreamOmitsVideoVariants() {
        MediaFileEntity mediaFile = mediaFile(audioStream(1, "eng", null));
        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        assertFalse(result.contains("RESOLUTION="));
        assertTrue(result.contains("EXT-X-MEDIA:TYPE=AUDIO"));
    }

    @Test
    void buildMasterPlaylistAudioOnlyIncludesStreamInf() {
        MediaFileEntity mediaFile = mediaFile(audioStream(0, "eng", "English"));
        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        assertTrue(result.contains("#EXT-X-STREAM-INF:"));
        assertTrue(result.contains("stream_audio_0_copy.m3u8"));
        assertFalse(result.contains("RESOLUTION="));
    }

    @Test
    void buildMasterPlaylistAudioOnlyTranscodeIncludesStreamInf() {
        MediaFileEntity mediaFile = mediaFile(audioStream(0, "eng", "English"));
        String result = builder.buildMasterPlaylist(mediaFile, false, true, SubtitleFormat.WEBVTT);

        assertTrue(result.contains("#EXT-X-STREAM-INF:"));
        assertTrue(result.contains("stream_audio_0_192k.m3u8"));
        assertFalse(result.contains("stream_audio_0_64k.m3u8")); // deduplicated
    }

    @Test
    void buildMasterPlaylistFirstAudioIsDefault() {
        MediaFileStreamEntity audio1 = audioStream(1, "eng", "English");
        MediaFileStreamEntity audio2 = audioStream(2, "nld", "Dutch");
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audio1, audio2);

        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        // First audio track in first group should be DEFAULT=YES
        int firstDefault = result.indexOf("DEFAULT=YES");
        int firstNo = result.indexOf("DEFAULT=NO");
        assertTrue(firstDefault < firstNo);
    }

    @Test
    void buildMasterPlaylistNumbersRenditionsSharingNameAndLanguage() {
        // A DVD rip: main mix and commentary are both "AC3 Stereo" / eng.
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 720, 576),
                audioStream(1, "eng", "AC3 Stereo"),
                audioStream(2, "fre", "AC3 Stereo"),
                audioStream(3, "eng", "AC3 Stereo"));

        String result = builder.buildMasterPlaylist(mediaFile, true, true, SubtitleFormat.WEBVTT);

        // Same number in both groups, pointing at the same source stream.
        assertEquals(2, countOccurrences(result, "LANGUAGE=\"eng\",NAME=\"AC3 Stereo (eng) 1\""));
        assertEquals(2, countOccurrences(result, "LANGUAGE=\"eng\",NAME=\"AC3 Stereo (eng) 2\""));
        assertTrue(result.contains("NAME=\"AC3 Stereo (eng) 2\",DEFAULT=NO,AUTOSELECT=YES,URI=\"stream_audio_3_copy"));
        // The only one of its language: no number, but told apart from the English ones.
        assertTrue(result.contains("LANGUAGE=\"fre\",NAME=\"AC3 Stereo (fre)\""));
    }

    @Test
    void renditionNamesDifferWithinAGroup() {
        // A Blu-ray rip: every language has a "TrueHD 5.1", English also two "AC3 5.1".
        List<MediaFileStreamEntity> streams = List.of(
                audioStream(1, "eng", "TrueHD 5.1"),
                audioStream(2, "eng", "AC3 5.1"),
                audioStream(3, "eng", "AC3 5.1"),
                audioStream(4, "fre", "TrueHD 5.1"),
                audioStream(5, "fre", "AC3 5.1"),
                audioStream(6, "jpn", "Stereo"),
                audioStream(7, "eng", "AC3 5.1 (eng) 1"));

        List<String> names = HlsPlaylistBuilder.renditionNames(streams);

        assertEquals(List.of("TrueHD 5.1 (eng)", "AC3 5.1 (eng) 1", "AC3 5.1 (eng) 2", "TrueHD 5.1 (fre)",
                "AC3 5.1 (fre)", "Stereo", "AC3 5.1 (eng) 1 2"), names);
        assertEquals(names.size(), new java.util.HashSet<>(names).size());
    }

    @Test
    void buildMasterPlaylistNumbersUntitledSubtitlesOfOneLanguage() {
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", null),
                subtitleStream(UUID.randomUUID(), 2, "eng", null, "subrip", StreamCodecType.SUBTITLE),
                subtitleStream(UUID.randomUUID(), 3, "eng", null, "subrip", StreamCodecType.SUBTITLE),
                subtitleStream(UUID.randomUUID(), 4, "nld", null, "subrip", StreamCodecType.SUBTITLE));

        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        assertTrue(result.contains("LANGUAGE=\"eng\",NAME=\"eng 1\""));
        assertTrue(result.contains("LANGUAGE=\"eng\",NAME=\"eng 2\""));
        assertTrue(result.contains("LANGUAGE=\"nld\",NAME=\"nld\""));
    }

    @Test
    void buildMasterPlaylistFirstSubtitleIsAutoselect() {
        UUID sub1 = UUID.randomUUID();
        UUID sub2 = UUID.randomUUID();
        MediaFileStreamEntity s1 = subtitleStream(sub1, 2, "eng", "English", "subrip", StreamCodecType.SUBTITLE);
        MediaFileStreamEntity s2 = subtitleStream(sub2, 3, "nld", "Dutch", "subrip", StreamCodecType.SUBTITLE);
        MediaFileEntity mediaFile = mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", null), s1, s2);

        String result = builder.buildMasterPlaylist(mediaFile, true, false, SubtitleFormat.WEBVTT);

        assertTrue(result.contains("AUTOSELECT=YES"));
        assertTrue(result.contains("AUTOSELECT=NO"));
    }

    // ========== buildStreamPlaylist ==========

    @Test
    void buildStreamPlaylistVideoUsesKeyframedSegments() {
        List<Double> keyframes = List.of(0.0, 5.0, 10.0);
        String result = builder.buildStreamPlaylist("stream_video_720p.m3u8", keyframes, 15.0);

        assertTrue(result.contains("seg_video_720p_00000.ts"));
        assertTrue(result.contains("seg_video_720p_00001.ts"));
        assertTrue(result.contains("seg_video_720p_00002.ts"));
        assertTrue(result.contains("#EXT-X-ENDLIST"));
    }

    @Test
    void buildStreamPlaylistCopyVideoUsesKeyframedSegments() {
        List<Double> keyframes = List.of(0.0, 4.0, 8.0);
        String result = builder.buildStreamPlaylist("stream_video_copy.m3u8", keyframes, 12.0);

        assertTrue(result.contains("seg_video_copy_00000.ts"));
        assertTrue(result.contains("seg_video_copy_00001.ts"));
    }

    @Test
    void buildStreamPlaylistAudioCopyUsesKeyframedSegments() {
        // Copy audio is segmented like every other quality: a single whole-file segment
        // blocked the first request for minutes and starved the client's audio stream.
        List<Double> keyframes = List.of(0.0, 4.0, 8.0);
        String result = builder.buildStreamPlaylist("stream_audio_1_copy.m3u8", keyframes, 12.0);

        assertTrue(result.contains("seg_audio_1_copy_00000.ts"));
        assertTrue(result.contains("seg_audio_1_copy_00001.ts"));
        assertTrue(result.contains("#EXT-X-ENDLIST"));
        assertEquals(3, countOccurrences(result, "#EXTINF:"));
    }

    @Test
    void buildStreamPlaylistAudioTranscodedUsesKeyframedSegments() {
        List<Double> keyframes = List.of(0.0, 5.0);
        String result = builder.buildStreamPlaylist("stream_audio_2_192k.m3u8", keyframes, 10.0);

        assertTrue(result.contains("seg_audio_2_192k_00000.ts"));
        assertTrue(result.contains("seg_audio_2_192k_00001.ts"));
    }

    @Test
    void buildStreamPlaylistSubSrtReturnsSingleSegment() {
        UUID subtitleId = UUID.randomUUID();
        List<Double> keyframes = List.of(0.0);
        String result = builder.buildStreamPlaylist("stream_sub_" + subtitleId + "_srt.m3u8", keyframes, 45.0);

        assertTrue(result.contains("sub_" + subtitleId + ".srt"));
        assertEquals(1, countOccurrences(result, "#EXTINF:"));
    }

    @Test
    void buildStreamPlaylistSubWebVttUsesKeyframedSegments() {
        UUID subtitleId = UUID.randomUUID();
        List<Double> keyframes = List.of(0.0, 5.0, 10.0);
        String result = builder.buildStreamPlaylist("stream_sub_" + subtitleId + "_webvtt.m3u8", keyframes, 15.0);

        assertTrue(result.contains("seg_sub_" + subtitleId + "_00000.vtt"));
        assertTrue(result.contains("seg_sub_" + subtitleId + "_00001.vtt"));
        assertTrue(result.contains("seg_sub_" + subtitleId + "_00002.vtt"));
    }

    @Test
    void buildStreamPlaylistUnknownFilenameThrows() {
        List<Double> keyframes = List.of(0.0);
        assertThrows(IllegalArgumentException.class,
                () -> builder.buildStreamPlaylist("stream_unknown_foo.m3u8", keyframes, 10.0));
    }

    // ========== buildVodPlaylist ==========

    @Test
    void buildVodPlaylistSingleKeyframe() {
        List<Double> keyframes = List.of(0.0);
        String result = builder.buildVodPlaylist(keyframes, 10.0, (s, d, i) -> "seg_" + i + ".ts");

        assertTrue(result.contains("#EXTM3U"));
        assertTrue(result.contains("#EXT-X-VERSION:6"));
        assertTrue(result.contains("#EXT-X-TARGETDURATION:10"));
        assertTrue(result.contains("#EXTINF:10.000000,"));
        assertTrue(result.contains("seg_0.ts"));
        assertTrue(result.contains("#EXT-X-ENDLIST"));
    }

    @Test
    void buildVodPlaylistMultipleKeyframesHaveCorrectDurations() {
        List<Double> keyframes = List.of(0.0, 4.0, 7.0);
        String result = builder.buildVodPlaylist(keyframes, 10.0, (s, d, i) -> "seg_" + i + ".ts");

        assertTrue(result.contains("#EXTINF:4.000000,"));  // 4-0
        assertTrue(result.contains("#EXTINF:3.000000,"));  // 7-4
        assertTrue(result.contains("#EXTINF:3.000000,"));  // 10-7
        assertTrue(result.contains("#EXT-X-TARGETDURATION:4")); // max = 4
    }

    @Test
    void buildVodPlaylistEmptyKeyframesThrows() {
        List<Double> empty = List.of();
        assertThrows(IllegalStateException.class,
                () -> builder.buildVodPlaylist(empty, 10.0, (s, d, i) -> "seg_" + i + ".ts"));
    }

    @Test
    void buildVodPlaylistHasMediaSequenceZero() {
        List<Double> keyframes = List.of(0.0);
        String result = builder.buildVodPlaylist(keyframes, 5.0, (s, d, i) -> "s.ts");

        assertTrue(result.contains("#EXT-X-MEDIA-SEQUENCE:0"));
    }

    @Test
    void buildVodPlaylistHasVodPlaylistType() {
        List<Double> keyframes = List.of(0.0);
        String result = builder.buildVodPlaylist(keyframes, 5.0, (s, d, i) -> "s.ts");

        assertTrue(result.contains("#EXT-X-PLAYLIST-TYPE:VOD"));
    }

    @Test
    void buildVodPlaylistTargetDurationIsCeiled() {
        List<Double> keyframes = List.of(0.0, 4.5);
        // Segments: 4.5s and 5.5s → max=5.5 → ceil=6
        String result = builder.buildVodPlaylist(keyframes, 10.0, (s, d, i) -> "s_" + i + ".ts");

        assertTrue(result.contains("#EXT-X-TARGETDURATION:6"));
    }

    // ========== buildSingleSegmentPlaylist ==========

    @Test
    void buildSingleSegmentPlaylistHasCorrectStructure() {
        String result = builder.buildSingleSegmentPlaylist(90.0, "sub_abc.srt");

        assertTrue(result.contains("#EXTM3U"));
        assertTrue(result.contains("#EXT-X-VERSION:6"));
        assertTrue(result.contains("#EXT-X-TARGETDURATION:90"));
        assertTrue(result.contains("#EXTINF:90.000000,"));
        assertTrue(result.contains("sub_abc.srt"));
        assertTrue(result.contains("#EXT-X-ENDLIST"));
    }

    @Test
    void buildSingleSegmentPlaylistDurationIsCeiled() {
        String result = builder.buildSingleSegmentPlaylist(60.5, "file.srt");

        assertTrue(result.contains("#EXT-X-TARGETDURATION:61"));
    }

    // ========== Helpers ==========

    private int countOccurrences(String text, String substring) {
        int count = 0;
        int idx = 0;
        while ((idx = text.indexOf(substring, idx)) != -1) {
            count++;
            idx += substring.length();
        }
        return count;
    }

    @Test
    void buildMasterPlaylistTreatsEmbeddedCoverArtAsAudioOnly() {
        // A FLAC/MP3 with embedded cover art has an mjpeg VIDEO stream; it must get the
        // audio-only variants, not video variants (FFmpeg cannot transcode the artwork).
        MediaFileStreamEntity coverArt = MediaFileStreamEntity.builder()
                .streamIndex(1)
                .codecType(StreamCodecType.VIDEO)
                .codecName("mjpeg")
                .width(500).height(500)
                .path("")
                .build();
        MediaFileEntity mediaFile = mediaFile(audioStream(0, "eng", null), coverArt);

        String result = builder.buildMasterPlaylist(mediaFile, true, true, SubtitleFormat.WEBVTT);

        assertFalse(result.contains("stream_video_"), "cover art must not produce video variants");
        assertTrue(result.contains("stream_audio_0_"), "audio-only variants expected");
    }

    private MediaFileStreamEntity video(String codec, String profile, Integer level, String pixFmt, String transfer) {
        MediaFileStreamEntity stream = MediaFileStreamEntity.builder()
                .streamIndex(0)
                .codecType(StreamCodecType.VIDEO)
                .codecName(codec)
                .width(3840).height(2160)
                .path("")
                .build();
        stream.setProfile(profile);
        stream.setLevel(level);
        stream.setPixFmt(pixFmt);
        stream.setColorTransfer(transfer);
        stream.setFrameRate(24000.0 / 1001);
        return stream;
    }

    private MediaFileStreamEntity audio(String codec) {
        return MediaFileStreamEntity.builder()
                .streamIndex(1)
                .codecType(StreamCodecType.AUDIO)
                .codecName(codec)
                .width(0).height(0)
                .language("eng")
                .title("English")
                .path("")
                .build();
    }

    private static String variantOf(String master, String playlist) {
        String[] lines = master.split("\n");
        for (int i = 1; i < lines.length; i++) {
            if (lines[i].equals(playlist)) return lines[i - 1];
        }
        throw new AssertionError(playlist + " not in\n" + master);
    }

    @Test
    void theCopyVariantNamesWhatTheFileHolds() {
        String master = builder.buildMasterPlaylist(
                mediaFile(video("h264", "High", 41, "yuv420p", "bt709"), audio("eac3")), true, true, SubtitleFormat.WEBVTT);

        String copy = variantOf(master, "stream_video_copy.m3u8");
        assertTrue(copy.contains("CODECS=\"avc1.640029,ec-3\""), copy);
        assertTrue(copy.contains("FRAME-RATE=23.976"), copy);
        assertTrue(copy.contains("VIDEO-RANGE=SDR"), copy);
        String encoded = variantOf(master, "stream_video_720p.m3u8");
        assertTrue(encoded.contains("CODECS=\"avc1.640028,mp4a.40.2\""), encoded);
        assertFalse(encoded.contains("VIDEO-RANGE"), encoded);
    }

    @Test
    void aDvdRipIsNotCalledH264() {
        String master = builder.buildMasterPlaylist(
                mediaFile(video("mpeg2video", "Main", 8, "yuv420p", null), audio("ac3")), true, true, SubtitleFormat.WEBVTT);

        String copy = variantOf(master, "stream_video_copy.m3u8");
        assertTrue(copy.contains("CODECS=\"mp4v.61,ac-3\""), copy);
        assertFalse(copy.contains("avc1"), copy);
        assertTrue(variantOf(master, "stream_video_480p.m3u8").contains("avc1.640028,mp4a.40.2"));
    }

    @Test
    void aCodecWithoutANameLeavesTheCodecsOut() {
        String master = builder.buildMasterPlaylist(
                mediaFile(video("theora", null, null, "yuv420p", null), audio("aac")), true, false, SubtitleFormat.WEBVTT);

        assertFalse(variantOf(master, "stream_video_copy.m3u8").contains("CODECS"), master);
    }

    @Test
    void soundThatMpegTsCannotCarryIsNamedAsTheAacItBecomes() {
        String master = builder.buildMasterPlaylist(
                mediaFile(video("h264", "Main", 31, "yuv420p", null), audio("flac")), true, false, SubtitleFormat.WEBVTT);

        assertTrue(variantOf(master, "stream_video_copy.m3u8").contains("CODECS=\"avc1.4D001F,mp4a.40.2\""), master);
    }

    @Test
    void convertedSoundOfTheCopyVariantIsNamedAac() {
        String master = builder.buildMasterPlaylist(
                mediaFile(video("h264", "High", 40, "yuv420p", null), audio("dts")), true, false, SubtitleFormat.WEBVTT,
                false, true);

        assertTrue(variantOf(master, "stream_video_copy.m3u8").contains("CODECS=\"avc1.640028,mp4a.40.2\""), master);
    }

    @Test
    void hdrAndDolbyVisionAreTold() {
        MediaFileStreamEntity hevc = video("hevc", "Main 10", 153, "yuv420p10le", "smpte2084");
        hevc.setDvProfile(8);
        hevc.setDvLevel(6);
        hevc.setDvCompatibility(1);
        String copy = variantOf(builder.buildMasterPlaylist(mediaFile(hevc, audio("truehd")), true, false,
                SubtitleFormat.WEBVTT), "stream_video_copy.m3u8");

        assertTrue(copy.contains("CODECS=\"hvc1.2.4.L153.B0,mlpa\""), copy);
        assertTrue(copy.contains("SUPPLEMENTAL-CODECS=\"dvh1.08.06/db1p\""), copy);
        assertTrue(copy.contains("VIDEO-RANGE=PQ"), copy);
    }

    @Test
    void dolbyVisionWithoutAPictureForOtherPlayersIsTheCodecItself() {
        MediaFileStreamEntity hevc = video("hevc", "Main 10", 150, "yuv420p10le", "unknown");
        hevc.setDvProfile(5);
        hevc.setDvLevel(6);
        hevc.setDvCompatibility(0);
        String copy = variantOf(builder.buildMasterPlaylist(mediaFile(hevc, audio("eac3")), true, false,
                SubtitleFormat.WEBVTT), "stream_video_copy.m3u8");

        assertTrue(copy.contains("CODECS=\"dvh1.05.06,ec-3\""), copy);
        assertFalse(copy.contains("SUPPLEMENTAL-CODECS"), copy);
        assertTrue(copy.contains("VIDEO-RANGE=PQ"), copy);
    }

    @Test
    void aFileAnalysedBeforeTheFormatWasStoredKeepsWhatCanBeSaid() {
        String copy = variantOf(builder.buildMasterPlaylist(
                mediaFile(videoStream(0, 1920, 1080), audioStream(1, "eng", "English")), true, false,
                SubtitleFormat.WEBVTT), "stream_video_copy.m3u8");

        assertTrue(copy.contains("CODECS=\"avc1.640028,mp4a.40.2\""), copy);
        assertFalse(copy.contains("VIDEO-RANGE"), copy);
        assertFalse(copy.contains("FRAME-RATE"), copy);
    }

    @Test
    void fragmentedMp4IsGivenForTheCopiedVideoOnly() {
        MediaFileEntity file = mediaFile(video("hevc", "Main 10", 153, "yuv420p10le", "smpte2084"), audio("eac3"));

        String master = builder.buildMasterPlaylist(file, true, true, SubtitleFormat.WEBVTT, false, false, true);

        assertTrue(master.contains("stream_video_fmp4.m3u8"), master);
        assertFalse(master.contains("stream_video_copy.m3u8"), master);
        assertTrue(master.contains("stream_video_720p.m3u8"), master);
        assertTrue(variantOf(master, "stream_video_fmp4.m3u8").contains("CODECS=\"hvc1.2.4.L153.B0,ec-3\""), master);
    }

    @Test
    void fragmentedMp4IsNotGivenForAVideoItCannotHold() {
        MediaFileEntity file = mediaFile(video("mpeg2video", "Main", 8, "yuv420p", null), audio("ac3"));

        String master = builder.buildMasterPlaylist(file, true, false, SubtitleFormat.WEBVTT, false, false, true);

        assertTrue(master.contains("stream_video_copy.m3u8"), master);
        assertFalse(master.contains("fmp4"), master);
    }

    @Test
    void av1AndVp9AreNamedInFragmentedMp4Only() {
        for (String codec : List.of("av1", "vp9")) {
            MediaFileEntity file = mediaFile(video(codec, null, -99, "yuv420p10le", "smpte2084"), audio("ac3"));

            String asked = builder.buildMasterPlaylist(file, true, false, SubtitleFormat.WEBVTT, false, false, true);
            String variant = variantOf(asked, "stream_video_fmp4.m3u8");
            assertTrue(variant.contains(codec.equals("av1") ? "CODECS=\"av01.0." : "CODECS=\"vp09.02."), asked);
            assertTrue(variant.contains("VIDEO-RANGE=PQ"), asked);

            String unasked = builder.buildMasterPlaylist(file, true, false, SubtitleFormat.WEBVTT, false, false, false);
            assertFalse(variantOf(unasked, "stream_video_copy.m3u8").contains("CODECS"), unasked);
        }
    }

    @Test
    void thePlaylistOfFragmentedMp4NamesItsHeaderAndItsSegments() {
        String playlist = builder.buildStreamPlaylist("stream_video_fmp4.m3u8", List.of(0.0, 4.0), 9.5);

        assertTrue(playlist.contains("#EXT-X-MAP:URI=\"seg_video_fmp4_init.mp4\""), playlist);
        assertTrue(playlist.contains("seg_video_fmp4_00000.m4s\n"), playlist);
        assertTrue(playlist.contains("seg_video_fmp4_00001.m4s\n"), playlist);
        assertFalse(playlist.contains(".ts"), playlist);
        assertTrue(playlist.indexOf("#EXT-X-MAP") < playlist.indexOf("#EXTINF"), playlist);
        assertEquals(StreamRole.videoCopy(), HlsPlaylistBuilder.roleOf("stream_video_fmp4.m3u8"));
    }

    // ========== sound for a television ==========

    private static MediaFileStreamEntity track(int index, String codec) {
        return MediaFileStreamEntity.builder()
                .id(UUID.randomUUID())
                .streamIndex(index)
                .codecType(StreamCodecType.AUDIO)
                .codecName(codec)
                .width(0).height(0)
                .language("eng")
                .title(codec)
                .path("")
                .build();
    }

    private static MasterRequest.MasterRequestBuilder asItIs() {
        return MasterRequest.builder().direct(true).transcode(false).subtitleFormat(SubtitleFormat.SRT);
    }

    private static String renditionOf(String master, String playlist) {
        return master.lines().filter(l -> l.startsWith("#EXT-X-MEDIA") && l.contains("URI=\"" + playlist + "\""))
                .findFirst().orElseThrow(() -> new AssertionError(playlist + " not in\n" + master));
    }

    private MediaFileEntity disc() {
        return mediaFile(video("hevc", "Main 10", 153, "yuv420p10le", "smpte2084"),
                track(1, "truehd"), track(2, "ac3"), track(3, "eac3"), track(4, "dts"), track(5, "aac"));
    }

    @Test
    void soundConvertedToAc3IsOnlyWhatATelevisionDoesNotRead() {
        String master = builder.buildMasterPlaylist(disc(), asItIs().convertAudio(true).convertToAc3(true).build());

        for (String playlist : List.of("stream_audio_1_ac3.m3u8", "stream_audio_2_copy.m3u8", "stream_audio_3_ac3.m3u8",
                "stream_audio_4_ac3.m3u8", "stream_audio_5_copy.m3u8")) {
            assertTrue(renditionOf(master, playlist).contains("GROUP-ID=\"audio-ac3\""), master);
        }
        String copy = variantOf(master, "stream_video_copy.m3u8");
        assertTrue(copy.contains("AUDIO=\"audio-ac3\""), copy);
        assertTrue(copy.contains("CODECS=\"hvc1.2.4.L153.B0,ac-3\""), copy);
        // The group tells a player that it was understood, and older ones look for these two.
        assertFalse(master.contains("audio-copy"), master);
        assertFalse(master.contains("audio-192k"), master);
    }

    @Test
    void convertingToAc3NeedsConvertingAtAll() {
        assertEquals(builder.buildMasterPlaylist(disc(), asItIs().build()),
                builder.buildMasterPlaylist(disc(), asItIs().convertToAc3(true).build()));
    }

    @Test
    void theReEncodedVariantsKeepTheirAacBesideAc3() {
        String master = builder.buildMasterPlaylist(disc(),
                asItIs().transcode(true).convertAudio(true).convertToAc3(true).build());

        assertTrue(variantOf(master, "stream_video_copy.m3u8").contains("AUDIO=\"audio-ac3\""), master);
        assertTrue(variantOf(master, "stream_video_720p.m3u8").contains("AUDIO=\"audio-192k\""), master);
        assertEquals(1, master.split("DEFAULT=YES", -1).length - 1, master);
    }

    private static MasterRequest.MasterRequestBuilder converted() {
        return MasterRequest.builder().direct(false).transcode(true).subtitleFormat(SubtitleFormat.SRT);
    }

    @Test
    void reEncodedVariantsAloneCanHaveDolbyDigital() {
        String master = builder.buildMasterPlaylist(disc(), converted().convertAudio(true).convertToAc3(true).build());

        assertTrue(variantOf(master, "stream_video_720p.m3u8").contains("AUDIO=\"audio-ac3\""), master);
        renditionOf(master, "stream_audio_2_copy.m3u8");
        renditionOf(master, "stream_audio_4_ac3.m3u8");
        assertFalse(master.contains("audio-192k"), master);
        // Sound as it is in the file, for a receiver, goes before it.
        String copied = builder.buildMasterPlaylist(disc(),
                converted().copyAudio(true).convertAudio(true).convertToAc3(true).build());
        assertTrue(variantOf(copied, "stream_video_720p.m3u8").contains("AUDIO=\"audio-copy\""), copied);
    }

    @Test
    void a1080pVariantIsOnlyThereWhenAskedForAndOfUse() {
        MediaFileEntity film = disc();
        assertFalse(builder.buildMasterPlaylist(film, converted().build()).contains("1080p"));
        String master = builder.buildMasterPlaylist(film, converted().fullHd(true).build());
        String variant = variantOf(master, "stream_video_1080p.m3u8");
        assertTrue(variant.contains("RESOLUTION=1920x1080") && variant.contains("CODECS=\"avc1.640028"), variant);
        assertTrue(master.indexOf("stream_video_1080p") < master.indexOf("stream_video_720p"), master);
        // Nothing is re-encoded for the file as it is, nor for a burned-in subtitle at that size.
        assertFalse(builder.buildMasterPlaylist(film, asItIs().fullHd(true).build()).contains("1080p"));
        assertFalse(builder.buildMasterPlaylist(film,
                converted().fullHd(true).burnSubtitle(UUID.randomUUID()).build()).contains("1080p"));
        MediaFileStreamEntity small = MediaFileStreamEntity.builder().id(UUID.randomUUID()).streamIndex(0)
                .codecType(StreamCodecType.VIDEO).codecName("av1").width(1280).height(720).path("").build();
        assertFalse(builder.buildMasterPlaylist(mediaFile(small), converted().fullHd(true).build()).contains("1080p"));
        assertEquals("master_d0_t1_sSRT_h1080.m3u8", converted().fullHd(true).build().cacheFilename());
    }

    @Test
    void dolbyDigitalPlusComesInFragmentedMp4WhenAskedFor() {
        String copied = builder.buildMasterPlaylist(disc(), asItIs().fmp4Audio(true).build());
        assertFalse(renditionOf(copied, "stream_audio_3_fmp4.m3u8").isEmpty());
        assertFalse(renditionOf(copied, "stream_audio_1_copy.m3u8").isEmpty());
        assertFalse(renditionOf(copied, "stream_audio_2_copy.m3u8").isEmpty());

        String converted = builder.buildMasterPlaylist(disc(),
                asItIs().convertAudio(true).convertToAc3(true).fmp4Audio(true).build());
        assertFalse(renditionOf(converted, "stream_audio_3_fmp4.m3u8").isEmpty());
        assertFalse(renditionOf(converted, "stream_audio_1_ac3.m3u8").isEmpty());
    }

    @Test
    void theTrackAskedForIsTheDefaultAndNamedInTheCodecs() {
        MediaFileEntity disc = disc();
        UUID ac3 = disc.getMediaFileStreamEntity().get(2).getId();

        String master = builder.buildMasterPlaylist(disc, asItIs().defaultAudio(ac3).build());

        assertTrue(renditionOf(master, "stream_audio_2_copy.m3u8").contains("DEFAULT=YES"), master);
        assertEquals(1, master.split("DEFAULT=YES", -1).length - 1, master);
        assertTrue(variantOf(master, "stream_video_copy.m3u8").contains("CODECS=\"hvc1.2.4.L153.B0,ac-3\""), master);
        // One that is not there leaves the first.
        assertEquals(builder.buildMasterPlaylist(disc, asItIs().build()),
                builder.buildMasterPlaylist(disc, asItIs().defaultAudio(UUID.randomUUID()).build()));
    }

    @Test
    void thePlaylistOfSoundInFragmentedMp4NamesItsHeaderAndItsSegments() {
        String playlist = builder.buildStreamPlaylist("stream_audio_3_fmp4.m3u8", List.of(0.0, 4.0), 9.5);

        assertTrue(playlist.contains("#EXT-X-MAP:URI=\"seg_audio_3_fmp4_init.mp4\""), playlist);
        assertTrue(playlist.contains("seg_audio_3_fmp4_00001.m4s\n"), playlist);
        assertFalse(playlist.contains(".ts"), playlist);
        assertEquals(StreamRole.audio(3), HlsPlaylistBuilder.roleOf("stream_audio_3_fmp4.m3u8"));
        assertTrue(PassWorkDir.isFmp4Init("seg_audio_3_fmp4_init.mp4"));
        assertEquals(1, PassWorkDir.indexOf("seg_audio_3_fmp4_00001.m4s", "seg_audio_3_fmp4_"));
    }

    @Test
    void everyWayOfAskingHasItsOwnCacheEntry() {
        UUID track = UUID.randomUUID();
        // Known to nodes of an earlier version: these names may not change.
        assertEquals("master_d1_t0_sSRT.m3u8", asItIs().build().cacheFilename());
        assertEquals("master_d1_t0_sSRT_aconv_fmp4.m3u8", asItIs().convertAudio(true).fmp4(true).build().cacheFilename());
        assertEquals("master_d1_t0_sSRT_aconv_ac3_afmp4_a-" + track + ".m3u8", asItIs().convertAudio(true)
                .convertToAc3(true).fmp4Audio(true).defaultAudio(track).build().cacheFilename());
    }

    private MediaFileEntity mediaFile(MediaFileStreamEntity... streams) {
        return MediaFileEntity.builder()
                .path("/test/video.mkv")
                .size(0)
                .directoryEntityId(UUID.randomUUID())
                .mediaFileStreamEntity(List.of(streams))
                .build();
    }

    private MediaFileStreamEntity videoStream(int index, int width, int height) {
        return MediaFileStreamEntity.builder()
                .streamIndex(index)
                .codecType(StreamCodecType.VIDEO)
                .codecName("h264")
                .width(width).height(height)
                .path("")
                .build();
    }

    private MediaFileStreamEntity audioStream(int index, String language, String title) {
        return MediaFileStreamEntity.builder()
                .streamIndex(index)
                .codecType(StreamCodecType.AUDIO)
                .codecName("aac")
                .width(0).height(0)
                .language(language)
                .title(title)
                .path("")
                .build();
    }

    private MediaFileStreamEntity subtitleStream(UUID id, int index, String language, String title,
                                                  String codecName, StreamCodecType codecType) {
        MediaFileStreamEntity stream = MediaFileStreamEntity.builder()
                .streamIndex(index)
                .codecType(codecType)
                .codecName(codecName)
                .width(0).height(0)
                .language(language)
                .title(title)
                .path("")
                .build();
        ReflectionTestUtils.setField(stream, "id", id);
        return stream;
    }
}
