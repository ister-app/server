//! What the routes of this crate work with.

use std::sync::Arc;

use ister_config::Config;
use ister_disk::DiskDeps;
use ister_domain::library_access::LibraryAccess;
use sqlx::PgPool;

/// Shared by every family of routes. A family builds what it needs more from these, in its own
/// module (`games::saves(&deps)` and the like): this struct does not grow a field per service.
pub struct FilesDeps {
    /// Storage, the cache store, the write stores, the publisher, ffmpeg: as the handlers have them.
    pub disk: DiskDeps,
    /// The one cache of who may see which library, shared with the API.
    pub library_access: Arc<LibraryAccess>,
    /// The dead letters of the cluster, for the diagnosis of a path. Without it the
    /// diagnosis opens a connection of its own.
    pub dead_letters: Option<ister_core::messaging::DeadLetters>,
}

impl FilesDeps {
    pub fn new(disk: DiskDeps, library_access: Arc<LibraryAccess>) -> Arc<Self> {
        Arc::new(Self { disk, library_access, dead_letters: None })
    }

    /// As [`FilesDeps::new`], sharing the server's view of the dead letters.
    pub fn with_dead_letters(
        disk: DiskDeps,
        library_access: Arc<LibraryAccess>,
        dead_letters: ister_core::messaging::DeadLetters,
    ) -> Arc<Self> {
        Arc::new(Self { disk, library_access, dead_letters: Some(dead_letters) })
    }

    pub fn pool(&self) -> &PgPool {
        &self.disk.pool
    }

    pub fn config(&self) -> &Config {
        &self.disk.config
    }
}
