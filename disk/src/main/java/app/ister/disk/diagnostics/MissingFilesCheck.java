package app.ister.disk.diagnostics;

import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.MaintenanceRunEntity;
import app.ister.core.enums.DirectoryType;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.ImageRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.OtherPathFileRepository;
import app.ister.core.service.MaintenanceRunService;
import app.ister.core.service.ScheduledJobClaimService;
import app.ister.core.storage.FileAccess;
import app.ister.core.storage.LibraryWriteStoreResolver;
import app.ister.core.storage.ObjectRef;
import app.ister.core.storage.ObjectStat;
import app.ister.core.storage.ObjectStoreRegistry;
import lombok.extern.slf4j.Slf4j;
import org.springframework.scheduling.annotation.Scheduled;
import org.springframework.stereotype.Service;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.transaction.support.TransactionTemplate;

import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import java.util.stream.Collectors;

/**
 * Finds the rows of a library directory whose file is no longer on the storage: a file that was
 * deleted, renamed or moved by hand leaves its media file, image or subtitle row behind, and a
 * scan only ever adds. This check reports them (into {@code maintenance_run}); it deletes nothing.
 *
 * <p>Only a node that holds the directory's storage can look. A LOCAL directory has one such
 * node; an S3 directory may have several, of which one per run claims the check. The rows are
 * read in a short transaction and the storage is looked at outside it: a sweep over a large
 * directory takes minutes, and must not hold a connection for that long.
 */
@Service
@Slf4j
public class MissingFilesCheck {

    /** Shorter than a week, so the weekly run is never refused for a claim of the week before. */
    static final Duration CLAIM = Duration.ofHours(12);

    private final DirectoryRepository directoryRepository;
    private final MediaFileRepository mediaFileRepository;
    private final ImageRepository imageRepository;
    private final OtherPathFileRepository otherPathFileRepository;
    private final FileAccess fileAccess;
    private final ObjectStoreRegistry objectStoreRegistry;
    private final LibraryWriteStoreResolver writeStoreResolver;
    private final MaintenanceRunService maintenanceRunService;
    private final ScheduledJobClaimService jobClaimService;
    private final TransactionTemplate readTransaction;
    private final Set<UUID> running = ConcurrentHashMap.newKeySet();

    @SuppressWarnings("java:S107") // wiring, one collaborator per concern
    public MissingFilesCheck(DirectoryRepository directoryRepository, MediaFileRepository mediaFileRepository,
                             ImageRepository imageRepository, OtherPathFileRepository otherPathFileRepository,
                             FileAccess fileAccess, ObjectStoreRegistry objectStoreRegistry,
                             LibraryWriteStoreResolver writeStoreResolver, MaintenanceRunService maintenanceRunService,
                             ScheduledJobClaimService jobClaimService, PlatformTransactionManager transactionManager) {
        this.directoryRepository = directoryRepository;
        this.mediaFileRepository = mediaFileRepository;
        this.imageRepository = imageRepository;
        this.otherPathFileRepository = otherPathFileRepository;
        this.fileAccess = fileAccess;
        this.objectStoreRegistry = objectStoreRegistry;
        this.writeStoreResolver = writeStoreResolver;
        this.maintenanceRunService = maintenanceRunService;
        this.jobClaimService = jobClaimService;
        this.readTransaction = new TransactionTemplate(transactionManager);
        this.readTransaction.setReadOnly(true);
    }

    /** What is needed of a directory once the transaction that read it is over. */
    private record Target(DirectoryEntity directory, List<String> paths) {
    }

    /**
     * @param checked how many rows were looked at
     * @param missing the paths without a file
     * @param error   why the directory could not be checked, or null
     */
    public record Result(long checked, List<String> missing, String error) {
    }

    /** A directory this node can check; {@code claimName} is set when other nodes can too. */
    private record Candidate(UUID directoryId, String claimName) {
    }

    @Scheduled(cron = "${app.ister.server.missing-files-check.cron:0 0 5 * * SUN}")
    public void runScheduled() {
        List<Candidate> mine = readTransaction.execute(_ -> directoryRepository.findByDirectoryType(DirectoryType.LIBRARY)
                .stream().filter(writeStoreResolver::canWrite)
                .map(directory -> new Candidate(directory.getId(), directory.isS3() ? claimName(directory) : null))
                .toList());
        for (Candidate candidate : mine == null ? List.<Candidate>of() : mine) {
            UUID directoryId = candidate.directoryId();
            try {
                // One node of the several that share a bucket does the listing. The claim is a
                // write: it must stay outside the read-only transaction above.
                if (candidate.claimName() != null && !jobClaimService.claim(candidate.claimName(), CLAIM)) {
                    continue;
                }
                check(directoryId);
            } catch (RuntimeException e) {
                log.error("Missing-files check failed for directory {}", directoryId, e);
            }
        }
    }

