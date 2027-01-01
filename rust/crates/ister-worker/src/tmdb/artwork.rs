//! TMDB's full image lists for films, series, episodes and people.
//!
//! A scan stores only the one poster and backdrop the details name. The candidates here carry
//! the same `TMDB://<original url>` source URI a scan uses, so a stored one is recognised, and
//! a `w500` preview URL for a picker. Languages: the configured ones plus language-less
//! images, which is what TMDB's own site shows by default.

use std::cmp::Ordering;

use ister_wire::enums::ImageType;

use super::TmdbImageBase;
use super::client::TmdbClient;
use super::model::Image;
use crate::error::ProviderError;
use crate::language;
use crate::metadata_source::MetadataSource;

pub const SCHEME: &str = "TMDB://";
const PREVIEW_SIZE: &str = "w500";

/// An image a provider offers for an item but that the server has not stored (yet).
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteImageCandidate {
    /// What a client shows in the picker: a reduced size where the provider has one.
    pub preview_url: String,
    /// The provenance key the stored row would get.
    pub source_uri: String,
    pub source: MetadataSource,
    pub width: Option<i32>,
    pub height: Option<i32>,
    /// ISO 639-3; `None` for artwork without text.
    pub language: Option<String>,
    pub score: Option<f64>,
}

/// The item alternatives are asked for, by what TMDB knows it as. An item that was never
/// matched to TMDB (an id of `None`) has no candidates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtworkTarget {
    Movie { tmdb_id: Option<i64> },
    Show { tmdb_id: Option<i64> },
    /// An episode is found through its series and its season and episode numbers.
    Episode { show_tmdb_id: Option<i64>, season_number: Option<i32>, episode_number: i32 },
    Person { tmdb_id: Option<i64> },
    /// Albums, books, podcasts, games, comic series: nothing TMDB has images for.
    Other,
}

#[derive(Debug, Clone)]
pub struct TmdbArtwork {
    client: TmdbClient,
    image_base: TmdbImageBase,
    /// The configured language tags (`app.ister.languages`).
    languages: Vec<String>,
}

impl TmdbArtwork {
    pub fn new(client: TmdbClient, image_base: TmdbImageBase, languages: Vec<String>) -> Self {
        Self { client, image_base, languages }
    }

    /// Alternatives for the item and type. A TMDB hiccup yields none instead of an error: the
    /// picker still lists the stored images.
    pub async fn candidates(&self, target: ArtworkTarget, image_type: ImageType) -> Vec<RemoteImageCandidate> {
        if image_type != ImageType::Cover && image_type != ImageType::Background {
            return Vec::new();
        }
        match self.lookup(target, image_type).await {
            Ok(candidates) => candidates,
            Err(error) => {
                tracing::warn!("TMDB image lookup for {target:?} failed: {error}");
                Vec::new()
            }
        }
    }

    async fn lookup(
        &self,
        target: ArtworkTarget,
        image_type: ImageType,
    ) -> Result<Vec<RemoteImageCandidate>, ProviderError> {
        let images = match target {
            ArtworkTarget::Movie { tmdb_id: Some(tmdb_id) } => {
                let images = self.client.movie_images(tmdb_id, &self.include_languages()).await?;
                images.map(|images| if image_type == ImageType::Cover { images.posters } else { images.backdrops })
            }
            ArtworkTarget::Show { tmdb_id: Some(tmdb_id) } => {
                let images = self.client.tv_series_images(tmdb_id, &self.include_languages()).await?;
                images.map(|images| if image_type == ImageType::Cover { images.posters } else { images.backdrops })
            }
            // An episode has stills only; they are offered for the background and for the cover.
            ArtworkTarget::Episode {
                show_tmdb_id: Some(show_tmdb_id),
                season_number: Some(season_number),
                episode_number,
            } => self
                .client
                .tv_episode_images(show_tmdb_id, season_number, episode_number, &self.include_languages())
                .await?
                .map(|images| images.stills),
            ArtworkTarget::Person { tmdb_id: Some(tmdb_id) } if image_type == ImageType::Cover => {
                self.client.person_images(tmdb_id).await?.map(|images| images.profiles)
            }
            _ => None,
        };
        Ok(images.unwrap_or_default().iter().filter_map(|image| self.candidate(image)).collect())
    }

