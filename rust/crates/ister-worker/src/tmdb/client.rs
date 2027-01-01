//! The TMDB API, for exactly the endpoints the server asks.
//!
//! Every request is paced through the [`TmdbRateLimiter`] and the ones worth retrying are
//! retried: a 429 (TMDB asks clients to respect it; `Retry-After` is honoured when present)
//! and a request that got no answer. Up to four attempts, with a backoff that starts at one
//! second, grows by half each time and never exceeds thirty seconds.

use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;
use std::time::Duration;

use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue, RETRY_AFTER, USER_AGENT};
use serde::de::DeserializeOwned;

use super::model::*;
use super::rate_limit::TmdbRateLimiter;
use crate::config::TmdbConfig;
use crate::error::ProviderError;
use crate::http;

pub(crate) const MAX_ATTEMPTS: u32 = 4;
const INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// The language the language-independent calls (credits, videos, a person) are made in.
pub const DEFAULT_LANGUAGE: &str = "en-US";

/// The pause between attempts, replaceable so the tests do not really wait.
#[derive(Debug, Clone, Default)]
pub(crate) enum Pause {
    #[default]
    Sleep,
    #[cfg(test)]
    Record(Arc<Mutex<Vec<Duration>>>),
}

impl Pause {
    async fn wait(&self, duration: Duration) {
        match self {
            Self::Sleep => tokio::time::sleep(duration).await,
            #[cfg(test)]
            Self::Record(pauses) => pauses.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(duration),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TmdbClient {
    http: reqwest::Client,
    base: String,
    limiter: Arc<TmdbRateLimiter>,
    pause: Pause,
}

impl TmdbClient {
    pub fn new(config: &TmdbConfig) -> Self {
        Self::with_limiter(
            &config.api_base,
            &config.api_key,
            Arc::new(TmdbRateLimiter::new(config.max_requests_per_second)),
        )
    }

    /// With a limiter shared with other clients of the same TMDB account.
    pub fn with_limiter(api_base: &str, api_key: &str, limiter: Arc<TmdbRateLimiter>) -> Self {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(http::USER_AGENT));
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        match HeaderValue::from_str(&format!("Bearer {api_key}")) {
            Ok(mut bearer) => {
                bearer.set_sensitive(true);
                headers.insert(AUTHORIZATION, bearer);
            }
            // TMDB then answers 401, which says more than refusing to start would.
            Err(_) => tracing::warn!("The TMDB API key holds characters no header can carry; sending none"),
        }
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(READ_TIMEOUT)
            .build()
            // Only a TLS backend that cannot be initialised makes this fail.
            .expect("the HTTP client can be built: the TLS backend is compiled in");
        Self { http, base: api_base.trim_end_matches('/').to_string(), limiter, pause: Pause::Sleep }
    }

    #[cfg(test)]
    pub(crate) fn with_pause(mut self, pause: Pause) -> Self {
        self.pause = pause;
        self
    }

    /// `language` `None` is TMDB's default; `primary_release_year` narrows to films of that year.
    pub async fn search_movie(
        &self,
        query: &str,
        language: Option<&str>,
        primary_release_year: Option<i32>,
    ) -> Result<Vec<SearchMovie>, ProviderError> {
        let year = primary_release_year.map(|year| year.to_string());
        let found: Option<SearchResults<SearchMovie>> = self
            .get(
                "/3/search/movie",
                &[
                    ("query", Some(query)),
                    ("include_adult", Some("false")),
                    ("language", Some(language.unwrap_or(DEFAULT_LANGUAGE))),
                    ("primary_release_year", year.as_deref()),
                    ("page", Some("1")),
                ],
            )
            .await?;
        Ok(found.map(|found| found.results).unwrap_or_default())
    }

    /// `year` is TMDB's `year` filter (any air date in that year), not `first_air_date_year`.
    pub async fn search_tv(
        &self,
        query: &str,
        language: Option<&str>,
        year: Option<i32>,
    ) -> Result<Vec<SearchTv>, ProviderError> {
        let year = year.map(|year| year.to_string());
        let found: Option<SearchResults<SearchTv>> = self
            .get(
                "/3/search/tv",
                &[
                    ("query", Some(query)),
                    ("include_adult", Some("false")),
                    ("language", Some(language.unwrap_or(DEFAULT_LANGUAGE))),
                    ("page", Some("1")),
                    ("year", year.as_deref()),
                ],
            )
            .await?;
        Ok(found.map(|found| found.results).unwrap_or_default())
    }

    pub async fn movie_details(&self, movie_id: i64, language: &str) -> Result<Option<MovieDetails>, ProviderError> {
        self.get(&format!("/3/movie/{movie_id}"), &details_query(language)).await
    }

    pub async fn tv_series_details(
        &self,
        series_id: i64,
        language: &str,
    ) -> Result<Option<TvSeriesDetails>, ProviderError> {
        self.get(&format!("/3/tv/{series_id}"), &details_query(language)).await
    }

    /// An episode TMDB does not have is a 404: [`ProviderError::is_not_found`].
    pub async fn tv_episode_details(
        &self,
        series_id: i64,
        season_number: i32,
        episode_number: i32,
        language: &str,
    ) -> Result<Option<TvEpisodeDetails>, ProviderError> {
        self.get(
            &format!("/3/tv/{series_id}/season/{season_number}/episode/{episode_number}"),
            &details_query(language),
        )
        .await
    }

    pub async fn movie_credits(&self, movie_id: i64) -> Result<Option<MovieCredits>, ProviderError> {
        self.get(&format!("/3/movie/{movie_id}/credits"), &[("language", Some(DEFAULT_LANGUAGE))]).await
    }

    pub async fn tv_series_aggregate_credits(&self, series_id: i64) -> Result<Option<AggregateCredits>, ProviderError> {
        self.get(&format!("/3/tv/{series_id}/aggregate_credits"), &[("language", Some(DEFAULT_LANGUAGE))]).await
    }

    pub async fn tv_episode_credits(
        &self,
        series_id: i64,
        season_number: i32,
        episode_number: i32,
    ) -> Result<Option<EpisodeCredits>, ProviderError> {
        self.get(
            &format!("/3/tv/{series_id}/season/{season_number}/episode/{episode_number}/credits"),
            &[("language", Some(DEFAULT_LANGUAGE))],
        )
        .await
    }

    pub async fn person_details(&self, person_id: i64) -> Result<Option<PersonDetails>, ProviderError> {
        self.get(&format!("/3/person/{person_id}"), &[("language", Some(DEFAULT_LANGUAGE))]).await
    }

    pub async fn movie_release_dates(&self, movie_id: i64) -> Result<Option<MovieReleaseDates>, ProviderError> {
        self.get(&format!("/3/movie/{movie_id}/release_dates"), &[]).await
    }

    pub async fn movie_videos(&self, movie_id: i64) -> Result<Option<Videos>, ProviderError> {
        self.get(&format!("/3/movie/{movie_id}/videos"), &[("language", Some(DEFAULT_LANGUAGE))]).await
    }

    pub async fn movie_keywords(&self, movie_id: i64) -> Result<Option<MovieKeywords>, ProviderError> {
        self.get(&format!("/3/movie/{movie_id}/keywords"), &[]).await
    }

    pub async fn tv_series_content_ratings(&self, series_id: i64) -> Result<Option<ContentRatings>, ProviderError> {
        self.get(&format!("/3/tv/{series_id}/content_ratings"), &[]).await
    }

    pub async fn tv_series_external_ids(&self, series_id: i64) -> Result<Option<ExternalIds>, ProviderError> {
        self.get(&format!("/3/tv/{series_id}/external_ids"), &[]).await
    }

    pub async fn tv_series_videos(&self, series_id: i64) -> Result<Option<Videos>, ProviderError> {
        self.get(&format!("/3/tv/{series_id}/videos"), &[("language", Some(DEFAULT_LANGUAGE))]).await
    }

    pub async fn tv_series_keywords(&self, series_id: i64) -> Result<Option<TvKeywords>, ProviderError> {
        self.get(&format!("/3/tv/{series_id}/keywords"), &[]).await
    }

    /// `include_image_language` is a comma-separated list of tags, `null` for text-less artwork.
    pub async fn movie_images(
        &self,
        movie_id: i64,
        include_image_language: &str,
    ) -> Result<Option<MediaImages>, ProviderError> {
        self.get(&format!("/3/movie/{movie_id}/images"), &[("include_image_language", Some(include_image_language))])
            .await
    }

    pub async fn tv_series_images(
        &self,
        series_id: i64,
        include_image_language: &str,
    ) -> Result<Option<MediaImages>, ProviderError> {
        self.get(&format!("/3/tv/{series_id}/images"), &[("include_image_language", Some(include_image_language))])
            .await
    }

    pub async fn tv_episode_images(
        &self,
        series_id: i64,
        season_number: i32,
        episode_number: i32,
        include_image_language: &str,
    ) -> Result<Option<EpisodeImages>, ProviderError> {
        self.get(
            &format!("/3/tv/{series_id}/season/{season_number}/episode/{episode_number}/images"),
            &[("include_image_language", Some(include_image_language))],
        )
        .await
    }

    pub async fn person_images(&self, person_id: i64) -> Result<Option<PersonImages>, ProviderError> {
        self.get(&format!("/3/person/{person_id}/images"), &[]).await
    }

    /// `None` for a success without a body.
    async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, Option<&str>)],
    ) -> Result<Option<T>, ProviderError> {
        let mut url = format!("{}{}", self.base, path);
        let mut separator = '?';
        for (name, value) in query {
            if let Some(value) = value {
                url.push(separator);
                url.push_str(name);
                url.push('=');
                url.push_str(&http::encode(value));
                separator = '&';
            }
        }
        let body = self.send(&url).await?;
        if body.iter().all(u8::is_ascii_whitespace) {
            return Ok(None);
        }
        serde_json::from_slice(&body).map(Some).map_err(|e| ProviderError::Parse { url, message: e.to_string() })
    }

    async fn send(&self, url: &str) -> Result<Vec<u8>, ProviderError> {
        let mut backoff = INITIAL_BACKOFF;
        let mut attempt = 1;
        loop {
            // Every attempt counts against TMDB's limit, so every attempt waits for a slot.
            self.limiter.acquire().await;
            let last_attempt = attempt == MAX_ATTEMPTS;
            let mut wait = backoff;
            match self.attempt(url).await {
                Ok(Attempt::Body(body)) => return Ok(body),
                Ok(Attempt::RateLimited { retry_after }) => {
                    if last_attempt {
                        // An ordinary failure: the event takes the three attempts and then the dead-letter
                        // queue, where an administrator replays it once TMDB lets up.
                        return Err(ProviderError::Status { status: 429, url: url.to_string() });
                    }
                    if let Some(retry_after) = retry_after {
                        wait = retry_after;
                    }
                }
                Err(error @ ProviderError::Transport { .. }) if !last_attempt => {
                    tracing::debug!("TMDB request failed (attempt {attempt}/{MAX_ATTEMPTS}): {error}");
                }
                Err(error) => return Err(error),
            }
            self.pause.wait(wait.min(MAX_BACKOFF)).await;
            backoff = (backoff + backoff / 2).min(MAX_BACKOFF);
            attempt += 1;
        }
    }

    async fn attempt(&self, url: &str) -> Result<Attempt, ProviderError> {
        let response = self.http.get(url).send().await.map_err(|source| http::transport(url, source))?;
        let status = response.status().as_u16();
        if status == 429 {
            return Ok(Attempt::RateLimited { retry_after: retry_after(response.headers()) });
        }
        if status >= 400 {
            return Err(ProviderError::Status { status, url: url.to_string() });
        }
        let body = response.bytes().await.map_err(|source| http::transport(url, source))?;
        Ok(Attempt::Body(body.to_vec()))
    }
}

