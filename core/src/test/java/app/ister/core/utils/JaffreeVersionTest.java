package app.ister.core.utils;

import org.junit.jupiter.api.Test;
import org.springframework.test.util.ReflectionTestUtils;

import static org.junit.jupiter.api.Assertions.assertEquals;

class JaffreeVersionTest {

    @Test
    void theMajorVersionIsReadFromAReleaseBuild() {
        assertEquals(9, Jaffree.parseMajorVersion("ffmpeg version 9.0.2 Copyright (c) 2000-2026 the FFmpeg developers"));
        assertEquals(6, Jaffree.parseMajorVersion("ffmpeg version 6.1.1-3ubuntu5 Copyright (c) 2000-2023 the FFmpeg developers"));
        assertEquals(10, Jaffree.parseMajorVersion("ffmpeg version 10.0 Copyright"));
    }

    @Test
    void aReleaseBranchBuildCountsAsItsRelease() {
        assertEquals(9, Jaffree.parseMajorVersion("ffmpeg version n9.1-12-g0123abc-20261201 Copyright"));
    }

    @Test
    void aGitBuildHasNoVersionToGoBy() {
        assertEquals(-1, Jaffree.parseMajorVersion("ffmpeg version N-118123-g0123abc Copyright"));
        assertEquals(-1, Jaffree.parseMajorVersion(null));
        assertEquals(-1, Jaffree.parseMajorVersion(""));
    }

    @Test
    void aMissingBinaryIsAnUnknownVersion() {
        Jaffree jaffree = new Jaffree();
        ReflectionTestUtils.setField(jaffree, "dirOfFFmpeg", "/nonexistent-dir");

        assertEquals(-1, jaffree.ffmpegMajorVersion());
    }

    @Test
    void theFiltersAreReadFromTheListFfmpegPrints() {
        var filters = Jaffree.parseFilters(java.util.List.of(
                "Filters:",
                "  T.. = Timeline support",
                " .. subtitles         V->V       Render text subtitles onto input video using the libass library.",
                " TS overlay           VV->V      Overlay a video source on top of the input.",
                " TSC scale            V->V       Scale the input video size and/or convert the image format.",
                " .. amovie            |->N       Read audio from a movie source."));

        assertEquals(java.util.Set.of("subtitles", "overlay", "scale", "amovie"), filters);
    }

    @Test
    void aMissingBinaryHasNoFilters() {
        org.junit.jupiter.api.Assertions.assertFalse(new Jaffree().hasFilter("subtitles"));
    }
}
