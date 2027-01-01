//! The outcome of the last run of a maintenance job per directory, so that it can be asked for
//! instead of dug out of the log of the node that ran it.

use ister_db::rows::MaintenanceRun;
use sqlx::PgPool;
use uuid::Uuid;

pub const CACHE_CLEANUP: &str = "CACHE_CLEANUP";
pub const MISSING_FILES: &str = "MISSING_FILES";
pub const SCHEDULED_TASK: &str = "SCHEDULED_TASK";

/// How many affected paths a run keeps as examples.
pub const MAX_EXAMPLES: usize = 50;

/// What one run found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome<'a> {
    pub dry_run: bool,
    /// What the job is about: zombie files, rows without a file.
    pub affected: i64,
    pub bytes: i64,
    pub kept: i64,
    /// Some of the affected paths; the first [`MAX_EXAMPLES`] are kept.
    pub examples: &'a [String],
    /// Why the run failed.
    pub error: Option<&'a str>,
}

/// Records the run on a connection of its own, whatever happens to the caller's transaction.
/// Bookkeeping about a job must never make the job itself fail, so a failure is only logged.
pub async fn record_run(pool: &PgPool, node_name: &str, job: &str, directory_name: &str, outcome: &Outcome<'_>) {
    if let Err(error) = try_record_run(pool, node_name, job, directory_name, outcome).await {
        tracing::warn!("Could not record the {job} run for {directory_name}: {error}");
    }
}

async fn try_record_run(
    pool: &PgPool,
    node_name: &str,
    job: &str,
    directory_name: &str,
    outcome: &Outcome<'_>,
) -> sqlx::Result<()> {
    let examples = (!outcome.examples.is_empty())
        .then(|| outcome.examples[..outcome.examples.len().min(MAX_EXAMPLES)].join("\n"));
    sqlx::query(
        "insert into maintenance_run (id, job, directory_name, node_name, ran_at, dry_run, affected, bytes, kept, examples, error)
         values ($1, $2, $3, $4, now(), $5, $6, $7, $8, $9, $10)
         on conflict (job, directory_name) do update set
           node_name = excluded.node_name, ran_at = excluded.ran_at, dry_run = excluded.dry_run,
           affected = excluded.affected, bytes = excluded.bytes, kept = excluded.kept,
           examples = excluded.examples, error = excluded.error",
    )
    .bind(Uuid::new_v4())
    .bind(job)
    .bind(directory_name)
    .bind(node_name)
    .bind(outcome.dry_run)
    .bind(outcome.affected)
    .bind(outcome.bytes)
    .bind(outcome.kept)
    .bind(examples)
    .bind(outcome.error)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn runs(pool: &PgPool) -> sqlx::Result<Vec<MaintenanceRun>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from maintenance_run order by job, directory_name",
        MaintenanceRun::COLUMNS
    )))
    .fetch_all(pool)
    .await
}

/// Puts a scheduled task that failed where an administrator sees it. Only failures are
/// written, plus the first good run after one (which clears the error): most tasks run every
/// few seconds and have nothing to tell.
#[derive(Default)]
pub struct ScheduledFailures {
    failing: std::sync::Mutex<std::collections::BTreeSet<String>>,
}

impl ScheduledFailures {
    pub async fn record(&self, pool: &PgPool, node_name: &str, task: &str, result: &anyhow::Result<()>) {
        match result {
            Err(error) => {
                self.failing.lock().unwrap_or_else(|e| e.into_inner()).insert(task.to_string());
                let text = describe(error);
                let outcome = Outcome { dry_run: true, error: Some(&text), ..Outcome::default() };
                record_run(pool, node_name, SCHEDULED_TASK, task, &outcome).await;
            }
            Ok(()) => {
                let was_failing = self.failing.lock().unwrap_or_else(|e| e.into_inner()).remove(task);
                if was_failing {
                    let outcome = Outcome { dry_run: true, ..Outcome::default() };
                    record_run(pool, node_name, SCHEDULED_TASK, task, &outcome).await;
                }
            }
        }
    }
}

/// The failure with its root cause: the outermost error is often only "error returned from database".
pub fn describe(error: &anyhow::Error) -> String {
    let root = error.root_cause().to_string();
    let outer = error.to_string();
    if outer == root { outer } else { format!("{outer} (caused by {root})") }
}
