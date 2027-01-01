use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::{NodeTokenManager, strip_token};

/// Without these bounds a peer that does not answer would hold a transfer forever.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, thiserror::Error)]
pub enum TransferError {
    #[error("{what} failed: HTTP {status}")]
    Status { what: String, status: u16 },
    #[error("{0}")]
    Http(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Sends files to and fetches files from other nodes.
#[derive(Clone)]
pub struct RemoteNodeClient {
    tokens: Arc<NodeTokenManager>,
    http: reqwest::Client,
}

impl RemoteNodeClient {
    pub fn new(tokens: Arc<NodeTokenManager>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self { tokens, http }
    }

    /// Pushes an HLS artefact into the tmp directory of the media file on the node that serves it.
    pub async fn upload_file(&self, node_url: &str, media_file_id: Uuid, file: &Path) -> Result<(), TransferError> {
        self.post(&format!("{node_url}/transcode/upload/{media_file_id}/{}", file_name(file)?), file).await
    }

    /// Pushes a cache artefact (an extracted subtitle) into the cache directory of the owning
    /// node, where the database row will point at it.
    pub async fn upload_to_cache(&self, node_url: &str, file: &Path) -> Result<(), TransferError> {
        self.post(&format!("{node_url}/cache/upload/{}", file_name(file)?), file).await
    }

    /// Downloads a tokenized URL (already carrying its `?token=`) to `target`. Nothing is left
    /// behind when it fails.
    pub async fn download_to_file(&self, url: &str, target: &Path) -> Result<(), TransferError> {
        // The error of the HTTP client names the URL, token and all.
        let failed = |error: reqwest::Error| TransferError::Http(error.without_url().to_string());
        let response = self.http.get(url).send().await.map_err(failed)?;
        if !response.status().is_success() {
            return Err(TransferError::Status {
                what: format!("Download of {}", strip_token(url)),
                status: response.status().as_u16(),
            });
        }
        let result = async {
            let mut file = tokio::fs::File::create(target).await?;
            let mut body = response.bytes_stream();
            while let Some(chunk) = body.next().await {
                file.write_all(&chunk.map_err(failed)?).await?;
            }
            file.flush().await?;
            Ok(())
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(target).await;
        }
        result
    }

    async fn post(&self, url_without_token: &str, file: &Path) -> Result<(), TransferError> {
        let source = tokio::fs::File::open(file).await?;
        let length = source.metadata().await?.len();
        let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::new(source));
        let response = self
            .http
            .post(format!("{url_without_token}?token={}", self.tokens.upload_token()))
            .header("Content-Type", "application/octet-stream")
            .header("Content-Length", length)
            .body(body)
            .send()
            .await
            .map_err(|error| TransferError::Http(error.without_url().to_string()))?;
        if !response.status().is_success() {
            return Err(TransferError::Status { what: "Upload".into(), status: response.status().as_u16() });
        }
        Ok(())
    }
}

fn file_name(file: &Path) -> Result<String, TransferError> {
    file.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| TransferError::Io(std::io::Error::new(std::io::ErrorKind::InvalidInput, "a file without a name")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{Path as UrlPath, Query};
    use axum::routing::{get, post};
    use std::collections::HashMap;
    use std::sync::Mutex;

    type Received = Arc<Mutex<Vec<(String, String, Vec<u8>)>>>;

    async fn peer() -> (String, Received) {
        let received: Received = Arc::default();
        let uploads = received.clone();
        let app = axum::Router::new()
            .route(
                "/transcode/upload/{id}/{name}",
                post(move |UrlPath((_, name)): UrlPath<(String, String)>, Query(query): Query<HashMap<String, String>>, body: axum::body::Bytes| {
                    let uploads = uploads.clone();
                    async move {
                        uploads.lock().unwrap().push((name, query["token"].clone(), body.to_vec()));
                    }
                }),
            )
            .route("/cache/upload/{name}", post(|| async { axum::http::StatusCode::FORBIDDEN }))
            .route("/file", get(|| async { "the bytes" }))
            .route("/gone", get(|| async { axum::http::StatusCode::NOT_FOUND }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, received)
    }

    fn client() -> RemoteNodeClient {
        let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
        RemoteNodeClient::new(Arc::new(NodeTokenManager::fixed(pool, "down", "up")))
    }

    #[tokio::test]
    async fn a_file_is_pushed_with_the_upload_token_and_a_refusal_is_an_error() {
        let (url, received) = peer().await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("stream_0_00001.ts");
        std::fs::write(&file, b"segment").unwrap();
        let client = client();

        client.upload_file(&url, Uuid::new_v4(), &file).await.unwrap();
        assert_eq!(*received.lock().unwrap(), [("stream_0_00001.ts".to_string(), "up".to_string(), b"segment".to_vec())]);

        let refused = client.upload_to_cache(&url, &file).await.unwrap_err();
        assert_eq!(refused.to_string(), "Upload failed: HTTP 403");
    }

    #[tokio::test]
    async fn a_download_lands_in_the_file_and_a_failed_one_leaves_nothing() {
        let (url, _) = peer().await;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out");
        let client = client();

        client.download_to_file(&format!("{url}/file?token=secret"), &target).await.unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"the bytes");

        let missing = dir.path().join("missing");
        let error = client.download_to_file(&format!("{url}/gone?token=secret"), &missing).await.unwrap_err();
        assert!(error.to_string().ends_with("/gone failed: HTTP 404") && !error.to_string().contains("secret"), "{error}");
        assert!(!missing.exists());
    }
}
