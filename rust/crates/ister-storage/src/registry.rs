//! One [`ObjectStore`] per configured S3 connection, built at startup. Everything that reads or
//! writes an S3 directory resolves its store here by the directory's connection name. A node
//! without S3 config simply has an empty registry.

use std::sync::Arc;

use ister_db::rows::Directory;

use crate::config::S3Properties;
use crate::directories::is_s3;
use crate::object_store::{ObjectRef, ObjectStore};
use crate::path_strings::is_blank;
use crate::s3::S3ObjectStore;
use crate::{Result, StorageError};

#[derive(Default)]
pub struct ObjectStoreRegistry {
    /// In the order of the configuration: the first store of a bucket serves its uris.
    stores: Vec<(String, Arc<dyn ObjectStore>)>,
}

impl ObjectStoreRegistry {
    pub fn new(properties: &S3Properties) -> Result<Self> {
        let mut registry = Self::default();
        for connection in &properties.connections {
            let Some(name) = connection.name.as_deref().filter(|name| !is_blank(name)) else {
                return Err(StorageError::State("app.ister.s3.connections[n].name is required".to_string()));
            };
            let Some(bucket) = connection.bucket.as_deref().filter(|bucket| !is_blank(bucket)) else {
                return Err(StorageError::State(format!("app.ister.s3.connections[{name}].bucket is required")));
            };
            registry.require_new(name)?;
            registry.stores.push((name.to_string(), Arc::new(S3ObjectStore::new(connection)?)));
            let location = match connection.endpoint.as_deref() {
                Some(endpoint) if !connection.is_aws() => endpoint.to_string(),
                _ => format!("AWS {}", connection.region),
            };
            tracing::info!("S3 connection '{name}': bucket {bucket} at {location}");
        }
        Ok(registry)
    }

    /// A registry of stores that already exist, by connection name: for tests, with an
    /// in-memory store in place of a bucket.
    pub fn of(stores: impl IntoIterator<Item = (String, Arc<dyn ObjectStore>)>) -> Result<Self> {
        let mut registry = Self::default();
        for (name, store) in stores {
            registry.require_new(&name)?;
            registry.stores.push((name, store));
        }
        Ok(registry)
    }

    fn require_new(&self, name: &str) -> Result<()> {
        if self.stores.iter().any(|(existing, _)| existing == name) {
            return Err(StorageError::State(format!("Duplicate S3 connection name {name}")));
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.stores.is_empty()
    }

    pub fn by_connection(&self, name: &str) -> Option<Arc<dyn ObjectStore>> {
        self.stores.iter().find(|(existing, _)| existing == name).map(|(_, store)| store.clone())
    }

    /// The store for an S3 directory; an error when this node has no connection of that name.
    pub fn for_directory(&self, directory: &Directory) -> Result<Arc<dyn ObjectStore>> {
        if !is_s3(directory) {
            return Err(StorageError::InvalidArgument(format!("Directory {} is not an S3 directory", directory.name)));
        }
        let connection = directory.s3_connection.as_deref();
        connection.and_then(|name| self.by_connection(name)).ok_or_else(|| {
            StorageError::State(format!(
                "Directory {} uses S3 connection '{}' which this node does not configure (app.ister.s3.connections)",
                directory.name,
                connection.unwrap_or("null")
            ))
        })
    }

    /// The store serving an `s3://bucket/...` uri, matched on bucket: for rows that carry no
    /// directory of their own (an extracted subtitle's stream row). Buckets are unique per
    /// cluster.
    pub fn for_uri(&self, uri: &str) -> Option<Arc<dyn ObjectStore>> {
        let bucket = ObjectRef::parse(uri).ok()?.bucket;
        self.stores.iter().find(|(_, store)| store.bucket() == bucket).map(|(_, store)| store.clone())
    }

    /// Bucket-relative key of a row's `s3://` path.
    pub fn key_of(path: &str) -> Result<String> {
        Ok(ObjectRef::parse(path)?.key)
    }
}

#[cfg(test)]
mod tests {
    //! The registry's bookkeeping; the clients are built but never talk to anything.

    use super::*;
    use crate::config::S3Connection;
    use crate::testing::{local_directory, s3_directory};

    fn connection(name: Option<&str>, bucket: Option<&str>) -> S3Connection {
        S3Connection {
            name: name.map(str::to_string),
            bucket: bucket.map(str::to_string),
            endpoint: Some("http://127.0.0.1:1".to_string()),
            access_key: Some("key".to_string()),
            secret_key: Some("secret".to_string()),
            ..S3Connection::default()
        }
    }

    fn properties(connections: impl IntoIterator<Item = S3Connection>) -> S3Properties {
        S3Properties { connections: connections.into_iter().collect(), ..S3Properties::default() }
    }

    fn state_error(result: Result<ObjectStoreRegistry>) -> String {
        match result {
            Err(StorageError::State(message)) => message,
            Err(other) => panic!("another error: {other}"),
            Ok(_) => panic!("no error"),
        }
    }

    fn same(a: &Arc<dyn ObjectStore>, b: &Arc<dyn ObjectStore>) -> bool {
        Arc::ptr_eq(a, b)
    }

