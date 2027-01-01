//! The server's tables as Rust types.
//!
//! The schema belongs to the Flyway migrations (`database/src/main/resources/db/migration`),
//! which stay the only way it changes for as long as a Java node may run in the cluster. This
//! crate only describes what they leave behind. Queries live with the code that needs them;
//! here are the rows they read and write.

pub mod decimal;
pub mod rows;
#[cfg(feature = "test-util")]
pub mod testing;

pub use sqlx::PgPool;

/// A query whose text is put together at run time from the constants of [`rows`] (table and
/// column names), never from input.
pub fn sql(text: String) -> sqlx::AssertSqlSafe<String> {
    sqlx::AssertSqlSafe(text)
}
