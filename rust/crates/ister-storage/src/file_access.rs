//! Storage-agnostic reads of a directory's file by its stored path: the local filesystem for a
//! LOCAL directory, the directory's [`crate::ObjectStore`] for S3. For anything that needs a
//! real file (zip, pdf, external tools) use [`crate::LocalCopy`] instead.

use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ister_db::rows::Directory;

use crate::fs_util;
use crate::object_store::{Body, ObjectRef, ObjectStat};
use crate::registry::ObjectStoreRegistry;
use crate::{Result, StorageError};

#[derive(Clone)]
pub struct FileAccess {
    registry: Arc<ObjectStoreRegistry>,
}

impl FileAccess {
    pub fn new(registry: Arc<ObjectStoreRegistry>) -> Self {
        Self { registry }
    }

    pub async fn exists(&self, directory: &Directory, path: &str) -> Result<bool> {
        if ObjectRef::is_s3_uri(path) {
            return Ok(self.registry.for_directory(directory)?.stat(&ObjectRef::parse(path)?.key).await?.is_some());
        }
        Ok(fs_util::exists(Path::new(path)).await)
    }

    /// Whether the path is a folder; object storage has none, so always false there.
    pub async fn is_directory(&self, path: &str) -> bool {
        !ObjectRef::is_s3_uri(path) && fs_util::is_directory(Path::new(path)).await
    }

    /// Size and timestamps; `None` when the file is gone.
    pub async fn stat(&self, directory: &Directory, path: &str) -> Result<Option<ObjectStat>> {
        if ObjectRef::is_s3_uri(path) {
            return self.registry.for_directory(directory)?.stat(&ObjectRef::parse(path)?.key).await;
        }
        if !fs_util::exists(Path::new(path)).await {
            return Ok(None);
        }
        let metadata = tokio::fs::metadata(path).await?;
        Ok(Some(ObjectStat {
            key: path.to_string(),
            size: metadata.len(),
            last_modified: fs_util::modified(&metadata),
            etag: None,
            content_type: None,
        }))
    }

    /// Creation time where the storage has one, else the modification time. S3 has no creation
    /// time, and neither has every filesystem.
    pub async fn creation_time(path: &str, stat: &ObjectStat) -> Result<Option<DateTime<Utc>>> {
        if ObjectRef::is_s3_uri(path) {
            return Ok(stat.last_modified);
        }
        let metadata = tokio::fs::metadata(path).await?;
        Ok(metadata.created().ok().map(DateTime::from).or_else(|| fs_util::modified(&metadata)))
    }

    /// Whether something was deleted.
    pub async fn delete(&self, directory: &Directory, path: &str) -> Result<bool> {
        if ObjectRef::is_s3_uri(path) {
            return self.registry.for_directory(directory)?.delete(&ObjectRef::parse(path)?.key).await;
        }
        Ok(fs_util::delete_if_exists(Path::new(path)).await?)
    }

    /// The store an S3 directory is in, for whoever needs more of it than this type offers
    /// (a part of an object).
    pub fn store_of(&self, directory: &Directory) -> Result<Arc<dyn crate::object_store::ObjectStore>> {
        self.registry.for_directory(directory)
    }

    pub async fn open(&self, directory: &Directory, path: &str) -> Result<Body> {
        if ObjectRef::is_s3_uri(path) {
            return self.registry.for_directory(directory)?.open(&ObjectRef::parse(path)?.key).await;
        }
        let file = tokio::fs::File::open(path).await.map_err(StorageError::Io)?;
        Ok(Box::pin(file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeObjectStore;
    use crate::testing::{local_directory, read_all, registry_of, s3_directory};

    #[tokio::test]
    async fn a_local_file_is_read_from_the_filesystem() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("Show (2019)").join("s01e01.mkv");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "matroska").unwrap();
        let path = path.to_str().unwrap();
        let directory = local_directory("shows", tmp.path().to_str().unwrap());
        let access = FileAccess::new(Arc::new(ObjectStoreRegistry::default()));

        assert!(access.exists(&directory, path).await.unwrap());
        assert!(!access.is_directory(path).await);
        assert!(access.is_directory(tmp.path().join("Show (2019)").to_str().unwrap()).await);
        let stat = access.stat(&directory, path).await.unwrap().unwrap();
        assert_eq!(stat.key, path);
        assert_eq!(stat.size, 8);
        assert!(stat.last_modified.is_some());
        assert_eq!(stat.etag, None);
        assert!(FileAccess::creation_time(path, &stat).await.unwrap().is_some());
        assert_eq!(read_all(access.open(&directory, path).await.unwrap()).await, b"matroska");

        assert!(access.delete(&directory, path).await.unwrap());
        assert!(!access.delete(&directory, path).await.unwrap());
        assert!(!access.exists(&directory, path).await.unwrap());
        assert_eq!(access.stat(&directory, path).await.unwrap(), None);
        assert!(access.open(&directory, path).await.err().unwrap().is_not_found());
    }

    #[tokio::test]
    async fn an_s3_path_is_read_from_the_store_of_its_directory() {
        let store = Arc::new(FakeObjectStore::new("media"));
        store.insert("shows/Show (2019)/s01e01.mkv", "matroska");
        let access = FileAccess::new(registry_of("garage", store.clone()));
        let directory = s3_directory("shows-s3", "s3://media/shows", "garage");
        let path = "s3://media/shows/Show (2019)/s01e01.mkv";

        assert!(access.exists(&directory, path).await.unwrap());
        assert!(!access.is_directory("s3://media/shows/Show (2019)").await);
        let stat = access.stat(&directory, path).await.unwrap().unwrap();
        assert_eq!(stat.key, "shows/Show (2019)/s01e01.mkv");
        assert_eq!(stat.size, 8);
        // no creation time in object storage: the modification time stands in
        assert_eq!(FileAccess::creation_time(path, &stat).await.unwrap(), stat.last_modified);
        assert_eq!(read_all(access.open(&directory, path).await.unwrap()).await, b"matroska");

        assert!(access.delete(&directory, path).await.unwrap());
        assert!(!access.delete(&directory, path).await.unwrap());
        assert!(!access.exists(&directory, path).await.unwrap());
        assert!(access.open(&directory, path).await.err().unwrap().is_not_found());
    }

    #[tokio::test]
    async fn an_s3_path_of_a_directory_without_a_connection_here_is_refused() {
        let access = FileAccess::new(Arc::new(ObjectStoreRegistry::default()));
        let directory = s3_directory("shows-s3", "s3://media/shows", "garage");
        assert!(matches!(access.exists(&directory, "s3://media/shows/a.mkv").await, Err(StorageError::State(_))));
    }
}