    #[tokio::test]
    async fn a_node_without_s3_config_has_an_empty_registry() {
        let registry = ObjectStoreRegistry::new(&S3Properties::default()).unwrap();
        assert!(registry.is_empty());
        assert!(registry.by_connection("garage").is_none());
        assert!(registry.for_uri("s3://media/a.mkv").is_none());
    }

    #[tokio::test]
    async fn every_connection_gets_its_own_store_bound_to_its_bucket() {
        let mut aws = connection(Some("aws"), Some("backups"));
        aws.endpoint = None;
        aws.region = "eu-west-1".to_string();
        let registry = ObjectStoreRegistry::new(&properties([connection(Some("garage"), Some("media")), aws])).unwrap();

        assert!(!registry.is_empty());
        assert_eq!(registry.by_connection("garage").unwrap().bucket(), "media");
        assert_eq!(registry.by_connection("aws").unwrap().bucket(), "backups");
        assert!(!same(&registry.by_connection("garage").unwrap(), &registry.by_connection("aws").unwrap()));
        assert!(registry.by_connection("unknown").is_none());
    }

    #[tokio::test]
    async fn a_connection_needs_a_name_and_a_bucket() {
        let no_name = properties([connection(None, Some("media"))]);
        let blank_name = properties([connection(Some(" "), Some("media"))]);
        let no_bucket = properties([connection(Some("garage"), None)]);
        let empty_bucket = properties([connection(Some("garage"), Some(""))]);

        assert!(state_error(ObjectStoreRegistry::new(&no_name)).contains("name is required"));
        assert!(state_error(ObjectStoreRegistry::new(&blank_name)).contains("name is required"));
        assert!(state_error(ObjectStoreRegistry::new(&no_bucket)).contains("[garage].bucket is required"));
        assert!(state_error(ObjectStoreRegistry::new(&empty_bucket)).contains("[garage].bucket is required"));
    }

    #[tokio::test]
    async fn two_connections_cannot_share_a_name() {
        let duplicate = properties([connection(Some("garage"), Some("media")), connection(Some("garage"), Some("other"))]);
        assert_eq!(state_error(ObjectStoreRegistry::new(&duplicate)), "Duplicate S3 connection name garage");
    }

    #[tokio::test]
    async fn a_directory_resolves_to_the_store_of_its_connection() {
        let registry = ObjectStoreRegistry::new(&properties([
            connection(Some("garage"), Some("media")),
            connection(Some("second"), Some("other")),
        ]))
        .unwrap();
        let directory = s3_directory("shows-s3", "s3://media/library", "second");

        assert!(same(&registry.for_directory(&directory).unwrap(), &registry.by_connection("second").unwrap()));
        assert_eq!(
            ObjectStoreRegistry::key_of("s3://other/shows/Show (2019)/s01e01.mkv").unwrap(),
            "shows/Show (2019)/s01e01.mkv"
        );
    }

    #[tokio::test]
    async fn a_local_directory_has_no_object_store() {
        let registry = ObjectStoreRegistry::new(&properties([connection(Some("garage"), Some("media"))])).unwrap();
        let local = local_directory("movies", "/mnt/movies");

        match registry.for_directory(&local) {
            Err(StorageError::InvalidArgument(message)) => assert_eq!(message, "Directory movies is not an S3 directory"),
            _ => panic!("a local directory got a store"),
        }
    }

    #[tokio::test]
    async fn a_directory_whose_connection_this_node_does_not_configure_says_which_one_is_missing() {
        let registry = ObjectStoreRegistry::new(&properties([connection(Some("garage"), Some("media"))])).unwrap();
        let directory = s3_directory("shows-s3", "s3://media/library", "offsite");

        match registry.for_directory(&directory) {
            Err(StorageError::State(message)) => {
                assert!(message.contains("shows-s3"));
                assert!(message.contains("'offsite'"));
                assert!(message.contains("app.ister.s3.connections"));
            }
            _ => panic!("a store for a connection that is not configured"),
        }
    }

    #[tokio::test]
    async fn a_uri_resolves_on_its_bucket() {
        let registry = ObjectStoreRegistry::new(&properties([
            connection(Some("garage"), Some("media")),
            connection(Some("second"), Some("other")),
        ]))
        .unwrap();

        assert!(same(
            &registry.for_uri("s3://other/cache/subs/1.srt").unwrap(),
            &registry.by_connection("second").unwrap()
        ));
        assert!(same(&registry.for_uri("s3://media").unwrap(), &registry.by_connection("garage").unwrap()));
        assert!(registry.for_uri("s3://unknown-bucket/a.srt").is_none());
        // a local path is simply not served from a bucket
        assert!(registry.for_uri("/mnt/cache/subs/1.srt").is_none());
    }

    #[test]
    fn a_registry_of_given_stores_refuses_a_name_twice() {
        let store = || -> Arc<dyn ObjectStore> { Arc::new(crate::fake::FakeObjectStore::new("media")) };
        let registry = ObjectStoreRegistry::of([("main".to_string(), store())]).unwrap();
        assert!(registry.by_connection("main").is_some());
        assert_eq!(
            state_error(ObjectStoreRegistry::of([("main".to_string(), store()), ("main".to_string(), store())])),
            "Duplicate S3 connection name main"
        );
    }
}
