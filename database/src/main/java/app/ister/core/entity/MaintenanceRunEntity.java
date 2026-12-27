package app.ister.core.entity;

import jakarta.persistence.Column;
import jakarta.persistence.Entity;
import jakarta.persistence.Id;
import jakarta.persistence.Table;
import jakarta.persistence.UniqueConstraint;
import lombok.AccessLevel;
import lombok.Getter;
import lombok.NoArgsConstructor;
import lombok.Setter;

import java.time.Instant;
import java.util.UUID;

/**
 * What the last run of a maintenance job made of one directory. {@code affected} is what the job
 * is about (zombie files for the cache cleanup, rows without a file for the missing-files check),
 * {@code kept} what it looked at and left alone.
 */
@Entity
@Table(name = "maintenance_run", uniqueConstraints = @UniqueConstraint(columnNames = {"job", "directory_name"}))
@Getter
@Setter
@NoArgsConstructor(access = AccessLevel.PROTECTED)
public class MaintenanceRunEntity {

    /** A cache directory swept for files no row references. */
    public static final String CACHE_CLEANUP = "CACHE_CLEANUP";
    /** A library directory checked for rows whose file is gone. */
    public static final String MISSING_FILES = "MISSING_FILES";
    /**
     * A scheduled job that ended in an exception; {@code directoryName} holds the job
     * ({@code Class.method}) instead of a directory.
     */
    public static final String SCHEDULED_TASK = "SCHEDULED_TASK";

    @Id
    @Column(nullable = false)
    private UUID id;

    @Column(nullable = false, length = 64)
    private String job;

    @Column(name = "directory_name", nullable = false)
    private String directoryName;

    @Column(nullable = false)
    private String nodeName;

    @Column(nullable = false)
    private Instant ranAt;

    /** The job only counted; nothing was deleted. Always true for a job that never deletes. */
    @Column(nullable = false)
    private boolean dryRun;

    @Column(nullable = false)
    private long affected;

    /** Bytes of the affected files, where the job knows them. */
    @Column(nullable = false)
    private long bytes;

    @Column(nullable = false)
    private long kept;

    /** A sample of the affected paths, one per line. */
    @Column(columnDefinition = "text")
    private String examples;

    /** Why the run failed; null when it completed. */
    @Column(columnDefinition = "text")
    private String error;

    public MaintenanceRunEntity(String job, String directoryName) {
        this.id = UUID.randomUUID();
        this.job = job;
        this.directoryName = directoryName;
    }
}
