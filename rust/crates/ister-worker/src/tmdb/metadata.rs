//! What TMDB knows of a film, a series or an episode, in one language.

use chrono::NaiveDate;
use sqlx::types::BigDecimal;

use super::TmdbImageBase;
use super::client::TmdbClient;
use super::fallback::{self, FALLBACK_LANGUAGE, blank_to_none, join_non_blank, positive_or_none, with_votes};
use super::model::{MovieDetails, SearchMovie, SearchTv, TvSeriesDetails};
use super::search::TmdbSearch;
use crate::error::ProviderError;
use crate::language;

/// TMDB's details of one item in one language. The texts are per language; everything from
/// `runtime` on is the same in every language and belongs on the item itself.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TmdbResult {
    /// ISO 639-3, as the metadata rows store it.
    pub language: String,
    pub title: Option<String>,
    pub released: NaiveDate,
    /// `TMDB://<id>`
    pub source_uri: String,
    pub description: Option<String>,
    pub poster_url: Option<String>,
    pub background_url: Option<String>,
    /// TMDB id of the movie, show or episode itself.
    pub tmdb_id: i64,
    /// Only for episodes: the TMDB id of the series, needed for the episode's credits.
    pub series_tmdb_id: Option<i64>,
    pub tagline: Option<String>,
    /// Comma-separated localized genre names.
    pub genres: Option<String>,
    pub runtime: Option<i32>,
    pub vote_average: Option<BigDecimal>,
    pub vote_count: Option<i32>,
    pub status: Option<String>,
    pub homepage: Option<String>,
    pub imdb_id: Option<String>,
    pub collection_tmdb_id: Option<i32>,
    pub collection_name: Option<String>,
    /// Comma-separated production company names.
    pub studios: Option<String>,
    /// Comma-separated network names (series only).
    pub networks: Option<String>,
    /// Comma-separated ISO 3166-1 country codes.
    pub origin_country: Option<String>,
}

/// Looks an item up by the name and year it was scanned with and reads its details.
#[derive(Debug, Clone)]
pub struct TmdbMetadata {
    client: TmdbClient,
    search: TmdbSearch,
    image_base: TmdbImageBase,
}

impl TmdbMetadata {
    pub fn new(client: TmdbClient, languages: Vec<String>, image_base: TmdbImageBase) -> Self {
        Self { search: TmdbSearch::new(client.clone(), languages), client, image_base }
    }

    pub fn search(&self) -> &TmdbSearch {
        &self.search
    }

    /// `None` when TMDB has no such film, or one without a release date or an overview.
    pub async fn movie(&self, name: &str, release_year: i32, language: &str) -> Result<Option<TmdbResult>, ProviderError> {
        match self.search.find_movie(name, release_year).await? {
            Some(found) => self.movie_details(&found, language).await,
            None => Ok(None),
        }
    }

    pub async fn movie_details(&self, found: &SearchMovie, language: &str) -> Result<Option<TmdbResult>, ProviderError> {
        let Some(movie) = self.client.movie_details(found.id, language).await? else {
            tracing::debug!("Couldn't find Movie {:?} {:?} {language}", found.title, found.release_date);
            return Ok(None);
        };
        // No translation in this language: TMDB echoes the original title with an empty
        // overview. The English texts are taken for this language's row instead.
        let mut title = movie.title.clone();
        let mut overview = movie.overview.clone();
        let mut tagline = movie.tagline.clone();
        if fallback::needs_fallback(
            Some(language),
            title.as_deref(),
            movie.original_title.as_deref(),
            movie.original_language.as_deref(),
        ) && let Some(english) = self.client.movie_details(found.id, FALLBACK_LANGUAGE).await?
        {
            title = fallback::pick(english.title, title);
            overview = fallback::pick(overview, english.overview);
            tagline = fallback::pick(tagline, english.tagline);
        }
        let (Some(release_date), Some(overview)) = (movie.release_date.as_deref(), overview) else {
            tracing::debug!("Couldn't find Movie {:?} {:?} {language}", found.title, found.release_date);
            return Ok(None);
        };
        Ok(Some(TmdbResult {
            language: iso3(language)?,
            title,
            released: date(release_date, "release_date")?,
            source_uri: format!("TMDB://{}", movie.id),
            tmdb_id: movie.id,
            description: blank_to_none(Some(&overview)),
            poster_url: movie.poster_path.as_deref().map(|path| self.image_base.url(path)),
            background_url: movie.backdrop_path.as_deref().map(|path| self.image_base.url(path)),
            tagline: blank_to_none(tagline.as_deref()),
            genres: join_non_blank(movie.genres.iter().map(|genre| genre.name.as_deref())),
            runtime: positive_or_none(movie.runtime),
            vote_average: with_votes(movie.vote_count, movie.vote_average.clone()),
            vote_count: positive_or_none(movie.vote_count),
            status: blank_to_none(movie.status.as_deref()),
            homepage: blank_to_none(movie.homepage.as_deref()),
            imdb_id: blank_to_none(movie.imdb_id.as_deref()),
            collection_tmdb_id: collection_id(&movie),
            collection_name: collection_name(&movie),
            studios: join_non_blank(movie.production_companies.iter().map(|company| company.name.as_deref())),
            origin_country: join_non_blank(movie.production_countries.iter().map(|country| country.iso_3166_1.as_deref())),
            ..Default::default()
        }))
    }

