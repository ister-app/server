//! Picks the best matching result from a TMDB search instead of blindly taking the first one.
//!
//! TMDB orders by its own relevance score, which routinely floats a spin-off or "collection"
//! above the real series or film (searching "Fairly Odd Parents" 2001 returns "The Fairly
//! OddParents Superhero Spectacle" before "The Fairly OddParents"). So: prefer results whose
//! localized or original title matches the query after normalisation (case, punctuation and a
//! leading "the" removed); among those the most popular one.

use std::collections::HashSet;

use super::model::{SearchMovie, SearchTv};

/// How far a directory's year may be off from TMDB's release year and still count as the same title.
pub const YEAR_TOLERANCE: i32 = 2;

const STOP_WORDS: [&str; 14] =
    ["the", "a", "an", "of", "and", "in", "on", "at", "to", "de", "het", "een", "en", "van"];

/// What the selection needs to know of a search result, film or series alike.
pub trait Candidate {
    fn title(&self) -> Option<&str>;
    fn original_title(&self) -> Option<&str>;
    fn popularity(&self) -> Option<f64>;
    /// Release date or first air date, `yyyy-mm-dd`.
    fn date(&self) -> Option<&str>;
}

impl Candidate for SearchMovie {
    fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }
    fn original_title(&self) -> Option<&str> {
        self.original_title.as_deref()
    }
    fn popularity(&self) -> Option<f64> {
        self.popularity
    }
    fn date(&self) -> Option<&str> {
        self.release_date.as_deref()
    }
}

impl Candidate for SearchTv {
    fn title(&self) -> Option<&str> {
        self.name.as_deref()
    }
    fn original_title(&self) -> Option<&str> {
        self.original_name.as_deref()
    }
    fn popularity(&self) -> Option<f64> {
        self.popularity
    }
    fn date(&self) -> Option<&str> {
        self.first_air_date.as_deref()
    }
}

/// The loosest pick: a single result as it is, else the most popular exact title, else the
/// most popular result that shares enough words with the query.
pub fn select<'a, T: Candidate>(results: &'a [T], query: &str) -> Option<&'a T> {
    if results.len() <= 1 {
        return results.first();
    }
    let exact = exact_matches(results, query);
    if !exact.is_empty() {
        return most_popular(exact);
    }
    // No exact title: TMDB's relevance order is only trusted for results that share at least
    // half of the query's words ("Birds of Prey (and the ...)", "DuckTales: The Movie -
    // Treasure of the Lost Lamp"). Anything else is a wrong year's random hit ("300" (2006)
    // gives "Rob-B-Hood") and is better left without metadata than mislabelled.
    let query_tokens = tokens(Some(query));
    let alike = results
        .iter()
        .filter(|r| similar(&query_tokens, r.title()) || similar(&query_tokens, r.original_title()))
        .collect();
    most_popular(alike)
}

/// Exact (normalized) title matches only, most popular first; `None` when nothing matches exactly.
pub fn select_exact<'a, T: Candidate>(results: &'a [T], query: &str) -> Option<&'a T> {
    most_popular(exact_matches(results, query))
}

/// Exact title matches whose date lies within [`YEAR_TOLERANCE`] of the given year: the pick
/// for a directory whose year is slightly off ("V for Vendetta (2005)" for the 2006 film).
pub fn select_near_year<'a, T: Candidate>(results: &'a [T], query: &str, year: i32) -> Option<&'a T> {
    most_popular(exact_matches(results, query).into_iter().filter(|r| near_year(r.date(), year)).collect())
}

fn exact_matches<'a, T: Candidate>(results: &'a [T], query: &str) -> Vec<&'a T> {
    let normalized_query = normalize(Some(query));
    if normalized_query.is_empty() {
        return Vec::new();
    }
    results
        .iter()
        .filter(|r| normalized_query == normalize(r.title()) || normalized_query == normalize(r.original_title()))
        .collect()
}

/// The first of the most popular ones; a result without a popularity counts as zero.
fn most_popular<T: Candidate>(pool: Vec<&T>) -> Option<&T> {
    let mut best: Option<&T> = None;
    for candidate in pool {
        match best {
            Some(current) if candidate.popularity().unwrap_or(0.0) <= current.popularity().unwrap_or(0.0) => {}
            _ => best = Some(candidate),
        }
    }
    best
}

pub fn near_year(date: Option<&str>, year: i32) -> bool {
    date.and_then(|date| date.get(0..4))
        .and_then(|digits| digits.parse::<i32>().ok())
        .is_some_and(|found| (found - year).abs() <= YEAR_TOLERANCE)
}

/// At least half of the query's words occur in the candidate title, and the two share at least
/// two words unless the candidate is that short. One shared word is too little: "300" also
/// occurs in "Home Movies 300-1".
pub(crate) fn similar(query_tokens: &HashSet<String>, candidate: Option<&str>) -> bool {
    if query_tokens.is_empty() {
        return false;
    }
    let candidate_tokens = tokens(candidate);
    let shared = query_tokens.iter().filter(|token| candidate_tokens.contains(*token)).count();
    shared * 2 >= query_tokens.len() && (shared >= 2 || candidate_tokens.len() <= 2)
}

pub(crate) fn tokens(value: Option<&str>) -> HashSet<String> {
    let Some(value) = value else { return HashSet::new() };
    value
        .to_lowercase()
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|token| !token.is_empty() && !STOP_WORDS.contains(token))
        .map(str::to_string)
        .collect()
}

