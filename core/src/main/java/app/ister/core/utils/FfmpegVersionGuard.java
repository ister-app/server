package app.ister.core.utils;

import jakarta.annotation.PostConstruct;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Component;

/**
 * Refuses to start the server on an FFmpeg it was not built for.
 * <p>
 * Transcode passes that begin halfway a file rest on how FFmpeg 9 numbers its timestamps; an older
 * release produces segments that do not line up with the ones another pass wrote. Rather than
 * quietly running in a slower mode nobody asked for, a node with the wrong FFmpeg does not come
 * up at all, and says why. Both images ship the right one, so this only meets a hand-made install.
 * <p>
 * The flag is read here, not as a bean condition: those are frozen when the native image is built.
 */
@Component
public class FfmpegVersionGuard {

    /** The oldest FFmpeg release the transcoder's arguments were established on. */
    public static final int MIN_MAJOR_VERSION = 9;

    private final Jaffree jaffree;
    private final String ffmpegDir;
    private final boolean enabled;

    public FfmpegVersionGuard(Jaffree jaffree,
                              @Value("${app.ister.server.ffmpeg-dir}") String ffmpegDir,
                              @Value("${app.ister.server.ffmpeg-version-check:true}") boolean enabled) {
        this.jaffree = jaffree;
        this.ffmpegDir = ffmpegDir;
        this.enabled = enabled;
    }

    @PostConstruct
    void check() {
        if (!enabled) {
            return;
        }
        String problem = problemWith(jaffree.ffmpegMajorVersion(), ffmpegDir);
        if (problem != null) {
            throw new IllegalStateException(problem);
        }
    }

    /** What is wrong with an FFmpeg of that major version, or null when it will do. */
    static String problemWith(int majorVersion, String ffmpegDir) {
        if (majorVersion >= MIN_MAJOR_VERSION) {
            return null;
        }
        String found = majorVersion < 0
                ? "Could not determine the version of " + ffmpegDir + "/ffmpeg (no such binary, or a build "
                        + "without a release number)"
                : "Found FFmpeg " + majorVersion + " in " + ffmpegDir;
        return found + ", but Ister needs FFmpeg " + MIN_MAJOR_VERSION + " or newer: transcodes that start "
                + "halfway a file depend on it. Install FFmpeg " + MIN_MAJOR_VERSION + "+ (the official images "
                + "ship it) or point FFMPEG_DIR (app.ister.server.ffmpeg-dir) at the directory that holds it. "
                + "FFMPEG_VERSION_CHECK=false (app.ister.server.ffmpeg-version-check) starts the server anyway; "
                + "every transcode then begins at the start of the file.";
    }
}
