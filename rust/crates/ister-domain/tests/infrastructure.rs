use std::time::Duration;

use chrono::Utc;
use ister_db::testing::TestDb;
use ister_domain::{jobs, maintenance, nodes, tokens};
use uuid::Uuid;

async fn user(db: &TestDb) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into user_entity (id, date_created, date_updated, external_id, name, email)
         values ($1, now(), now(), $2, 'User', 'user@example.org')",
    )
    .bind(id)
    .bind(id.to_string())
    .execute(&db.pool)
    .await
    .unwrap();
    id
}

#[tokio::test]
async fn node_tokens_are_separate_for_reading_and_writing() {
    let Some(db) = TestDb::create().await else { return };
    let download = tokens::create_node_download_token(&db.pool).await.unwrap();
    let upload = tokens::create_node_upload_token(&db.pool).await.unwrap();
    assert!(download.download && !download.upload && download.user_entity_id.is_none());
    assert!(upload.upload && !upload.download);
    assert!(download.expires_at > Utc::now() + chrono::Duration::hours(13));

    let found = tokens::validate(&db.pool, &download.token.to_string()).await.unwrap().unwrap();
    assert_eq!(found.id, download.id);
    assert!(tokens::validate(&db.pool, "not-a-token").await.unwrap().is_none());
    assert!(tokens::validate(&db.pool, &Uuid::new_v4().to_string()).await.unwrap().is_none());
    db.close().await;
}

#[tokio::test]
async fn an_expired_token_is_not_valid_and_is_swept() {
    let Some(db) = TestDb::create().await else { return };
    let token = tokens::create_token(&db.pool, user(&db).await).await.unwrap();
    sqlx::query("update stream_token_entity set expires_at = now() - interval '1 minute' where id = $1")
        .bind(token.id)
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(tokens::validate(&db.pool, &token.token.to_string()).await.unwrap().is_none());
    assert_eq!(tokens::delete_expired(&db.pool).await.unwrap(), 1);
    db.close().await;
}

#[tokio::test]
async fn a_device_has_one_backup_token() {
    let Some(db) = TestDb::create().await else { return };
    let user = user(&db).await;
    let ttl = chrono::Duration::days(365);
    let first = tokens::create_backup_token(&db.pool, user, "phone", ttl).await.unwrap();
    let second = tokens::create_backup_token(&db.pool, user, "phone", ttl).await.unwrap();
    let other = tokens::create_backup_token(&db.pool, user, "tablet", ttl).await.unwrap();
    assert!(second.backup && second.device_id.as_deref() == Some("phone"));
    assert!(tokens::validate(&db.pool, &first.token.to_string()).await.unwrap().is_none());
    assert!(tokens::validate(&db.pool, &second.token.to_string()).await.unwrap().is_some());

    // Close to its full life already: not written again.
    tokens::extend_backup_token(&db.pool, &second.token.to_string(), ttl).await.unwrap();
    let same = tokens::validate(&db.pool, &second.token.to_string()).await.unwrap().unwrap();
    assert_eq!(same.expires_at, second.expires_at);
    // Used again weeks later: pushed out.
    sqlx::query("update stream_token_entity set expires_at = now() + interval '300 days' where id = $1")
        .bind(second.id)
        .execute(&db.pool)
        .await
        .unwrap();
    tokens::extend_backup_token(&db.pool, &second.token.to_string(), ttl).await.unwrap();
    let extended = tokens::validate(&db.pool, &second.token.to_string()).await.unwrap().unwrap();
    assert!(extended.expires_at > Utc::now() + chrono::Duration::days(364));

    tokens::revoke_backup_tokens(&db.pool, user, "phone").await.unwrap();
    assert!(tokens::validate(&db.pool, &second.token.to_string()).await.unwrap().is_none());
    assert!(tokens::validate(&db.pool, &other.token.to_string()).await.unwrap().is_some());
    db.close().await;
}

#[tokio::test]
async fn a_node_keeps_one_row_with_its_present_url() {
    let Some(db) = TestDb::create().await else { return };
    let created = nodes::update_or_create(&db.pool, "a", "http://a:8080", "1.0.0").await.unwrap();
    let updated = nodes::update_or_create(&db.pool, "a", "http://a:9090", "1.1.0").await.unwrap();
    assert_eq!(created.id, updated.id);
    assert_eq!(updated.url, "http://a:9090");
    assert_eq!(nodes::find_by_name(&db.pool, "a").await.unwrap().unwrap().version.as_deref(), Some("1.1.0"));
    assert_eq!(nodes::find_by_id(&db.pool, created.id).await.unwrap().unwrap().name, "a");
    assert!(nodes::find_by_name(&db.pool, "b").await.unwrap().is_none());
    db.close().await;
}

#[tokio::test]
async fn a_job_is_claimed_by_one_node_per_interval() {
    let Some(db) = TestDb::create().await else { return };
    assert!(jobs::claim(&db.pool, "rebuild", Duration::from_secs(3600)).await.unwrap());
    assert!(!jobs::claim(&db.pool, "rebuild", Duration::from_secs(3600)).await.unwrap());
    assert!(jobs::claim(&db.pool, "other", Duration::from_secs(3600)).await.unwrap());
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(jobs::claim(&db.pool, "rebuild", Duration::ZERO).await.unwrap());
    db.close().await;
}

#[tokio::test]
async fn the_last_run_of_a_job_replaces_the_one_before() {
    let Some(db) = TestDb::create().await else { return };
    let examples: Vec<String> = (0..60).map(|i| format!("/cache/{i}.jpg")).collect();
    let first = maintenance::Outcome { dry_run: true, affected: 60, bytes: 1024, kept: 5, examples: &examples, error: None };
    maintenance::record_run(&db.pool, "node-a", maintenance::CACHE_CLEANUP, "disk1", &first).await;
    let failed = maintenance::Outcome { error: Some("disk gone"), ..maintenance::Outcome::default() };
    maintenance::record_run(&db.pool, "node-b", maintenance::CACHE_CLEANUP, "disk1", &failed).await;
    maintenance::record_run(&db.pool, "node-a", maintenance::MISSING_FILES, "disk1", &first).await;

    let runs = maintenance::runs(&db.pool).await.unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!((runs[0].job.as_str(), runs[0].node_name.as_str()), ("CACHE_CLEANUP", "node-b"));
    assert_eq!(runs[0].error.as_deref(), Some("disk gone"));
    assert_eq!(runs[0].examples, None);
    assert_eq!(runs[1].examples.as_ref().unwrap().lines().count(), maintenance::MAX_EXAMPLES);
    db.close().await;
}

#[tokio::test]
async fn a_failed_scheduled_task_is_recorded_and_cleared_by_the_next_good_run() {
    let Some(db) = TestDb::create().await else { return };
    let failures = maintenance::ScheduledFailures::default();
    failures.record(&db.pool, "n", "Sweep.run", &Ok(())).await;
    assert!(maintenance::runs(&db.pool).await.unwrap().is_empty());

    let error = anyhow::anyhow!("relation does not exist").context("sweeping");
    failures.record(&db.pool, "n", "Sweep.run", &Err(error)).await;
    let runs = maintenance::runs(&db.pool).await.unwrap();
    assert_eq!(runs[0].error.as_deref(), Some("sweeping (caused by relation does not exist)"));

    failures.record(&db.pool, "n", "Sweep.run", &Ok(())).await;
    assert_eq!(maintenance::runs(&db.pool).await.unwrap()[0].error, None);
    db.close().await;
}
