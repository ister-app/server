//! Brings the schema up to date as Flyway does, from the same files and into the same history
//! table: a database this server migrated can be handed to Flyway later, and one Flyway
//! migrated can be run by this server.

use std::time::Instant;

use sqlx::{Connection, PgConnection, PgPool};

/// One file of `database/src/main/resources/db/migration`.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: u32,
    pub script: &'static str,
    pub sql: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/migrations.rs"));

impl Migration {
    /// `V12__play_queue_item.sql` → `play queue item`.
    pub fn description(&self) -> String {
        let name = self.script.split_once("__").map_or(self.script, |(_, rest)| rest);
        name.trim_end_matches(".sql").replace('_', " ")
    }

    /// Flyway's checksum: a CRC-32 over the lines of the file without their line ends, and
    /// without a byte order mark.
    pub fn checksum(&self) -> i32 {
        let mut crc = crc32fast::Hasher::new();
        let text = self.sql.strip_prefix('\u{feff}').unwrap_or(self.sql);
        for line in lines(text) {
            crc.update(line.as_bytes());
        }
        crc.finalize() as i32
    }
}

/// The lines as Java's `BufferedReader.readLine` gives them: ended by `\n`, `\r` or `\r\n`.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let end = rest.find(['\n', '\r']).unwrap_or(rest.len());
        let line = &rest[..end];
        let after = &rest[end..];
        rest = if let Some(after) = after.strip_prefix("\r\n") {
            after
        } else if after.is_empty() {
            after
        } else {
            &after[1..]
        };
        Some(line)
    })
}

const HISTORY: &str = r#"
create table if not exists flyway_schema_history (
    installed_rank integer not null constraint flyway_schema_history_pk primary key,
    version varchar(50),
    description varchar(200) not null,
    type varchar(20) not null,
    script varchar(1000) not null,
    checksum integer,
    installed_by varchar(100) not null,
    installed_on timestamp not null default now(),
    execution_time integer not null,
    success boolean not null
);
create index if not exists flyway_schema_history_s_idx on flyway_schema_history (success);
"#;

/// Applies every migration that the database does not have yet, each in a transaction of its
/// own. Answers how many were applied.
pub async fn migrate(pool: &PgPool) -> anyhow::Result<usize> {
    migrate_with(pool, MIGRATIONS).await
}

pub async fn migrate_with(pool: &PgPool, migrations: &[Migration]) -> anyhow::Result<usize> {
    let mut connection = pool.acquire().await?;
    // One at a time, should two servers ever be started on one database.
    sqlx::query("select pg_advisory_lock(7310183548)").execute(&mut *connection).await?;
    let result = migrate_locked(&mut connection, migrations).await;
    let _ = sqlx::query("select pg_advisory_unlock(7310183548)").execute(&mut *connection).await;
    result
}

async fn migrate_locked(connection: &mut PgConnection, migrations: &[Migration]) -> anyhow::Result<usize> {
    sqlx::raw_sql(HISTORY).execute(&mut *connection).await?;
    let applied: Vec<(String, Option<i32>, bool)> = sqlx::query_as(
        "select version, checksum, success from flyway_schema_history where version is not null order by installed_rank",
    )
    .fetch_all(&mut *connection)
    .await?;
    let mut rank: i32 =
        sqlx::query_scalar("select coalesce(max(installed_rank), 0) from flyway_schema_history")
            .fetch_one(&mut *connection)
            .await?;

    let mut count = 0;
    for migration in migrations {
        let version = migration.version.to_string();
        if let Some((_, checksum, success)) = applied.iter().find(|(applied, _, _)| *applied == version) {
            anyhow::ensure!(*success, "migration {} failed earlier and left the schema half changed", migration.script);
            anyhow::ensure!(
                checksum.is_none_or(|checksum| checksum == migration.checksum()),
                "migration {} was applied to this database with other contents than this server has",
                migration.script
            );
            continue;
        }
        let started = Instant::now();
        let mut transaction = connection.begin().await?;
        sqlx::raw_sql(migration.sql)
            .execute(&mut *transaction)
            .await
            .map_err(|error| anyhow::anyhow!("migration {}: {error}", migration.script))?;
        rank += 1;
        sqlx::query(
            "insert into flyway_schema_history \
             (installed_rank, version, description, type, script, checksum, installed_by, execution_time, success) \
             values ($1, $2, $3, 'SQL', $4, $5, current_user, $6, true)",
        )
        .bind(rank)
        .bind(&version)
        .bind(migration.description())
        .bind(migration.script)
        .bind(migration.checksum())
        .bind(i32::try_from(started.elapsed().as_millis()).unwrap_or(i32::MAX))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        tracing::info!("Migrated the database to version {version} ({})", migration.description());
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_migrations_are_all_there_in_order() {
        assert!(MIGRATIONS.len() >= 58);
        assert_eq!(MIGRATIONS[0].script, "V1__initial_schema.sql");
        assert_eq!(MIGRATIONS[0].description(), "initial schema");
        assert!(MIGRATIONS.windows(2).all(|pair| pair[0].version < pair[1].version));
    }

    #[test]
    fn lines_end_as_java_reads_them() {
        assert_eq!(lines("a\nb\r\nc\rd").collect::<Vec<_>>(), ["a", "b", "c", "d"]);
        assert_eq!(lines("a\n\nb\n").collect::<Vec<_>>(), ["a", "", "b"]);
        assert_eq!(lines("").count(), 0);
    }

    #[test]
    fn the_checksum_is_flyways() {
        // CRC-32 of "select 1;select 2;": the line ends do not count.
        let one = Migration { version: 1, script: "V1__a.sql", sql: "select 1;\nselect 2;\n" };
        let other = Migration { version: 1, script: "V1__a.sql", sql: "\u{feff}select 1;\r\nselect 2;" };
        assert_eq!(one.checksum(), other.checksum());
        assert_eq!(one.checksum(), crc32fast::hash(b"select 1;select 2;") as i32);
    }
}
