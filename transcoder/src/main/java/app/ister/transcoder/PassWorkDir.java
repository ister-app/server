package app.ister.transcoder;

import lombok.extern.slf4j.Slf4j;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.channels.FileChannel;
import java.nio.file.StandardOpenOption;
import java.nio.file.FileAlreadyExistsException;
import java.nio.file.Files;
import java.nio.file.NoSuchFileException;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.Comparator;
import java.util.TreeMap;
import java.util.UUID;
import java.util.function.IntPredicate;
import java.util.stream.Stream;

/**
 * The private directory one FFmpeg pass writes into, and the only door through which its
 * segments reach the cache directory players are served from.
 * <p>
 * FFmpeg closes segment {@code i} before it opens {@code i+1}, so the moment {@code i+1} appears
 * here, {@code i} is complete and is moved — atomically, same filesystem — next to the playlists.
 * Three things follow from that:
 * <ul>
 *   <li>a file in the cache directory is always whole: nothing has to guess from a file size
 *       that stopped growing whether FFmpeg is done with it;</li>
 *   <li>a pass that is stopped or crashes leaves no half segment behind: what it was writing
 *       dies with this directory;</li>
 *   <li>a segment that is already there is never overwritten, so two passes meeting on the same
 *       stretch of a file cannot damage each other's output.</li>
 * </ul>
 */
@Slf4j
final class PassWorkDir {

    /** Prefix of the work directories; dot-prefixed so nothing that lists segments looks inside. */
    static final String DIR_PREFIX = ".pass-";

    private static final String SEGMENT_SUFFIX = ".ts";
    /** A segment of fragmented MP4; only what is copied under {@link HlsPlaylistBuilder#FMP4_LABEL} is written that way. */
    static final String FMP4_SUFFIX = ".m4s";
    static final String FMP4_PREFIX = "seg_video_" + HlsPlaylistBuilder.FMP4_LABEL + "_";
    private static final int BOX_HEADER = 8;

    /** What the segments of a rendition end in. */
    static String suffixOf(String segmentPrefix) {
        return isFmp4(segmentPrefix) ? FMP4_SUFFIX : SEGMENT_SUFFIX;
    }

    /** Whether a rendition is in fragmented MP4, by the prefix of its segments. */
    static boolean isFmp4(String segmentPrefix) {
        return segmentPrefix.endsWith("_" + HlsPlaylistBuilder.FMP4_LABEL + "_");
    }

    /** Whether a file in a cache directory is the initialization segment of such a rendition. */
    static boolean isFmp4Init(String fileName) {
        return fileName.endsWith("_" + HlsPlaylistBuilder.FMP4_LABEL + "_" + HlsPlaylistBuilder.FMP4_INIT_SUFFIX);
    }

    /** Whether a file in a cache directory is a segment, of either kind. */
    static boolean isSegment(String fileName) {
        return fileName.endsWith(SEGMENT_SUFFIX) || fileName.endsWith(FMP4_SUFFIX);
    }

    private final Path cacheDir;
    private final Path workDir;
    private final String segmentPrefix;
    private final int firstValidIndex;
    private final int endExclusive;
    private final boolean stopAtExisting;
    private final IntPredicate claimedElsewhere;

    private int promoted;
    private int firstPromoted = -1;
    private int highestPromoted = -1;

    /**
     * @param firstValidIndex  lower indexes written by the pass are throwaway (the AAC warm-up)
     * @param endExclusive     the pass has no business producing this index or beyond
     * @param stopAtExisting   stop at the first segment that is already there; false for a pass
     *                         that can only run from start to end and fills what is missing
     * @param claimedElsewhere whether another running pass has started at the given index
     */
    PassWorkDir(Path cacheDir, String segmentPrefix, int firstValidIndex, int endExclusive,
                boolean stopAtExisting, IntPredicate claimedElsewhere) throws IOException {
        this.cacheDir = cacheDir;
        this.segmentPrefix = segmentPrefix;
        this.firstValidIndex = firstValidIndex;
        this.endExclusive = endExclusive;
        this.stopAtExisting = stopAtExisting;
        this.claimedElsewhere = claimedElsewhere;
        this.workDir = cacheDir.resolve(DIR_PREFIX + UUID.randomUUID());
        Files.createDirectories(workDir);
    }

    /** The {@code %05d} pattern FFmpeg writes to. */
    Path outputPattern() {
        return workDir.resolve(segmentPrefix + "%05d" + suffixOf(segmentPrefix));
    }

    Path dir() {
        return workDir;
    }

    static Path segmentPath(Path cacheDir, String segmentPrefix, int index) {
        return cacheDir.resolve(String.format("%s%05d%s", segmentPrefix, index, suffixOf(segmentPrefix)));
    }

