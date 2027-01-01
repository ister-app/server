//! MusicBrainz: what kind of artist a name is and when it began, a genre, a picture, a text
//! about an album, and where the Cover Art Archive keeps an album's front.
//!
//! MusicBrainz sheds load with HTTP 503 and 429, on a first request too. That is the one
//! failure that is passed on ([`ProviderError::Busy`]): the event must be tried again later
//! and never pass for "nothing found". Everything else that goes wrong is an empty answer.

use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde_json::Value;

use crate::config::MusicBrainzConfig;
use crate::error::ProviderError;
use crate::http::{RequestPacer, expand, json_client};
use crate::metadata_source::MetadataSource;
use crate::wikipedia::{Wikipedia, by_tag, get_document, put};

const IMAGE_WIDTH: u32 = 1000;
const ARTIST_QUERY_PREFIX: &str = "artist:";
const MAX_ATTEMPTS: u32 = 3;
/// The language of MusicBrainz' own prose: annotations are English.
const ENGLISH: &str = "en";
const COMMONS_FILE_PAGE: &str = "/wiki/File:";

/// `artist_type` is what MusicBrainz calls the artist ("Person", "Group", ...);
/// `life_span_begin` is the day of birth of a person or the founding of a group, possibly only
/// a year ("1946") or a year and a month. `bios` holds a biography per language tag that was
/// asked for and found, `bio_sources` who wrote each of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistInfo {
    pub bios: Vec<(String, String)>,
    pub bio_sources: Vec<(String, MetadataSource)>,
    pub genre: Option<String>,
    pub image_url: Option<String>,
    pub artist_type: Option<String>,
    pub life_span_begin: Option<String>,
}

impl ArtistInfo {
    pub fn bio(&self, language_tag: &str) -> Option<&str> {
        by_tag(&self.bios, language_tag).map(String::as_str)
    }

