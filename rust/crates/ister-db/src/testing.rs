//! A database per test: a copy of the migrated template that `rust/dev/test-services.sh` makes.
//!
//! Tests that need one start with `let Some(db) = TestDb::create().await else { return };`, so
//! they are skipped where `ISTER_TEST_DATABASE` is not set. CI sets it; a run without it is not
//! a run of these tests.

use sqlx::postgres::{PgPool, PgPoolOptions};
use sqlx::{AssertSqlSafe, Connection, Executor, PgConnection};

pub struct TestDb {
    pub pool: PgPool,
    name: String,
    server: String,
}

impl TestDb {
    /// `None` when no test database server is configured.
    pub async fn create() -> Option<Self> {
        let server = std::env::var("ISTER_TEST_DATABASE").ok()?;
        let name = format!("t_{}", uuid::Uuid::new_v4().simple());
        let mut admin = PgConnection::connect(&format!("{server}/ister")).await.expect("the test database server");
        // Copying a template fails while another session is connected to it, and two tests
        // starting at once are exactly that for a moment.
        let mut attempt = 0;
        loop {
            match admin.execute(AssertSqlSafe(format!("create database {name} template ister_template"))).await {
                Ok(_) => break,
                Err(error) if attempt < 50 => {
                    attempt += 1;
                    let _ = error;
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                Err(error) => panic!("creating the test database: {error}"),
            }
        }
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect(&format!("{server}/{name}"))
            .await
            .expect("the fresh test database");
        Some(Self { pool, name, server })
    }

    /// Removes the database again. A test that panics leaves its own behind; the container is
    /// thrown away as a whole.
    pub async fn close(self) {
        self.pool.close().await;
        if let Ok(mut admin) = PgConnection::connect(&format!("{}/ister", self.server)).await {
            let _ = admin.execute(AssertSqlSafe(format!("drop database if exists {} with (force)", self.name))).await;
        }
    }
}
