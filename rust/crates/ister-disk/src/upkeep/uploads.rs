//! Ends uploads nobody is sending chunks to any more, and removes what they staged: a closed
//! browser tab must not leave 30 GB of part files on the media disk, nor keep claiming the
//! target paths and the space it was promised.
//!
//! Runs on every node; each ends the sessions whose storage it can reach (its own local
//! directories, and buckets it has the connection for). Ending a session twice changes nothing,
//! so two nodes attached to one bucket racing for a session is harmless. A bucket's sessions
//! are cleaned from their rows (key and upload id), not from a listing: not every S3 server
//! lists pending multipart uploads by prefix.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ister_config::ConfigError;
use ister_db::rows::{Directory, UploadSession};
use ister_storage::directories::{self, TYPE_LIBRARY, is_s3};
use ister_storage::{STAGING_DIR, Staged};
use sqlx::PgPool;
use uuid::Uuid;

use crate::deps::DiskDeps;

const SESSION_ACTIVE: &str = "ACTIVE";
const SESSION_EXPIRED: &str = "EXPIRED";
const FILE_FAILED: &str = "FAILED";
/// The states in which a file still claims its target path.
const FILE_ACTIVE: [&str; 2] = ["PENDING", "UPLOADING"];
const PHOTO_UPLOAD_ACTIVE: &str = "ACTIVE";

pub struct UploadCleanup {
    deps: DiskDeps,
    /// `app.ister.upload.session-idle-timeout`.
    session_idle_timeout: Duration,
}

impl UploadCleanup {
    pub fn new(deps: DiskDeps, session_idle_timeout: Duration) -> Self {
        Self { deps, session_idle_timeout }
    }

    pub fn from_config(deps: DiskDeps) -> Result<Self, ConfigError> {
        let session_idle_timeout = deps.config.duration_or(
            "app.ister.upload.session-idle-timeout",
            Duration::from_millis(1),
            Duration::from_secs(24 * 60 * 60),
        )?;
        Ok(Self::new(deps, session_idle_timeout))
    }

    pub async fn run(&self) -> anyhow::Result<()> {
        self.expire_idle_sessions(Utc::now()).await?;
        self.remove_orphan_staging().await
    }

    /// Ends the sessions that received nothing since `now` minus the idle timeout. A session
    /// that cannot be ended is logged and does not keep the others alive.
    pub async fn expire_idle_sessions(&self, now: DateTime<Utc>) -> anyhow::Result<()> {
        let idle: Vec<Uuid> = sqlx::query_scalar(
            "select id from upload_session where status = $1 and last_activity_at < $2 order by last_activity_at",
        )
        .bind(SESSION_ACTIVE)
        .bind(now - self.session_idle_timeout)
        .fetch_all(&self.deps.pool)
        .await?;
        for session_id in idle {
            if let Err(error) = self.expire(session_id).await {
                tracing::warn!("Could not expire upload session {session_id}: {error:#}");
            }
        }
        Ok(())
    }

