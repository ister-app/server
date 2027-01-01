mod common;

use common::{admin, api, user};
use serde_json::json;

#[tokio::test]
async fn an_admin_reads_what_is_incomplete_and_what_maintenance_found() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let library: uuid::Uuid = sqlx::query_scalar(
        "insert into library_entity (id, date_created, date_updated, name, library_type) values (gen_random_uuid(), now(), now(), 'Films', 'MOVIE') returning id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let movie: uuid::Uuid = sqlx::query_scalar(
        "insert into movie_entity (id, date_created, date_updated, library_entity_id, name, release_year) values (gen_random_uuid(), now(), now(), $1, 'Aurora', 2024) returning id",
    )
    .bind(library)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "insert into maintenance_run (id, job, directory_name, node_name, ran_at, dry_run, affected, bytes, kept, examples, error)
         values (gen_random_uuid(), 'CACHE_CLEANUP', 'cache', 'a', '2027-01-01T03:00:00Z', true, 2, 5000000000, 7, E'one.jpg\ntwo.jpg', null)",
    )
    .execute(pool)
    .await
    .unwrap();

    let boss = admin("boss");
    let query = "{ consistencyReport(check: ITEMS_WITHOUT_METADATA, limit: 5) { check total items { type id title } } }";
    assert_eq!(api.refusal(query, Some(&user("u"))).await, "FORBIDDEN");
    assert_eq!(
        api.data(query, Some(&boss)).await["consistencyReport"],
        json!({"check": "ITEMS_WITHOUT_METADATA", "total": 1, "items": [{"type": "MOVIE", "id": movie.to_string(), "title": "Aurora (2024)"}]})
    );
    let runs = "{ maintenanceRuns { job directoryName nodeName ranAt dryRun affected bytes kept examples error } }";
    assert_eq!(api.refusal(runs, None).await, "UNAUTHORIZED");
    assert_eq!(
        api.data(runs, Some(&boss)).await["maintenanceRuns"],
        json!([{
            "job": "CACHE_CLEANUP", "directoryName": "cache", "nodeName": "a", "ranAt": "2027-01-01T03:00:00Z",
            "dryRun": true, "affected": 2, "bytes": 5000000000.0, "kept": 7, "examples": ["one.jpg", "two.jpg"], "error": null
        }])
    );
    api.db.close().await;
}
