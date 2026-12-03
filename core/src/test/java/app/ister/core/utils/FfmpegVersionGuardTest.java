package app.ister.core.utils;

import org.junit.jupiter.api.Test;

import static org.junit.jupiter.api.Assertions.assertDoesNotThrow;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

class FfmpegVersionGuardTest {

    private final Jaffree jaffree = mock(Jaffree.class);

    @Test
    void theServerDoesNotStartOnAnOlderFfmpeg() {
        when(jaffree.ffmpegMajorVersion()).thenReturn(6);
        FfmpegVersionGuard guard = new FfmpegVersionGuard(jaffree, "/usr/bin", true);

        IllegalStateException failure = assertThrows(IllegalStateException.class, guard::check);

        assertTrue(failure.getMessage().startsWith("Found FFmpeg 6 in /usr/bin, but Ister needs FFmpeg 9 or newer"),
                failure.getMessage());
        assertTrue(failure.getMessage().contains("FFMPEG_DIR"), "the message says how to fix it");
    }

    @Test
    void theServerDoesNotStartWithoutAnFfmpegItCanIdentify() {
        when(jaffree.ffmpegMajorVersion()).thenReturn(-1);
        FfmpegVersionGuard guard = new FfmpegVersionGuard(jaffree, "/opt/ffmpeg", true);

        IllegalStateException failure = assertThrows(IllegalStateException.class, guard::check);

        assertTrue(failure.getMessage().startsWith("Could not determine the version of /opt/ffmpeg/ffmpeg"),
                failure.getMessage());
    }

    @Test
    void theRequiredVersionAndNewerOnesPass() {
        when(jaffree.ffmpegMajorVersion()).thenReturn(9, 10);
        FfmpegVersionGuard guard = new FfmpegVersionGuard(jaffree, "/usr/bin", true);

        assertDoesNotThrow(guard::check);
        assertDoesNotThrow(guard::check);
    }

    @Test
    void theCheckCanBeSwitchedOff() {
        FfmpegVersionGuard guard = new FfmpegVersionGuard(jaffree, "/usr/bin", false);

        assertDoesNotThrow(guard::check);
        verifyNoInteractions(jaffree);
    }
}
