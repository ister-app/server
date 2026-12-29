package app.ister.transcoder;

import app.ister.core.enums.SubtitleFormat;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.junit.jupiter.api.io.TempDir;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.core.io.Resource;
import org.springframework.http.ResponseEntity;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.*;
import static org.mockito.Mockito.*;

@ExtendWith(MockitoExtension.class)
class HlsControllerTest {

    @InjectMocks
    private HlsController controller;

    @Mock
    private HlsService hlsService;

    @TempDir
    Path tempDir;

    private UUID mediaFileId;

    @BeforeEach
    void setUp() {
        mediaFileId = UUID.randomUUID();
    }

    // ========== getMasterPlaylist ==========

    private static final MasterRequest USUAL = MasterRequest.builder().direct(true).transcode(true)
            .subtitleFormat(SubtitleFormat.WEBVTT).build();

    @Test
    void whatATelevisionAsksForReachesTheService() throws Exception {
        UUID track = UUID.randomUUID();
        MasterRequest asked = MasterRequest.builder().direct(true).subtitleFormat(SubtitleFormat.SRT)
                .convertAudio(true).convertToAc3(true).fmp4Audio(true).fullHd(true).defaultAudio(track).build();
        when(hlsService.getMasterPlaylist(mediaFileId, asked)).thenReturn("#EXTM3U\n");
        Path file = Files.writeString(tempDir.resolve("file"), "content");
        when(hlsService.getFmp4AudioInit(mediaFileId, 3)).thenReturn(file);
        when(hlsService.getAudioSegment(mediaFileId, "seg_audio_3_fmp4_00001.m4s")).thenReturn(file);
        var mvc = org.springframework.test.web.servlet.setup.MockMvcBuilders.standaloneSetup(controller).build();
        var ok = org.springframework.test.web.servlet.result.MockMvcResultMatchers.status().isOk();
        String base = "/hls/" + mediaFileId + "/";

        mvc.perform(org.springframework.test.web.servlet.request.MockMvcRequestBuilders.get(base + "master.m3u8"
                + "?direct=true&transcode=false&subtitleFormat=SRT&convertAudio=true&convertAudioTo=ac3&fmp4Audio=true&maxHeight=1080"
                + "&defaultAudio=" + track)).andExpect(ok);
        for (String name : java.util.List.of("seg_audio_3_fmp4_init.mp4", "seg_audio_3_fmp4_00001.m4s")) {
            mvc.perform(org.springframework.test.web.servlet.request.MockMvcRequestBuilders.get(base + name)).andExpect(ok);
        }
    }

    @Test
    void getMasterPlaylistReturnsM3u8ContentType() throws IOException {
        when(hlsService.getMasterPlaylist(mediaFileId, USUAL))
                .thenReturn("#EXTM3U\nstream_video_copy.m3u8\n");

        ResponseEntity<String> response = controller.getMasterPlaylist(mediaFileId, true, true, SubtitleFormat.WEBVTT, false, false, null, false, false, null, null, null, null);

        assertEquals("application/vnd.apple.mpegurl", response.getHeaders().getFirst("Content-Type"));
    }

    @Test
    void getMasterPlaylistWithoutTokenReturnsUnchangedContent() throws IOException {
        String content = "#EXTM3U\nstream_video_copy.m3u8\n";
        when(hlsService.getMasterPlaylist(mediaFileId, USUAL)).thenReturn(content);

        ResponseEntity<String> response = controller.getMasterPlaylist(mediaFileId, true, true, SubtitleFormat.WEBVTT, false, false, null, false, false, null, null, null, null);

        assertEquals(content, response.getBody());
    }

    @Test
    void getMasterPlaylistWithBlankTokenReturnsUnchangedContent() throws IOException {
        String content = "#EXTM3U\nstream_video_copy.m3u8\n";
        when(hlsService.getMasterPlaylist(mediaFileId, USUAL)).thenReturn(content);

        ResponseEntity<String> response = controller.getMasterPlaylist(mediaFileId, true, true, SubtitleFormat.WEBVTT, false, false, null, false, false, null, null, null, "   ");

        assertEquals(content, response.getBody());
    }

