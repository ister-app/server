//! Downloads an image to a file.

use std::path::Path;
use std::time::Duration;

use tokio::io::AsyncWriteExt;

use crate::error::ProviderError;
use crate::http;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Bounds a whole download unless the caller brings a bound of its own.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Fetches artwork with the server's User-Agent: the Wikimedia image hosts (Commons
/// `Special:FilePath`, `upload.wikimedia.org`) refuse an anonymous client. Redirects are
/// followed, which is how Commons and the Cover Art Archive hand out the real file.
#[derive(Debug, Clone)]
pub struct ImageDownload {
    client: reqwest::Client,
}

impl Default for ImageDownload {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageDownload {
    pub fn new() -> Self {
        // The bound on a request is set per download.
        Self { client: http::client(CONNECT_TIMEOUT, REQUEST_TIMEOUT, None) }
    }

    pub async fn download(&self, image_url: &str, to_path: &Path) -> Result<(), ProviderError> {
        self.download_within(image_url, to_path, REQUEST_TIMEOUT).await
    }

    /// With a caller's own bound on the whole request, for downloads that are only nice to
    /// have. An answer of 400 and up is an error and leaves no file behind.
    pub async fn download_within(&self, image_url: &str, to_path: &Path, timeout: Duration) -> Result<(), ProviderError> {
        let result = self.fetch(image_url, to_path, timeout).await;
        if result.is_err() {
            // A partial file would pass for an image.
            let _ = tokio::fs::remove_file(to_path).await;
        }
        result
    }

    async fn fetch(&self, image_url: &str, to_path: &Path, timeout: Duration) -> Result<(), ProviderError> {
        let mut response = self
            .client
            .get(image_url)
            .timeout(timeout)
            .send()
            .await
            .map_err(|source| http::transport(image_url, source))?;
        let status = response.status().as_u16();
        if status >= 400 {
            return Err(ProviderError::Status { status, url: image_url.to_string() });
        }
        let mut file = tokio::fs::File::create(to_path).await?;
        while let Some(chunk) = response.chunk().await.map_err(|source| http::transport(image_url, source))? {
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    const IMAGE: &[u8] = b"fake image content";

    async fn server() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/image.jpg"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(IMAGE))
            .mount(&server)
            .await;
        Mock::given(path("/moved.jpg"))
            .respond_with(ResponseTemplate::new(302).insert_header("Location", "/image.jpg"))
            .mount(&server)
            .await;
        Mock::given(path("/missing.jpg")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
        server
    }

    #[tokio::test]
    async fn downloads_to_file_with_descriptive_user_agent() {
        let server = server().await;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("dest.jpg");

        ImageDownload::new().download(&format!("{}/image.jpg", server.uri()), &dest).await.unwrap();

        assert_eq!(std::fs::read(&dest).unwrap(), IMAGE);
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests[0].headers.get("User-Agent").unwrap(), "IsterServer/1.0 (info@ister.app)");
    }

    /// Commons Special:FilePath and Cover Art Archive answer with a redirect to the real file.
    #[tokio::test]
    async fn follows_redirects() {
        let server = server().await;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("dest.jpg");

        ImageDownload::new().download(&format!("{}/moved.jpg", server.uri()), &dest).await.unwrap();

        assert_eq!(std::fs::read(&dest).unwrap(), IMAGE);
    }

    #[tokio::test]
    async fn fails_and_leaves_no_file_for_an_error_status() {
        let server = server().await;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("dest.jpg");

        let error =
            ImageDownload::new().download(&format!("{}/missing.jpg", server.uri()), &dest).await.unwrap_err();

        assert!(error.to_string().contains("404"), "{error}");
        assert!(!dest.exists());
    }
}
