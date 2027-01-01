//! TMDB's answers, reduced to the fields the server uses. Everything is optional: TMDB leaves
//! out what it does not know, and an entry is judged on what is there.

use serde::{Deserialize, Deserializer};
use sqlx::types::BigDecimal;

/// A decimal as TMDB wrote it (`7.8` stays `7.8`, not the nearest binary fraction).
fn decimal<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<BigDecimal>, D::Error> {
    let number = Option::<serde_json::Number>::deserialize(deserializer)?;
    number
        .map(|number| number.to_string().parse::<BigDecimal>().map_err(serde::de::Error::custom))
        .transpose()
}

/// A list that may be absent or `null`.
fn list<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Vec<T>, D::Error> {
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub struct SearchResults<T> {
    #[serde(default, deserialize_with = "list")]
    pub results: Vec<T>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SearchMovie {
    pub id: i64,
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub release_date: Option<String>,
    pub popularity: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SearchTv {
    pub id: i64,
    pub name: Option<String>,
    pub original_name: Option<String>,
    pub first_air_date: Option<String>,
    pub popularity: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Named {
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Country {
    pub iso_3166_1: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct MovieDetails {
    pub id: i64,
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub original_language: Option<String>,
    pub overview: Option<String>,
    pub tagline: Option<String>,
    pub release_date: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    #[serde(deserialize_with = "list")]
    pub genres: Vec<Named>,
    pub runtime: Option<i32>,
    #[serde(deserialize_with = "decimal")]
    pub vote_average: Option<BigDecimal>,
    pub vote_count: Option<i32>,
    pub status: Option<String>,
    pub homepage: Option<String>,
    pub imdb_id: Option<String>,
    /// A free-form object in TMDB's own description; only an `id` and a `name` of the right
    /// type are taken from it.
    pub belongs_to_collection: Option<serde_json::Value>,
    #[serde(deserialize_with = "list")]
    pub production_companies: Vec<Named>,
    #[serde(deserialize_with = "list")]
    pub production_countries: Vec<Country>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct TvSeriesDetails {
    pub id: i64,
    pub name: Option<String>,
    pub original_name: Option<String>,
    pub original_language: Option<String>,
    pub overview: Option<String>,
    pub tagline: Option<String>,
    pub first_air_date: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    #[serde(deserialize_with = "list")]
    pub genres: Vec<Named>,
    #[serde(deserialize_with = "decimal")]
    pub vote_average: Option<BigDecimal>,
    pub vote_count: Option<i32>,
    pub status: Option<String>,
    pub homepage: Option<String>,
    #[serde(deserialize_with = "list")]
    pub networks: Vec<Named>,
    #[serde(deserialize_with = "list")]
    pub production_companies: Vec<Named>,
    #[serde(deserialize_with = "list")]
    pub origin_country: Vec<Option<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct TvEpisodeDetails {
    pub id: i64,
    pub name: Option<String>,
    pub overview: Option<String>,
    pub air_date: Option<String>,
    pub episode_number: Option<i32>,
    pub still_path: Option<String>,
    pub runtime: Option<i32>,
    #[serde(deserialize_with = "decimal")]
    pub vote_average: Option<BigDecimal>,
    pub vote_count: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct CastMember {
    pub id: i64,
    pub name: Option<String>,
    pub profile_path: Option<String>,
    pub character: Option<String>,
    pub order: Option<i32>,
    pub credit_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct MovieCredits {
    #[serde(deserialize_with = "list")]
    pub cast: Vec<CastMember>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Role {
    pub character: Option<String>,
    pub credit_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct AggregateCastMember {
    pub id: i64,
    pub name: Option<String>,
    pub profile_path: Option<String>,
    pub order: Option<i32>,
    #[serde(deserialize_with = "list")]
    pub roles: Vec<Role>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct AggregateCredits {
    #[serde(deserialize_with = "list")]
    pub cast: Vec<AggregateCastMember>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct EpisodeCredits {
    #[serde(deserialize_with = "list")]
    pub cast: Vec<CastMember>,
    #[serde(deserialize_with = "list")]
    pub guest_stars: Vec<CastMember>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PersonDetails {
    pub birthday: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ReleaseDate {
    pub certification: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct CountryReleaseDates {
    pub iso_3166_1: Option<String>,
    #[serde(deserialize_with = "list")]
    pub release_dates: Vec<ReleaseDate>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct MovieReleaseDates {
    #[serde(deserialize_with = "list")]
    pub results: Vec<CountryReleaseDates>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ContentRating {
    pub iso_3166_1: Option<String>,
    pub rating: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ContentRatings {
    #[serde(deserialize_with = "list")]
    pub results: Vec<ContentRating>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Video {
    pub key: Option<String>,
    pub site: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub official: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Videos {
    #[serde(deserialize_with = "list")]
    pub results: Vec<Video>,
}

/// A movie's keywords are under `keywords`, a series' under `results`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct MovieKeywords {
    #[serde(deserialize_with = "list")]
    pub keywords: Vec<Named>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct TvKeywords {
    #[serde(deserialize_with = "list")]
    pub results: Vec<Named>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ExternalIds {
    pub imdb_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Image {
    pub file_path: Option<String>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    /// Usually a two-letter code or `null`; anything else is read as "no language".
    pub iso_639_1: Option<serde_json::Value>,
    pub vote_average: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct MediaImages {
    #[serde(deserialize_with = "list")]
    pub posters: Vec<Image>,
    #[serde(deserialize_with = "list")]
    pub backdrops: Vec<Image>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct EpisodeImages {
    #[serde(deserialize_with = "list")]
    pub stills: Vec<Image>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PersonImages {
    #[serde(deserialize_with = "list")]
    pub profiles: Vec<Image>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_poster_and_backdrop_path() {
        let json = r#"{"id":1405,"name":"Dexter","overview":"o","poster_path":"/q8dWfc4JwQuv3HayIZeO84jAXED.jpg","backdrop_path":"/aSGSxGMTP893DPMCvMl9AdnEICE.jpg"}"#;
        let series: TvSeriesDetails = serde_json::from_str(json).unwrap();
        assert_eq!(series.name.as_deref(), Some("Dexter"));
        assert_eq!(series.overview.as_deref(), Some("o"));
        assert_eq!(series.poster_path.as_deref(), Some("/q8dWfc4JwQuv3HayIZeO84jAXED.jpg"));
        assert_eq!(series.backdrop_path.as_deref(), Some("/aSGSxGMTP893DPMCvMl9AdnEICE.jpg"));
    }

    /// `belongs_to_collection` is a free-form object; the movie mapping reads id and name from it.
    #[test]
    fn deserializes_belongs_to_collection_as_an_object() {
        let json = r#"{"id":120,"title":"The Fellowship of the Ring","belongs_to_collection":{"id":119,"name":"The Lord of the Rings Collection","poster_path":"/p.jpg","backdrop_path":"/b.jpg"}}"#;
        let movie: MovieDetails = serde_json::from_str(json).unwrap();
        let collection = movie.belongs_to_collection.unwrap();
        assert_eq!(collection["id"], 119);
        assert_eq!(collection["name"], "The Lord of the Rings Collection");
    }

    #[test]
    fn a_decimal_keeps_the_digits_tmdb_wrote_and_null_lists_are_empty() {
        let movie: MovieDetails =
            serde_json::from_str(r#"{"id":1,"vote_average":7.8,"genres":null,"runtime":null}"#).unwrap();
        assert_eq!(movie.vote_average, Some("7.8".parse().unwrap()));
        assert!(movie.genres.is_empty());
        assert_eq!(movie.runtime, None);
    }
}
