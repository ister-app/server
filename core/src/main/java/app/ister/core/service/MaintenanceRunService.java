package app.ister.core.service;

import app.ister.core.entity.MaintenanceRunEntity;
import app.ister.core.repository.MaintenanceRunRepository;
import lombok.extern.slf4j.Slf4j;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Service;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.transaction.TransactionDefinition;
import org.springframework.transaction.support.TransactionTemplate;

import java.time.Instant;
import java.util.List;

/**
 * Keeps the outcome of the last run of a maintenance job per directory, so that it can be asked
 * for instead of dug out of the log of the node that ran it.
 */
@Service
@Slf4j
public class MaintenanceRunService {

    /** How many affected paths a run keeps as examples. */
    public static final int MAX_EXAMPLES = 50;

    private final MaintenanceRunRepository repository;
    private final TransactionTemplate transaction;
    private final String nodeName;

    public MaintenanceRunService(MaintenanceRunRepository repository, PlatformTransactionManager transactionManager,
                                 @Value("${app.ister.server.name}") String nodeName) {
        this.repository = repository;
        this.nodeName = nodeName;
        // Its own transaction: the outcome is recorded whatever happens to the caller's.
        this.transaction = new TransactionTemplate(transactionManager);
        this.transaction.setPropagationBehavior(TransactionDefinition.PROPAGATION_REQUIRES_NEW);
    }

    /**
     * @param job      {@link MaintenanceRunEntity#CACHE_CLEANUP}, {@link MaintenanceRunEntity#MISSING_FILES}
     *                 or {@link MaintenanceRunEntity#SCHEDULED_TASK}
     * @param affected what the job is about: zombie files, rows without a file
     * @param examples some of the affected paths; the first {@link #MAX_EXAMPLES} are kept
     * @param error    why the run failed, or null
     */
    @SuppressWarnings("java:S107") // the columns of one outcome
    public void recordRun(String job, String directoryName, boolean dryRun, long affected, long bytes, long kept,
                       List<String> examples, String error) {
        try {
            transaction.executeWithoutResult(_ -> {
                MaintenanceRunEntity run = repository.findByJobAndDirectoryName(job, directoryName)
                        .orElseGet(() -> new MaintenanceRunEntity(job, directoryName));
                run.setNodeName(nodeName);
                run.setRanAt(Instant.now());
                run.setDryRun(dryRun);
                run.setAffected(affected);
                run.setBytes(bytes);
                run.setKept(kept);
                run.setExamples(examples == null || examples.isEmpty() ? null
                        : String.join("\n", examples.subList(0, Math.min(examples.size(), MAX_EXAMPLES))));
                run.setError(error);
                repository.save(run);
            });
        } catch (RuntimeException e) {
            // Bookkeeping about a job must never make the job itself fail.
            log.warn("Could not record the {} run for {}", job, directoryName, e);
        }
    }

    public List<MaintenanceRunEntity> runs() {
        return repository.findAllByOrderByJobAscDirectoryNameAsc();
    }
}
