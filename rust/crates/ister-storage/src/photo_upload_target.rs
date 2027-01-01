//! Where photo uploads land: the directory named by `app.ister.photos.upload-directory`, else
//! the first directory of a PHOTO library. Shared by the upload endpoints and the configuration
//! the clients read, so both name the same node.

use ister_config::{Config, ConfigError};
use ister_db::PgPool;
use ister_db::rows::Directory;

use crate::directories;
use crate::library_write::LibraryWriteStoreResolver;
use crate::path_strings::{is_blank, strip};
use crate::Result;

const LIBRARY_TYPE_PHOTO: &str = "PHOTO";

pub struct PhotoUploadTarget {
    pool: PgPool,
    upload_directory: String,
}

impl PhotoUploadTarget {
    pub fn new(pool: PgPool, upload_directory: impl Into<String>) -> Self {
        Self { pool, upload_directory: upload_directory.into() }
    }

    pub fn from_config(config: &Config, pool: PgPool) -> std::result::Result<Self, ConfigError> {
        Ok(Self::new(pool, config.string_or("app.ister.photos.upload-directory", "")?))
    }

    pub async fn photo_directories(&self) -> Result<Vec<Directory>> {
        directories::find_library_directories_by_library_type(&self.pool, LIBRARY_TYPE_PHOTO).await
    }

    pub async fn directory(&self) -> Result<Option<Directory>> {
        let mut directories = self.photo_directories().await?.into_iter();
        if !is_blank(&self.upload_directory) {
            let configured = strip(&self.upload_directory);
            return Ok(directories.find(|directory| directory.name == configured));
        }
        Ok(directories.next())
    }

    /// The URL of the node a client sends its uploads to; `None` without a PHOTO library.
    pub async fn node_url(&self, resolver: &LibraryWriteStoreResolver) -> Result<Option<String>> {
        match self.directory().await? {
            Some(directory) => Ok(Some(resolver.serving_node(&directory).await?.url)),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::ThisNode;
    use crate::registry::ObjectStoreRegistry;
    use ister_db::testing::TestDb;
    use std::sync::Arc;
    use uuid::Uuid;

    async fn insert_node(pool: &PgPool, name: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query("insert into node_entity (id, date_created, date_updated, name, url) values ($1, now(), now(), $2, $3)")
            .bind(id)
            .bind(name)
            .bind(format!("http://{name}:8080"))
            .execute(pool)
            .await
            .unwrap();
        id
    }

    async fn insert_library(pool: &PgPool, name: &str, library_type: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into library_entity (id, date_created, date_updated, library_type, name) \
             values ($1, now(), now(), $2, $3)",
        )
        .bind(id)
        .bind(library_type)
        .bind(name)
        .execute(pool)
        .await
        .unwrap();
        id
    }

    async fn insert_directory(pool: &PgPool, name: &str, directory_type: &str, node: Uuid, library: Option<Uuid>) {
        sqlx::query(
            "insert into directory_entity (id, date_created, date_updated, node_entity_id, library_entity_id, name, \
             path, directory_type) values ($1, now(), now(), $2, $3, $4, $5, $6)",
        )
        .bind(Uuid::new_v4())
        .bind(node)
        .bind(library)
        .bind(name)
        .bind(format!("/{name}"))
        .bind(directory_type)
        .execute(pool)
        .await
        .unwrap();
    }

    fn resolver(db: &TestDb) -> LibraryWriteStoreResolver {
        LibraryWriteStoreResolver::new(
            db.pool.clone(),
            ThisNode::new("node-a", "http://node-a:8080", "1.0.0"),
            Arc::new(ObjectStoreRegistry::default()),
        )
    }

    #[tokio::test]
    async fn without_a_photo_library_there_is_nowhere_to_upload_to() {
        let Some(db) = TestDb::create().await else { return };
        let node = insert_node(&db.pool, "node-a").await;
        let shows = insert_library(&db.pool, "shows", "SHOW").await;
        insert_directory(&db.pool, "disk1", "LIBRARY", node, Some(shows)).await;
        let target = PhotoUploadTarget::new(db.pool.clone(), "");

        assert!(target.photo_directories().await.unwrap().is_empty());
        assert_eq!(target.directory().await.unwrap(), None);
        assert_eq!(target.node_url(&resolver(&db)).await.unwrap(), None);
        db.close().await;
    }

    #[tokio::test]
    async fn uploads_land_in_the_configured_directory_or_else_in_the_first_by_name() {
        let Some(db) = TestDb::create().await else { return };
        let node_a = insert_node(&db.pool, "node-a").await;
        let node_b = insert_node(&db.pool, "node-b").await;
        let photos = insert_library(&db.pool, "photos", "PHOTO").await;
        let family = insert_library(&db.pool, "family", "PHOTO").await;
        let shows = insert_library(&db.pool, "shows", "SHOW").await;
        insert_directory(&db.pool, "photos-b", "LIBRARY", node_b, Some(photos)).await;
        insert_directory(&db.pool, "photos-a", "LIBRARY", node_a, Some(family)).await;
        insert_directory(&db.pool, "disk1", "LIBRARY", node_a, Some(shows)).await;
        insert_directory(&db.pool, "node-a-cache-directory", "CACHE", node_a, None).await;
        let resolver = resolver(&db);

        let unset = PhotoUploadTarget::new(db.pool.clone(), "");
        let names: Vec<String> = unset.photo_directories().await.unwrap().into_iter().map(|d| d.name).collect();
        assert_eq!(names, ["photos-a", "photos-b"]);
        assert_eq!(unset.directory().await.unwrap().unwrap().name, "photos-a");
        assert_eq!(unset.node_url(&resolver).await.unwrap().as_deref(), Some("http://node-a:8080"));

        let configured = PhotoUploadTarget::new(db.pool.clone(), " photos-b ");
        assert_eq!(configured.directory().await.unwrap().unwrap().name, "photos-b");
        assert_eq!(configured.node_url(&resolver).await.unwrap().as_deref(), Some("http://node-b:8080"));

        // a name that is no photo directory is not replaced by another one
        let wrong = PhotoUploadTarget::new(db.pool.clone(), "disk1");
        assert_eq!(wrong.directory().await.unwrap(), None);
        assert_eq!(wrong.node_url(&resolver).await.unwrap(), None);
        db.close().await;
    }

    #[tokio::test]
    async fn the_upload_directory_is_read_from_its_key() {
        let Some(db) = TestDb::create().await else { return };
        let config = Config::with_defaults([("PHOTOS_UPLOAD_DIRECTORY".to_string(), "photos-b".to_string())]).unwrap();
        assert_eq!(PhotoUploadTarget::from_config(&config, db.pool.clone()).unwrap().upload_directory, "photos-b");
        let unset = Config::with_defaults([]).unwrap();
        assert_eq!(PhotoUploadTarget::from_config(&unset, db.pool.clone()).unwrap().upload_directory, "");
        db.close().await;
    }
}
