//! Lets a scheduled job that fans work out for the whole cluster run on one node per period.
//!
//! Every node fires the same schedule; the first to claim a job name wins, the others see a
//! `last_run_at` inside the interval and skip. The claim outlives the transaction, so a node
//! whose schedule fires a few seconds later than the winner's is kept out as well.

use std::time::Duration;

use sqlx::PgPool;

/// Whether this node should run the job now. Pick `min_interval` shorter than the period, so
/// that clock skew between nodes cannot make a period go unclaimed.
///
/// One upsert, so two nodes firing at the same second cannot both win; `clock_timestamp()`
/// because `now()` is frozen at transaction start.
pub async fn claim(pool: &PgPool, job_name: &str, min_interval: Duration) -> sqlx::Result<bool> {
    let claimed = sqlx::query(
        "insert into scheduled_job_run (name, last_run_at)
         values ($1, clock_timestamp())
         on conflict (name) do update set last_run_at = clock_timestamp()
         where scheduled_job_run.last_run_at < clock_timestamp() - make_interval(secs => $2)",
    )
    .bind(job_name)
    .bind(min_interval.as_secs() as f64)
    .execute(pool)
    .await?
    .rows_affected();
    if claimed == 0 {
        tracing::debug!("Scheduled job {job_name} already claimed by another node within {min_interval:?}");
    }
    Ok(claimed > 0)
}