    /// `None` when TMDB has no such series, or one without a first air date or an overview.
    pub async fn show(&self, name: &str, release_year: i32, language: &str) -> Result<Option<TmdbResult>, ProviderError> {
        match self.search.find_series(name, release_year).await? {
            Some(found) => self.show_details(&found, language).await,
            None => Ok(None),
        }
    }

    pub async fn show_details(&self, found: &SearchTv, language: &str) -> Result<Option<TmdbResult>, ProviderError> {
        let Some(series) = self.client.tv_series_details(found.id, language).await? else {
            tracing::debug!("Couldn't find Show {:?} {:?} {language}", found.name, found.first_air_date);
            return Ok(None);
        };
        let mut title = series.name.clone();
        let mut overview = series.overview.clone();
        let mut tagline = series.tagline.clone();
        if fallback::needs_fallback(
            Some(language),
            title.as_deref(),
            series.original_name.as_deref(),
            series.original_language.as_deref(),
        ) && let Some(english) = self.client.tv_series_details(found.id, FALLBACK_LANGUAGE).await?
        {
            title = fallback::pick(english.name, title);
            overview = fallback::pick(overview, english.overview);
            tagline = fallback::pick(tagline, english.tagline);
        }
        let (Some(first_air_date), Some(overview)) = (series.first_air_date.as_deref(), overview) else {
            tracing::debug!("Couldn't find Show {:?} {:?} {language}", found.name, found.first_air_date);
            return Ok(None);
        };
        Ok(Some(TmdbResult {
            language: iso3(language)?,
            title,
            released: date(first_air_date, "first_air_date")?,
            source_uri: format!("TMDB://{}", series.id),
            tmdb_id: series.id,
            description: blank_to_none(Some(&overview)),
            poster_url: series.poster_path.as_deref().map(|path| self.image_base.url(path)),
            background_url: series.backdrop_path.as_deref().map(|path| self.image_base.url(path)),
            tagline: blank_to_none(tagline.as_deref()),
            genres: join_non_blank(series.genres.iter().map(|genre| genre.name.as_deref())),
            vote_average: with_votes(series.vote_count, series.vote_average.clone()),
            vote_count: positive_or_none(series.vote_count),
            status: blank_to_none(series.status.as_deref()),
            homepage: blank_to_none(series.homepage.as_deref()),
            networks: join_non_blank(series.networks.iter().map(|network| network.name.as_deref())),
            studios: join_non_blank(series.production_companies.iter().map(|company| company.name.as_deref())),
            origin_country: origin_country(&series),
            ..Default::default()
        }))
    }

    /// `None` when TMDB has no such series or episode (specials, mis-numbered episodes), or
    /// an episode without an air date or an overview.
    pub async fn episode(
        &self,
        show_name: &str,
        release_year: i32,
        season_number: i32,
        episode_number: i32,
        language: &str,
    ) -> Result<Option<TmdbResult>, ProviderError> {
        tracing::debug!(
            "Getting metadata from TMDB for show {show_name} ({release_year}) s{season_number}e{episode_number} in {language}"
        );
        match self.search.find_series(show_name, release_year).await? {
            Some(found) => self.episode_details(&found, season_number, episode_number, language).await,
            None => Ok(None),
        }
    }