/// Lowercases, drops a leading "the", and removes everything that is not a letter or digit so
/// that "The Fairly OddParents" and "Fairly Odd Parents" both collapse to "fairlyoddparents".
pub fn normalize(value: Option<&str>) -> String {
    let Some(value) = value else { return String::new() };
    let lowered = value.to_lowercase();
    let lowered = lowered.trim();
    let lowered = lowered.strip_prefix("the ").unwrap_or(lowered);
    lowered.chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tv(id: i64, name: &str, popularity: f64) -> SearchTv {
        SearchTv { id, name: Some(name.into()), popularity: Some(popularity), ..Default::default() }
    }

    fn movie(id: i64, title: &str, popularity: f64) -> SearchMovie {
        SearchMovie { id, title: Some(title.into()), popularity: Some(popularity), ..Default::default() }
    }

    #[test]
    fn empty_list_yields_empty() {
        assert!(select::<SearchTv>(&[], "anything").is_none());
    }

    #[test]
    fn single_result_is_returned_regardless_of_name() {
        let only = [tv(99, "Something Completely Different", 0.1)];
        assert_eq!(select(&only, "query").map(|r| r.id), Some(99));
    }

    /// The real case: TMDB returns the spin-off first for the query "Fairly Odd Parents".
    #[test]
    fn prefers_normalized_exact_name_match_over_tmdb_ordering() {
        let results =
            [tv(275816, "The Fairly OddParents Superhero Spectacle", 9.9), tv(4630, "The Fairly OddParents", 5.0)];
        assert_eq!(select(&results, "Fairly Odd Parents").map(|r| r.id), Some(4630));
    }

    #[test]
    fn matches_on_original_name_too() {
        let mut localized = tv(1, "Localised Title", 1.0);
        localized.original_name = Some("Fairly Odd Parents".into());
        let results = [tv(2, "Unrelated", 8.0), localized];
        assert_eq!(select(&results, "Fairly Odd Parents").map(|r| r.id), Some(1));
    }

    #[test]
    fn falls_back_to_most_popular_similar_title_when_no_exact_match() {
        let results = [
            movie(1, "Rob-B-Hood", 9.0),
            movie(2, "DuckTales: The Movie - Treasure of the Lost Lamp", 3.0),
            movie(3, "Treasure of the Lost Lamp: Making Of", 1.0),
        ];
        assert_eq!(select(&results, "The Movie Treasure of the Lost Lamp").map(|r| r.id), Some(2));
    }

    /// A wrong directory year makes TMDB return random titles; those must not be picked by popularity.
    #[test]
    fn rejects_unrelated_results_when_no_exact_match() {
        assert!(select(&[tv(1, "Some Show", 3.0), tv(2, "Another Show", 7.0)], "Totally Different").is_none());
        assert!(select(&[movie(1, "Home Movies 300-1", 5.0), movie(2, "Video 3000", 4.0)], "300").is_none());
    }

    #[test]
    fn exact_selection_ignores_similar_titles() {
        let similar = movie(1, "Kingsman: The Secret Service Revealed", 9.0);
        let exact = movie(2, "Kingsman: The Secret Service", 8.0);
        assert_eq!(
            select_exact(&[similar.clone(), exact], "Kingsman: The Secret Service").map(|r| r.id),
            Some(2)
        );
        assert!(select_exact(&[similar], "Kingsman: The Secret Service").is_none());
    }

    #[test]
    fn near_year_selection_keeps_only_exact_titles_released_close_to_the_year() {
        let mut original = movie(1, "Life Is Beautiful", 9.0);
        original.release_date = Some("1997-12-20".into());
        let mut remake = movie(2, "Life Is Beautiful", 3.0);
        remake.release_date = Some("2013-05-01".into());
        let undated = movie(3, "Life Is Beautiful", 30.0);
        let results = [original, remake, undated];

        assert_eq!(select_near_year(&results, "Life Is Beautiful", 1998).map(|r| r.id), Some(1));
        assert!(select_near_year(&results, "Life Is Beautiful", 2005).is_none());

        assert!(near_year(Some("2007-03-07"), 2006));
        assert!(!near_year(Some("1994-02-03"), 2000));
        assert!(!near_year(Some(""), 2000));
        assert!(!near_year(None, 2000));
    }

    #[test]
    fn breaks_exact_match_ties_by_popularity() {
        let results = [tv(1, "The Office", 4.0), tv(2, "The Office", 40.0)];
        assert_eq!(select(&results, "Office").map(|r| r.id), Some(2));
    }

    #[test]
    fn equally_popular_matches_keep_tmdbs_order() {
        let results = [tv(1, "The Office", 4.0), tv(2, "The Office", 4.0)];
        assert_eq!(select(&results, "Office").map(|r| r.id), Some(1));
    }

    #[test]
    fn movie_selection_uses_title() {
        let results = [movie(1, "Batman Begins Behind The Scenes", 9.0), movie(2, "Batman Begins", 8.0)];
        assert_eq!(select(&results, "Batman Begins").map(|r| r.id), Some(2));
    }

    #[test]
    fn normalize_collapses_punctuation_spacing_and_leading_the() {
        assert_eq!(normalize(Some("The Fairly OddParents")), normalize(Some("Fairly Odd Parents")));
        assert_eq!(normalize(Some("Fairly Odd Parents")), "fairlyoddparents");
        assert_eq!(normalize(None), "");
    }
}
