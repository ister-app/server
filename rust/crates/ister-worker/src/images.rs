//! Fetches an image into the cache store and announces it.
//!
//! The row of a downloaded image is not written here: the node that has the cache directory
//! registers it when it reads `IMAGE_FOUND`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ister_core::HandlerError;
use ister_storage::{CacheDirectoryResolver, StorageError};
use ister_wire::enums::ImageType;
use uuid::Uuid;

use crate::error::ProviderError;
use crate::events::{self, DirectoryRef, ImageOwner, StoredImage};
use crate::image_download::ImageDownload;
use crate::outbox::Events;

/// One image to fetch and whose it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewImage<'a> {
    pub url: &'a str,
    pub image_type: ImageType,
    /// ISO 639-3; artwork without text has none.
    pub language: Option<&'a str>,
    pub source_uri: Option<&'a str>,
    pub owner: ImageOwner,
    /// A bound on the download; `None` keeps the default of [`ImageDownload`].
    pub timeout: Option<Duration>,
}

#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    #[error(transparent)]
    Download(#[from] ProviderError),
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl ImageError {
    /// Whether this image could not be fetched or written, as opposed to a node that is not
    /// set up to keep images at all. The first is a reason to go on without the image.
    pub fn is_about_this_image(&self) -> bool {
        match self {
            Self::Download(_) | Self::Io(_) | Self::Storage(StorageError::Io(_)) => true,
            Self::Storage(_) => false,
        }
    }
}

impl From<ImageError> for HandlerError {
    fn from(error: ImageError) -> Self {
        Self::Other(error.into())
    }
}

pub struct ImageSaver {
    cache: Arc<CacheDirectoryResolver>,
    download: ImageDownload,
    tmp_dir: PathBuf,
}

impl ImageSaver {
    pub fn new(cache: Arc<CacheDirectoryResolver>, download: ImageDownload, tmp_dir: PathBuf) -> Self {
        Self { cache, download, tmp_dir }
    }

    pub fn downloader(&self) -> &ImageDownload {
        &self.download
    }

    /// Downloads to the tmp directory first: the cache may be a bucket, and the store wants a
    /// finished file. The `IMAGE_FOUND` for it is added to `events`.
    pub async fn download_and_save(&self, events: &mut Events, image: &NewImage<'_>) -> Result<(), ImageError> {
        let store = self.cache.store().await?;
        let relative_key = format!("{}.jpg", Uuid::new_v4());
        tokio::fs::create_dir_all(&self.tmp_dir).await?;
        let downloaded = self.tmp_dir.join(format!("artwork-{}.jpg", Uuid::new_v4()));
        let fetched = match image.timeout {
            Some(timeout) => self.download.download_within(image.url, &downloaded, timeout).await,
            None => self.download.download(image.url, &downloaded).await,
        };
        let stored = match fetched {
            Ok(()) => store.write_file(&relative_key, &downloaded, Some("image/jpeg")).await.map_err(ImageError::from),
            Err(error) => Err(error.into()),
        };
        // Moved away on success; whatever is left is of no use.
        let _ = tokio::fs::remove_file(&downloaded).await;
        let stored_path = stored?;
        self.announce(events, store.directory(), &stored_path, image);
        Ok(())
    }

    /// Bytes that are already here (an icon copied out of a game folder).
    pub async fn save_bytes(
        &self,
        events: &mut Events,
        relative_key: &str,
        bytes: Vec<u8>,
        content_type: &str,
        image: &NewImage<'_>,
    ) -> Result<(), ImageError> {
        let store = self.cache.store().await?;
        let stored_path = store.write_bytes(relative_key, bytes, Some(content_type)).await?;
        self.announce(events, store.directory(), &stored_path, image);
        Ok(())
    }

    /// As [`Self::download_and_save`], for an image the work can go on without: a failed
    /// download or write is logged, anything else is the caller's failure.
    pub async fn download_if_possible(
        &self,
        events: &mut Events,
        image: &NewImage<'_>,
        what: &str,
    ) -> Result<(), ImageError> {
        match self.download_and_save(events, image).await {
            Err(error) if error.is_about_this_image() => {
                tracing::warn!("Failed to download {what}: {error}");
                Ok(())
            }
            other => other,
        }
    }

    fn announce(&self, events: &mut Events, directory: &ister_db::rows::Directory, path: &str, image: &NewImage<'_>) {
        events::image_found(
            &mut events.outbox,
            &StoredImage {
                cache_directory: DirectoryRef { id: directory.id, name: &directory.name },
                path,
                image_type: image.image_type,
                language: image.language,
                source_uri: image.source_uri,
                owner: image.owner,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::World;
    use ister_wire::messages::ImageFoundData;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn background<'a>(url: &'a str, source_uri: &'a str, movie: Uuid) -> NewImage<'a> {
        NewImage {
            url,
            image_type: ImageType::Background,
            language: Some("en"),
            source_uri: Some(source_uri),
            owner: ImageOwner::Movie(movie),
            timeout: None,
        }
    }

    async fn files_in(directory: &std::path::Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let Ok(mut entries) = tokio::fs::read_dir(directory).await else { return files };
        while let Some(entry) = entries.next_entry().await.unwrap() {
            files.push(entry.path());
        }
        files
    }

    #[tokio::test]
    async fn an_image_is_downloaded_into_tmp_moved_into_the_cache_and_announced() {
        let Some(world) = World::create().await else { return };
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/img.jpg"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"jpeg".to_vec()))
            .expect(1)
            .mount(&server)
            .await;
        let url = format!("{}/img.jpg", server.uri());
        let source_uri = format!("TMDB://{url}");
        let movie = Uuid::new_v4();
        let mut events = Events::new();

        world.deps.images.download_and_save(&mut events, &background(&url, &source_uri, movie)).await.unwrap();

        let sent = events.sent::<ImageFoundData>();
        assert_eq!(sent.len(), 1);
        let (queue, data) = &sent[0];
        assert_eq!(queue, "app.ister.server.ImageFound.node-a-cache-directory");
        assert_eq!(data.event_type, Some(ister_wire::EventType::ImageFound));
        assert_eq!(data.directory_entity_id, Some(world.cache_directory.id));
        assert_eq!(data.image_type, Some(ImageType::Background));
        assert_eq!(data.language.as_deref(), Some("en"));
        assert_eq!(data.source_uri.as_deref(), Some(source_uri.as_str()));
        assert_eq!(data.movie_entity_id, Some(movie));
        assert_eq!(data.show_entity_id, None);
        let stored = data.path.clone().unwrap();
        assert!(stored.starts_with(&world.cache_directory.path));
        assert!(stored.ends_with(".jpg"));
        assert_eq!(tokio::fs::read(&stored).await.unwrap(), b"jpeg");
        assert!(files_in(&world.tmp.path().join("tmp")).await.is_empty(), "no download left in tmp");
        world.close().await;
    }

    #[tokio::test]
    async fn a_node_without_a_cache_directory_fails_before_anything_is_fetched() {
        let Some(world) = World::create().await else { return };
        sqlx::query("delete from directory_entity where id = $1")
            .bind(world.cache_directory.id)
            .execute(world.pool())
            .await
            .unwrap();
        let server = MockServer::start().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&server).await;
        let url = format!("{}/img.jpg", server.uri());
        let mut events = Events::new();
        let image = NewImage { image_type: ImageType::Cover, language: Some("nl"), ..background(&url, &url, Uuid::new_v4()) };

        let error = world.deps.images.download_and_save(&mut events, &image).await.unwrap_err();

        assert_eq!(error.to_string(), "This node has no cache directory");
        assert!(!error.is_about_this_image());
        assert!(world.deps.images.download_if_possible(&mut events, &image, "a cover").await.is_err());
        assert!(events.is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn an_image_that_cannot_be_fetched_leaves_nothing_behind_and_can_be_gone_on_without() {
        let Some(world) = World::create().await else { return };
        let server = MockServer::start().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
        let url = format!("{}/gone.jpg", server.uri());
        let image = NewImage { timeout: Some(Duration::from_secs(5)), ..background(&url, &url, Uuid::new_v4()) };
        let mut events = Events::new();

        let error = world.deps.images.download_and_save(&mut events, &image).await.unwrap_err();
        assert!(error.is_about_this_image());
        assert!(matches!(HandlerError::from(error), HandlerError::Other(_)));
        world.deps.images.download_if_possible(&mut events, &image, "a cover").await.unwrap();

        assert!(events.is_empty());
        assert!(files_in(&world.tmp.path().join("tmp")).await.is_empty());
        assert!(files_in(&world.cache_path()).await.is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn bytes_that_are_already_here_are_stored_under_their_key() {
        let Some(world) = World::create().await else { return };
        let game = Uuid::new_v4();
        let image = NewImage {
            url: "",
            image_type: ImageType::Cover,
            language: None,
            source_uri: Some("ps3sfo://x/ICON0.PNG"),
            owner: ImageOwner::Game(game),
            timeout: None,
        };
        let mut events = Events::new();

        world.deps.images.save_bytes(&mut events, "games/x/icon.png", b"png".to_vec(), "image/png", &image).await.unwrap();

        let sent = events.sent::<ImageFoundData>();
        assert_eq!(sent[0].1.path.as_deref(), Some(format!("{}/games/x/icon.png", world.cache_directory.path).as_str()));
        assert_eq!(sent[0].1.game_entity_id, Some(game));
        assert_eq!(sent[0].1.language, None);
        assert_eq!(tokio::fs::read(world.cache_path().join("games/x/icon.png")).await.unwrap(), b"png");
        world.close().await;
    }
}
