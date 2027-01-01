mod common;

use common::{admin, api, user};
use serde_json::json;

#[tokio::test]
async fn an_admin_sees_when_the_cluster_jobs_last_ran() {
    let Some(api) = api().await else { return };
    sqlx::query("insert into scheduled_job_run (name, last_run_at) values ('podcast-refresh', '2027-01-01T10:00:00Z'), ('a-job', '2027-01-01T09:30:00.5Z')")
        .execute(&api.db.pool)
        .await
        .unwrap();
    let query = "{ scheduledJobRuns { name lastRunAt } }";
    assert_eq!(api.refusal(query, Some(&user("u"))).await, "FORBIDDEN");
    assert_eq!(
        api.data(query, Some(&admin("boss"))).await["scheduledJobRuns"],
        json!([
            {"name": "a-job", "lastRunAt": "2027-01-01T09:30:00.500Z"},
            {"name": "podcast-refresh", "lastRunAt": "2027-01-01T10:00:00Z"}
        ])
    );
    api.db.close().await;
}
