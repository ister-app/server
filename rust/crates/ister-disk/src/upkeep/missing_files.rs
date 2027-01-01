//! Finds the rows of a library directory whose file is no longer on the storage.
//!
//! A file that was deleted, renamed or moved by hand leaves its media file, image or subtitle
//! row behind, and a scan only ever adds. This check reports them into `maintenance_run`; it
//! deletes nothing, the administrator decides.
//!
//! Only a node that holds the directory's storage can look. A local directory has one such
//! node; a bucket may have several, of which one per run claims the check.

use std::collections::HashSet;
use std::time::Duration;

use futures_util::TryStreamExt;
use ister_db::rows::Directory;
use ister_domain::maintenance::{self, Outcome};
use ister_domain::jobs;
use ister_storage::ObjectRef;
use ister_storage::directories::{self, TYPE_LIBRARY, is_s3};
use sqlx::PgPool;
use uuid::Uuid;

use crate::deps::DiskDeps;

/// Shorter than a week, so the weekly run is never refused for a claim of the week before.
pub const CLAIM: Duration = Duration::from_secs(12 * 60 * 60);

/// What a check of one directory found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CheckResult {
    /// How many rows were looked at.
    pub checked: i64,
    /// The paths without a file.
    pub missing: Vec<String>,
    /// Why the directory could not be checked.
    pub error: Option<String>,
}

/// Why a check that was asked for by hand does not start.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("No library directory {0}")]
    NoSuchDirectory(Uuid),
    #[error("This node does not hold the storage of directory {0}; ask its serving node")]
    NotHere(Uuid),
    #[error(transparent)]
    Storage(#[from] ister_storage::StorageError),
}

/// Cheap to clone; the clones share which directories are being checked.
#[derive(Clone)]
pub struct MissingFilesCheck {
    deps: DiskDeps,
}

/// `scheduled_job_run.name` holds 64 characters.
pub fn claim_name(directory_name: &str) -> String {
    format!("missing-files:{directory_name}").chars().take(64).collect()
}

impl MissingFilesCheck {
    pub fn new(deps: DiskDeps) -> Self {
        Self { deps }
    }

    /// Checks every library directory this node holds. One that fails does not stop the others.
    pub async fn run_scheduled(&self) -> anyhow::Result<()> {
        for directory in library_directories(&self.deps.pool).await? {
            if !self.deps.write_stores.can_write(&directory).await? {
                continue;
            }
            let checked = async {
                // Of the nodes that share a bucket, one does the listing.
                if is_s3(&directory) && !jobs::claim(&self.deps.pool, &claim_name(&directory.name), CLAIM).await? {
                    return Ok(());
                }
                self.check(directory.id).await.map(|_| ())
            };
            let outcome: anyhow::Result<()> = checked.await;
            if let Err(error) = outcome {
                tracing::error!("Missing-files check failed for directory {}: {error:#}", directory.id);
            }
        }
        Ok(())
    }

    /// Starts a check of one directory beside the caller. False when one is running for it already.
    pub async fn start(&self, directory_id: Uuid) -> Result<bool, StartError> {
        let directory = directories::find_by_id(&self.deps.pool, directory_id)
            .await?
            .filter(|directory| directory.directory_type == TYPE_LIBRARY)
            .ok_or(StartError::NoSuchDirectory(directory_id))?;
        if !self.deps.write_stores.can_write(&directory).await? {
            return Err(StartError::NotHere(directory_id));
        }
        if self.is_running(directory_id) {
            return Ok(false);
        }
        let check = self.clone();
        tokio::spawn(async move {
            if let Err(error) = check.check(directory_id).await {
                tracing::error!("Missing-files check failed for directory {directory_id}: {error:#}");
            }
        });
        Ok(true)
    }

    fn is_running(&self, directory_id: Uuid) -> bool {
        self.deps.scan_state.missing_files_running.lock().unwrap_or_else(|e| e.into_inner()).contains(&directory_id)
    }