    pub fn bio_source(&self, language_tag: &str) -> Option<MetadataSource> {
        by_tag(&self.bio_sources, language_tag).copied()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumInfo {
    pub description: String,
}

/// What only the lookup of an artist by id tells, and the search does not.
#[derive(Default)]
struct ArtistDetails {
    annotation_bio: Option<String>,
    genre: Option<String>,
    image_url: Option<String>,
    wikidata_id: Option<String>,
}

pub struct MusicBrainz {
    base: String,
    coverart_release_base: String,
    coverart_release_group_base: String,
    /// Where a file of Wikimedia Commons can be downloaded (Special:FilePath).
    commons_filepath_base: String,
    wikipedia: Arc<Wikipedia>,
    client: reqwest::Client,
    /// MusicBrainz allows one request a second per address; this makes that hold for all
    /// events that are handled at the same time.
    pacer: RequestPacer,
}

impl MusicBrainz {
    pub fn new(config: &MusicBrainzConfig, wikipedia: Arc<Wikipedia>) -> Self {
        Self {
            base: config.base.clone(),
            coverart_release_base: config.coverart_release_base.clone(),
            coverart_release_group_base: config.coverart_release_group_base.clone(),
            commons_filepath_base: config.commons_filepath_base.clone(),
            wikipedia,
            client: json_client(),
            pacer: RequestPacer::new(config.min_request_interval),
        }
    }

    /// The URL of the front cover of an album, if MusicBrainz knows the album.
    pub async fn get_cover_art_url(&self, artist_name: &str, album_name: &str) -> Result<Option<String>, ProviderError> {
        let normalized_album = normalize_album_name(album_name);
        // The album is a quoted phrase but on purpose not tied to a field: an exact match on
        // the title field fails on a stylised canonical title. Our "Emotion" against
        // MusicBrainz' "E•MO•TION": the dots split it into tokens, so "emotion" matches
        // nothing. The phrase without a field lets MusicBrainz' analyser deal with the
        // punctuation and rank the album first; the check of the title afterwards keeps a
        // loose near-match out.
        let query = format!("{ARTIST_QUERY_PREFIX}{} AND {}", quote(artist_name), quote(&normalized_album));

        // The front of the release group first: the archive has one if ANY release of the
        // group has a cover, where one particular release often has none.
        let release_group = self
            .find_matching_id(
                "/release-group?query={query}&fmt=json&limit=5",
                "release-groups",
                &query,
                artist_name,
                &normalized_album,
            )
            .await?;
        if let Some(id) = release_group {
            return Ok(Some(format!("{}/{id}/front", self.coverart_release_group_base)));
        }
        let release = self
            .find_matching_id("/release?query={query}&fmt=json&limit=5", "releases", &query, artist_name, &normalized_album)
            .await?;
        Ok(release.map(|id| format!("{}/{id}/front", self.coverart_release_base)))
    }

    /// The id of the first result of a search whose title is `expected_title` once both are
    /// normalised, so that a loose phrase query finds a stylised title without taking an
    /// unrelated near-match.
    async fn find_matching_id(
        &self,
        uri_template: &str,
        results_key: &str,
        query: &str,
        artist_name: &str,
        expected_title: &str,
    ) -> Result<Option<String>, ProviderError> {
        let context = format!("artist={artist_name} album={expected_title}");
        let response = self.get(uri_template, query, results_key, &context).await?;
        let results = response.get(results_key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        if results.is_empty() {
            tracing::debug!(results_key, artist_name, album = expected_title, "MusicBrainz found nothing");
            return Ok(None);
        }
        let wanted = normalize_title(expected_title);
        let matching = results
            .iter()
            .filter(|result| result.get("title").and_then(Value::as_str).is_some_and(|title| names_match(&wanted, title)))
            .find_map(|result| result.get("id").and_then(Value::as_str))
            .map(str::to_string);
        if matching.is_none() {
            tracing::debug!(results_key, artist_name, album = expected_title, "MusicBrainz results did not match on title");
        }
        Ok(matching)
    }

    /// An artist by name. Whoever is found is returned, also with no biography, genre or
    /// image: the year the life span begins is what ties a musician to an actor of the same
    /// name.
    pub async fn get_artist_info(
        &self,
        artist_name: &str,
        language_tags: &[String],
    ) -> Result<Option<ArtistInfo>, ProviderError> {
        let Some(artist) = self.search_top_artist(artist_name).await? else { return Ok(None) };
        // Against a wrong artist: a name MusicBrainz gives must be ours once both are normalised.
        if let Some(found_name) = artist.get("name").and_then(Value::as_str)
            && normalize_title(artist_name) != normalize_title(found_name)
        {
            tracing::debug!(artist_name, found_name, "MusicBrainz top artist did not match");
            return Ok(None);
        }

        let artist_type = artist.get("type").and_then(Value::as_str).map(str::to_string);
        let life_span_begin = artist
            .get("life-span")
            .and_then(|span| span.get("begin"))
            .and_then(Value::as_str)
            .filter(|begin| !is_blank(begin))
            .map(str::to_string);

        let details = self.lookup_artist_details(&artist).await?;
        let genre = top_tag(&artist).or(details.genre);

        // A biography per language and a thumbnail to fall back on come from Wikipedia by way
        // of Wikidata: annotations are rare, and an artist links to Wikidata, not to Wikipedia.
        let wiki = self.wikipedia.fetch_content(details.wikidata_id.as_deref(), language_tags).await;
        let image_url = details.image_url.or(wiki.thumbnail);

        let mut bios = wiki.bios;
        let mut bio_sources: Vec<(String, MetadataSource)> =
            bios.iter().map(|(tag, _)| (tag.clone(), MetadataSource::Wikipedia)).collect();
        // The annotation is English prose, so it fills the English place only, never that of
        // whichever language happens to be configured first.
        if let Some(annotation) = details.annotation_bio
            && language_tags.iter().any(|tag| tag == ENGLISH)
            && by_tag(&bios, ENGLISH).is_none()
        {
            put(&mut bios, ENGLISH, annotation);
            put(&mut bio_sources, ENGLISH, MetadataSource::Musicbrainz);
        }

        Ok(Some(ArtistInfo { bios, bio_sources, genre, image_url, artist_type, life_span_begin }))
    }

    /// The search does not answer `inc=annotation+url-rels`: the annotation and the links to
    /// the image and to Wikidata only come with a lookup by id.
    async fn lookup_artist_details(&self, artist: &Value) -> Result<ArtistDetails, ProviderError> {
        let Some(mbid) = artist.get("id").and_then(Value::as_str) else { return Ok(ArtistDetails::default()) };
        let details = self.get("/artist/{mbid}?fmt=json&inc=annotation+url-rels+tags", mbid, "artist lookup", mbid).await?;
        Ok(ArtistDetails {
            annotation_bio: annotation(&details),
            genre: top_tag(&details),
            image_url: self.image_relation_url(&details),
            wikidata_id: wikidata_id(&details),
        })
    }

    /// The first artist a search by name finds, if it found anything that says something.
    async fn search_top_artist(&self, artist_name: &str) -> Result<Option<Value>, ProviderError> {
        let query = format!("{ARTIST_QUERY_PREFIX}{}", quote(artist_name));
        let mut response =
            self.get("/artist?query={query}&fmt=json&limit=1&inc=tags", &query, "artist search", artist_name).await?;
        let top = response
            .get_mut("artists")
            .and_then(Value::as_array_mut)
            .and_then(|artists| artists.first_mut())
            .map(Value::take)
            .filter(|artist| artist.as_object().is_some_and(|fields| !fields.is_empty()));
        if top.is_none() {
            tracing::debug!(artist_name, "no MusicBrainz artist found");
        }
        Ok(top)
    }

    /// The text about an album, from the annotation of its release group.
    pub async fn get_album_info(&self, artist_name: &str, album_name: &str) -> Result<Option<AlbumInfo>, ProviderError> {
        let query = format!("{ARTIST_QUERY_PREFIX}{} AND releasegroup:{}", quote(artist_name), quote(album_name));
        let context = format!("artist={artist_name} album={album_name}");
        let response = self
            .get("/release-group?query={query}&fmt=json&limit=1&inc=annotation", &query, "album search", &context)
            .await?;
        let Some(group) = response.get("release-groups").and_then(Value::as_array).and_then(|groups| groups.first())
        else {
            tracing::debug!(artist_name, album_name, "no MusicBrainz release-group found");
            return Ok(None);
        };
        Ok(annotation(group).map(|description| AlbumInfo { description }))
    }

    /// GETs a MusicBrainz document; `Null` for an empty answer and for every failure but one.
    /// A 503 or 429 is tried a few times, each attempt waiting for a slot of its own, and then
    /// passed on as [`ProviderError::Busy`].
    async fn get(&self, uri_template: &str, argument: &str, what: &str, context: &str) -> Result<Value, ProviderError> {
        let url = format!("{}{}", self.base, expand(uri_template, &[argument]));
        for attempt in 1..=MAX_ATTEMPTS {
            self.pacer.acquire().await;
            match get_document(&self.client, &url).await {
                Ok(document) => return Ok(document),
                Err(error) if error.is_too_busy() => {
                    tracing::warn!(what, attempt, max_attempts = MAX_ATTEMPTS, context, "MusicBrainz refused as too busy");
                }
                Err(error) => {
                    tracing::warn!(what, context, %error, "MusicBrainz error");
                    return Ok(Value::Null);
                }
            }
        }
        Err(ProviderError::Busy(format!("MusicBrainz is too busy for the {what} of {context}")))
    }

    /// The "image" relation points at a file page of Wikimedia Commons; this is the URL the
    /// file itself can be downloaded from, no wider than [`IMAGE_WIDTH`].
    fn image_relation_url(&self, entity: &Value) -> Option<String> {
        // Looks like https://commons.wikimedia.org/wiki/File:Name.jpg
        let resource = relation_resource(entity, "image")?;
        let marker = resource.find(COMMONS_FILE_PAGE)?;
        let file_name = &resource[marker + COMMONS_FILE_PAGE.len()..];
        Some(format!("{}{file_name}?width={IMAGE_WIDTH}", self.commons_filepath_base))
    }
}

fn annotation(entity: &Value) -> Option<String> {
    entity
        .get("annotation")
        .and_then(|annotation| annotation.get("text"))
        .and_then(Value::as_str)
        .filter(|text| !is_blank(text))
        .map(str::to_string)
}

fn top_tag(entity: &Value) -> Option<String> {
    entity
        .get("tags")
        .and_then(Value::as_array)
        .and_then(|tags| tags.first())
        .and_then(|tag| tag.get("name"))
        .and_then(Value::as_str)
        .filter(|name| !is_blank(name))
        .map(str::to_string)
}

/// The Wikidata entity id ("Q151892") of the "wikidata" relation.
fn wikidata_id(entity: &Value) -> Option<String> {
    let resource = relation_resource(entity, "wikidata")?;
    let id = resource.rsplit('/').next().unwrap_or(resource);
    id.starts_with('Q').then(|| id.to_string())
}

/// Where the first relation of a type that has a URL points.
fn relation_resource<'a>(entity: &'a Value, relation_type: &str) -> Option<&'a str> {
    entity
        .get("relations")?
        .as_array()?
        .iter()
        .filter(|relation| relation.get("type").and_then(Value::as_str) == Some(relation_type))
        .find_map(|relation| relation.get("url")?.get("resource")?.as_str())
}

/// A term of a search query as a quoted phrase.
fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\\\""))
}

