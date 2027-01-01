use ister_db::rows::ScheduledJobRun;
use serde_json::json;

use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::time::instant;
use crate::ApiResult;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers.query("scheduledJobRuns", scheduled_job_runs);
}

/// When each cluster-wide job last ran, by name.
async fn scheduled_job_runs(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let query = format!("select {} from {} order by name", ScheduledJobRun::COLUMNS, ScheduledJobRun::TABLE);
    let runs: Vec<ScheduledJobRun> = sqlx::query_as(ister_db::sql(query)).fetch_all(&call.state.pool).await?;
    Ok(runs.iter().map(|run| json!({"name": run.name, "lastRunAt": instant(run.last_run_at)})).collect())
}
