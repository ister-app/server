//! The Ludusavi manifest in the cache store, where every node of the cluster finds it.

use std::sync::Arc;

use async_trait::async_trait;
use ister_storage::{CacheDirectoryResolver, FileAccess};
use tokio::io::AsyncReadExt;

use super::ludusavi::{CACHE_KEY, CONTENT_TYPE, ManifestStore, StoredManifest};

pub struct CacheManifestStore {
    cache: Arc<CacheDirectoryResolver>,
    file_access: FileAccess,
}

impl CacheManifestStore {
    pub fn new(cache: Arc<CacheDirectoryResolver>, file_access: FileAccess) -> Self {
        Self { cache, file_access }
    }
}

#[async_trait]
impl ManifestStore for CacheManifestStore {
    async fn stat(&self) -> anyhow::Result<Option<StoredManifest>> {
        let store = self.cache.store().await?;
        let stat = store.stat(&store.path_for(CACHE_KEY)).await?;
        Ok(stat.map(|stat| StoredManifest { last_modified: stat.last_modified.map(Into::into) }))
    }

    async fn read(&self) -> anyhow::Result<Vec<u8>> {
        let store = self.cache.store().await?;
        let mut body = self.file_access.open(store.directory(), &store.path_for(CACHE_KEY)).await?;
        let mut bytes = Vec::new();
        body.read_to_end(&mut bytes).await?;
        Ok(bytes)
    }

    async fn write(&self, manifest: &[u8]) -> anyhow::Result<()> {
        let store = self.cache.store().await?;
        store.write_bytes(CACHE_KEY, manifest.to_vec(), Some(CONTENT_TYPE)).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::World;
    use std::time::{Duration, SystemTime};

    fn subject(world: &World) -> CacheManifestStore {
        CacheManifestStore::new(world.deps.cache.clone(), world.deps.file_access.clone())
    }

    #[tokio::test]
    async fn a_manifest_that_was_written_is_found_and_read_back() {
        let Some(world) = World::create().await else { return };
        let store = subject(&world);
        assert_eq!(store.stat().await.unwrap(), None, "nothing is there yet");
        assert!(store.read().await.is_err());

        store.write(b"Celeste:\n  files: {}\n").await.unwrap();

        let on_disk = world.cache_path().join(CACHE_KEY);
        assert_eq!(tokio::fs::read(&on_disk).await.unwrap(), b"Celeste:\n  files: {}\n");
        let stat = store.stat().await.unwrap().expect("the manifest");
        let written = stat.last_modified.expect("a moment it was written at");
        let age = SystemTime::now().duration_since(written).unwrap_or_default();
        assert!(age < Duration::from_secs(60), "written just now, not {age:?} ago");
        assert_eq!(store.read().await.unwrap(), b"Celeste:\n  files: {}\n");

        // A newer manifest takes the place of the older one.
        store.write(b"newer").await.unwrap();
        assert_eq!(store.read().await.unwrap(), b"newer");
        world.close().await;
    }

    #[tokio::test]
    async fn without_a_cache_directory_every_call_fails() {
        let Some(world) = World::create().await else { return };
        sqlx::query("delete from directory_entity where id = $1")
            .bind(world.cache_directory.id)
            .execute(world.pool())
            .await
            .unwrap();
        let store = subject(&world);
        assert!(store.stat().await.is_err());
        assert!(store.read().await.is_err());
        assert!(store.write(b"x").await.is_err());
        world.close().await;
    }
}