static NOT_LETTER_OR_DIGIT: LazyLock<Regex> = LazyLock::new(|| pattern(r"[^\p{L}\p{Nd}]+"));
static BRACKETED: LazyLock<Regex> = LazyLock::new(|| pattern(r"[(\[][^)\]]*[)\]]"));
static EDITION_NOISE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i-u)\b(flac|deluxe(\s+edition)?|special\s+edition|remastered|remaster|bonus\s+tracks?)\b")
});
static SPACE_RUN: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?-u)\s{2,}"));

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("the pattern is a constant of this file and compiles")
}

/// Lower case, and nothing but letters and digits: stylisation (dots between letters,
/// punctuation, spacing) goes, so that "E•MO•TION" and "Emotion" are the same. Letters of
/// every script stay: keeping only a-z and 0-9 would make a Cyrillic or Japanese name the
/// empty string, and two empty strings are equal, so every candidate would "match".
pub fn normalize_title(title: &str) -> String {
    NOT_LETTER_OR_DIGIT.replace_all(&title.to_lowercase(), "").into_owned()
}

/// Whether a candidate is the wanted name: equal once normalised, where a name of which
/// nothing is left never matches. `wanted` is normalised already.
pub fn names_match(wanted: &str, candidate: &str) -> bool {
    !wanted.is_empty() && wanted == normalize_title(candidate)
}

/// Without the edition and format words the canonical titles of MusicBrainz do not carry, so
/// that folder names like "Album (Deluxe Edition)", "Album (RE 2005)" or "Album FLAC" still
/// match. Never empty for a name that is not: if nothing is left, the name itself is kept.
pub fn normalize_album_name(name: &str) -> String {
    let without_brackets = BRACKETED.replace_all(name, " ");
    let without_noise = EDITION_NOISE.replace_all(&without_brackets, " ");
    let single_spaced = SPACE_RUN.replace_all(&without_noise, " ");
    // What a stripped suffix leaves behind goes too: "Album - FLAC" is "Album -", is "Album".
    let normalized = strip(&single_spaced).trim_end_matches(|c: char| c == '-' || is_space(c));
    if normalized.is_empty() { strip(name).to_string() } else { normalized.to_string() }
}

/// White space as the texts of the providers are judged by: the Unicode separators without
/// the non-breaking ones, and the ASCII control characters that separate.
fn is_space(c: char) -> bool {
    matches!(c, '\u{1C}'..='\u{1F}') || (c.is_whitespace() && !matches!(c, '\u{85}' | '\u{A0}' | '\u{2007}' | '\u{202F}'))
}

/// Whether a text holds nothing but white space.
pub(crate) fn is_blank(text: &str) -> bool {
    text.chars().all(is_space)
}