    /** True once FFmpeg has written anything at all — a pass that has not is stalled, not slow. */
    boolean hasOutput() {
        if (promoted > 0) return true;
        try (Stream<Path> files = Files.list(workDir)) {
            return files.anyMatch(p -> {
                try {
                    return Files.size(p) > 0;
                } catch (IOException _) {
                    return false;
                }
            });
        } catch (IOException _) {
            return true; // cannot tell: never reap a pass that may be healthy
        }
    }

    /**
     * Moves every segment FFmpeg has finished to the cache directory.
     *
     * @return false when the pass has nothing left to do: it reached the end of its range, a
     * segment that already exists, or the start of another running pass
     */
    boolean promoteClosed() throws IOException {
        TreeMap<Integer, Path> written = list();
        if (written.size() < 2) return true;
        int open = written.lastKey();
        for (var entry : written.headMap(open).entrySet()) {
            promote(entry.getKey(), entry.getValue());
            if (isRangeEnd(entry.getKey() + 1)) {
                return false;
            }
        }
        return true;
    }

    /** After FFmpeg exited normally every file it left is complete, the last one included. */
    void promoteAll() throws IOException {
        for (var entry : list().entrySet()) {
            promote(entry.getKey(), entry.getValue());
        }
    }

    /** The index after a segment this pass just finished belongs to someone else, or to nobody. */
    private boolean isRangeEnd(int next) {
        return next >= endExclusive
                || (stopAtExisting && next >= firstValidIndex
                        && (Files.exists(segmentPath(cacheDir, segmentPrefix, next)) || claimedElsewhere.test(next)));
    }

    private void promote(int index, Path source) throws IOException {
        Path target = segmentPath(cacheDir, segmentPrefix, index);
        if (index < firstValidIndex || index >= endExclusive || Files.size(source) == 0) {
            Files.deleteIfExists(source);
            return;
        }
        try {
            // Without REPLACE_EXISTING a rename still replaces on POSIX; the check is what
            // keeps a segment another pass finished first.
            if (Files.exists(target)) {
                Files.deleteIfExists(source);
            } else {
                Files.move(isFmp4(segmentPrefix) ? withoutHeader(source) : source,
                        target, StandardCopyOption.ATOMIC_MOVE);
            }
        } catch (FileAlreadyExistsException _) {
            Files.deleteIfExists(source);
        }
        promoted++;
        if (firstPromoted < 0) firstPromoted = index;
        highestPromoted = Math.max(highestPromoted, index);
    }

    /**
     * FFmpeg's segment muxer writes every fragmented-MP4 segment as a file of its own, header
     * ({@code ftyp} and {@code moov}) included. A player gets that header once, as the
     * initialization segment, and the segments have to be what follows it: this leaves the
     * boxes from the first {@code moof} on.
     *
     * @return a file in the work directory holding the segment without its header
     */
    private Path withoutHeader(Path source) throws IOException {
        Path stripped = source.resolveSibling(source.getFileName() + ".body");
        try (FileChannel in = FileChannel.open(source, StandardOpenOption.READ);
             FileChannel out = FileChannel.open(stripped, StandardOpenOption.CREATE,
                     StandardOpenOption.TRUNCATE_EXISTING, StandardOpenOption.WRITE)) {
            long from = headerLength(in);
            long size = in.size();
            while (from < size) {
                from += in.transferTo(from, size - from, out);
            }
        }
        Files.deleteIfExists(source);
        return stripped;
    }

    /** A directory in the system's temp directory that only this process can get into. */
    static Path scratchDirectory(String prefix) throws IOException {
        return Files.createTempDirectory(prefix, java.nio.file.attribute.PosixFilePermissions.asFileAttribute(
                java.nio.file.attribute.PosixFilePermissions.fromString("rwx------")));
    }

    /** What comes before the first {@code moof} box of an MP4 file; empty when that is nothing sensible. */
    static byte[] header(Path file) throws IOException {
        try (FileChannel in = FileChannel.open(file)) {
            long length = headerLength(in);
            if (length <= 0 || length > 1 << 20) return new byte[0];
            ByteBuffer header = ByteBuffer.allocate((int) length);
            while (header.hasRemaining() && in.read(header, header.position()) > 0) {
                // until the header is in
            }
            return header.array();
        }
    }

    /** An {@code hvcC} box with nothing behind its fixed part holds no parameter sets. */
    private static final int EMPTY_HVCC = 8 + 23;

    static boolean holdsParameterSets(byte[] header) {
        for (int i = 4; i + 4 <= header.length; i++) {
            if (header[i] == 'h' && header[i + 1] == 'v' && header[i + 2] == 'c' && header[i + 3] == 'C') {
                return ByteBuffer.wrap(header, i - 4, 4).getInt() > EMPTY_HVCC;
            }
        }
        return false;
    }