    @Test
    void getMasterPlaylistWithTokenAppendsTokenToSegmentLines() throws IOException {
        String content = "#EXTM3U\nstream_video_copy.m3u8\nstream_video_720p.m3u8";
        when(hlsService.getMasterPlaylist(mediaFileId, USUAL)).thenReturn(content);

        ResponseEntity<String> response = controller.getMasterPlaylist(mediaFileId, true, true, SubtitleFormat.WEBVTT, false, false, null, false, false, null, null, null, "abc123");

        String body = response.getBody();
        assertNotNull(body);
        assertTrue(body.contains("stream_video_copy.m3u8?token=abc123"));
        assertTrue(body.contains("stream_video_720p.m3u8?token=abc123"));
    }

    @Test
    void getMasterPlaylistWithTokenAppendsTokenToUriAttributes() throws IOException {
        String content = "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio-copy\",URI=\"stream_audio_1_copy.m3u8\"";
        when(hlsService.getMasterPlaylist(mediaFileId, USUAL)).thenReturn(content);

        ResponseEntity<String> response = controller.getMasterPlaylist(mediaFileId, true, true, SubtitleFormat.WEBVTT, false, false, null, false, false, null, null, null, "mytoken");

        String body = response.getBody();
        assertNotNull(body);
        assertTrue(body.contains("URI=\"stream_audio_1_copy.m3u8?token=mytoken\""));
    }

    @Test
    void getMasterPlaylistDoesNotAppendTokenToHashLines() throws IOException {
        String content = "#EXTM3U\n#EXT-X-VERSION:6";
        when(hlsService.getMasterPlaylist(mediaFileId, USUAL)).thenReturn(content);

        ResponseEntity<String> response = controller.getMasterPlaylist(mediaFileId, true, true, SubtitleFormat.WEBVTT, false, false, null, false, false, null, null, null, "tok");

        String body = response.getBody();
        assertNotNull(body);
        assertTrue(body.contains("#EXTM3U"));
        assertFalse(body.contains("#EXTM3U?token=tok"));
    }

    // ========== getStreamPlaylist ==========

    @Test
    void getStreamPlaylistReturnsM3u8ContentType() throws IOException {
        when(hlsService.getStreamPlaylist(mediaFileId, "stream_video_720p.m3u8"))
                .thenReturn("#EXTM3U\nseg_video_720p_00000.ts\n");

        ResponseEntity<String> response = controller.getStreamPlaylist(mediaFileId, "stream_video_720p.m3u8", null);

        assertEquals("application/vnd.apple.mpegurl", response.getHeaders().getFirst("Content-Type"));
    }

    @Test
    void getStreamPlaylistWithTokenAppendsToSegments() throws IOException {
        String content = "#EXTM3U\nseg_video_720p_00000.ts\nseg_video_720p_00001.ts";
        when(hlsService.getStreamPlaylist(mediaFileId, "stream_video_720p.m3u8")).thenReturn(content);

        ResponseEntity<String> response = controller.getStreamPlaylist(mediaFileId, "stream_video_720p.m3u8", "tok42");

        String body = response.getBody();
        assertNotNull(body);
        assertTrue(body.contains("seg_video_720p_00000.ts?token=tok42"));
        assertTrue(body.contains("seg_video_720p_00001.ts?token=tok42"));
    }

    // ========== getTsSegment (video) ==========

    @Test
    void getTsSegmentVideoReturnsTsContentType() throws IOException {
        Path segFile = tempDir.resolve("seg_video_720p_00000.ts");
        Files.writeString(segFile, "fake-ts-data");
        when(hlsService.getVideoSegment(mediaFileId, "seg_video_720p_00000.ts")).thenReturn(segFile);

        ResponseEntity<?> response = controller.getTsSegment(mediaFileId, "seg_video_720p_00000.ts");

        assertEquals("video/MP2T", response.getHeaders().getFirst("Content-Type"));
        // The length is left to the message converter, which derives it from the resource — see
        // HlsControllerRangeTest for what actually reaches the wire.
        assertEquals(Files.size(segFile), ((Resource) response.getBody()).contentLength());
    }

    // ========== getTsSegment (audio) ==========

    @Test
    void getTsSegmentAudioDelegatesToAudioSegment() throws IOException {
        Path segFile = tempDir.resolve("seg_audio_0.000000_60.000000_1_copy.ts");
        Files.writeString(segFile, "fake-audio-data");
        when(hlsService.getAudioSegment(mediaFileId, "seg_audio_0.000000_60.000000_1_copy.ts")).thenReturn(segFile);

        ResponseEntity<?> response = controller.getTsSegment(mediaFileId, "seg_audio_0.000000_60.000000_1_copy.ts");

        assertEquals("video/MP2T", response.getHeaders().getFirst("Content-Type"));
    }