/// A text without the white space around it.
pub(crate) fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wikipedia::testing::*;

    const RELEASE_ENDPOINT: &str = "/ws/2/release?query=";
    const ARTIST_ENDPOINT: &str = "/ws/2/artist?query=";
    const ARTIST_LOOKUP_ENDPOINT: &str = "/ws/2/artist/";
    const RELEASE_GROUP_ENDPOINT: &str = "/ws/2/release-group?query=";

    async fn subject() -> (MusicBrainz, Script) {
        let server = Script::start().await;
        let wikipedia = Arc::new(Wikipedia::new(&wikipedia_config(&server.uri())));
        let config = MusicBrainzConfig {
            base: format!("{}/ws/2", server.uri()),
            coverart_release_base: "https://coverartarchive.org/release".into(),
            coverart_release_group_base: "https://coverartarchive.org/release-group".into(),
            commons_filepath_base: "https://commons.wikimedia.org/wiki/Special:FilePath/".into(),
            min_request_interval: std::time::Duration::ZERO,
        };
        (MusicBrainz::new(&config, wikipedia), server)
    }

    fn en() -> Vec<String> {
        tags(&["en"])
    }

    fn en_nl() -> Vec<String> {
        tags(&["en", "nl"])
    }

    fn is_busy<T: std::fmt::Debug>(result: Result<T, ProviderError>, message: &str) {
        match result {
            Err(error @ ProviderError::Busy(_)) => {
                assert_eq!(error.to_string(), message);
                // Waited for and tried again, never taken for "nothing found".
                assert!(matches!(ister_core::HandlerError::from(error), ister_core::HandlerError::ProviderBusy(_)));
            }
            other => panic!("expected a busy provider, got {other:?}"),
        }
    }

    // ========== get_cover_art_url ==========

    #[tokio::test]
    async fn get_cover_art_url_returns_release_group_front_when_release_group_found() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(RELEASE_GROUP_ENDPOINT)],
            json(r#"{"release-groups":[{"id":"rg-1","title":"OK Computer"}]}"#),
        );

        let result = subject.get_cover_art_url("Radiohead", "OK Computer").await.unwrap();

        assert_eq!(result.as_deref(), Some("https://coverartarchive.org/release-group/rg-1/front"));
        server.verify();
    }

    /// Local tag "Emotion" must still match MusicBrainz's stylized "E•MO•TION".
    #[tokio::test]
    async fn get_cover_art_url_matches_stylized_canonical_title() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(RELEASE_GROUP_ENDPOINT)],
            json(r#"{"release-groups":[{"id":"rg-emo","title":"E\u2022MO\u2022TION"}]}"#),
        );

        let result = subject.get_cover_art_url("Carly Rae Jepsen", "Emotion").await.unwrap();

        assert_eq!(result.as_deref(), Some("https://coverartarchive.org/release-group/rg-emo/front"));
        server.verify();
    }

    /// A loosely-scored unrelated result must not be accepted; falls through to an empty release query.
    #[tokio::test]
    async fn get_cover_art_url_skips_results_whose_title_does_not_match() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(RELEASE_GROUP_ENDPOINT)],
            json(r#"{"release-groups":[{"id":"rg-x","title":"Something Completely Different"}]}"#),
        );
        server.expect([starts_with(RELEASE_ENDPOINT)], json(r#"{"releases":[]}"#));

        assert_eq!(subject.get_cover_art_url("Radiohead", "OK Computer").await.unwrap(), None);
        server.verify();
    }

    #[tokio::test]
    async fn get_cover_art_url_picks_the_title_match_among_several_results() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(RELEASE_GROUP_ENDPOINT)],
            json(
                r#"{"release-groups":[{"id":"rg-wrong","title":"21st Century Digital Girl"},{"id":"rg-right","title":"21st Century"}]}"#,
            ),
        );

        let result = subject.get_cover_art_url("Groove Coverage", "21st Century").await.unwrap();

        assert_eq!(result.as_deref(), Some("https://coverartarchive.org/release-group/rg-right/front"));
        server.verify();
    }

    #[tokio::test]
    async fn get_cover_art_url_falls_back_to_release_when_no_release_group() {
        let (subject, server) = subject().await;
        server.expect([starts_with(RELEASE_GROUP_ENDPOINT)], json(r#"{"release-groups":[]}"#));
        server.expect([starts_with(RELEASE_ENDPOINT)], json(r#"{"releases":[{"id":"abc-123","title":"OK Computer"}]}"#));

        let result = subject.get_cover_art_url("Radiohead", "OK Computer").await.unwrap();

        assert_eq!(result.as_deref(), Some("https://coverartarchive.org/release/abc-123/front"));
        server.verify();
    }

    /// Quotes in the artist name must be escaped inside the quoted query term.
    #[tokio::test]
    async fn get_cover_art_url_quotes_and_escapes_search_terms() {
        let (subject, server) = subject().await;
        server.expect([contains("%5C%22Best%5C%22")], json(r#"{"release-groups":[{"id":"rg-1","title":"Album"}]}"#));

        let result = subject.get_cover_art_url("The \"Best\" Band", "Album").await.unwrap();

        assert!(result.is_some());
        server.verify();
    }

    #[tokio::test]
    async fn get_cover_art_url_returns_empty_when_no_release_group_or_release() {
        let (subject, server) = subject().await;
        server.expect([starts_with(RELEASE_GROUP_ENDPOINT)], json(r#"{"release-groups":[]}"#));
        server.expect([starts_with(RELEASE_ENDPOINT)], json(r#"{"releases":[]}"#));

        assert_eq!(subject.get_cover_art_url("Unknown", "Nothing").await.unwrap(), None);
    }

    #[tokio::test]
    async fn get_cover_art_url_returns_empty_on_server_error() {
        let (subject, server) = subject().await;
        server.expect([starts_with(RELEASE_GROUP_ENDPOINT)], server_error());
        server.expect([starts_with(RELEASE_ENDPOINT)], server_error());

        assert_eq!(subject.get_cover_art_url("Radiohead", "OK Computer").await.unwrap(), None);
    }

    #[test]
    fn normalize_album_name_strips_edition_and_format_noise() {
        assert_eq!(normalize_album_name("Delta (Deluxe Edition)"), "Delta");
        assert_eq!(normalize_album_name("Back to Bedlam (RE 2005)"), "Back to Bedlam");
        assert_eq!(normalize_album_name("As I Am [Bonus Track]"), "As I Am");
        assert_eq!(normalize_album_name("Whispers of the Forest FLAC"), "Whispers of the Forest");
    }

    #[test]
    fn normalize_title_collapses_stylization_and_punctuation() {
        assert_eq!(normalize_title("Emotion"), normalize_title("E•MO•TION"));
        assert_eq!(normalize_title("21st Century"), "21stcentury");
        assert_eq!(normalize_title(""), "");
    }

    #[test]
    fn normalize_album_name_keeps_original_when_stripping_empties_it() {
        assert_eq!(normalize_album_name("(Deluxe)"), "(Deluxe)");
        assert_eq!(normalize_album_name(""), "");
    }

    // ========== get_artist_info ==========
    // Flow: search /artist?query= (id + type/life-span/tags) → lookup /artist/{mbid} (annotation +
    // image/wikidata relations) → Wikidata entity (sitelinks) → per-language Wikipedia summary
    // (bio extract + thumbnail fallback).

    #[tokio::test]
    async fn get_artist_info_uses_image_relation_and_wikipedia_bio() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(ARTIST_ENDPOINT)],
            json(r#"{"artists":[{"id":"mbid-1","name":"Radiohead","type":"Group","tags":[{"name":"rock"}]}]}"#),
        );
        server.expect(
            [starts_with(ARTIST_LOOKUP_ENDPOINT)],
            json(
                r#"{"relations":[
                  {"type":"image","url":{"resource":"https://commons.wikimedia.org/wiki/File:Radiohead.jpg"}},
                  {"type":"wikidata","url":{"resource":"https://www.wikidata.org/wiki/Q1"}}]}"#,
            ),
        );
        server.expect([starts_with(ENTITY)], json(r#"{"entities":{"Q1":{"sitelinks":{"enwiki":{"title":"Radiohead"}}}}}"#));
        server.expect(
            [is(format!("{EN_SUMMARY}Radiohead"))],
            json(r#"{"extract":"An English rock band.","thumbnail":{"source":"https://img.example/thumb.jpg"}}"#),
        );

        let result = subject.get_artist_info("Radiohead", &en()).await.unwrap().unwrap();

        assert_eq!(result.genre.as_deref(), Some("rock"));
        assert_eq!(result.bio("en"), Some("An English rock band."));
        assert_eq!(result.bio_source("en"), Some(MetadataSource::Wikipedia));
        // The MusicBrainz image relation wins over the Wikipedia thumbnail.
        assert_eq!(
            result.image_url.as_deref(),
            Some("https://commons.wikimedia.org/wiki/Special:FilePath/Radiohead.jpg?width=1000")
        );
        server.verify();
    }

    #[tokio::test]
    async fn get_artist_info_fetches_bio_per_configured_language_and_falls_back_to_thumbnail() {
        let (subject, server) = subject().await;
        server.expect([starts_with(ARTIST_ENDPOINT)], json(r#"{"artists":[{"id":"mbid-1","name":"Radiohead"}]}"#));
        server.expect(
            [starts_with(ARTIST_LOOKUP_ENDPOINT)],
            json(r#"{"relations":[{"type":"wikidata","url":{"resource":"https://www.wikidata.org/wiki/Q1"}}]}"#),
        );
        server.expect(
            [starts_with(ENTITY)],
            json(
                r#"{"entities":{"Q1":{"sitelinks":{"enwiki":{"title":"Radiohead"},"nlwiki":{"title":"Radiohead (band)"}}}}}"#,
            ),
        );
        server.expect(
            [is(format!("{EN_SUMMARY}Radiohead"))],
            json(r#"{"extract":"English bio","thumbnail":{"source":"https://img.example/thumb.jpg"}}"#),
        );
        server.expect([starts_with(NL_SUMMARY)], json(r#"{"extract":"Nederlandse bio"}"#));

        let result = subject.get_artist_info("Radiohead", &en_nl()).await.unwrap().unwrap();

        assert_eq!(result.bio("en"), Some("English bio"));
        assert_eq!(result.bio("nl"), Some("Nederlandse bio"));
        // No image relation, so the first summary's thumbnail is used.
        assert_eq!(result.image_url.as_deref(), Some("https://img.example/thumb.jpg"));
        server.verify();
    }

    /// The Ariana Grande case: our "Ariana Grande" must match and yield birth year 1993.
    #[tokio::test]
    async fn get_artist_info_matches_stylized_name_and_keeps_life_span() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(ARTIST_ENDPOINT)],
            json(
                r#"{"artists":[{"id":"mbid-ag","name":"Ariana Grande","type":"Person","life-span":{"begin":"1993-06-26"},"tags":[{"name":"pop"}]}]}"#,
            ),
        );
        server.expect([starts_with(ARTIST_LOOKUP_ENDPOINT)], json("{}"));

        let result = subject.get_artist_info("Ariana Grande", &en()).await.unwrap().unwrap();

        assert_eq!(result.artist_type.as_deref(), Some("Person"));
        assert_eq!(result.life_span_begin.as_deref(), Some("1993-06-26"));
        assert_eq!(result.genre.as_deref(), Some("pop"));
    }

    /// Found but bare: still returned so the life-span birth year can be stored (it links to a TMDB actor).
    #[tokio::test]
    async fn get_artist_info_returns_present_even_with_no_bio_genre_or_image() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(ARTIST_ENDPOINT)],
            json(r#"{"artists":[{"id":"mbid-1","name":"Some Person","type":"Person","life-span":{"begin":"1980"}}]}"#),
        );
        server.expect([starts_with(ARTIST_LOOKUP_ENDPOINT)], json("{}"));

        let result = subject.get_artist_info("Some Person", &en()).await.unwrap().unwrap();

        assert!(result.bios.is_empty());
        assert_eq!(result.genre, None);
        assert_eq!(result.image_url, None);
        assert_eq!(result.life_span_begin.as_deref(), Some("1980"));
    }

    #[tokio::test]
    async fn get_artist_info_falls_back_to_annotation_when_no_wikidata() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(ARTIST_ENDPOINT)],
            json(r#"{"artists":[{"id":"m","name":"Radiohead","tags":[{"name":"rock"}]}]}"#),
        );
        server.expect([starts_with(ARTIST_LOOKUP_ENDPOINT)], json(r#"{"annotation":{"text":"MB annotation bio"}}"#));

        let result = subject.get_artist_info("Radiohead", &en()).await.unwrap().unwrap();

        assert_eq!(result.bio("en"), Some("MB annotation bio"));
        assert_eq!(result.bio_source("en"), Some(MetadataSource::Musicbrainz));
        assert_eq!(result.image_url, None);
        // No wikidata relation, so no Wikidata/Wikipedia calls were made.
        server.verify();
    }

    #[tokio::test]
    async fn get_artist_info_continues_when_wikipedia_fails() {
        let (subject, server) = subject().await;
        server.expect([starts_with(ARTIST_ENDPOINT)], json(r#"{"artists":[{"id":"m","name":"Radiohead"}]}"#));
        server.expect(
            [starts_with(ARTIST_LOOKUP_ENDPOINT)],
            json(r#"{"relations":[{"type":"wikidata","url":{"resource":"https://www.wikidata.org/wiki/Q1"}}]}"#),
        );
        server.expect([starts_with(ENTITY)], json(r#"{"entities":{"Q1":{"sitelinks":{"enwiki":{"title":"Radiohead"}}}}}"#));
        server.expect([is(format!("{EN_SUMMARY}Radiohead"))], server_error());

        let result = subject.get_artist_info("Radiohead", &en()).await.unwrap().unwrap();

        assert!(result.bios.is_empty());
        assert_eq!(result.image_url, None);
    }

    #[tokio::test]
    async fn get_artist_info_returns_empty_when_name_does_not_match() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(ARTIST_ENDPOINT)],
            json(r#"{"artists":[{"id":"mbid-x","name":"A Completely Different Band"}]}"#),
        );

        assert_eq!(subject.get_artist_info("Radiohead", &en()).await.unwrap(), None);
        server.verify();
    }

    #[tokio::test]
    async fn get_artist_info_returns_empty_when_no_artists() {
        let (subject, server) = subject().await;
        server.expect([starts_with(ARTIST_ENDPOINT)], json(r#"{"artists":[]}"#));

        assert_eq!(subject.get_artist_info("Nobody", &en()).await.unwrap(), None);
    }

    #[tokio::test]
    async fn get_artist_info_returns_empty_on_server_error() {
        let (subject, server) = subject().await;
        server.expect([starts_with(ARTIST_ENDPOINT)], server_error());

        assert_eq!(subject.get_artist_info("Radiohead", &en()).await.unwrap(), None);
    }

    // ========== get_album_info ==========

    #[tokio::test]
    async fn get_album_info_returns_description_from_annotation() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(RELEASE_GROUP_ENDPOINT)],
            json(r#"{"release-groups":[{"annotation":{"text":"Third studio album."}}]}"#),
        );

        let result = subject.get_album_info("Radiohead", "OK Computer").await.unwrap();

        assert_eq!(result, Some(AlbumInfo { description: "Third studio album.".into() }));
    }

    #[tokio::test]
    async fn get_album_info_returns_empty_when_annotation_blank() {
        let (subject, server) = subject().await;
        server.expect([starts_with(RELEASE_GROUP_ENDPOINT)], json(r#"{"release-groups":[{"annotation":{"text":"   "}}]}"#));

        assert_eq!(subject.get_album_info("Radiohead", "OK Computer").await.unwrap(), None);
    }

    #[tokio::test]
    async fn get_album_info_returns_empty_when_no_release_groups() {
        let (subject, server) = subject().await;
        server.expect([starts_with(RELEASE_GROUP_ENDPOINT)], json(r#"{"release-groups":[]}"#));

        assert_eq!(subject.get_album_info("Unknown", "Nothing").await.unwrap(), None);
    }

    #[tokio::test]
    async fn get_album_info_returns_empty_on_server_error() {
        let (subject, server) = subject().await;
        server.expect([starts_with(RELEASE_GROUP_ENDPOINT)], server_error());

        assert_eq!(subject.get_album_info("Radiohead", "OK Computer").await.unwrap(), None);
    }

    #[tokio::test]
    async fn get_album_info_returns_empty_on_empty_body() {
        let (subject, server) = subject().await;
        server.expect([starts_with(RELEASE_GROUP_ENDPOINT)], empty());

        assert_eq!(subject.get_album_info("Radiohead", "OK Computer").await.unwrap(), None);
        server.verify();
    }

    // ========== rate limiting (HTTP 503) ==========

    #[tokio::test]
    async fn get_cover_art_url_retries_after_rate_limit() {
        let (subject, server) = subject().await;
        server.expect([starts_with(RELEASE_GROUP_ENDPOINT)], status(503));
        server.expect(
            [starts_with(RELEASE_GROUP_ENDPOINT)],
            json(r#"{"release-groups":[{"id":"rg-1","title":"OK Computer"}]}"#),
        );

        let result = subject.get_cover_art_url("Radiohead", "OK Computer").await.unwrap();

        assert_eq!(result.as_deref(), Some("https://coverartarchive.org/release-group/rg-1/front"));
        server.verify();
    }

    /// The release fallback is for an answer without a match, not for no answer.
    #[tokio::test]
    async fn get_cover_art_url_gives_up_after_repeated_rate_limit() {
        let (subject, server) = subject().await;
        for _ in 0..3 {
            server.expect([starts_with(RELEASE_GROUP_ENDPOINT)], status(503));
        }

        is_busy(
            subject.get_cover_art_url("Radiohead", "OK Computer").await,
            "MusicBrainz is too busy for the release-groups of artist=Radiohead album=OK Computer",
        );
        server.verify();
    }

    /// An empty body yields no release-group id, so the release fallback runs and is empty too.
    #[tokio::test]
    async fn get_cover_art_url_returns_empty_on_empty_body() {
        let (subject, server) = subject().await;
        server.expect([starts_with(RELEASE_GROUP_ENDPOINT)], empty());
        server.expect([starts_with(RELEASE_ENDPOINT)], empty());

        assert_eq!(subject.get_cover_art_url("Radiohead", "OK Computer").await.unwrap(), None);
        server.verify();
    }

    #[tokio::test]
    async fn get_artist_info_retries_after_rate_limit() {
        let (subject, server) = subject().await;
        server.expect([starts_with(ARTIST_ENDPOINT)], status(503));
        server.expect(
            [starts_with(ARTIST_ENDPOINT)],
            json(r#"{"artists":[{"id":"mbid-1","name":"Radiohead","tags":[{"name":"rock"}]}]}"#),
        );
        server.expect([starts_with(ARTIST_LOOKUP_ENDPOINT)], json("{}"));

        let result = subject.get_artist_info("Radiohead", &en()).await.unwrap().unwrap();

        assert_eq!(result.genre.as_deref(), Some("rock"));
        server.verify();
    }

    #[tokio::test]
    async fn get_artist_info_gives_up_after_repeated_rate_limit() {
        let (subject, server) = subject().await;
        for _ in 0..3 {
            server.expect([starts_with(ARTIST_ENDPOINT)], status(503));
        }

        is_busy(
            subject.get_artist_info("Radiohead", &en()).await,
            "MusicBrainz is too busy for the artist search of Radiohead",
        );
        server.verify();
    }

    #[tokio::test]
    async fn get_album_info_retries_and_then_tells_that_music_brainz_is_busy() {
        let (subject, server) = subject().await;
        server.expect([starts_with(RELEASE_GROUP_ENDPOINT)], status(503));
        for _ in 0..2 {
            server.expect([starts_with(RELEASE_GROUP_ENDPOINT)], status(429));
        }

        is_busy(
            subject.get_album_info("Radiohead", "OK Computer").await,
            "MusicBrainz is too busy for the album search of artist=Radiohead album=OK Computer",
        );
        server.verify();
    }

    #[tokio::test]
    async fn get_artist_info_returns_empty_on_empty_body() {
        let (subject, server) = subject().await;
        server.expect([starts_with(ARTIST_ENDPOINT)], empty());

        assert_eq!(subject.get_artist_info("Radiohead", &en()).await.unwrap(), None);
        server.verify();
    }

    // ========== relation parsing edge cases ==========

    #[tokio::test]
    async fn get_artist_info_ignores_image_relation_that_is_not_a_commons_file_page() {
        let (subject, server) = subject().await;
        server.expect([starts_with(ARTIST_ENDPOINT)], json(r#"{"artists":[{"id":"m","name":"Radiohead"}]}"#));
        server.expect(
            [starts_with(ARTIST_LOOKUP_ENDPOINT)],
            json(
                r#"{"relations":[
                  {"type":"image","url":{"resource":"https://example.com/photo.jpg"}},
                  {"type":"wikidata","url":{"resource":"https://www.wikidata.org/wiki/not-an-entity"}}]}"#,
            ),
        );

        let result = subject.get_artist_info("Radiohead", &en()).await.unwrap().unwrap();

        assert_eq!(result.image_url, None);
        assert!(result.bios.is_empty());
        // The wikidata resource is not a Q-entity, so no Wikidata/Wikipedia calls follow.
        server.verify();
    }

    #[tokio::test]
    async fn get_artist_info_ignores_relations_without_matching_type() {
        let (subject, server) = subject().await;
        server.expect([starts_with(ARTIST_ENDPOINT)], json(r#"{"artists":[{"id":"m","name":"Radiohead"}]}"#));
        server.expect(
            [starts_with(ARTIST_LOOKUP_ENDPOINT)],
            json(r#"{"relations":[{"type":"discogs","url":{"resource":"https://discogs.com/x"}}],"tags":[{"name":"rock"}]}"#),
        );

        let result = subject.get_artist_info("Radiohead", &en()).await.unwrap().unwrap();

        // The genre falls back to the lookup's top tag when the search result carries none.
        assert_eq!(result.genre.as_deref(), Some("rock"));
        assert_eq!(result.image_url, None);
        server.verify();
    }

    // ========== what the requests look like, and the answers of the black-box suite ==========

    /// The query is one encoded value; the rest of the URL is as written, `+` included.
    #[tokio::test]
    async fn the_urls_are_the_ones_music_brainz_is_asked_with() {
        let (subject, server) = subject().await;
        server.expect(
            [is("/ws/2/release-group?query=artist%3A%22Radiohead%22%20AND%20%22OK%20Computer%22&fmt=json&limit=5")],
            // What the fake MusicBrainz of the black-box suite answers to any search.
            json(r#"{"artists": [], "release-groups": [], "releases": []}"#),
        );
        server.expect(
            [is("/ws/2/release?query=artist%3A%22Radiohead%22%20AND%20%22OK%20Computer%22&fmt=json&limit=5")],
            json(r#"{"artists": [], "release-groups": [], "releases": []}"#),
        );
        assert_eq!(subject.get_cover_art_url("Radiohead", "OK Computer (Deluxe Edition)").await.unwrap(), None);

        server.expect(
            [is(
                "/ws/2/release-group?query=artist%3A%22AC%2FDC%22%20AND%20releasegroup%3A%22Back%20in%20Black%22&fmt=json&limit=1&inc=annotation",
            )],
            json(r#"{"artists": [], "release-groups": [], "releases": []}"#),
        );
        assert_eq!(subject.get_album_info("AC/DC", "Back in Black").await.unwrap(), None);
        server.verify();
    }

    #[tokio::test]
    async fn understands_the_artist_of_the_black_box_suite() {
        let (subject, server) = subject().await;
        server.expect(
            [is("/ws/2/artist?query=artist%3A%22Wolves%22&fmt=json&limit=1&inc=tags")],
            json(
                r#"{"artists": [{"id": "mb-wolves", "name": "Wolves", "type": "Group", "life-span": {"begin": "2001"}, "tags": [{"name": "rock"}]}]}"#,
            ),
        );
        server.expect(
            [is("/ws/2/artist/mb-wolves?fmt=json&inc=annotation+url-rels+tags")],
            json(r#"{"annotation": {"text": "A group formed in 2001."}, "tags": [{"name": "rock"}], "relations": []}"#),
        );

        let result = subject.get_artist_info("Wolves", &en_nl()).await.unwrap().unwrap();

        assert_eq!(
            result,
            ArtistInfo {
                bios: vec![("en".into(), "A group formed in 2001.".into())],
                bio_sources: vec![("en".into(), MetadataSource::Musicbrainz)],
                genre: Some("rock".into()),
                image_url: None,
                artist_type: Some("Group".into()),
                life_span_begin: Some("2001".into()),
            }
        );
        server.verify();
    }

    /// A busy lookup is as much "not now" as a busy search.
    #[tokio::test]
    async fn a_busy_lookup_after_a_search_that_answered_is_passed_on_too() {
        let (subject, server) = subject().await;
        server.expect([starts_with(ARTIST_ENDPOINT)], json(r#"{"artists":[{"id":"m","name":"Radiohead"}]}"#));
        for _ in 0..3 {
            server.expect([starts_with(ARTIST_LOOKUP_ENDPOINT)], status(429));
        }

        is_busy(subject.get_artist_info("Radiohead", &en()).await, "MusicBrainz is too busy for the artist lookup of m");
        server.verify();
    }

    #[tokio::test]
    async fn fields_of_another_type_than_expected_are_as_good_as_absent() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(RELEASE_GROUP_ENDPOINT)],
            json(r#"{"release-groups":[{"id":"a","title":7},{"id":8,"title":"Album"},"x",{"id":"c","title":"Album"}]}"#),
        );
        assert_eq!(
            subject.get_cover_art_url("Band", "Album").await.unwrap().as_deref(),
            Some("https://coverartarchive.org/release-group/c/front")
        );

        server.expect([starts_with(ARTIST_ENDPOINT)], json(r#"{"artists":"none"}"#));
        assert_eq!(subject.get_artist_info("Band", &en()).await.unwrap(), None);
        server.expect([starts_with(ARTIST_ENDPOINT)], json(r#"[]"#));
        assert_eq!(subject.get_artist_info("Band", &en()).await.unwrap(), None);
        server.verify();
    }

    #[test]
    fn letters_and_digits_of_every_script_stay_and_nothing_else() {
        assert_eq!(normalize_title("Лев Толстой"), "левтолстой");
        assert_eq!(normalize_title("ÀÉ Ï-ß"), "àéïß");
        assert_eq!(normalize_title("x² ½ Ⅷ ① _"), "x");
        assert_eq!(normalize_title("１２3"), "１２3");
        assert!(names_match("21stcentury", "21st CENTURY!"));
        assert!(!names_match("", "•••"));
    }

    #[test]
    fn the_edition_words_are_whole_ascii_words_in_any_case() {
        assert_eq!(normalize_album_name("Album - FLAC"), "Album");
        assert_eq!(normalize_album_name("Album  REMASTERED  bonus   tracks"), "Album");
        assert_eq!(normalize_album_name("Special  Edition Live"), "Live");
        assert_eq!(normalize_album_name("Flacon"), "Flacon");
        assert_eq!(normalize_album_name("  FLAC  "), "FLAC");
        assert_eq!(normalize_album_name("Remasters [2011] (disc 1)"), "Remasters");
    }
}