    /** {@code scheduled_job_run.name} holds 64 characters. */
    static String claimName(DirectoryEntity directory) {
        String name = "missing-files:" + directory.getName();
        return name.length() <= 64 ? name : name.substring(0, 64);
    }

    /**
     * Starts a check of one directory in the background.
     *
     * @return false when one is running for it already
     * @throws IllegalArgumentException when this node cannot look at the directory's storage
     */
    public boolean start(UUID directoryId) {
        boolean mine = Boolean.TRUE.equals(readTransaction.execute(_ -> directoryRepository.findById(directoryId)
                .filter(directory -> directory.getDirectoryType() == DirectoryType.LIBRARY)
                .map(writeStoreResolver::canWrite)
                .orElseThrow(() -> new IllegalArgumentException("No library directory " + directoryId))));
        if (!mine) {
            throw new IllegalArgumentException("This node does not hold the storage of directory " + directoryId
                    + "; ask its serving node");
        }
        if (running.contains(directoryId)) {
            return false;
        }
        // A platform thread: for S3 this reads sockets, which a virtual thread must not do here.
        Thread.ofPlatform().name("missing-files-" + directoryId).daemon().start(() -> {
            try {
                check(directoryId);
            } catch (RuntimeException e) {
                log.error("Missing-files check failed for directory {}", directoryId, e);
            }
        });
        return true;
    }

    /** Runs the check now, on the calling thread, and records its outcome. */
    public Optional<Result> check(UUID directoryId) {
        if (!running.add(directoryId)) {
            return Optional.empty();
        }
        try {
            Target target = readTransaction.execute(_ -> directoryRepository.findById(directoryId)
                    .map(directory -> {
                        List<String> paths = new ArrayList<>(mediaFileRepository.findPathsByDirectoryEntityId(directoryId));
                        paths.addAll(imageRepository.findPathsByDirectoryEntityId(directoryId));
                        paths.addAll(otherPathFileRepository.findPathsByDirectoryEntityId(directoryId));
                        return new Target(directory, paths);
                    }).orElse(null));
            if (target == null) {
                return Optional.empty();
            }
            Result result = look(target);
            String name = target.directory().getName();
            log.info("Missing-files check for {}: {} of {} rows have no file{}", name, result.missing().size(),
                    result.checked(), result.error() == null ? "" : " (" + result.error() + ")");
            maintenanceRunService.recordRun(MaintenanceRunEntity.MISSING_FILES, name, true, result.missing().size(), 0,
                    result.checked() - result.missing().size(), result.missing(), result.error());
            return Optional.of(result);
        } finally {
            running.remove(directoryId);
        }
    }

    private Result look(Target target) {
        DirectoryEntity directory = target.directory();
        try {
            if (directory.isS3()) {
                return new Result(target.paths().size(), missingInBucket(directory, target.paths()), null);
            }
            // An unmounted disk has none of its files: that is one problem, not a hundred thousand.
            if (!fileAccess.isDirectory(directory.getPath())) {
                return new Result(0, List.of(), "the directory root " + directory.getPath() + " is not there (not mounted?)");
            }
            List<String> missing = new ArrayList<>();
            for (String path : target.paths()) {
                if (!fileAccess.exists(directory, path)) {
                    missing.add(path);
                }
            }
            return new Result(target.paths().size(), missing, null);
        } catch (RuntimeException e) {
            return new Result(0, List.of(), e.toString());
        }
    }

    /** One listing of the prefix instead of a request per row. */
    private List<String> missingInBucket(DirectoryEntity directory, List<String> paths) {
        String prefix = directory.getS3Prefix() == null ? "" : directory.getS3Prefix();
        Set<String> keys;
        try (var objects = objectStoreRegistry.forDirectory(directory).list(prefix)) {
            keys = objects.map(ObjectStat::key).collect(Collectors.toSet());
        }
        return paths.stream().filter(path -> !keys.contains(ObjectRef.parse(path).key())).toList();
    }
}
