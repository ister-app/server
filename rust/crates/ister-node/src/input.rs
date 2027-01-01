use std::sync::Arc;

use ister_config::{Config, ConfigError};
use ister_db::rows::{Directory, Node};
use ister_storage::config::S3Properties;
use ister_storage::{ObjectStoreRegistry, StorageError, directories};
use sqlx::PgPool;
use uuid::Uuid;

use crate::NodeTokenManager;

/// Where a media file's bytes can be read from on *this* node.
///
/// - A LOCAL directory owned by this node: the local path.
/// - A LOCAL directory owned by another node: a tokenized download URL on that node. Helper
///   nodes feed that URL to ffmpeg; the owner serves it with byte ranges so seeks stay cheap.
/// - An S3 directory this node is attached to: the node's own `/mediaFile/{id}/download` over
///   the loopback address (S3 stays out of ffmpeg's reach and the node-token path is reused),
///   or a presigned S3 URL when `app.ister.s3.ffmpeg-direct` is on.
/// - An S3 directory this node is not attached to (a helper that lists the directory name):
///   the download URL on any attached node.
pub struct MediaFileInputResolver {
    pool: PgPool,
    tokens: Arc<NodeTokenManager>,
    stores: Arc<ObjectStoreRegistry>,
    s3: S3Properties,
    local_node_name: String,
    self_url: String,
}

impl MediaFileInputResolver {
    pub fn new(
        pool: PgPool,
        tokens: Arc<NodeTokenManager>,
        stores: Arc<ObjectStoreRegistry>,
        s3: S3Properties,
        local_node_name: impl Into<String>,
        self_url: &str,
    ) -> Self {
        Self {
            pool,
            tokens,
            stores,
            s3,
            local_node_name: local_node_name.into(),
            self_url: self_url.trim_end_matches('/').to_string(),
        }
    }

    pub fn from_config(
        config: &Config,
        pool: PgPool,
        tokens: Arc<NodeTokenManager>,
        stores: Arc<ObjectStoreRegistry>,
        s3: S3Properties,
    ) -> Result<Self, ConfigError> {
        let name = config.string("app.ister.server.name")?;
        let self_url = config.string("app.ister.server.self-url")?;
        Ok(Self::new(pool, tokens, stores, s3, name, &self_url))
    }

    /// The node the bytes must be fetched from, `None` when this node can read them itself:
    /// the owner of a LOCAL directory, or, for an S3 directory this node has no connection
    /// for, any attached node.
    pub async fn remote_node(&self, directory: &Directory) -> Result<Option<Node>, StorageError> {
        if directories::is_s3(directory) {
            let connected =
                directory.s3_connection.as_deref().is_some_and(|name| self.stores.by_connection(name).is_some());
            if connected {
                return Ok(None);
            }
            let attached = directories::find_attached_nodes(&self.pool, directory.id).await?;
            return Ok(attached.into_iter().find(|node| node.name != self.local_node_name));
        }
        let owner = self.owner(directory).await?;
        Ok((owner.name != self.local_node_name).then_some(owner))
    }

    /// The owning node of a LOCAL directory. An S3 directory has none: an error.
    pub async fn owner(&self, directory: &Directory) -> Result<Node, StorageError> {
        let no_owner = || StorageError::State(format!("S3 directory {} has no owning node", directory.name));
        let id = directory.node_entity_id.ok_or_else(no_owner)?;
        ister_storage::node::find_by_id(&self.pool, id).await?.ok_or_else(no_owner)
    }

    /// A local path or a URL, usable as an ffmpeg input.
    pub async fn resolve(&self, directory: &Directory, media_file_id: Uuid, path: &str) -> Result<String, StorageError> {
        if let Some(remote) = self.remote_node(directory).await? {
            return Ok(self.download_url(&remote.url, media_file_id));
        }
        if directories::is_s3(directory) {
            if self.s3.ffmpeg_direct {
                let store = self.stores.for_directory(directory)?;
                return store.presign_get(&ObjectStoreRegistry::key_of(path)?, self.s3.presign_ttl).await;
            }
            return Ok(self.download_url(&self.self_url, media_file_id));
        }
        Ok(path.to_string())
    }

    fn download_url(&self, node_url: &str, media_file_id: Uuid) -> String {
        format!("{node_url}/mediaFile/{media_file_id}/download?token={}", self.tokens.download_token())
    }

    /// The tokenized URL of an external subtitle file on the node that holds it. Its path is
    /// node-local (the cache directory, or a sidecar next to the media), so another node can
    /// only get at it through this endpoint.
    pub async fn subtitle_download_url(&self, directory: &Directory, stream_id: Uuid) -> Result<String, StorageError> {
        let node_url = self.remote_node(directory).await?.map_or_else(|| self.self_url.clone(), |node| node.url);
        Ok(format!("{node_url}/mediaFileStream/{stream_id}/download?token={}", self.tokens.download_token()))
    }
}

/// The input without its `?token=`, for logging: node tokens must not land in the logs.
pub fn strip_token(input: &str) -> &str {
    // Presigned S3 URLs carry their signature in the query as well.
    let at = input.find("?token=").or_else(|| input.find("?X-Amz-"));
    at.map_or(input, |at| &input[..at])
}

pub fn is_url(input: &str) -> bool {
    input.starts_with("http://") || input.starts_with("https://")
}