    pub async fn episode_details(
        &self,
        series: &SearchTv,
        season_number: i32,
        episode_number: i32,
        language: &str,
    ) -> Result<Option<TmdbResult>, ProviderError> {
        let episode = match self.client.tv_episode_details(series.id, season_number, episode_number, language).await {
            Ok(episode) => episode,
            // TMDB simply does not have this episode. That is "no metadata", like any other,
            // and must not dead-letter the message.
            Err(error) if error.is_not_found() => {
                tracing::debug!("TMDB has no episode s{season_number}e{episode_number} for series {}", series.id);
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let Some(episode) = episode else { return Ok(None) };
        let (Some(air_date), Some(overview)) = (episode.air_date.as_deref(), episode.overview.as_deref()) else {
            tracing::debug!("Couldn't find Episode {season_number} {episode_number} {language}");
            return Ok(None);
        };
        Ok(Some(TmdbResult {
            language: iso3(language)?,
            title: episode_title(episode.name.clone(), episode.episode_number, language),
            released: date(air_date, "air_date")?,
            source_uri: format!("TMDB://{}", episode.id),
            tmdb_id: episode.id,
            series_tmdb_id: Some(series.id),
            description: (!overview.trim().is_empty()).then(|| overview.to_string()),
            background_url: episode.still_path.as_deref().map(|path| self.image_base.url(path)),
            runtime: positive_or_none(episode.runtime),
            vote_average: with_votes(episode.vote_count, episode.vote_average.clone()),
            vote_count: positive_or_none(episode.vote_count),
            ..Default::default()
        }))
    }
}

fn iso3(language_tag: &str) -> Result<String, ProviderError> {
    language::iso3(language_tag).ok_or_else(|| ProviderError::Language(language_tag.to_string()))
}

/// TMDB's dates are `yyyy-mm-dd`; an empty one is how it says "unknown".
fn date(value: &str, field: &str) -> Result<NaiveDate, ProviderError> {
    let parsed = if value.len() == 10 { NaiveDate::parse_from_str(value, "%Y-%m-%d").ok() } else { None };
    parsed.ok_or_else(|| ProviderError::Parse {
        url: "TMDB".to_string(),
        message: format!("{field} {value:?} is not a date"),
    })
}

fn collection_id(movie: &MovieDetails) -> Option<i32> {
    let id = movie.belongs_to_collection.as_ref()?.get("id")?;
    // Wraps the way a narrowing conversion does; TMDB's ids are far from that range.
    id.as_i64().map(|id| id as i32).or_else(|| id.as_f64().map(|id| id as i32))
}

fn collection_name(movie: &MovieDetails) -> Option<String> {
    movie.belongs_to_collection.as_ref()?.get("name")?.as_str().map(str::to_string)
}

fn origin_country(series: &TvSeriesDetails) -> Option<String> {
    join_non_blank(series.origin_country.iter().map(|country| country.as_deref()))
}

/// TMDB names an episode without a title "Episode 5" ("Aflevering 5"); that placeholder is not
/// stored as a title. A language whose placeholder is not known keeps the name as it is.
fn episode_title(name: Option<String>, episode_number: Option<i32>, language: &str) -> Option<String> {
    let placeholder = match (language, episode_number) {
        ("en", Some(number)) => Some(format!("Episode {number}")),
        ("nl", Some(number)) => Some(format!("Aflevering {number}")),
        _ => None,
    };
    if placeholder.is_some() && placeholder == name { None } else { name }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::matchers::{method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::super::client::testing::client;
    use super::*;

    const IMAGE_BASE: &str = "https://image.tmdb.org/t/p/original";

    /// TMDB with nothing in it: every search is empty unless a test says otherwise.
    async fn tmdb() -> (MockServer, TmdbMetadata) {
        let server = MockServer::start().await;
        for search in ["/3/search/movie", "/3/search/tv"] {
            Mock::given(method("GET"))
                .and(path(search))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": []})))
                .with_priority(10)
                .mount(&server)
                .await;
        }
        let (client, _) = client(&server.uri());
        let subject = TmdbMetadata::new(client, vec!["en".into(), "nl".into()], TmdbImageBase::new(IMAGE_BASE));
        (server, subject)
    }

    /// The first search: TMDB's default language, with the year.
    async fn movie_search(server: &MockServer, query: &str, year: &str, results: Value) {
        Mock::given(path("/3/search/movie"))
            .and(query_param("query", query))
            .and(query_param("language", "en-US"))
            .and(query_param("primary_release_year", year))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": results})))
            .mount(server)
            .await;
    }

    async fn tv_search(server: &MockServer, query: &str, year: &str, results: Value) {
        Mock::given(path("/3/search/tv"))
            .and(query_param("query", query))
            .and(query_param("language", "en-US"))
            .and(query_param("year", year))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": results})))
            .mount(server)
            .await;
    }

    async fn details(server: &MockServer, at: &str, language: &str, body: Value) {
        Mock::given(path(at))
            .and(query_param("language", language))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server)
            .await;
    }

    async fn asked(server: &MockServer, at: &str) -> usize {
        server.received_requests().await.unwrap().iter().filter(|request| request.url.path() == at).count()
    }

    // ----- movies -----

    #[tokio::test]
    async fn movie_happy_flow() {
        let (server, subject) = tmdb().await;
        movie_search(&server, "Movie", "2024", json!([{"id": 99}])).await;
        details(
            &server,
            "/3/movie/99",
            "en",
            json!({"id": 99, "title": "Movie", "release_date": "2024-06-15", "overview": "A great movie",
                   "poster_path": "/poster.jpg", "backdrop_path": "/backdrop.jpg"}),
        )
        .await;

        let result = subject.movie("Movie", 2024, "en").await.unwrap().unwrap();

        assert_eq!(result.language, "eng");
        assert_eq!(result.title.as_deref(), Some("Movie"));
        assert_eq!(result.description.as_deref(), Some("A great movie"));
        assert_eq!(result.poster_url.as_deref(), Some("https://image.tmdb.org/t/p/original/poster.jpg"));
        assert_eq!(result.background_url.as_deref(), Some("https://image.tmdb.org/t/p/original/backdrop.jpg"));
        assert_eq!(result.released, NaiveDate::from_ymd_opt(2024, 6, 15).unwrap());
        assert_eq!(result.source_uri, "TMDB://99");
        assert_eq!(result.tmdb_id, 99);
    }

    #[tokio::test]
    async fn movie_happy_flow_with_null_paths() {
        let (server, subject) = tmdb().await;
        movie_search(&server, "Movie", "2024", json!([{"id": 1}])).await;
        details(
            &server,
            "/3/movie/1",
            "en",
            json!({"id": 1, "title": "Movie", "release_date": "2024-01-01", "overview": "overview",
                   "poster_path": null, "backdrop_path": null}),
        )
        .await;

        let result = subject.movie("Movie", 2024, "en").await.unwrap().unwrap();

        assert_eq!(result.poster_url, None);
        assert_eq!(result.background_url, None);
    }

    #[tokio::test]
    async fn movie_maps_enrichment_fields() {
        let (server, subject) = tmdb().await;
        movie_search(&server, "Movie", "2024", json!([{"id": 99}])).await;
        details(
            &server,
            "/3/movie/99",
            "en",
            json!({"id": 99, "title": "Movie", "release_date": "2024-06-15", "overview": "A great movie",
                   "tagline": "One tagline to rule them all",
                   "genres": [{"id": 878, "name": "Science Fiction"}, {"id": 28, "name": "Action"}],
                   "runtime": 138, "vote_average": 7.8, "vote_count": 1234, "status": "Released",
                   "homepage": "https://example.com", "imdb_id": "tt1234567",
                   "belongs_to_collection": {"id": 10, "name": "The Movie Collection"},
                   "production_companies": [{"name": "Warner Bros. Pictures"}],
                   "production_countries": [{"iso_3166_1": "US"}]}),
        )
        .await;

        let result = subject.movie("Movie", 2024, "en").await.unwrap().unwrap();

        assert_eq!(result.tagline.as_deref(), Some("One tagline to rule them all"));
        assert_eq!(result.genres.as_deref(), Some("Science Fiction, Action"));
        assert_eq!(result.runtime, Some(138));
        assert_eq!(result.vote_average, Some("7.8".parse().unwrap()));
        assert_eq!(result.vote_count, Some(1234));
        assert_eq!(result.status.as_deref(), Some("Released"));
        assert_eq!(result.homepage.as_deref(), Some("https://example.com"));
        assert_eq!(result.imdb_id.as_deref(), Some("tt1234567"));
        assert_eq!(result.collection_tmdb_id, Some(10));
        assert_eq!(result.collection_name.as_deref(), Some("The Movie Collection"));
        assert_eq!(result.studios.as_deref(), Some("Warner Bros. Pictures"));
        assert_eq!(result.origin_country.as_deref(), Some("US"));
    }

    #[tokio::test]
    async fn movie_enrichment_fields_null_safe() {
        let (server, subject) = tmdb().await;
        movie_search(&server, "Movie", "2024", json!([{"id": 99}])).await;
        details(
            &server,
            "/3/movie/99",
            "en",
            json!({"release_date": "2024-06-15", "overview": "A great movie", "tagline": "  ", "runtime": 0}),
        )
        .await;

        let result = subject.movie("Movie", 2024, "en").await.unwrap().unwrap();

        assert_eq!(result.tagline, None);
        assert_eq!(result.genres, None);
        assert_eq!(result.runtime, None);
        assert_eq!(result.collection_tmdb_id, None);
        assert_eq!(result.collection_name, None);
    }

    #[tokio::test]
    async fn movie_returns_empty_when_no_search_results() {
        let (server, subject) = tmdb().await;
        movie_search(&server, "Movie", "2024", json!([])).await;

        assert_eq!(subject.movie("Movie", 2024, "en").await.unwrap(), None);
    }

    #[tokio::test]
    async fn movie_returns_empty_when_the_search_answers_without_a_body() {
        let (server, subject) = tmdb().await;
        Mock::given(path("/3/search/movie")).respond_with(ResponseTemplate::new(200)).mount(&server).await;

        assert_eq!(subject.movie("Movie", 2024, "en").await.unwrap(), None);
    }

    #[tokio::test]
    async fn movie_returns_empty_when_details_miss_required_fields() {
        let (server, subject) = tmdb().await;
        movie_search(&server, "Movie", "2024", json!([{"id": 1}])).await;
        details(&server, "/3/movie/1", "en", json!({"id": 1, "release_date": null})).await;

        assert_eq!(subject.movie("Movie", 2024, "en").await.unwrap(), None);
    }

    #[tokio::test]
    async fn movie_falls_back_to_english_texts_when_the_language_has_no_translation() {
        let (server, subject) = tmdb().await;
        movie_search(&server, "Your Name", "2016", json!([{"id": 372058}])).await;
        details(
            &server,
            "/3/movie/372058",
            "nl",
            json!({"id": 372058, "title": "君の名は。", "original_title": "君の名は。", "original_language": "ja",
                   "overview": "", "release_date": "2016-08-26"}),
        )
        .await;
        details(
            &server,
            "/3/movie/372058",
            "en",
            json!({"title": "Your Name.", "overview": "Two strangers swap bodies."}),
        )
        .await;

        let result = subject.movie("Your Name", 2016, "nl").await.unwrap().unwrap();

        assert_eq!(result.language, "nld");
        assert_eq!(result.title.as_deref(), Some("Your Name."));
        assert_eq!(result.description.as_deref(), Some("Two strangers swap bodies."));
    }

    /// "V for Vendetta (2005)": the year filter finds nothing, the year-less search does, one year off.
    #[tokio::test]
    async fn finds_a_movie_whose_directory_year_is_off_by_one() {
        let (server, subject) = tmdb().await;
        movie_search(&server, "V for Vendetta", "2005", json!([])).await;
        Mock::given(path("/3/search/movie"))
            .and(query_param("query", "V for Vendetta"))
            .and(query_param_is_missing("primary_release_year"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
                {"id": 752, "title": "V for Vendetta", "release_date": "2006-02-23", "popularity": 40},
                {"id": 753, "title": "V for Vendetta: Unmasked", "release_date": "2006-05-01", "popularity": 50}]})))
            .mount(&server)
            .await;
        details(
            &server,
            "/3/movie/752",
            "en",
            json!({"id": 752, "title": "V for Vendetta", "release_date": "2006-02-23", "overview": "Remember, remember."}),
        )
        .await;