    /// Ends one session and removes what it staged, when this node can reach its storage; the
    /// node that can takes a session this one cannot. Whether it was ended here.
    async fn expire(&self, session_id: Uuid) -> anyhow::Result<bool> {
        let pool = &self.deps.pool;
        let Some(session) = find_session(pool, session_id).await?.filter(|s| s.status == SESSION_ACTIVE) else {
            return Ok(false);
        };
        let Some(directory) = directories::find_by_id(pool, session.directory_entity_id).await? else {
            return Ok(false);
        };
        if !self.deps.write_stores.can_write(&directory).await? {
            return Ok(false);
        }
        let store = self.deps.write_stores.store_for(&directory).await?;
        let files: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
            "select id, target_path, s3_upload_id from upload_file
             where upload_session_id = $1 and status = any($2) order by target_path",
        )
        .bind(session_id)
        .bind(&FILE_ACTIVE[..])
        .fetch_all(pool)
        .await?;
        // The storage first, with no transaction open; the rows say so afterwards.
        let mut discarded = Vec::with_capacity(files.len());
        for (file_id, target_path, upload_id) in files {
            let staged = Staged { session_id, file_id, target_path, upload_id };
            if let Err(error) = store.abort(&staged).await {
                tracing::warn!("Could not discard staged bytes of {}: {error}", staged.target_path);
            }
            discarded.push(file_id);
        }
        if let Err(error) = store.abort_session(session_id).await {
            tracing::warn!("Could not remove the staging folder of session {session_id}: {error}");
        }
        let now = Utc::now();
        let mut tx = pool.begin().await?;
        sqlx::query(
            "update upload_file set status = $1, date_updated = $2, version = version + 1
             where id = any($3) and status = any($4)",
        )
        .bind(FILE_FAILED)
        .bind(now)
        .bind(&discarded)
        .bind(&FILE_ACTIVE[..])
        .execute(&mut *tx)
        .await?;
        let ended = sqlx::query("update upload_session set status = $1, date_updated = $2 where id = $3 and status = $4")
            .bind(SESSION_EXPIRED)
            .bind(now)
            .bind(session_id)
            .bind(SESSION_ACTIVE)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        if ended > 0 {
            tracing::info!("Upload session {session_id} {SESSION_EXPIRED}");
        }
        Ok(ended > 0)
    }

    /// Removes the staging folders without an active upload: left by a row that went another
    /// way (its directory was deleted and made again, a database restore). Only a local
    /// directory has folders.
    pub async fn remove_orphan_staging(&self) -> anyhow::Result<()> {
        let pool = &self.deps.pool;
        let active: HashSet<String> = sqlx::query_scalar::<_, Uuid>("select id from upload_session where status = $1")
            .bind(SESSION_ACTIVE)
            .fetch_all(pool)
            .await?
            .into_iter()
            .map(|id| id.to_string())
            .collect();
        let node = self.deps.node.get_or_create(pool).await?;
        for directory in directories::find_by_type_and_node(pool, TYPE_LIBRARY, node.id).await? {
            if is_s3(&directory) {
                continue;
            }
            if let Err(error) = self.sweep_staging(&directory, &active).await {
                tracing::warn!("Could not sweep the upload staging of {}: {error:#}", directory.name);
            }
        }
        Ok(())
    }

    async fn sweep_staging(&self, directory: &Directory, active: &HashSet<String>) -> anyhow::Result<()> {
        let staging = Path::new(&directory.path).join(STAGING_DIR);
        if !tokio::fs::metadata(&staging).await.is_ok_and(|metadata| metadata.is_dir()) {
            return Ok(());
        }
        let mut folders = Vec::new();
        let mut entries = tokio::fs::read_dir(&staging).await?;
        while let Some(entry) = entries.next_entry().await? {
            if tokio::fs::metadata(entry.path()).await.is_ok_and(|metadata| metadata.is_dir()) {
                folders.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        for name in folders {
            // A folder that is not named like an upload is not ours to remove.
            let Ok(id) = Uuid::parse_str(&name) else { continue };
            if name != id.to_string() || active.contains(&name) || is_active_now(&self.deps.pool, id).await? {
                continue;
            }
            tracing::info!("Removing orphan upload staging {}", staging.join(&name).display());
            self.deps.write_stores.store_for(directory).await?.abort_session(id).await?;
        }
        Ok(())
    }
}

async fn find_session(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<UploadSession>> {
    sqlx::query_as(ister_db::sql(format!("select {} from upload_session where id = $1", UploadSession::COLUMNS)))
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Asked again right before deleting: an upload that began after the set of active sessions was
/// read must keep its folder. A user's photo upload stages under its own id in the same folder.
async fn is_active_now(pool: &PgPool, id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "select exists (select 1 from photo_upload_entity where id = $1 and status = $2)
             or exists (select 1 from upload_session where id = $1 and status = $3)",
    )
    .bind(id)
    .bind(PHOTO_UPLOAD_ACTIVE)
    .bind(SESSION_ACTIVE)
    .fetch_one(pool)
    .await
}