/// The arguments that go before `-i <input>`. For a URL ffmpeg's http client gets its
/// reconnect options: a proxy or gateway that closes the response early otherwise makes ffmpeg
/// take the truncated stream for a clean end of file, and a helper node would store, say, half
/// a subtitle without any error. With these it resumes with a Range request.
pub fn ffmpeg_input_arguments(input: &str) -> Vec<&'static str> {
    if is_url(input) {
        vec!["-reconnect", "1", "-reconnect_on_network_error", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "30"]
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_db::testing::TestDb;
    use ister_storage::fake::FakeObjectStore;
    use ister_storage::ObjectStore;

    #[test]
    fn tokens_and_signatures_stay_out_of_the_logs() {
        assert_eq!(strip_token("http://a/mediaFile/1/download?token=secret"), "http://a/mediaFile/1/download");
        assert_eq!(strip_token("https://s3/b/k?X-Amz-Signature=abc"), "https://s3/b/k");
        assert_eq!(strip_token("/media/film.mkv"), "/media/film.mkv");
    }

    #[test]
    fn only_a_url_gets_the_reconnect_options() {
        assert!(ffmpeg_input_arguments("/media/film.mkv").is_empty());
        assert_eq!(ffmpeg_input_arguments("http://a/x")[..2], ["-reconnect", "1"]);
        assert!(is_url("https://a") && !is_url("s3://bucket/key"));
    }

    async fn node(pool: &PgPool, name: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query("insert into node_entity (id, date_created, date_updated, name, url, version) values ($1, now(), now(), $2, $3, '1')")
            .bind(id)
            .bind(name)
            .bind(format!("http://{name}:8080"))
            .execute(pool)
            .await
            .unwrap();
        id
    }

    async fn directory(pool: &PgPool, name: &str, owner: Option<Uuid>, s3: bool) -> Directory {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into directory_entity (id, date_created, date_updated, node_entity_id, name, path, directory_type, storage_kind, s3_connection, s3_bucket, s3_prefix)
             values ($1, now(), now(), $2, $3, $4, 'LIBRARY', $5, $6, $7, $8)",
        )
        .bind(id)
        .bind(owner)
        .bind(name)
        .bind(if s3 { "s3://media/films".to_string() } else { format!("/media/{name}") })
        .bind(if s3 { "S3" } else { "LOCAL" })
        .bind(s3.then_some("main"))
        .bind(s3.then_some("media"))
        .bind(s3.then_some("films"))
        .execute(pool)
        .await
        .unwrap();
        directories::find_by_id(pool, id).await.unwrap().unwrap()
    }

    fn resolver(pool: &PgPool, stores: ObjectStoreRegistry, ffmpeg_direct: bool) -> MediaFileInputResolver {
        let tokens = Arc::new(NodeTokenManager::fixed(pool.clone(), "down", "up"));
        let s3 = S3Properties { ffmpeg_direct, ..S3Properties::default() };
        MediaFileInputResolver::new(pool.clone(), tokens, Arc::new(stores), s3, "here", "http://127.0.0.1:8080/")
    }

    #[tokio::test]
    async fn a_local_file_is_its_path_here_and_a_download_url_elsewhere() {
        let Some(db) = TestDb::create().await else { return };
        let pool = &db.pool;
        let (here, there) = (node(pool, "here").await, node(pool, "there").await);
        let own = directory(pool, "own", Some(here), false).await;
        let other = directory(pool, "other", Some(there), false).await;
        let resolver = resolver(pool, ObjectStoreRegistry::of([]).unwrap(), false);
        let id = Uuid::new_v4();

        assert_eq!(resolver.resolve(&own, id, "/media/own/a.mkv").await.unwrap(), "/media/own/a.mkv");
        assert!(resolver.remote_node(&own).await.unwrap().is_none());
        assert_eq!(
            resolver.resolve(&other, id, "/media/other/a.mkv").await.unwrap(),
            format!("http://there:8080/mediaFile/{id}/download?token=down")
        );
        assert_eq!(resolver.owner(&other).await.unwrap().name, "there");
        assert_eq!(
            resolver.subtitle_download_url(&own, id).await.unwrap(),
            format!("http://127.0.0.1:8080/mediaFileStream/{id}/download?token=down")
        );
        db.close().await;
    }

    #[tokio::test]
    async fn an_s3_file_goes_through_this_node_a_presigned_url_or_an_attached_node() {
        let Some(db) = TestDb::create().await else { return };
        let pool = &db.pool;
        let (here, there) = (node(pool, "here").await, node(pool, "there").await);
        let bucket = directory(pool, "bucket", None, true).await;
        for node_id in [here, there] {
            sqlx::query("insert into directory_node (directory_entity_id, node_entity_id) values ($1, $2)")
                .bind(bucket.id)
                .bind(node_id)
                .execute(pool)
                .await
                .unwrap();
        }
        let id = Uuid::new_v4();
        let store: Arc<dyn ObjectStore> = Arc::new(FakeObjectStore::new("media"));
        let connected = || ObjectStoreRegistry::of([("main".to_string(), store.clone())]).unwrap();

        let proxied = resolver(pool, connected(), false);
        assert_eq!(
            proxied.resolve(&bucket, id, "s3://media/films/a.mkv").await.unwrap(),
            format!("http://127.0.0.1:8080/mediaFile/{id}/download?token=down")
        );
        assert!(proxied.owner(&bucket).await.is_err());

        let direct = resolver(pool, connected(), true);
        let presigned = direct.resolve(&bucket, id, "s3://media/films/a.mkv").await.unwrap();
        assert!(presigned.contains("films/a.mkv") && !presigned.contains("token=down"), "{presigned}");

        let unconnected = resolver(pool, ObjectStoreRegistry::of([]).unwrap(), false);
        assert_eq!(
            unconnected.resolve(&bucket, id, "s3://media/films/a.mkv").await.unwrap(),
            format!("http://there:8080/mediaFile/{id}/download?token=down")
        );
        db.close().await;
    }
}
