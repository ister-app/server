//! Artwork for Steam games from Steam's public CDN, keyed by app id: the 600x900 library
//! capsule as the cover and the library hero as the background.
//!
//! Only a game without any artwork gets them, so a cover in the game folder (or an admin's
//! choice) always wins and a rescan does not fetch them again. Other games, and Steam games
//! without an app id, are left alone. This module only says what to fetch; the caller fetches
//! it once the game itself is stored, so a slow CDN delays the artwork and nothing else.

use std::path::Path;
use std::time::Duration;

use ister_wire::enums::ImageType;

use crate::config::SteamArtworkConfig;
use crate::error::ProviderError;
use crate::image_download::ImageDownload;

/// The bound on one download: the artwork is only nice to have.
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15);

const SOURCE_URI_SCHEME: &str = "steam://";

/// One image to fetch for a game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedDownload {
    pub url: String,
    pub image_type: ImageType,
    /// What the image row names as its origin; the scheme is what marks it as Steam's.
    pub source_uri: String,
    /// Artwork has no language.
    pub language: Option<String>,
}

impl PlannedDownload {
    /// Fetches the image into `to_path`. Not every app has every asset (tools, very old or
    /// delisted games): a failure of one download is no reason to skip the next.
    pub async fn download(&self, images: &ImageDownload, to_path: &Path) -> Result<(), ProviderError> {
        images.download_within(&self.url, to_path, DOWNLOAD_TIMEOUT).await
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamArtwork {
    cdn_base: String,
    enabled: bool,
}

impl SteamArtwork {
    pub fn new(config: &SteamArtworkConfig) -> Self {
        Self { cdn_base: config.cdn_base.clone(), enabled: config.enabled }
    }

    /// The app id to fetch artwork for, if this game is one to look at at all. `None` spares
    /// the caller the question which images the game already has.
    pub fn candidate(&self, steam_app_id: Option<i64>) -> Option<i64> {
        steam_app_id.filter(|_| self.enabled)
    }

    /// The downloads a game gets, given the types of the images it has: none when it has
    /// artwork of its own.
    pub fn plan(
        &self,
        steam_app_id: Option<i64>,
        existing_images: impl IntoIterator<Item = Option<ImageType>>,
    ) -> Vec<PlannedDownload> {
        match self.candidate(steam_app_id) {
            Some(app_id) if !artwork_present(existing_images) => vec![
                self.download(app_id, "library_600x900.jpg", ImageType::Cover),
                self.download(app_id, "library_hero.jpg", ImageType::Background),
            ],
            _ => Vec::new(),
        }
    }

    fn download(&self, app_id: i64, file: &str, image_type: ImageType) -> PlannedDownload {
        let url = format!("{}/{app_id}/{file}", self.cdn_base);
        PlannedDownload { source_uri: format!("{SOURCE_URI_SCHEME}{url}"), url, image_type, language: None }
    }
}

/// Whether a game already has artwork of its own. Achievement icons hang off the game as icon
/// images too, but they are not a cover: a game whose first play session uploaded its
/// achievements must still get one. An image without a type counts as artwork.
pub fn artwork_present(image_types: impl IntoIterator<Item = Option<ImageType>>) -> bool {
    image_types.into_iter().any(|image_type| image_type != Some(ImageType::Icon))
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    const CDN: &str = "https://cdn.example/steam/apps";

    fn subject(enabled: bool) -> SteamArtwork {
        SteamArtwork::new(&SteamArtworkConfig { cdn_base: CDN.into(), enabled })
    }

    #[test]
    fn a_steam_game_without_artwork_gets_the_library_capsule_and_hero() {
        let cover = format!("{CDN}/2950340/library_600x900.jpg");
        let hero = format!("{CDN}/2950340/library_hero.jpg");

        let plan = subject(true).plan(Some(2950340), []);

        assert_eq!(
            plan,
            vec![
                PlannedDownload {
                    url: cover.clone(),
                    image_type: ImageType::Cover,
                    source_uri: format!("steam://{cover}"),
                    language: None,
                },
                PlannedDownload {
                    url: hero.clone(),
                    image_type: ImageType::Background,
                    source_uri: format!("steam://{hero}"),
                    language: None,
                },
            ]
        );
        assert_eq!(DOWNLOAD_TIMEOUT, Duration::from_secs(15));
    }

    #[test]
    fn existing_artwork_wins() {
        assert!(subject(true).plan(Some(620), [None]).is_empty());
        assert!(subject(true).plan(Some(620), [Some(ImageType::Cover)]).is_empty());
        assert!(subject(true).plan(Some(620), [Some(ImageType::Icon), Some(ImageType::Background)]).is_empty());
    }

    #[test]
    fn achievement_icons_are_not_artwork() {
        let plan = subject(true).plan(Some(2950340), [Some(ImageType::Icon)]);
        assert_eq!(plan[0].url, format!("{CDN}/2950340/library_600x900.jpg"));
        assert_eq!(plan[0].image_type, ImageType::Cover);
        assert!(!artwork_present([Some(ImageType::Icon), Some(ImageType::Icon)]));
        assert!(!artwork_present([]));
    }

    #[test]
    fn games_without_an_app_id_are_left_alone() {
        assert_eq!(subject(true).candidate(None), None);
        assert!(subject(true).plan(None, []).is_empty());
    }

    #[test]
    fn disabled_fetches_nothing() {
        assert_eq!(subject(false).candidate(Some(620)), None);
        assert!(subject(false).plan(Some(620), []).is_empty());
        assert_eq!(subject(true).candidate(Some(620)), Some(620));
    }

    #[tokio::test]
    async fn a_missing_cover_does_not_stop_the_background() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/620/library_hero.jpg"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"hero".as_slice()))
            .mount(&server)
            .await;
        let artwork = SteamArtwork::new(&SteamArtworkConfig { cdn_base: server.uri(), enabled: true });
        let images = ImageDownload::new();
        let dir = tempfile::tempdir().unwrap();

        let mut stored = Vec::new();
        for download in artwork.plan(Some(620), []) {
            let to_path = dir.path().join(format!("{:?}.jpg", download.image_type));
            if download.download(&images, &to_path).await.is_ok() {
                stored.push((download.image_type, std::fs::read(&to_path).unwrap()));
            } else {
                assert!(!to_path.exists());
            }
        }

        assert_eq!(stored, vec![(ImageType::Background, b"hero".to_vec())]);
    }
}
