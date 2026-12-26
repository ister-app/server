package app.ister.disk.cleanup;

import lombok.extern.slf4j.Slf4j;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.stereotype.Service;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.attribute.BasicFileAttributes;
import java.time.Clock;
import java.time.Duration;
import java.time.Instant;
import java.util.List;
import java.util.Set;
import java.util.stream.Stream;

/**
 * Removes zombie files from a node's image cache directory: regular files on disk whose absolute
 * path is not referenced by any {@code ImageEntity} or {@code MediaFileStreamEntity} row.
 * <p>
 * A grace window ({@code minAge}) protects freshly written files. Images are written to disk
 * <em>before</em> their {@code IMAGE_FOUND} event is processed (see {@code ImageDownloadService}),
 * so a just-downloaded file legitimately has no DB row for a short while; deleting only files
 * older than {@code minAge} avoids racing that window.
 */
@Slf4j
@Service
public class CacheCleanupService {

    /** @param examples the first {@link #DRY_RUN_EXAMPLES} zombies, as paths */
    public record CleanupResult(long filesDeleted, long bytesFreed, long filesKept, List<String> examples) {
        public CleanupResult(long filesDeleted, long bytesFreed, long filesKept) {
            this(filesDeleted, bytesFreed, filesKept, List.of());
        }
    }

    private final Clock clock;

    @Autowired
    public CacheCleanupService() {
        this(Clock.systemUTC());
    }

    CacheCleanupService(Clock clock) {
        this.clock = clock;
    }

    /**
     * How many zombies a dry run names in the log at INFO. Enough to judge whether the sweep
     * picks the right files; the rest goes to DEBUG. A dry run over a full cache once logged
     * 5000 lines a night, and the scheduler already prints the totals.
     */
    static final int DRY_RUN_EXAMPLES = 20;

    public CleanupResult clean(Path cacheRoot, Set<String> referencedPaths, Duration minAge, boolean dryRun)
            throws IOException {
        if (!Files.isDirectory(cacheRoot)) {
            log.warn("Cache cleanup: root {} does not exist, skipping", cacheRoot);
            return new CleanupResult(0, 0, 0);
        }
        Instant cutoff = clock.instant().minus(minAge);
        List<String> examples = new java.util.ArrayList<>();
        long deleted = 0;
        long bytes = 0;
        long kept = 0;
        List<Path> files;
        try (Stream<Path> walk = Files.walk(cacheRoot)) {
            files = walk.filter(Files::isRegularFile).toList();
        }
        for (Path file : files) {
            BasicFileAttributes attrs = Files.readAttributes(file, BasicFileAttributes.class);
            if (isZombie(file, attrs, referencedPaths, cutoff)) {
                long size = attrs.size();
                if (examples.size() < DRY_RUN_EXAMPLES) {
                    examples.add(file.toString());
                }
                remove(file, size, dryRun, deleted < DRY_RUN_EXAMPLES);
                deleted++;
                bytes += size;
            } else {
                kept++;
            }
        }
        return new CleanupResult(deleted, bytes, kept, examples);
    }

    /** Deletes a zombie, or says that it would in a dry run: {@code named} at INFO, the rest at DEBUG. */
    private static void remove(Path file, long size, boolean dryRun, boolean named) throws IOException {
        if (!dryRun) {
            Files.delete(file);
            log.debug("Cache cleanup deleted zombie {} ({} bytes)", file, size);
        } else if (named) {
            log.info("Cache cleanup [dry-run] would delete zombie {} ({} bytes)", file, size);
        } else {
            log.debug("Cache cleanup [dry-run] would delete zombie {} ({} bytes)", file, size);
        }
    }

    /**
     * A file is a zombie when no database row references it and it is old enough that no in-flight
     * download whose {@code IMAGE_FOUND} event is still queued could have produced it.
     */
    private static boolean isZombie(Path file, BasicFileAttributes attrs, Set<String> referencedPaths, Instant cutoff) {
        return !referencedPaths.contains(file.toString())
                && !attrs.lastModifiedTime().toInstant().isAfter(cutoff);
    }
}
