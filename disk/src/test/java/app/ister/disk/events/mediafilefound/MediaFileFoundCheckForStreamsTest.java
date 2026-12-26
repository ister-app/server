package app.ister.disk.events.mediafilefound;

import app.ister.core.entity.MediaFileEntity;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.test.context.TestPropertySource;
import org.springframework.test.context.junit.jupiter.SpringExtension;

import java.nio.file.Files;
import java.nio.file.Path;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;


@ExtendWith(SpringExtension.class)
// @TestPropertySource cannot load core.yaml; this is the one key the test needs, same default.
@TestPropertySource(properties = "app.ister.server.ffmpeg-dir=${FFMPEG_DIR:/usr/bin}")
class MediaFileFoundCheckForStreamsTest {
    @Value("${app.ister.server.ffmpeg-dir}")
    private String dirOfFFmpeg;

    @Test
    void checkMediaFileForStreams() {
        MediaFileEntity mediaFileEntity = MediaFileEntity.builder().path("src/test/resources/eventHandlers/mediaFileFound/test.mkv").build();
        var result = new MediaFileFoundCheckForStreams().checkForStreams(mediaFileEntity, mediaFileEntity.getPath(), dirOfFFmpeg);
        assertEquals("vp9", result.streams().get(0).getCodecName());
    }

    /** A data stream ffprobe can't name (here: a QuickTime timecode track) must not yield a null codec name. */
    @Test
    void dataStreamWithoutCodecNameGetsPlaceholder() throws Exception {
        Path mov = Files.createTempFile("streams", ".mov");
        var ffmpeg = new ProcessBuilder(Path.of(dirOfFFmpeg, "ffmpeg").toString(), "-y", "-v", "error",
                "-f", "lavfi", "-i", "testsrc=size=64x64:rate=25", "-t", "0.2",
                "-timecode", "00:00:00:00", "-c:v", "libx264", "-pix_fmt", "yuv420p", mov.toString())
                .inheritIO().start();
        assertEquals(0, ffmpeg.waitFor());
        try {
            MediaFileEntity mediaFileEntity = MediaFileEntity.builder().path(mov.toString()).build();
            var result = new MediaFileFoundCheckForStreams().checkForStreams(mediaFileEntity, mediaFileEntity.getPath(), dirOfFFmpeg);
            assertTrue(result.streams().size() >= 2, "expected a video and a timecode stream");
            result.streams().forEach(stream -> assertNotNull(stream.getCodecName(), "stream " + stream.getStreamIndex()));
        } finally {
            Files.deleteIfExists(mov);
        }
    }

    /** What makes a stream HDR, and what a playlist names its codec by, comes from the header of the file. */
    @Test
    void videoStreamCarriesItsFormat() throws Exception {
        Path mkv = Files.createTempFile("format", ".mkv");
        var ffmpeg = new ProcessBuilder(Path.of(dirOfFFmpeg, "ffmpeg").toString(), "-y", "-v", "error",
                "-f", "lavfi", "-i", "testsrc=size=64x64:rate=24", "-t", "0.5",
                "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le",
                "-x264-params", "colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc", mkv.toString())
                .inheritIO().start();
        assertEquals(0, ffmpeg.waitFor());
        try {
            MediaFileEntity mediaFileEntity = MediaFileEntity.builder().path(mkv.toString()).build();
            var video = new MediaFileFoundCheckForStreams().checkForStreams(mediaFileEntity, mediaFileEntity.getPath(), dirOfFFmpeg)
                    .streams().get(0);
            assertEquals("yuv420p10le", video.getPixFmt());
            assertEquals("smpte2084", video.getColorTransfer());
            assertEquals("bt2020", video.getColorPrimaries());
            assertEquals("High 10", video.getProfile());
            assertNotNull(video.getLevel());
            assertEquals(24.0, video.getFrameRate(), 0.01);
            assertEquals(null, video.getDvProfile(), "a stream without Dolby Vision carries none");
        } finally {
            Files.deleteIfExists(mkv);
        }
    }

    /** ffprobe reports Dolby Vision as side data of the stream; no encoder here can make such a file. */
    @Test
    void dolbyVisionConfigurationIsReadFromTheSideData() {
        var stream = org.mockito.Mockito.mock(com.github.kokorin.jaffree.ffprobe.Stream.class);
        var other = org.mockito.Mockito.mock(com.github.kokorin.jaffree.ffprobe.SideData.class);
        var dovi = org.mockito.Mockito.mock(com.github.kokorin.jaffree.ffprobe.SideData.class);
        org.mockito.Mockito.when(other.getSideDataType()).thenReturn("Mastering display metadata");
        org.mockito.Mockito.when(dovi.getSideDataType()).thenReturn(MediaFileFoundCheckForStreams.DOVI_SIDE_DATA);
        org.mockito.Mockito.when(dovi.getLong("dv_profile")).thenReturn(8L);
        org.mockito.Mockito.when(dovi.getLong("dv_level")).thenReturn(6L);
        org.mockito.Mockito.when(dovi.getLong("dv_bl_signal_compatibility_id")).thenReturn(1L);
        org.mockito.Mockito.when(stream.getSideDataList()).thenReturn(java.util.List.of(other, dovi));
        org.mockito.Mockito.when(stream.getPixFmt()).thenReturn(null);

        var entity = app.ister.core.entity.MediaFileStreamEntity.builder().build();
        MediaFileFoundCheckForStreams.setVideoFormat(entity, stream);

        assertEquals(8, entity.getDvProfile());
        assertEquals(6, entity.getDvLevel());
        assertEquals(1, entity.getDvCompatibility());
        assertEquals(MediaFileFoundCheckForStreams.UNKNOWN_PIX_FMT, entity.getPixFmt(), "looked at, so the backfill does not return");
        assertEquals(null, entity.getFrameRate());
    }
}
