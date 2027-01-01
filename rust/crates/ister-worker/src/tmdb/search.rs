//! Finds the TMDB film or series for a scanned `Title (year)`.
//!
//! The year in a directory name is often one or two off (US release against premiere, the year
//! of the DVD), and TMDB's year filter is strict: a wrong year returns nothing or, worse,
//! unrelated titles that a pick on popularity would then take. So the lookup widens step by
//! step and stops at the first hit:
//!
//! 1. search with the year, exact (normalized) title match;
//! 2. the same in every other configured language, so a Dutch directory name ("De Smurfen")
//!    matches the Dutch TMDB title;
//! 3. search without the year, exact title match released within
//!    [`selector::YEAR_TOLERANCE`] of the directory year;
//! 4. the year-filtered results without an exact title, accepted only when they share enough
//!    words with the query.

use super::client::TmdbClient;
use super::fallback::FALLBACK_LANGUAGE;
use super::model::{SearchMovie, SearchTv};
use super::selector::{self, Candidate};
use crate::error::ProviderError;

#[derive(Debug, Clone)]
pub struct TmdbSearch {
    client: TmdbClient,
    /// The configured language tags (`app.ister.languages`).
    languages: Vec<String>,
}

impl TmdbSearch {
    pub fn new(client: TmdbClient, languages: Vec<String>) -> Self {
        Self { client, languages }
    }

    pub async fn find_movie(&self, name: &str, year: i32) -> Result<Option<SearchMovie>, ProviderError> {
        let with_year = self.client.search_movie(name, None, Some(year)).await?;
        if let Some(hit) = selector::select_exact(&with_year, name) {
            return Ok(Some(hit.clone()));
        }
        for language in self.other_languages() {
            let localized = self.client.search_movie(name, Some(language), Some(year)).await?;
            if let Some(hit) = selector::select_exact(&localized, name) {
                return Ok(Some(hit.clone()));
            }
        }
        let any_year = self.client.search_movie(name, None, None).await?;
        if let Some(hit) = selector::select_near_year(&any_year, name, year) {
            log_year_off("movie", name, year, hit);
            return Ok(Some(hit.clone()));
        }
        Ok(selector::select(&with_year, name).cloned())
    }

    pub async fn find_series(&self, name: &str, year: i32) -> Result<Option<SearchTv>, ProviderError> {
        let with_year = self.client.search_tv(name, None, Some(year)).await?;
        if let Some(hit) = selector::select_exact(&with_year, name) {
            return Ok(Some(hit.clone()));
        }
        for language in self.other_languages() {
            let localized = self.client.search_tv(name, Some(language), Some(year)).await?;
            if let Some(hit) = selector::select_exact(&localized, name) {
                return Ok(Some(hit.clone()));
            }
        }
        let any_year = self.client.search_tv(name, None, None).await?;
        if let Some(hit) = selector::select_near_year(&any_year, name, year) {
            log_year_off("series", name, year, hit);
            return Ok(Some(hit.clone()));
        }
        Ok(selector::select(&with_year, name).cloned())
    }

    /// The first search is in TMDB's default language, which is English already.
    fn other_languages(&self) -> impl Iterator<Item = &str> {
        self.languages.iter().map(String::as_str).filter(|language| !language.eq_ignore_ascii_case(FALLBACK_LANGUAGE))
    }
}

fn log_year_off(kind: &str, name: &str, year: i32, hit: &impl Candidate) {
    tracing::info!(
        "Matched {kind} '{name}' ({year}) by title to a TMDB release of {}: the directory year is off",
        hit.date().unwrap_or("an unknown date")
    );
}
