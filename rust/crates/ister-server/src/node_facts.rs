//! What a node tells the cluster about itself beside what it is doing: its directories with
//! their disk space, and which directories of other nodes it helps with.
//!
//! The heartbeat that carries the facts must not wait for a database or a disk, so a task
//! looks them up every half minute and the heartbeat sends what was found last.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ister_config::Config;
use ister_core::queues::{HelperJob, HelperProperties};
use ister_storage::local_disk;
use ister_wire::messages::{DirectoryFact, HelperDiskFact};
use sqlx::{PgPool, Row};

const REFRESH: Duration = Duration::from_secs(30);

/// The facts that are looked up, as the heartbeat reads them.
#[derive(Clone, Default)]
pub struct Looked {
    directories: Arc<Mutex<Vec<DirectoryFact>>>,
    pub helper_disks: Vec<HelperDiskFact>,
    pub offload_jobs: Vec<String>,
}

impl Looked {
    pub fn from_config(config: &Config) -> anyhow::Result<Self> {
        let helper = HelperProperties::from_config(config)?;
        let names = |jobs: &std::collections::BTreeSet<HelperJob>| {
            let mut names: Vec<String> = jobs.iter().map(|job| job.name().to_string()).collect();
            names.sort();
            names
        };
        let helper_disks = helper
            .disks
            .iter()
            .map(|(name, jobs)| HelperDiskFact {
                name: Some(name.clone()),
                jobs: Some(names(if jobs.is_empty() { &helper.jobs } else { jobs })),
            })
            .collect();
        Ok(Self { directories: Arc::default(), helper_disks, offload_jobs: names(&helper.offload_jobs) })
    }

    pub fn directories(&self) -> Vec<DirectoryFact> {
        self.directories.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// Looks the directories up now and then every half minute, for as long as the server runs.
    /// A lookup that fails keeps what was found before.
    pub async fn keep_fresh(self, pool: PgPool, node_name: String) {
        loop {
            match directories(&pool, &node_name).await {
                Ok(found) => *self.directories.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = found,
                Err(error) => tracing::debug!("Could not refresh node facts: {error}"),
            }
            tokio::time::sleep(REFRESH).await;
        }
    }
}

/// The directories this node serves: its own local ones and the S3 ones it is attached to.
async fn directories(pool: &PgPool, node_name: &str) -> sqlx::Result<Vec<DirectoryFact>> {
    let rows = sqlx::query(
        "select d.name, d.path, d.directory_type, d.storage_kind, l.name as library \
         from directory_entity d \
         join directory_node dn on dn.directory_entity_id = d.id \
         join node_entity n on n.id = dn.node_entity_id \
         left join library_entity l on l.id = d.library_entity_id \
         where n.name = $1 order by d.name",
    )
    .bind(node_name)
    .fetch_all(pool)
    .await?;
    let mut facts = Vec::with_capacity(rows.len());
    for row in rows {
        let path: Option<String> = row.try_get("path")?;
        let kind: Option<String> = row.try_get("storage_kind")?;
        // A bucket has no file system to measure.
        let space = match path.clone().filter(|_| kind.as_deref() != Some("S3")) {
            Some(path) => tokio::task::spawn_blocking(move || space(Path::new(&path))).await.unwrap_or_default(),
            None => Space::default(),
        };
        facts.push(DirectoryFact {
            name: row.try_get("name")?,
            path,
            r#type: row.try_get("directory_type")?,
            library: row.try_get("library")?,
            total_bytes: space.total,
            free_bytes: space.free,
            writable: space.writable,
        });
    }
    Ok(facts)
}

/// The name of this computer where there is no `/proc` to read it from: Windows keeps it in
/// the environment, and everywhere there is a `hostname` program that prints it.
pub fn host_name_without_proc() -> Option<String> {
    let named = |name: String| Some(name.trim().to_string()).filter(|name| !name.is_empty());
    std::env::var("COMPUTERNAME").ok().and_then(named).or_else(|| {
        let output = std::process::Command::new("hostname").stdin(std::process::Stdio::null()).output().ok()?;
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned()).and_then(named)
    })
}

#[derive(Default)]
struct Space {
    total: Option<i64>,
    free: Option<i64>,
    writable: Option<bool>,
}

fn space(path: &Path) -> Space {
    if !path.exists() {
        return Space::default();
    }
    let Some(space) = local_disk::space(path) else { return Space::default() };
    let bytes = |bytes: u64| i64::try_from(bytes).unwrap_or(i64::MAX);
    Space {
        total: Some(bytes(space.total)),
        free: Some(bytes(space.usable)),
        writable: Some(local_disk::is_writable(path)),
    }
}