    /// The URL to download a candidate from, derived from its source URI; `None` for a URI
    /// that is not one of TMDB's image host. The URI is admin input, so nothing else is fetched.
    pub fn download_url(&self, source_uri: Option<&str>) -> Option<String> {
        let source_uri = source_uri?;
        let scheme = source_uri.get(..SCHEME.len())?;
        if !scheme.eq_ignore_ascii_case(SCHEME) {
            return None;
        }
        let url = &source_uri[SCHEME.len()..];
        url.starts_with(&self.image_base.url("/")).then(|| url.to_string())
    }

    fn include_languages(&self) -> String {
        let mut tags: Vec<&str> = Vec::new();
        for tag in self.languages.iter().map(String::as_str).chain(["null"]) {
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        tags.join(",")
    }

    fn candidate(&self, image: &Image) -> Option<RemoteImageCandidate> {
        let original = self.image_base.url(image.file_path.as_deref()?);
        Some(RemoteImageCandidate {
            preview_url: original.replace("/original/", &format!("/{PREVIEW_SIZE}/")),
            source_uri: format!("{SCHEME}{original}"),
            source: MetadataSource::Tmdb,
            width: image.width,
            height: image.height,
            language: iso3_of(image.iso_639_1.as_ref()),
            score: image.vote_average,
        })
    }
}

/// An image's language is stored as ISO 639-3; TMDB hands out 639-1, or nothing for
/// text-less artwork.
pub fn iso3_of(iso_639_1: Option<&serde_json::Value>) -> Option<String> {
    let tag = iso_639_1?.as_str()?;
    if tag.trim().is_empty() || tag == "null" {
        return None;
    }
    language::iso3(tag)
}

/// For callers that want TMDB's own ranking: best vote first.
pub fn by_score(a: &RemoteImageCandidate, b: &RemoteImageCandidate) -> Ordering {
    b.score.unwrap_or(0.0).partial_cmp(&a.score.unwrap_or(0.0)).unwrap_or(Ordering::Equal)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::super::client::testing::client;
    use super::*;

    async fn subject() -> (MockServer, TmdbArtwork) {
        let server = MockServer::start().await;
        let (client, _) = client(&server.uri());
        let subject = TmdbArtwork::new(
            client,
            TmdbImageBase::new("https://image.tmdb.org/t/p/original"),
            vec!["en".into(), "nl".into()],
        );
        (server, subject)
    }

    #[tokio::test]
    async fn movie_posters_become_cover_candidates_with_the_scan_source_uri() {
        let (server, subject) = subject().await;
        Mock::given(path("/3/movie/603/images"))
            .and(query_param("include_image_language", "en,nl,null"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "posters": [{"file_path": "/p1.jpg", "width": 2000, "height": 3000, "iso_639_1": "nl", "vote_average": 5.4}],
                "backdrops": [{"file_path": "/b1.jpg"}]})))
            .mount(&server)
            .await;
        let target = ArtworkTarget::Movie { tmdb_id: Some(603) };

        let covers = subject.candidates(target, ImageType::Cover).await;
        let backgrounds = subject.candidates(target, ImageType::Background).await;

