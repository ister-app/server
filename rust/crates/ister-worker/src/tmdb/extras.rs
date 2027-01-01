//! The language-independent TMDB extras that are not part of the details: certification,
//! trailer, keywords, external ids.
//!
//! Every call degrades to "field stays empty" on failure: these are nice-to-haves and must
//! never fail the metadata event they belong to.

use std::future::Future;

use super::client::TmdbClient;
use super::fallback::{blank_to_none, join_non_blank};
use super::model::{ContentRatings, MovieReleaseDates, Video};
use crate::error::ProviderError;

/// A trailer on a video site; `site` as TMDB names it ("YouTube").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trailer {
    pub key: String,
    pub site: Option<String>,
}

/// A field that is `None` is left as it is on the film.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MovieExtras {
    pub content_rating: Option<String>,
    pub trailer: Option<Trailer>,
    /// Comma-separated.
    pub keywords: Option<String>,
}

/// A field that is `None` is left as it is on the series.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShowExtras {
    pub content_rating: Option<String>,
    pub imdb_id: Option<String>,
    pub trailer: Option<Trailer>,
    /// Comma-separated.
    pub keywords: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TmdbExtras {
    client: TmdbClient,
    /// Preferred country (ISO 3166-1) for certifications; falls back to US, then any.
    certification_country: String,
}

impl TmdbExtras {
    pub fn new(client: TmdbClient, certification_country: impl Into<String>) -> Self {
        Self { client, certification_country: certification_country.into() }
    }

    pub async fn for_movie(&self, tmdb_movie_id: i64) -> MovieExtras {
        let content_rating = safe_call("movie release dates", self.client.movie_release_dates(tmdb_movie_id))
            .await
            .and_then(|release_dates| self.movie_certification(&release_dates));
        let trailer = safe_call("movie videos", self.client.movie_videos(tmdb_movie_id))
            .await
            .and_then(|videos| select_trailer(&videos.results));
        let keywords = safe_call("movie keywords", self.client.movie_keywords(tmdb_movie_id))
            .await
            .and_then(|keywords| join_non_blank(keywords.keywords.iter().map(|keyword| keyword.name.as_deref())));
        MovieExtras { content_rating, trailer, keywords }
    }

    pub async fn for_show(&self, tmdb_series_id: i64) -> ShowExtras {
        let content_rating = safe_call("tv content ratings", self.client.tv_series_content_ratings(tmdb_series_id))
            .await
            .and_then(|ratings| self.tv_content_rating(&ratings));
        let imdb_id = safe_call("tv external ids", self.client.tv_series_external_ids(tmdb_series_id))
            .await
            .and_then(|ids| blank_to_none(ids.imdb_id.as_deref()));
        let trailer = safe_call("tv videos", self.client.tv_series_videos(tmdb_series_id))
            .await
            .and_then(|videos| select_trailer(&videos.results));
        let keywords = safe_call("tv keywords", self.client.tv_series_keywords(tmdb_series_id))
            .await
            .and_then(|keywords| join_non_blank(keywords.results.iter().map(|keyword| keyword.name.as_deref())));
        ShowExtras { content_rating, imdb_id, trailer, keywords }
    }

    /// Certification of the configured country, else US, else the first country that has one.
    fn movie_certification(&self, release_dates: &MovieReleaseDates) -> Option<String> {
        let per_country: Vec<(Option<&str>, Option<&str>)> = release_dates
            .results
            .iter()
            .map(|country| {
                let certification = first_non_blank(country.release_dates.iter().map(|date| date.certification.as_deref()));
                (country.iso_3166_1.as_deref(), certification)
            })
            .collect();
        self.country_preference(&per_country)
    }

    fn tv_content_rating(&self, ratings: &ContentRatings) -> Option<String> {
        let per_country: Vec<(Option<&str>, Option<&str>)> = ratings
            .results
            .iter()
            .map(|rating| (rating.iso_3166_1.as_deref(), first_non_blank([rating.rating.as_deref()])))
            .collect();
        self.country_preference(&per_country)
    }