    /** Where the first {@code moof} box of an MP4 file begins; 0 when it has none. */
    static long headerLength(FileChannel file) throws IOException {
        ByteBuffer header = ByteBuffer.allocate(BOX_HEADER * 2);
        long at = 0;
        long size = file.size();
        while (at + BOX_HEADER <= size) {
            header.clear();
            while (header.hasRemaining() && file.read(header, at + header.position()) > 0) {
                // until the header of the box is in, or the file ends
            }
            header.flip();
            if (header.remaining() < BOX_HEADER) return 0;
            long length = Integer.toUnsignedLong(header.getInt());
            int type = header.getInt();
            if (type == MOOF) return at;
            if (length == 1 && header.remaining() >= BOX_HEADER) {
                length = header.getLong();
            }
            if (length < BOX_HEADER) return 0;
            at += length;
        }
        return 0;
    }

    private static final int MOOF = 0x6d6f6f66;

    private TreeMap<Integer, Path> list() throws IOException {
        TreeMap<Integer, Path> written = new TreeMap<>();
        try (Stream<Path> files = Files.list(workDir)) {
            files.forEach(p -> {
                int index = indexOf(p.getFileName().toString(), segmentPrefix);
                if (index >= 0) written.put(index, p);
            });
        } catch (NoSuchFileException _) {
            // discarded underneath us (cache cleanup): nothing left to promote
        }
        return written;
    }

    /** The index in {@code <prefix>NNNNN.ts} (or {@code .m4s}), or -1 when the name is not one of the prefix's segments. */
    static int indexOf(String fileName, String segmentPrefix) {
        String suffix = suffixOf(segmentPrefix);
        if (!fileName.startsWith(segmentPrefix) || !fileName.endsWith(suffix)) return -1;
        try {
            return Integer.parseInt(fileName.substring(segmentPrefix.length(),
                    fileName.length() - suffix.length()));
        } catch (NumberFormatException _) {
            return -1;
        }
    }

    /** Segments this pass delivered to the cache directory (or found already there). */
    int promotedCount() {
        return promoted;
    }

    /** The first index delivered, or -1. */
    int firstPromoted() {
        return firstPromoted;
    }

    /** The highest index delivered, or -1. */
    int highestPromoted() {
        return highestPromoted;
    }

    /** How long {@link #discard()} gives a stopped FFmpeg to be gone. */
    private static final long WRITER_EXIT_WAIT_MS = 10_000;

    /**
     * Removes the work directory with whatever FFmpeg was still writing.
     * <p>
     * A pass that is stopped has its FFmpeg killed, but the future it is stopped through reports
     * "cancelled" at once, while the process lives a little longer. Removing the directory under
     * it made every stopped pass log a burst of "Failed to open segment … No such file or
     * directory" errors, so the process is waited for here, by what it writes to.
     */
    void discard() {
        awaitWriters(workDir, WRITER_EXIT_WAIT_MS);
        deleteRecursively(workDir);
    }

    /** Waits until no process started by this server has {@code dir} in its command line. */
    static void awaitWriters(Path dir, long timeoutMs) {
        try {
            String needle = dir.toString();
            long deadline = System.currentTimeMillis() + timeoutMs;
            for (ProcessHandle process : ProcessHandle.current().descendants().toList()) {
                boolean writesHere = process.info().arguments()
                        .map(arguments -> java.util.Arrays.stream(arguments).anyMatch(a -> a.contains(needle)))
                        .orElse(false);
                long left = deadline - System.currentTimeMillis();
                if (writesHere && left > 0) {
                    process.onExit().get(left, java.util.concurrent.TimeUnit.MILLISECONDS);
                }
            }
        } catch (InterruptedException _) {
            Thread.currentThread().interrupt();
        } catch (java.util.concurrent.ExecutionException | java.util.concurrent.TimeoutException
                 | RuntimeException _) {
            // It would not die, or the platform does not tell: the directory goes anyway.
        }
    }

    static void deleteRecursively(Path dir) {
        try (Stream<Path> walk = Files.walk(dir)) {
            walk.sorted(Comparator.reverseOrder()).forEach(p -> {
                try {
                    Files.deleteIfExists(p);
                } catch (IOException e) {
                    log.debug("Could not delete {}: {}", p, e.toString());
                }
            });
        } catch (IOException _) {
            // already gone
        }
    }

    /** Removes work directories a crashed or restarted server left in a cache directory. */
    static void discardLeftovers(Path cacheDir) {
        try (Stream<Path> files = Files.list(cacheDir)) {
            files.filter(p -> p.getFileName().toString().startsWith(DIR_PREFIX) && Files.isDirectory(p))
                    .forEach(PassWorkDir::deleteRecursively);
        } catch (IOException _) {
            // no cache dir yet
        }
    }
}
