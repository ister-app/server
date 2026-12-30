package app.ister.core.utils;

import com.github.kokorin.jaffree.ffmpeg.FFmpeg;
import com.github.kokorin.jaffree.ffprobe.FFprobe;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Service;

import java.nio.file.Paths;

@Service
public class Jaffree {
    @Value("${app.ister.server.ffmpeg-dir}")
    private String dirOfFFmpeg;

    public FFmpeg getFFMPEG() {
        return FFmpeg.atPath(Paths.get(dirOfFFmpeg));
    }

    public FFprobe getFFPROBE() {
        return FFprobe.atPath(Paths.get(dirOfFFmpeg));
    }

    private volatile Integer ffmpegMajorVersion;

    /**
     * The major version of the configured FFmpeg ({@code 9} for {@code ffmpeg version 9.0.2}), or
     * -1 when it cannot be told: no binary, or a build that reports a git revision instead of a
     * release. Asked once; the binary does not change under a running server.
     */
    public int ffmpegMajorVersion() {
        Integer known = ffmpegMajorVersion;
        if (known == null) {
            known = probeMajorVersion();
            ffmpegMajorVersion = known;
        }
        return known;
    }

    private int probeMajorVersion() {
        if (dirOfFFmpeg == null) {
            return -1;
        }
        try {
            Process process = new ProcessBuilder(Paths.get(dirOfFFmpeg, "ffmpeg").toString(), "-version")
                    .redirectErrorStream(true)
                    .start();
            String firstLine;
            try (var reader = process.inputReader()) {
                firstLine = reader.readLine();
                reader.transferTo(java.io.Writer.nullWriter());
            }
            process.waitFor();
            return parseMajorVersion(firstLine);
        } catch (InterruptedException _) {
            Thread.currentThread().interrupt();
            return -1;
        } catch (java.io.IOException | RuntimeException _) {
            return -1;
        }
    }

    private final java.util.concurrent.atomic.AtomicReference<java.util.Set<String>> ffmpegFilters =
            new java.util.concurrent.atomic.AtomicReference<>();

    /**
     * Whether the configured FFmpeg has this filter ({@code subtitles} is only there in a build
     * with libass). Asked once; false when the binary cannot be asked.
     */
    public boolean hasFilter(String name) {
        java.util.Set<String> known = ffmpegFilters.get();
        if (known == null) {
            known = probeFilters();
            ffmpegFilters.set(known);
        }
        return known.contains(name);
    }

    private java.util.Set<String> probeFilters() {
        if (dirOfFFmpeg == null) {
            return java.util.Set.of();
        }
        try {
            Process process = new ProcessBuilder(Paths.get(dirOfFFmpeg, "ffmpeg").toString(), "-hide_banner", "-filters")
                    .redirectErrorStream(true)
                    .start();
            java.util.List<String> lines;
            try (var reader = process.inputReader()) {
                lines = reader.lines().toList();
            }
            process.waitFor();
            return parseFilters(lines);
        } catch (InterruptedException _) {
            Thread.currentThread().interrupt();
            return java.util.Set.of();
        } catch (java.io.IOException | RuntimeException _) {
            return java.util.Set.of();
        }
    }

    /** {@code  .. subtitles         V->V       Render text subtitles…} → {@code subtitles}. */
    static java.util.Set<String> parseFilters(java.util.List<String> lines) {
        java.util.Set<String> filters = new java.util.HashSet<>();
        for (String candidate : lines) {
            String[] columns = candidate.trim().split("\\s+"); // flags, name, inputs->outputs, description
            if (columns.length > 3 && columns[0].matches("[A-Z.|]{2,3}") && columns[2].contains("->")) {
                filters.add(columns[1]);
            }
        }
        return java.util.Set.copyOf(filters);
    }

    /** {@code ffmpeg version 9.0.2 Copyright…} and {@code ffmpeg version n9.1-12-gabc…} → 9; a git build → -1. */
    static int parseMajorVersion(String versionLine) {
        if (versionLine == null) {
            return -1;
        }
        var matcher = java.util.regex.Pattern.compile("^ffmpeg version n?(\\d+)\\.").matcher(versionLine);
        return matcher.find() ? Integer.parseInt(matcher.group(1)) : -1;
    }
}
