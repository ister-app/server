//! The migrations against a real PostgreSQL. Runs when `ISTER_TEST_DATABASE` names one, as
//! `rust/dev/test-services.sh` prints it; skipped otherwise.

use ister_standalone::migrate::{MIGRATIONS, Migration, migrate, migrate_with};
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, Connection, Executor, PgConnection, PgPool};

struct Empty {
    pool: PgPool,
    name: String,
    server: String,
}

impl Empty {
    async fn create() -> Option<Self> {
        let server = std::env::var("ISTER_TEST_DATABASE").ok()?;
        let name = format!("m_{}", uuid::Uuid::new_v4().simple());
        let mut admin = PgConnection::connect(&format!("{server}/ister")).await.unwrap();
        admin.execute(AssertSqlSafe(format!("create database {name}"))).await.unwrap();
        let pool = PgPoolOptions::new().max_connections(4).connect(&format!("{server}/{name}")).await.unwrap();
        Some(Self { pool, name, server })
    }

    async fn drop(self) {
        self.pool.close().await;
        let mut admin = PgConnection::connect(&format!("{}/ister", self.server)).await.unwrap();
        admin.execute(AssertSqlSafe(format!("drop database {} with (force)", self.name))).await.unwrap();
    }
}

/// Every column of the schema, as text to compare.
async fn columns(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "select table_name || '.' || column_name || ' ' || data_type || ' ' || is_nullable \
         from information_schema.columns \
         where table_schema = 'public' and table_name <> 'flyway_schema_history' \
         order by 1",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn an_empty_database_gets_the_schema_and_its_history_once() {
    let Some(empty) = Empty::create().await else { return };

    assert_eq!(migrate(&empty.pool).await.unwrap(), MIGRATIONS.len());
    assert_eq!(migrate(&empty.pool).await.unwrap(), 0);

    let history: Vec<(i32, String, String, String, bool)> = sqlx::query_as(
        "select installed_rank, version, description, script, success from flyway_schema_history order by installed_rank",
    )
    .fetch_all(&empty.pool)
    .await
    .unwrap();
    assert_eq!(history.len(), MIGRATIONS.len());
    assert_eq!(history[0], (1, "1".into(), "initial schema".into(), "V1__initial_schema.sql".into(), true));

    // The same schema as the one the tests of every other crate run on.
    let template = PgPoolOptions::new()
        .max_connections(1)
        .connect(&format!("{}/ister_template", empty.server))
        .await
        .unwrap();
    let migrated = columns(&empty.pool).await;
    assert!(migrated.len() > 100);
    assert_eq!(migrated, columns(&template).await);
    template.close().await;
    empty.drop().await;
}

#[tokio::test]
async fn a_failing_migration_leaves_nothing_behind_and_a_changed_one_is_refused() {
    let Some(empty) = Empty::create().await else { return };
    let good = Migration { version: 1, script: "V1__one.sql", sql: "create table one (id integer);" };
    let bad = Migration {
        version: 2,
        script: "V2__two.sql",
        sql: "create table two (id integer);\ninsert into no_such_table values (1);",
    };

    let error = migrate_with(&empty.pool, &[good, bad]).await.unwrap_err();
    assert!(error.to_string().contains("V2__two.sql"), "{error}");
    let tables: Vec<String> = sqlx::query_scalar(
        "select table_name::text from information_schema.tables where table_schema = 'public' order by 1",
    )
    .fetch_all(&empty.pool)
    .await
    .unwrap();
    assert_eq!(tables, ["flyway_schema_history", "one"]);

    let changed = Migration { sql: "create table one (id bigint);", ..good };
    let error = migrate_with(&empty.pool, &[changed]).await.unwrap_err();
    assert!(error.to_string().contains("other contents"), "{error}");
    empty.drop().await;
}