        let result = subject.movie("V for Vendetta", 2005, "en").await.unwrap().unwrap();

        assert_eq!(result.tmdb_id, 752);
        // In order: with the year, the same in Dutch, without the year.
        let searches: Vec<String> = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|request| request.url.path() == "/3/search/movie")
            .map(|request| request.url.query().unwrap_or_default().to_string())
            .collect();
        assert_eq!(
            searches,
            vec![
                "query=V%20for%20Vendetta&include_adult=false&language=en-US&primary_release_year=2005&page=1",
                "query=V%20for%20Vendetta&include_adult=false&language=nl&primary_release_year=2005&page=1",
                "query=V%20for%20Vendetta&include_adult=false&language=en-US&page=1",
            ]
        );
    }

    /// "300 (2006)": the year filter returns unrelated titles; without an exact match nearby, no metadata.
    #[tokio::test]
    async fn does_not_pick_an_unrelated_title_for_a_wrong_year() {
        let (server, subject) = tmdb().await;
        movie_search(
            &server,
            "300",
            "2006",
            json!([{"id": 1, "title": "Home Movies 300-1", "popularity": 2}, {"id": 2, "title": "Rob-B-Hood", "popularity": 9}]),
        )
        .await;
        Mock::given(path("/3/search/movie"))
            .and(query_param("query", "300"))
            .and(query_param_is_missing("primary_release_year"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
                {"id": 3, "title": "300", "release_date": "1962-01-01", "popularity": 9}]})))
            .mount(&server)
            .await;

        assert_eq!(subject.movie("300", 2006, "en").await.unwrap(), None);
        let requests = server.received_requests().await.unwrap();
        assert!(requests.iter().all(|request| request.url.path() == "/3/search/movie"), "no details were asked");
    }

    /// "De Smurfen (2011)": no English match, but the Dutch search has the exact title.
    #[tokio::test]
    async fn matches_a_directory_named_in_a_configured_language() {
        let (server, subject) = tmdb().await;
        let other = json!({"id": 5, "title": "Smurfs: The Lost Village", "popularity": 31});
        movie_search(
            &server,
            "De Smurfen",
            "2011",
            json!([{"id": 41513, "title": "The Smurfs", "original_title": "The Smurfs", "popularity": 30}, other]),
        )
        .await;
        Mock::given(path("/3/search/movie"))
            .and(query_param("query", "De Smurfen"))
            .and(query_param("language", "nl"))
            .and(query_param("primary_release_year", "2011"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
                {"id": 41513, "title": "De Smurfen", "original_title": "The Smurfs", "popularity": 30}, other]})))
            .mount(&server)
            .await;
        details(
            &server,
            "/3/movie/41513",
            "en",
            json!({"id": 41513, "title": "The Smurfs", "release_date": "2011-07-29", "overview": "Blue."}),
        )
        .await;

        assert_eq!(subject.movie("De Smurfen", 2011, "en").await.unwrap().unwrap().tmdb_id, 41513);
    }

    /// TMDB writes an unknown release date as an empty string.
    #[tokio::test]
    async fn a_date_that_is_no_date_is_an_unreadable_answer() {
        let (server, subject) = tmdb().await;
        movie_search(&server, "Movie", "2024", json!([{"id": 1}])).await;
        details(&server, "/3/movie/1", "en", json!({"id": 1, "release_date": "", "overview": "o"})).await;

        assert!(matches!(subject.movie("Movie", 2024, "en").await, Err(ProviderError::Parse { .. })));
    }

    #[tokio::test]
    async fn a_language_without_a_three_letter_code_is_refused() {
        let (server, subject) = tmdb().await;
        movie_search(&server, "Movie", "2024", json!([{"id": 1}])).await;
        details(&server, "/3/movie/1", "xx", json!({"id": 1, "release_date": "2024-01-01", "overview": "o"})).await;

        assert!(matches!(subject.movie("Movie", 2024, "xx").await, Err(ProviderError::Language(_))));
    }

    // ----- series -----

    #[tokio::test]
    async fn show_happy_flow() {
        let (server, subject) = tmdb().await;
        tv_search(&server, "Show", "2024", json!([{"id": 42}])).await;
        details(
            &server,
            "/3/tv/42",
            "en",
            json!({"id": 42, "name": "Show", "first_air_date": "2024-03-01", "overview": "A great show",
                   "poster_path": "/poster.jpg", "backdrop_path": "/backdrop.jpg"}),
        )
        .await;

        let result = subject.show("Show", 2024, "en").await.unwrap().unwrap();

        assert_eq!(result.language, "eng");
        assert_eq!(result.title.as_deref(), Some("Show"));
        assert_eq!(result.description.as_deref(), Some("A great show"));
        assert_eq!(result.poster_url.as_deref(), Some("https://image.tmdb.org/t/p/original/poster.jpg"));
        assert_eq!(result.background_url.as_deref(), Some("https://image.tmdb.org/t/p/original/backdrop.jpg"));
        assert_eq!(result.source_uri, "TMDB://42");
    }

    #[tokio::test]
    async fn show_maps_enrichment_fields() {
        let (server, subject) = tmdb().await;
        tv_search(&server, "Show", "2024", json!([{"id": 42}])).await;
        details(
            &server,
            "/3/tv/42",
            "en",
            json!({"id": 42, "name": "Show", "first_air_date": "2024-03-01", "overview": "A great show",
                   "tagline": "Winter is coming", "genres": [{"name": "Drama"}, {"name": "Fantasy"}],
                   "vote_average": 8.4, "vote_count": 24000, "status": "Ended", "homepage": "https://example.com",
                   "networks": [{"name": "HBO"}], "production_companies": [{"name": "Revolution Sun Studios"}],
                   "origin_country": ["US", "GB"]}),
        )
        .await;

        let result = subject.show("Show", 2024, "en").await.unwrap().unwrap();

        assert_eq!(result.tagline.as_deref(), Some("Winter is coming"));
        assert_eq!(result.genres.as_deref(), Some("Drama, Fantasy"));
        assert_eq!(result.vote_average, Some("8.4".parse().unwrap()));
        assert_eq!(result.vote_count, Some(24000));
        assert_eq!(result.status.as_deref(), Some("Ended"));
        assert_eq!(result.homepage.as_deref(), Some("https://example.com"));
        assert_eq!(result.networks.as_deref(), Some("HBO"));
        assert_eq!(result.studios.as_deref(), Some("Revolution Sun Studios"));
        assert_eq!(result.origin_country.as_deref(), Some("US, GB"));
    }

    #[tokio::test]
    async fn show_happy_flow_with_null_paths() {
        let (server, subject) = tmdb().await;
        tv_search(&server, "Show", "2024", json!([{"id": 1}])).await;
        details(
            &server,
            "/3/tv/1",
            "en",
            json!({"id": 1, "name": "Show", "first_air_date": "2024-01-01", "overview": "overview",
                   "poster_path": null, "backdrop_path": null}),
        )
        .await;

        let result = subject.show("Show", 2024, "en").await.unwrap().unwrap();

        assert_eq!(result.poster_url, None);
        assert_eq!(result.background_url, None);
    }

    #[tokio::test]
    async fn show_returns_empty_when_no_search_results() {
        let (server, subject) = tmdb().await;
        tv_search(&server, "Show", "2024", json!([])).await;

        assert_eq!(subject.show("Show", 2024, "en").await.unwrap(), None);
    }

    #[tokio::test]
    async fn show_returns_empty_when_the_search_answers_without_a_body() {
        let (server, subject) = tmdb().await;
        Mock::given(path("/3/search/tv")).respond_with(ResponseTemplate::new(200)).mount(&server).await;

        assert_eq!(subject.show("Show", 2024, "en").await.unwrap(), None);
    }

    #[tokio::test]
    async fn show_returns_empty_when_details_miss_required_fields() {
        let (server, subject) = tmdb().await;
        tv_search(&server, "Show", "2024", json!([{"id": 1}])).await;
        details(&server, "/3/tv/1", "en", json!({"id": 1, "first_air_date": null})).await;

        assert_eq!(subject.show("Show", 2024, "en").await.unwrap(), None);
    }

    #[tokio::test]
    async fn show_falls_back_to_english_texts_when_the_language_has_no_translation() {
        let (server, subject) = tmdb().await;
        tv_search(&server, "Death Note", "2006", json!([{"id": 13916}])).await;
        details(
            &server,
            "/3/tv/13916",
            "nl",
            json!({"id": 13916, "name": "デスノート", "original_name": "デスノート", "original_language": "ja",
                   "overview": "", "first_air_date": "2006-10-04"}),
        )
        .await;
        details(&server, "/3/tv/13916", "en", json!({"name": "Death Note", "overview": "A notebook that kills."})).await;

        let result = subject.show("Death Note", 2006, "nl").await.unwrap().unwrap();

        assert_eq!(result.language, "nld");
        assert_eq!(result.title.as_deref(), Some("Death Note"));
        assert_eq!(result.description.as_deref(), Some("A notebook that kills."));
    }

    #[tokio::test]
    async fn show_keeps_a_translated_title_without_a_second_call() {
        let (server, subject) = tmdb().await;
        tv_search(&server, "Show", "2024", json!([{"id": 42}])).await;
        details(
            &server,
            "/3/tv/42",
            "nl",
            json!({"id": 42, "name": "De Serie", "original_name": "The Show", "overview": "Een geweldige serie",
                   "first_air_date": "2024-03-01"}),
        )
        .await;

        let result = subject.show("Show", 2024, "nl").await.unwrap().unwrap();

        assert_eq!(result.title.as_deref(), Some("De Serie"));
        assert_eq!(asked(&server, "/3/tv/42").await, 1);
    }

    // ----- episodes -----

    async fn showname(server: &MockServer) {
        tv_search(server, "Showname", "2024", json!([{"id": 1}])).await;
    }

    #[tokio::test]
    async fn episode_happy_flow() {
        let (server, subject) = tmdb().await;
        showname(&server).await;
        details(
            &server,
            "/3/tv/1/season/1/episode/1",
            "en",
            json!({"id": 1, "air_date": "2024-04-01", "overview": "overview", "episode_number": 1, "name": "name",
                   "still_path": "/still-path"}),
        )
        .await;

        let result = subject.episode("Showname", 2024, 1, 1, "en").await.unwrap().unwrap();

        let expected = TmdbResult {
            language: "eng".into(),
            title: Some("name".into()),
            released: NaiveDate::from_ymd_opt(2024, 4, 1).unwrap(),
            description: Some("overview".into()),
            source_uri: "TMDB://1".into(),
            tmdb_id: 1,
            series_tmdb_id: Some(1),
            background_url: Some("https://image.tmdb.org/t/p/original/still-path".into()),
            ..Default::default()
        };
        assert_eq!(result, expected);
    }

    #[tokio::test]
    async fn episode_maps_enrichment_fields() {
        let (server, subject) = tmdb().await;
        showname(&server).await;
        details(
            &server,
            "/3/tv/1/season/1/episode/1",
            "en",
            json!({"id": 1, "air_date": "2024-04-01", "overview": "overview", "episode_number": 1, "name": "name",
                   "runtime": 45, "vote_average": 8.1, "vote_count": 321}),
        )
        .await;

        let result = subject.episode("Showname", 2024, 1, 1, "en").await.unwrap().unwrap();

        assert_eq!(result.runtime, Some(45));
        assert_eq!(result.vote_average, Some("8.1".parse().unwrap()));
        assert_eq!(result.vote_count, Some(321));
    }

    #[tokio::test]
    async fn episode_zero_runtime_becomes_unknown() {
        let (server, subject) = tmdb().await;
        showname(&server).await;
        details(
            &server,
            "/3/tv/1/season/1/episode/1",
            "en",
            json!({"air_date": "2024-04-01", "overview": "overview", "episode_number": 1, "runtime": 0}),
        )
        .await;

        let result = subject.episode("Showname", 2024, 1, 1, "en").await.unwrap().unwrap();

        assert_eq!(result.runtime, None);
    }

    #[tokio::test]
    async fn episode_returns_empty_when_no_results() {
        let (server, subject) = tmdb().await;
        tv_search(&server, "Showname", "2024", json!([])).await;

        assert_eq!(subject.episode("Showname", 2024, 1, 1, "en").await.unwrap(), None);
    }

    #[tokio::test]
    async fn episode_returns_empty_when_the_search_answers_without_a_body() {
        let (server, subject) = tmdb().await;
        Mock::given(path("/3/search/tv")).respond_with(ResponseTemplate::new(200)).mount(&server).await;

        assert_eq!(subject.episode("Showname", 2024, 1, 1, "en").await.unwrap(), None);
    }

    #[tokio::test]
    async fn episode_returns_empty_when_tmdb_does_not_have_it() {
        let (server, subject) = tmdb().await;
        showname(&server).await;
        Mock::given(path("/3/tv/1/season/5/episode/10"))
            .respond_with(ResponseTemplate::new(404).set_body_json(json!({"status_code": 34})))
            .mount(&server)
            .await;

        assert_eq!(subject.episode("Showname", 2024, 5, 10, "en").await.unwrap(), None);
    }

    #[tokio::test]
    async fn episode_returns_empty_without_an_air_date() {
        let (server, subject) = tmdb().await;
        showname(&server).await;
        details(&server, "/3/tv/1/season/1/episode/1", "en", json!({"id": 1, "air_date": null})).await;

        assert_eq!(subject.episode("Showname", 2024, 1, 1, "en").await.unwrap(), None);
    }

    #[tokio::test]
    async fn episode_has_no_title_when_the_name_is_tmdbs_placeholder() {
        let (server, subject) = tmdb().await;
        showname(&server).await;
        details(
            &server,
            "/3/tv/1/season/1/episode/1",
            "en",
            json!({"id": 1, "air_date": "2024-04-01", "overview": "overview", "episode_number": 1,
                   "name": "Episode 1", "still_path": null}),
        )
        .await;

        let result = subject.episode("Showname", 2024, 1, 1, "en").await.unwrap().unwrap();

        assert_eq!(result.title, None);
        assert_eq!(result.background_url, None);
    }

    #[test]
    fn the_placeholder_is_only_known_for_english_and_dutch() {
        assert_eq!(episode_title(Some("Aflevering 5".into()), Some(5), "nl"), None);
        assert_eq!(episode_title(Some("Aflevering 5".into()), Some(6), "nl").as_deref(), Some("Aflevering 5"));
        assert_eq!(episode_title(Some("Folge 5".into()), Some(5), "de").as_deref(), Some("Folge 5"));
        assert_eq!(episode_title(None, Some(5), "en"), None);
    }

    /// What the black-box suite's fake TMDB answers for a film.
    #[tokio::test]
    async fn understands_the_contract_stubs_film() {
        let (server, subject) = tmdb().await;
        movie_search(
            &server,
            "Aurora",
            "2024",
            json!([{"id": 101, "title": "Aurora", "overview": "Light over the ice.", "release_date": "2024-01-20",
                    "popularity": 50.0, "original_title": "Aurora", "original_name": null}]),
        )
        .await;
        details(
            &server,
            "/3/movie/101",
            "nl",
            json!({"id": 101, "title": "Aurora", "overview": "Light over the ice.", "release_date": "2024-01-20",
                   "poster_path": "/poster.jpg", "backdrop_path": "/backdrop.jpg"}),
        )
        .await;

        let result = subject.movie("Aurora", 2024, "nl").await.unwrap().unwrap();

        assert_eq!(result.language, "nld");
        assert_eq!(result.title.as_deref(), Some("Aurora"));
        assert_eq!(result.poster_url.as_deref(), Some("https://image.tmdb.org/t/p/original/poster.jpg"));
        assert_eq!(asked(&server, "/3/search/movie").await, 1);
    }
}