    /// Runs the check now and records its outcome. `None` when the directory is not there, or
    /// a check of it is running already.
    pub async fn check(&self, directory_id: Uuid) -> anyhow::Result<Option<CheckResult>> {
        if !self.deps.scan_state.missing_files_running.lock().unwrap_or_else(|e| e.into_inner()).insert(directory_id) {
            return Ok(None);
        }
        let checked = self.check_unguarded(directory_id).await;
        self.deps.scan_state.missing_files_running.lock().unwrap_or_else(|e| e.into_inner()).remove(&directory_id);
        checked
    }

    async fn check_unguarded(&self, directory_id: Uuid) -> anyhow::Result<Option<CheckResult>> {
        let pool = &self.deps.pool;
        let Some(directory) = directories::find_by_id(pool, directory_id).await? else { return Ok(None) };
        // The rows are read first and the storage is looked at afterwards, with no connection
        // held: a sweep over a large directory takes minutes.
        let paths = row_paths(pool, directory_id).await?;
        let result = match self.look(&directory, &paths).await {
            Ok(missing) => CheckResult { checked: paths.len() as i64, missing, error: None },
            // Half a sweep is not a finding.
            Err(error) => CheckResult { checked: 0, missing: Vec::new(), error: Some(error) },
        };
        tracing::info!(
            "Missing-files check for {}: {} of {} rows have no file{}",
            directory.name,
            result.missing.len(),
            result.checked,
            result.error.as_ref().map(|error| format!(" ({error})")).unwrap_or_default()
        );
        let outcome = Outcome {
            dry_run: true,
            affected: result.missing.len() as i64,
            bytes: 0,
            kept: result.checked - result.missing.len() as i64,
            examples: &result.missing,
            error: result.error.as_deref(),
        };
        maintenance::record_run(pool, &self.deps.node.name, maintenance::MISSING_FILES, &directory.name, &outcome)
            .await;
        Ok(Some(result))
    }

    /// The paths without a file, or why the storage could not be looked at.
    async fn look(&self, directory: &Directory, paths: &[String]) -> Result<Vec<String>, String> {
        if is_s3(directory) {
            return self.missing_in_bucket(directory, paths).await.map_err(|error| error.to_string());
        }
        // A disk that is not mounted has none of its files: one problem, not a hundred thousand.
        if !self.deps.files.is_directory(&directory.path).await {
            return Err(format!("the directory root {} is not there (not mounted?)", directory.path));
        }
        let mut missing = Vec::new();
        for path in paths {
            if !self.deps.files.exists(directory, path).await.map_err(|error| error.to_string())? {
                missing.push(path.clone());
            }
        }
        Ok(missing)
    }

    /// One listing of the prefix instead of a request per row.
    async fn missing_in_bucket(&self, directory: &Directory, paths: &[String]) -> ister_storage::Result<Vec<String>> {
        let store = self.deps.registry.for_directory(directory)?;
        let mut keys = HashSet::new();
        let mut objects = store.list(directory.s3_prefix.as_deref().unwrap_or(""));
        while let Some(object) = objects.try_next().await? {
            keys.insert(object.key);
        }
        let mut missing = Vec::new();
        for path in paths {
            if !keys.contains(&ObjectRef::parse(path)?.key) {
                missing.push(path.clone());
            }
        }
        Ok(missing)
    }
}

async fn library_directories(pool: &PgPool) -> sqlx::Result<Vec<Directory>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from directory_entity where directory_type = $1 order by name",
        Directory::COLUMNS
    )))
    .bind(TYPE_LIBRARY)
    .fetch_all(pool)
    .await
}

/// The path of every row that stands for a file of the directory: media files, images, and the
/// subtitle and NFO files beside them.
async fn row_paths(pool: &PgPool, directory_id: Uuid) -> sqlx::Result<Vec<String>> {
    let mut paths = Vec::new();
    for query in [
        "select path from media_file_entity where directory_entity_id = $1 order by path",
        "select path from image_entity where directory_entity_id = $1 and path is not null order by path",
        "select path from other_path_file_entity where directory_entity_id = $1 order by path",
    ] {
        let mut rows = sqlx::query_scalar::<_, String>(query).bind(directory_id).fetch(pool);
        while let Some(path) = rows.try_next().await? {
            paths.push(path);
        }
    }
    Ok(paths)
}