enum Attempt {
    Body(Vec<u8>),
    RateLimited { retry_after: Option<Duration> },
}

/// The query of a details call. Nothing is appended to the answer, and that is said with an
/// empty `append_to_response`, the form every node sends.
fn details_query(language: &str) -> [(&'static str, Option<&str>); 2] {
    [("append_to_response", Some("")), ("language", Some(language))]
}

/// `Retry-After` in seconds; the HTTP-date form is not used by TMDB and falls back to the backoff.
pub(crate) fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?;
    value.trim().parse::<u64>().ok().map(Duration::from_secs)
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// A client against a mock server that records its pauses instead of waiting.
    pub(crate) fn client(base: &str) -> (TmdbClient, Arc<Mutex<Vec<Duration>>>) {
        let pauses = Arc::new(Mutex::new(Vec::new()));
        let client = TmdbClient::with_limiter(base, "secret-token", Arc::new(TmdbRateLimiter::new(1000)))
            .with_pause(Pause::Record(pauses.clone()));
        (client, pauses)
    }
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::testing::client;
    use super::*;

    const MOVIE_JSON: &str = r#"{"id":603,"title":"The Matrix","poster_path":"/p.jpg"}"#;

    fn millis(pauses: &Arc<Mutex<Vec<Duration>>>) -> Vec<u128> {
        pauses.lock().unwrap().iter().map(Duration::as_millis).collect()
    }

    #[tokio::test]
    async fn sends_the_bearer_token_and_decodes_the_answer() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/3/movie/603"))
            .and(header("Authorization", "Bearer secret-token"))
            .respond_with(ResponseTemplate::new(200).set_body_string(MOVIE_JSON))
            .mount(&server)
            .await;
        let (client, _) = client(&server.uri());

        let movie = client.movie_details(603, "nl").await.unwrap().unwrap();

        assert_eq!(movie.title.as_deref(), Some("The Matrix"));
        assert_eq!(movie.poster_path.as_deref(), Some("/p.jpg"));
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].url.query(), Some("append_to_response=&language=nl"));
        assert_eq!(requests[0].headers.get("Accept").unwrap(), "application/json");
    }

    /// A base URL with a path of its own (a mock that serves several providers) keeps that path.
    #[tokio::test]
    async fn the_base_url_may_carry_a_path() {
        let server = MockServer::start().await;
        Mock::given(path("/tmdb/3/movie/603"))
            .respond_with(ResponseTemplate::new(200).set_body_string(MOVIE_JSON))
            .expect(1)
            .mount(&server)
            .await;
        let (client, _) = client(&format!("{}/tmdb/", server.uri()));

        assert!(client.movie_details(603, "nl").await.unwrap().is_some());
    }

    #[tokio::test]
    async fn the_searches_send_the_parameters_tmdb_expects() {
        let server = MockServer::start().await;
        Mock::given(path("/3/search/movie"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"results":[{"id":1,"title":"A"}]}"#))
            .mount(&server)
            .await;
        Mock::given(path("/3/search/tv"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"results":null}"#))
            .mount(&server)
            .await;
        let (client, _) = client(&server.uri());

        assert_eq!(client.search_movie("V for Vendetta: 1/2 & more", None, Some(2005)).await.unwrap().len(), 1);
        client.search_movie("Movie", Some("nl"), None).await.unwrap();
        assert!(client.search_tv("Show", None, Some(2024)).await.unwrap().is_empty());

        let requests = server.received_requests().await.unwrap();
        assert_eq!(
            requests[0].url.query(),
            Some(
                "query=V%20for%20Vendetta%3A%201%2F2%20%26%20more&include_adult=false&language=en-US\
                 &primary_release_year=2005&page=1"
            )
        );
        assert_eq!(requests[1].url.query(), Some("query=Movie&include_adult=false&language=nl&page=1"));
        assert_eq!(requests[2].url.query(), Some("query=Show&include_adult=false&language=en-US&page=1&year=2024"));
    }

    #[tokio::test]
    async fn the_other_calls_use_the_documented_paths() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(200).set_body_string("{}")).mount(&server).await;
        let (client, _) = client(&server.uri());

        client.tv_series_details(2, "en").await.unwrap();
        client.tv_episode_details(2, 3, 4, "en").await.unwrap();
        client.movie_credits(1).await.unwrap();
        client.tv_series_aggregate_credits(2).await.unwrap();
        client.tv_episode_credits(2, 3, 4).await.unwrap();
        client.person_details(5).await.unwrap();
        client.movie_release_dates(1).await.unwrap();
        client.movie_videos(1).await.unwrap();
        client.movie_keywords(1).await.unwrap();
        client.tv_series_content_ratings(2).await.unwrap();
        client.tv_series_external_ids(2).await.unwrap();
        client.tv_series_videos(2).await.unwrap();
        client.tv_series_keywords(2).await.unwrap();
        client.movie_images(1, "en,nl,null").await.unwrap();
        client.tv_series_images(2, "en,nl,null").await.unwrap();
        client.tv_episode_images(2, 3, 4, "en,nl,null").await.unwrap();
        client.person_images(5).await.unwrap();

        let asked: Vec<String> = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|request| match request.url.query() {
                Some(query) => format!("{}?{}", request.url.path(), query),
                None => request.url.path().to_string(),
            })
            .collect();
        assert_eq!(
            asked,
            vec![
                "/3/tv/2?append_to_response=&language=en",
                "/3/tv/2/season/3/episode/4?append_to_response=&language=en",
                "/3/movie/1/credits?language=en-US",
                "/3/tv/2/aggregate_credits?language=en-US",
                "/3/tv/2/season/3/episode/4/credits?language=en-US",
                "/3/person/5?language=en-US",
                "/3/movie/1/release_dates",
                "/3/movie/1/videos?language=en-US",
                "/3/movie/1/keywords",
                "/3/tv/2/content_ratings",
                "/3/tv/2/external_ids",
                "/3/tv/2/videos?language=en-US",
                "/3/tv/2/keywords",
                "/3/movie/1/images?include_image_language=en%2Cnl%2Cnull",
                "/3/tv/2/images?include_image_language=en%2Cnl%2Cnull",
                "/3/tv/2/season/3/episode/4/images?include_image_language=en%2Cnl%2Cnull",
                "/3/person/5/images",
            ]
        );
    }

    #[tokio::test]
    async fn a_rate_limited_request_is_retried() {
        let server = MockServer::start().await;
        Mock::given(path("/3/movie/603"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0").set_body_string("{}"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(path("/3/movie/603"))
            .respond_with(ResponseTemplate::new(200).set_body_string(MOVIE_JSON))
            .mount(&server)
            .await;
        let (client, pauses) = client(&server.uri());

        let movie = client.movie_details(603, "nl").await.unwrap();

        assert!(movie.is_some());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
        assert_eq!(millis(&pauses), vec![0]);
    }

    /// The episode mapping treats exactly this as "TMDB does not have this episode".
    #[tokio::test]
    async fn not_found_surfaces_as_not_found() {
        let server = MockServer::start().await;
        Mock::given(path("/3/tv/1/season/5/episode/10"))
            .respond_with(ResponseTemplate::new(404).set_body_string(r#"{"status_code":34}"#))
            .mount(&server)
            .await;
        let (client, pauses) = client(&server.uri());

        let error = client.tv_episode_details(1, 5, 10, "en").await.unwrap_err();

        assert!(error.is_not_found());
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
        assert!(millis(&pauses).is_empty());
    }

    #[tokio::test]
    async fn gives_up_after_four_attempts_with_a_growing_backoff() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(429)).mount(&server).await;
        let (client, pauses) = client(&server.uri());

        let error = client.movie_details(1, "en").await.unwrap_err();

        assert!(matches!(error, ProviderError::Status { status: 429, .. }), "{error}");
        assert_eq!(server.received_requests().await.unwrap().len(), 4);
        assert_eq!(millis(&pauses), vec![1000, 1500, 2250]);
    }

    #[tokio::test]
    async fn honours_retry_after_but_never_waits_longer_than_thirty_seconds() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "7"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "3600"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(200).set_body_string("{}")).mount(&server).await;
        let (client, pauses) = client(&server.uri());

        assert!(client.movie_details(1, "en").await.unwrap().is_some());

        assert_eq!(millis(&pauses), vec![7000, 30000]);
    }

    #[tokio::test]
    async fn retries_a_request_without_an_answer_and_reports_the_last_failure() {
        // A port nothing listens on: the listener is gone before the first request.
        let uri = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", listener.local_addr().unwrap())
        };
        let (client, pauses) = client(&uri);

        let error = client.movie_details(1, "en").await.unwrap_err();

        assert!(matches!(error, ProviderError::Transport { .. }), "{error}");
        assert_eq!(millis(&pauses), vec![1000, 1500, 2250]);
    }

    #[tokio::test]
    async fn an_ordinary_error_is_not_retried() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(500)).mount(&server).await;
        let (client, pauses) = client(&server.uri());

        let error = client.movie_details(1, "en").await.unwrap_err();

        assert_eq!(error.status(), Some(500));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
        assert!(millis(&pauses).is_empty());
    }

    /// A provider that sheds load is waited for by the handler, not retried here.
    #[tokio::test]
    async fn an_overloaded_tmdb_is_busy_at_once() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(503)).mount(&server).await;
        let (client, pauses) = client(&server.uri());

        let error = client.movie_details(1, "en").await.unwrap_err();

        assert!(matches!(error, ProviderError::Status { status: 503, .. }));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
        assert!(millis(&pauses).is_empty());
    }

    #[tokio::test]
    async fn an_answer_that_is_not_json_is_unreadable_and_an_empty_one_is_nothing() {
        let server = MockServer::start().await;
        Mock::given(path("/3/movie/1"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
            .mount(&server)
            .await;
        Mock::given(path("/3/movie/2")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
        let (client, _) = client(&server.uri());

        assert!(matches!(client.movie_details(1, "en").await, Err(ProviderError::Parse { .. })));
        assert_eq!(client.movie_details(2, "en").await.unwrap(), None);
    }

    #[test]
    fn an_unreadable_retry_after_falls_back_to_the_backoff() {
        let mut headers = HeaderMap::new();
        assert_eq!(retry_after(&headers), None);
        headers.insert(RETRY_AFTER, HeaderValue::from_static("Wed, 21 Oct 2026 07:28:00 GMT"));
        assert_eq!(retry_after(&headers), None);
        headers.insert(RETRY_AFTER, HeaderValue::from_static(" 2 "));
        assert_eq!(retry_after(&headers), Some(Duration::from_secs(2)));
    }
}
