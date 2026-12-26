package app.ister.transcoder;

import lombok.extern.slf4j.Slf4j;

import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.TreeSet;
import java.util.concurrent.TimeUnit;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * The Cues of a Matroska file: its own index of where the keyframes of the video are.
 * <p>
 * They sit in one place in the file, so reading them takes a fraction of a second where
 * reading every video packet to find the keyframes takes as long as reading the file — nine
 * minutes for a 74 GB film. A muxer need not index every keyframe, so the Cues are a subset of
 * them; what they are worth for a file is for the caller to check.
 */
@Slf4j
final class MatroskaCues {

    /** The four bytes every EBML file, and so every Matroska and WebM file, begins with. */
    private static final byte[] EBML_MAGIC = {0x1A, 0x45, (byte) 0xDF, (byte) 0xA3};

    /** {@code timestamp=00:20:08.600000000 duration=- cluster_position=…} */
    private static final Pattern CUE = Pattern.compile("^timestamp=(\\d+):(\\d{2}):(\\d{2})\\.(\\d{9})\\b");

    /**
     * The Cues are found through the file's seek head. A file without them makes mkvextract
     * look through all of it, and then the packet scan is no slower.
     */
    private static final long TIMEOUT_SECONDS = 20;

    private MatroskaCues() {
    }

    /** The file mkvextract writes into is for this process alone. */
    private static final java.nio.file.attribute.FileAttribute<java.util.Set<java.nio.file.attribute.PosixFilePermission>> OWNER_ONLY =
            java.nio.file.attribute.PosixFilePermissions.asFileAttribute(
                    java.nio.file.attribute.PosixFilePermissions.fromString("rw-------"));

    /** Whether {@code path} is a file on this machine that begins as a Matroska file does. */
    static boolean isLocalMatroska(String path) {
        if (path == null || path.contains("://")) return false;
        try (InputStream in = Files.newInputStream(Path.of(path))) {
            return java.util.Arrays.equals(in.readNBytes(EBML_MAGIC.length), EBML_MAGIC);
        } catch (IOException | RuntimeException _) {
            return false;
        }
    }

    /**
     * The cue times of one track, in microseconds, ascending and without doubles; empty when
     * the track has none or they could not be read.
     *
     * @param track the track as mkvextract numbers it: from zero, in the order of the file
     */
    static long[] read(String mkvextractPath, String filePath, int track) {
        if (mkvextractPath == null || mkvextractPath.isBlank()) return new long[0];
        Path out = null;
        try {
            out = Files.createTempFile("ister-cues-", ".txt", OWNER_ONLY);
            Process process = new ProcessBuilder(mkvextractPath, filePath, "cues", track + ":" + out)
                    .redirectErrorStream(true)
                    .redirectOutput(ProcessBuilder.Redirect.DISCARD)
                    .start();
            if (!process.waitFor(TIMEOUT_SECONDS, TimeUnit.SECONDS)) {
                process.destroyForcibly();
                log.debug("mkvextract did not find the cues of {} in {} s", filePath, TIMEOUT_SECONDS);
                return new long[0];
            }
            // mkvextract exits 1 on warnings, which still leaves usable output
            if (process.exitValue() > 1) return new long[0];
            return parse(Files.readAllLines(out));
        } catch (InterruptedException _) {
            Thread.currentThread().interrupt();
            return new long[0];
        } catch (IOException | RuntimeException e) {
            log.debug("Could not read the cues of {}: {}", filePath, e.toString());
            return new long[0];
        } finally {
            if (out != null) {
                try {
                    Files.deleteIfExists(out);
                } catch (IOException _) {
                    // a temp file: the system tidies it
                }
            }
        }
    }

    static long[] parse(List<String> lines) {
        TreeSet<Long> micros = new TreeSet<>();
        for (String line : lines) {
            Matcher cue = CUE.matcher(line);
            if (!cue.find()) continue;
            long seconds = Long.parseLong(cue.group(1)) * 3600 + Long.parseLong(cue.group(2)) * 60
                    + Long.parseLong(cue.group(3));
            micros.add(seconds * 1_000_000 + Math.round(Long.parseLong(cue.group(4)) / 1000.0));
        }
        return micros.stream().mapToLong(Long::longValue).toArray();
    }

    /** The longest stretch between two cues, in microseconds; 0 for fewer than two. */
    static long longestGap(long[] cues) {
        long longest = 0;
        for (int i = 1; i < cues.length; i++) {
            longest = Math.max(longest, cues[i] - cues[i - 1]);
        }
        return longest;
    }
}