        assert_eq!(covers.len(), 1);
        let cover = &covers[0];
        assert_eq!(cover.source_uri, "TMDB://https://image.tmdb.org/t/p/original/p1.jpg");
        assert_eq!(cover.preview_url, "https://image.tmdb.org/t/p/w500/p1.jpg");
        assert_eq!(cover.source, MetadataSource::Tmdb);
        assert_eq!(cover.language.as_deref(), Some("nld"));
        assert_eq!(cover.width, Some(2000));
        assert_eq!(cover.score, Some(5.4));
        let uris: Vec<&str> = backgrounds.iter().map(|candidate| candidate.source_uri.as_str()).collect();
        assert_eq!(uris, vec!["TMDB://https://image.tmdb.org/t/p/original/b1.jpg"]);
        // No `language` parameter goes along.
        let request = &server.received_requests().await.unwrap()[0];
        assert_eq!(request.url.query(), Some("include_image_language=en%2Cnl%2Cnull"));
    }

    #[tokio::test]
    async fn episode_stills_are_looked_up_through_the_show_and_season_numbers() {
        let (server, subject) = subject().await;
        Mock::given(path("/3/tv/1399/season/2/episode/7/images"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"stills": [{"file_path": "/s.jpg"}]})))
            .mount(&server)
            .await;
        let target = ArtworkTarget::Episode { show_tmdb_id: Some(1399), season_number: Some(2), episode_number: 7 };

        let result = subject.candidates(target, ImageType::Background).await;

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].language, None);
        assert!(result[0].source_uri.ends_with("/s.jpg"));
    }

    #[tokio::test]
    async fn items_without_a_tmdb_id_or_of_other_kinds_have_no_candidates() {
        let (server, subject) = subject().await;

        assert!(subject.candidates(ArtworkTarget::Movie { tmdb_id: None }, ImageType::Cover).await.is_empty());
        assert!(subject.candidates(ArtworkTarget::Other, ImageType::Cover).await.is_empty());
        assert!(subject.candidates(ArtworkTarget::Person { tmdb_id: Some(1) }, ImageType::Background).await.is_empty());
        assert!(subject.candidates(ArtworkTarget::Movie { tmdb_id: Some(1) }, ImageType::Icon).await.is_empty());
        assert!(
            subject
                .candidates(
                    ArtworkTarget::Episode { show_tmdb_id: Some(1), season_number: None, episode_number: 1 },
                    ImageType::Cover
                )
                .await
                .is_empty()
        );
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_tmdb_failure_yields_no_candidates_instead_of_an_error() {
        let (server, subject) = subject().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(503)).mount(&server).await;

        assert!(subject.candidates(ArtworkTarget::Movie { tmdb_id: Some(1) }, ImageType::Cover).await.is_empty());
    }

    #[tokio::test]
    async fn a_persons_profiles_are_cover_candidates() {
        let (server, subject) = subject().await;
        Mock::given(path("/3/person/301/images"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "profiles": [{"file_path": "/a.jpg", "vote_average": 1.0}, {"file_path": null}, {"file_path": "/b.jpg", "vote_average": 6.5}]})))
            .mount(&server)
            .await;

        let mut profiles = subject.candidates(ArtworkTarget::Person { tmdb_id: Some(301) }, ImageType::Cover).await;
        profiles.sort_by(by_score);

        let uris: Vec<&str> = profiles.iter().map(|candidate| candidate.preview_url.as_str()).collect();
        assert_eq!(uris, vec!["https://image.tmdb.org/t/p/w500/b.jpg", "https://image.tmdb.org/t/p/w500/a.jpg"]);
    }

    #[tokio::test]
    async fn download_url_only_for_tmdb_image_uris() {
        let (_server, subject) = subject().await;

        assert_eq!(
            subject.download_url(Some("TMDB://https://image.tmdb.org/t/p/original/p1.jpg")).as_deref(),
            Some("https://image.tmdb.org/t/p/original/p1.jpg")
        );
        assert!(subject.download_url(Some("tmdb://https://image.tmdb.org/t/p/original/p1.jpg")).is_some());
        assert_eq!(subject.download_url(Some("TMDB://https://evil.example/p1.jpg")), None);
        assert_eq!(subject.download_url(Some("file:///x.jpg")), None);
        assert_eq!(subject.download_url(Some("TM")), None);
        assert_eq!(subject.download_url(None), None);
    }

    #[test]
    fn iso3_conversion_handles_nulls_and_unknowns() {
        assert_eq!(iso3_of(None), None);
        assert_eq!(iso3_of(Some(&json!(null))), None);
        assert_eq!(iso3_of(Some(&json!("null"))), None);
        assert_eq!(iso3_of(Some(&json!("en"))).as_deref(), Some("eng"));
        assert_eq!(iso3_of(Some(&json!("xx"))), None);
    }
}
