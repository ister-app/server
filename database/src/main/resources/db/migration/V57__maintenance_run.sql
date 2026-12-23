-- The outcome of the last run of a maintenance job per directory: the daily cache cleanup (how
-- many zombie files it found or removed) and the missing-files check (rows whose file is gone).
-- Until now those numbers only existed as log lines on the node that ran the job. One row per
-- job and directory; a new run overwrites it.
CREATE TABLE maintenance_run (
    id             UUID NOT NULL PRIMARY KEY,
    job            VARCHAR(64) NOT NULL,
    directory_name VARCHAR(255) NOT NULL,
    node_name      VARCHAR(255) NOT NULL,
    ran_at         TIMESTAMP(6) WITH TIME ZONE NOT NULL,
    dry_run        BOOLEAN NOT NULL,
    affected       BIGINT NOT NULL,
    bytes          BIGINT NOT NULL,
    kept           BIGINT NOT NULL,
    examples       TEXT,
    error          TEXT,
    CONSTRAINT maintenance_run_job_directory UNIQUE (job, directory_name)
);