    fn country_preference(&self, per_country: &[(Option<&str>, Option<&str>)]) -> Option<String> {
        for preferred in [self.certification_country.as_str(), "US"] {
            let found = per_country
                .iter()
                .filter(|(country, _)| country.is_some_and(|country| country.eq_ignore_ascii_case(preferred)))
                .find_map(|(_, certification)| *certification);
            if found.is_some() {
                return found.map(str::to_string);
            }
        }
        per_country.iter().find_map(|(_, certification)| *certification).map(str::to_string)
    }
}

async fn safe_call<T>(what: &str, call: impl Future<Output = Result<Option<T>, ProviderError>>) -> Option<T> {
    match call.await {
        Ok(answer) => answer,
        Err(error) => {
            tracing::warn!("Fetching TMDB {what} failed, leaving field empty: {error}");
            None
        }
    }
}

fn first_non_blank<'a>(values: impl IntoIterator<Item = Option<&'a str>>) -> Option<&'a str> {
    values.into_iter().flatten().find(|value| !value.trim().is_empty())
}

/// YouTube only; an official trailer before any trailer, a trailer before a teaser.
fn select_trailer(videos: &[Video]) -> Option<Trailer> {
    let is = |value: &Option<String>, wanted: &str| value.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(wanted));
    videos
        .iter()
        .filter(|video| is(&video.site, "YouTube") && video.key.is_some())
        .filter(|video| is(&video.kind, "Trailer") || is(&video.kind, "Teaser"))
        .min_by_key(|video| (!is(&video.kind, "Trailer"), video.official != Some(true)))
        .and_then(|video| Some(Trailer { key: video.key.clone()?, site: video.site.clone() }))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::super::client::testing::client;
    use super::*;

    async fn subject() -> (MockServer, TmdbExtras) {
        let server = MockServer::start().await;
        let (client, _) = client(&server.uri());
        (server, TmdbExtras::new(client, "NL"))
    }

    async fn answer(server: &MockServer, at: &str, body: Value) {
        Mock::given(path(at)).respond_with(ResponseTemplate::new(200).set_body_json(body)).mount(server).await;
    }

    async fn movie_calls(server: &MockServer, release_dates: Value, videos: Value, keywords: Value) {
        answer(server, "/3/movie/1/release_dates", json!({"results": release_dates})).await;
        answer(server, "/3/movie/1/videos", json!({"results": videos})).await;
        answer(server, "/3/movie/1/keywords", json!({"keywords": keywords})).await;
    }

    #[tokio::test]
    async fn movie_happy_flow() {
        let (server, subject) = subject().await;
        movie_calls(
            &server,
            json!([
                {"iso_3166_1": "US", "release_dates": [{"certification": "PG-13"}]},
                {"iso_3166_1": "NL", "release_dates": [{"certification": ""}, {"certification": "12"}]}]),
            json!([
                {"key": "teaser1", "site": "YouTube", "type": "Teaser", "official": true},
                {"key": "fan", "site": "YouTube", "type": "Trailer", "official": false},
                {"key": "official1", "site": "YouTube", "type": "Trailer", "official": true},
                {"key": "vimeo1", "site": "Vimeo", "type": "Trailer", "official": true}]),
            json!([{"name": "space"}, {"name": "time travel"}]),
        )
        .await;

        let movie = subject.for_movie(1).await;

        assert_eq!(movie.content_rating.as_deref(), Some("12"));
        assert_eq!(movie.trailer, Some(Trailer { key: "official1".into(), site: Some("YouTube".into()) }));
        assert_eq!(movie.keywords.as_deref(), Some("space, time travel"));
    }

    #[tokio::test]
    async fn movie_certification_falls_back_to_us() {
        let (server, subject) = subject().await;
        movie_calls(
            &server,
            json!([
                {"iso_3166_1": "US", "release_dates": [{"certification": "R"}]},
                {"iso_3166_1": "DE", "release_dates": [{"certification": "16"}]}]),
            json!([]),
            json!([]),
        )
        .await;

        let movie = subject.for_movie(1).await;

        assert_eq!(movie.content_rating.as_deref(), Some("R"));
        assert_eq!(movie.trailer, None);
        assert_eq!(movie.keywords, None);
    }

    #[tokio::test]
    async fn movie_certification_falls_back_to_first_non_empty() {
        let (server, subject) = subject().await;
        movie_calls(&server, json!([{"iso_3166_1": "DE", "release_dates": [{"certification": "16"}]}]), json!([]), json!([]))
            .await;

        assert_eq!(subject.for_movie(1).await.content_rating.as_deref(), Some("16"));
    }

    #[tokio::test]
    async fn movie_trailer_falls_back_to_teaser() {
        let (server, subject) = subject().await;
        movie_calls(
            &server,
            json!([]),
            json!([
                {"key": "clip1", "site": "YouTube", "type": "Clip", "official": true},
                {"key": "teaser1", "site": "YouTube", "type": "Teaser", "official": false}]),
            json!([]),
        )
        .await;

        assert_eq!(subject.for_movie(1).await.trailer.map(|trailer| trailer.key).as_deref(), Some("teaser1"));
    }

    #[tokio::test]
    async fn movie_failed_calls_leave_fields_empty() {
        let (server, subject) = subject().await;
        Mock::given(wiremock::matchers::method("GET")).respond_with(ResponseTemplate::new(500)).mount(&server).await;

        assert_eq!(subject.for_movie(1).await, MovieExtras::default());
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn show_happy_flow() {
        let (server, subject) = subject().await;
        answer(
            &server,
            "/3/tv/2/content_ratings",
            json!({"results": [{"iso_3166_1": "US", "rating": "TV-MA"}, {"iso_3166_1": "NL", "rating": "16"}]}),
        )
        .await;
        answer(&server, "/3/tv/2/external_ids", json!({"imdb_id": "tt0944947"})).await;
        answer(
            &server,
            "/3/tv/2/videos",
            json!({"results": [{"key": "show1", "site": "YouTube", "type": "Trailer", "official": true}]}),
        )
        .await;
        answer(&server, "/3/tv/2/keywords", json!({"results": [{"name": "dragons"}]})).await;

        let show = subject.for_show(2).await;

        assert_eq!(show.content_rating.as_deref(), Some("16"));
        assert_eq!(show.imdb_id.as_deref(), Some("tt0944947"));
        assert_eq!(show.trailer, Some(Trailer { key: "show1".into(), site: Some("YouTube".into()) }));
        assert_eq!(show.keywords.as_deref(), Some("dragons"));
    }

    #[tokio::test]
    async fn show_failed_calls_leave_fields_empty() {
        let (server, subject) = subject().await;
        Mock::given(wiremock::matchers::method("GET")).respond_with(ResponseTemplate::new(500)).mount(&server).await;

        assert_eq!(subject.for_show(2).await, ShowExtras::default());
        assert_eq!(server.received_requests().await.unwrap().len(), 4);
    }

    /// What the black-box suite's fake TMDB answers; its keywords answer carries both lists.
    #[tokio::test]
    async fn understands_the_contract_stubs_answers() {
        let (server, subject) = subject().await;
        let keywords = json!({"keywords": [{"id": 1, "name": "ice"}], "results": [{"id": 2, "name": "sea"}]});
        let videos = json!({"results": [{"key": "trailer", "site": "YouTube", "type": "Trailer", "official": true}]});
        answer(
            &server,
            "/3/movie/1/release_dates",
            json!({"results": [{"iso_3166_1": "US", "release_dates": [{"certification": "PG-13", "type": 3}]}]}),
        )
        .await;
        answer(&server, "/3/movie/1/videos", videos.clone()).await;
        answer(&server, "/3/movie/1/keywords", keywords.clone()).await;
        answer(&server, "/3/tv/2/content_ratings", json!({"results": [{"iso_3166_1": "US", "rating": "TV-PG"}]})).await;
        answer(&server, "/3/tv/2/external_ids", json!({"imdb_id": "tt0000201"})).await;
        answer(&server, "/3/tv/2/videos", videos).await;
        answer(&server, "/3/tv/2/keywords", keywords).await;

        let movie = subject.for_movie(1).await;
        let show = subject.for_show(2).await;

        assert_eq!(movie.content_rating.as_deref(), Some("PG-13"));
        assert_eq!(movie.keywords.as_deref(), Some("ice"));
        assert_eq!(movie.trailer.map(|trailer| trailer.key).as_deref(), Some("trailer"));
        assert_eq!(show.content_rating.as_deref(), Some("TV-PG"));
        assert_eq!(show.imdb_id.as_deref(), Some("tt0000201"));
        assert_eq!(show.keywords.as_deref(), Some("sea"));
    }
}