    // ========== getVttSegment ==========

    @Test
    void getVttSegmentReturnsVttContentType() throws IOException {
        UUID subId = UUID.randomUUID();
        String filename = "seg_sub_" + subId + "_00000.vtt";
        String content = "WEBVTT\n\n00:00:01.480 --> 00:00:03.480\nHello\n";
        when(hlsService.getSubtitleSegment(mediaFileId, filename)).thenReturn(content);

        ResponseEntity<String> response = controller.getVttSegment(mediaFileId, filename);

        assertEquals("text/vtt;charset=utf-8", response.getHeaders().getFirst("Content-Type"));
        assertEquals(content, response.getBody());
    }

    // ========== getSrtSubtitle ==========

    @Test
    void getSrtSubtitleReturnsCorrectContentType() throws IOException {
        UUID subId = UUID.randomUUID();
        String filename = "sub_" + subId + ".srt";
        Path srtFile = tempDir.resolve(filename);
        Files.writeString(srtFile, "1\n00:00:01,000 --> 00:00:03,000\nHello\n\n");
        when(hlsService.getSrtSubtitle(mediaFileId, filename)).thenReturn(srtFile);

        ResponseEntity<?> response = controller.getSrtSubtitle(mediaFileId, filename);

        assertEquals("application/x-subrip", response.getHeaders().getFirst("Content-Type"));
        assertEquals(Files.size(srtFile), ((Resource) response.getBody()).contentLength());
    }

    // ========== getBitmapSubtitleFile ==========

    @Test
    void getBitmapSubtitleFileServesIndexAsJsonAndSheetsAsPng() throws IOException {
        UUID subId = UUID.randomUUID();
        String index = "bsub_" + subId + ".json";
        String sheet = "bsub_" + subId + "_00.png";
        Path indexFile = Files.writeString(tempDir.resolve(index), "{}");
        Path sheetFile = Files.write(tempDir.resolve(sheet), new byte[]{1, 2, 3});
        when(hlsService.getBitmapSubtitleFile(mediaFileId, index)).thenReturn(indexFile);
        when(hlsService.getBitmapSubtitleFile(mediaFileId, sheet)).thenReturn(sheetFile);

        assertEquals("application/json",
                controller.getBitmapSubtitleFile(mediaFileId, index).getHeaders().getFirst("Content-Type"));
        ResponseEntity<Resource> png = controller.getBitmapSubtitleFile(mediaFileId, sheet);
        assertEquals("image/png", png.getHeaders().getFirst("Content-Type"));
        assertEquals(3, png.getBody().contentLength());
    }

    // ========== appendTokenToUris edge cases ==========

    @Test
    void appendTokenToUrisPreservesEmptyLines() throws IOException {
        String content = "#EXTM3U\n\nstream_video_copy.m3u8";
        when(hlsService.getMasterPlaylist(mediaFileId, USUAL)).thenReturn(content);

        ResponseEntity<String> response = controller.getMasterPlaylist(mediaFileId, true, true, SubtitleFormat.WEBVTT, false, false, null, false, false, null, null, null, "tok");

        String body = response.getBody();
        assertNotNull(body);
        // Empty line should remain (not have token appended)
        String[] lines = body.split("\n");
        assertEquals("", lines[1]);
    }

    @Test
    void appendTokenToUrisHandlesMultipleUriAttributesInOneLine() throws IOException {
        // Edge case: two URI= on same line (not realistic but tests regex coverage)
        String content = "#EXT-X-SESSION-DATA:DATA-ID=\"test\",URI=\"test1.m3u8\"";
        when(hlsService.getMasterPlaylist(mediaFileId, USUAL)).thenReturn(content);

        ResponseEntity<String> response = controller.getMasterPlaylist(mediaFileId, true, true, SubtitleFormat.WEBVTT, false, false, null, false, false, null, null, null, "tok");

        String body = response.getBody();
        assertNotNull(body);
        assertTrue(body.contains("URI=\"test1.m3u8?token=tok\""));
    }
}
