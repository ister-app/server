//! Open Library (no key needed): the description, cover and first year of a book, and the
//! year of birth and portrait of an author. A search by title or name, a check of what was
//! found against the normalised title or name, then the details.
//!
//! What is on disk (the epub, an nfo, cover.jpg) comes first; this only fills what is missing,
//! so a request that goes wrong is the same as an answer that holds nothing.

use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde_json::Value;

use crate::config::OpenLibraryConfig;
use crate::error::ProviderError;
use crate::http::{RequestPacer, expand, json_client};
use crate::metadata_source::MetadataSource;
use crate::musicbrainz::{is_blank, names_match, normalize_title, strip};
use crate::wikipedia::{Wikipedia, by_tag, get_document, put};

/// The language of Open Library's own prose: its biographies are English.
const ENGLISH: &str = "en";
/// A date of birth is free text here ("5 September 1929", "1929-09-05", "c. 1929").
static YEAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("[0-9]{4}").expect("the pattern is a constant of this file and compiles"));

/// `first_publish_year` is the first year over all editions of the work (the original year,
/// also for a translation), or 0 when unknown; `work_key` looks like "/works/OL45804W".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookInfo {
    pub description: Option<String>,
    pub cover_url: Option<String>,
    pub first_publish_year: i32,
    pub work_key: Option<String>,
}

/// `bios` holds a biography per language tag that was asked for and found, `bio_sources` who
/// wrote each of them; `source_key` is the author's key at Open Library ("OL23919A").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorInfo {
    pub bios: Vec<(String, String)>,
    pub bio_sources: Vec<(String, MetadataSource)>,
    pub photo_url: Option<String>,
    pub birth_year: Option<i32>,
    pub source_key: String,
}

impl AuthorInfo {
    pub fn bio(&self, language_tag: &str) -> Option<&str> {
        by_tag(&self.bios, language_tag).map(String::as_str)
    }

    pub fn bio_source(&self, language_tag: &str) -> Option<MetadataSource> {
        by_tag(&self.bio_sources, language_tag).copied()
    }
}

pub struct OpenLibrary {
    base: String,
    covers_base: String,
    author_photo_base: String,
    wikipedia: Arc<Wikipedia>,
    client: reqwest::Client,
    /// Open Library asks for well under a few requests a second per client.
    pacer: RequestPacer,
}

impl OpenLibrary {
    pub fn new(config: &OpenLibraryConfig, wikipedia: Arc<Wikipedia>) -> Self {
        Self {
            base: config.base.clone(),
            covers_base: config.covers_base.clone(),
            author_photo_base: config.author_photo_base.clone(),
            wikipedia,
            client: json_client(),
            pacer: RequestPacer::new(config.min_request_interval),
        }
    }

    /// The ISBNs first: what a search by ISBN finds is taken without a look at its title. The
    /// ISBN of a Dutch edition leads to the original work, whose English title would never
    /// match the local one. Without a hit, the search by title and author, with that check.
    pub async fn get_book_info(&self, title: &str, author_name: &str, isbns: &[String]) -> Option<BookInfo> {
        let mut work = None;
        for isbn in isbns {
            work = self.search_work_by_isbn(isbn).await;
            if work.is_some() {
                break;
            }
        }
        let work = match work {
            Some(work) => work,
            None => self.search_work(title, author_name).await?,
        };
        let cover_url = work.get("cover_i").and_then(whole_number).map(|id| format!("{}{id}-L.jpg", self.covers_base));
        let first_publish_year = work.get("first_publish_year").and_then(whole_number).map_or(0, |year| year as i32);
        let work_key = work.get("key").and_then(Value::as_str).map(str::to_string);
        let description = match &work_key {
            Some(key) => self.fetch_description(key).await,
            None => None,
        };
        if description.is_none() && cover_url.is_none() && first_publish_year == 0 {
            return None;
        }
        Some(BookInfo { description, cover_url, first_publish_year, work_key })
    }

    /// The work an edition with this ISBN belongs to.
    async fn search_work_by_isbn(&self, isbn: &str) -> Option<Value> {
        let path = expand("/search.json?q=isbn:{isbn}&limit=1&fields=key,title,cover_i,first_publish_year", &[isbn]);
        match self.get(&path).await {
            Ok(mut response) => {
                let first = response
                    .get_mut("docs")
                    .and_then(Value::as_array_mut)
                    .and_then(|docs| docs.first_mut())
                    .filter(|doc| doc.is_object())
                    .map(Value::take);
                if first.is_none() {
                    tracing::debug!(isbn, "no Open Library work for this isbn");
                }
                first
            }
            Err(error) => {
                tracing::warn!(isbn, %error, "Open Library isbn search error");
                None
            }
        }
    }

    /// The year of birth, portrait and biography of an author. Open Library says that the
    /// author exists and when they were born, but most of its records hold no biography, photo
    /// or link to Wikidata: the biography and portrait come from Wikipedia, found by that link
    /// when there is one and by name otherwise.
    pub async fn get_author_info(&self, name: &str, language_tags: &[String]) -> Option<AuthorInfo> {
        let author_key = self.search_author_key(name).await?;
        let author = self.fetch_author(&author_key).await;
        if author.as_object().is_none_or(|fields| fields.is_empty()) {
            return None;
        }

        let wikidata_id = author
            .get("remote_ids")
            .and_then(|ids| ids.get("wikidata"))
            .and_then(Value::as_str)
            .filter(|id| id.starts_with('Q'));
        let wiki = match wikidata_id {
            Some(id) => self.wikipedia.fetch_content(Some(id), language_tags).await,
            None => self.wikipedia.fetch_content_for_person(name, language_tags).await,
        };
        let mut bios = wiki.bios;
        let mut bio_sources: Vec<(String, MetadataSource)> =
            bios.iter().map(|(tag, _)| (tag.clone(), MetadataSource::Wikipedia)).collect();
        // Open Library's prose is English, so it can only fill the English place: under
        // whichever language happens to be configured first, someone who asked for a Dutch
        // biography would read English. Without English among the languages it is left out.
        if let Some(bio) = author.get("bio").and_then(text_value)
            && language_tags.iter().any(|tag| tag == ENGLISH)
            && by_tag(&bios, ENGLISH).is_none()
        {
            put(&mut bios, ENGLISH, bio);
            put(&mut bio_sources, ENGLISH, MetadataSource::OpenLibrary);
        }

        let photo_url =
            if has_photo(&author) { Some(format!("{}{author_key}-L.jpg", self.author_photo_base)) } else { wiki.thumbnail };
        let birth_year = author.get("birth_date").and_then(Value::as_str).and_then(parse_year);

        if bios.is_empty() && photo_url.is_none() && birth_year.is_none() {
            return None;
        }
        Some(AuthorInfo { bios, bio_sources, photo_url, birth_year, source_key: author_key })
    }

    /// The key ("OL23919A") of the first author a search finds whose name is ours.
    async fn search_author_key(&self, name: &str) -> Option<String> {
        let response = match self.get(&expand("/search/authors.json?q={name}&limit=5", &[name])).await {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(name, %error, "Open Library author search error");
                return None;
            }
        };
        let docs = response.get("docs")?.as_array()?;
        let wanted = normalize_title(name);
        let key = docs
            .iter()
            .filter(|doc| matches_name(doc, &wanted))
            .find_map(|doc| doc.get("key").and_then(Value::as_str))
            .map(str::to_string);
        if key.is_none() {
            tracing::debug!(name, "no Open Library author matched");
        }
        key
    }

    /// The record of an author; `Null` when it could not be had.
    async fn fetch_author(&self, author_key: &str) -> Value {
        match self.get(&expand("/authors/{key}.json", &[author_key])).await {
            Ok(author) => author,
            Err(error) => {
                tracing::warn!(author_key, %error, "Open Library author fetch error");
                Value::Null
            }
        }
    }

    /// The first work a search by title and author finds whose title is ours.
    async fn search_work(&self, title: &str, author_name: &str) -> Option<Value> {
        let path = expand(
            "/search.json?title={title}&author={author}&limit=5&fields=key,title,author_name,cover_i,first_publish_year",
            &[title, author_name],
        );
        let mut response = match self.get(&path).await {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(title, author_name, %error, "Open Library search error");
                return None;
            }
        };
        let wanted = normalize_title(title);
        let work = response
            .get_mut("docs")?
            .as_array_mut()?
            .iter_mut()
            .find(|doc| {
                doc.is_object() && doc.get("title").and_then(Value::as_str).is_some_and(|found| names_match(&wanted, found))
            })
            .map(Value::take);
        if work.is_none() {
            tracing::debug!(title, author_name, "no Open Library work matched");
        }
        work
    }

    /// The description of a work; the key is its path ("/works/OL...W").
    async fn fetch_description(&self, work_key: &str) -> Option<String> {
        match self.get(&format!("{work_key}.json")).await {
            Ok(work) => work.get("description").and_then(text_value),
            Err(error) => {
                tracing::warn!(work_key, %error, "Open Library work fetch error");
                None
            }
        }
    }

    async fn get(&self, path_and_query: &str) -> Result<Value, ProviderError> {
        self.pacer.acquire().await;
        get_document(&self.client, &format!("{}{path_and_query}", self.base)).await
    }
}

/// The canonical name or any other spelling ("J.R.R. Tolkien" against "J. R. R. Tolkien").
fn matches_name(doc: &Value, wanted: &str) -> bool {
    if doc.get("name").and_then(Value::as_str).is_some_and(|name| names_match(wanted, name)) {
        return true;
    }
    doc.get("alternate_names")
        .and_then(Value::as_array)
        .is_some_and(|alternates| alternates.iter().filter_map(Value::as_str).any(|name| names_match(wanted, name)))
}

/// Open Library lists the ids of the photos; a negative id stands for "no photo".
fn has_photo(author: &Value) -> bool {
    author
        .get("photos")
        .and_then(Value::as_array)
        .is_some_and(|photos| photos.iter().filter_map(whole_number).any(|id| id > 0))
}

fn parse_year(birth_date: &str) -> Option<i32> {
    YEAR.find(birth_date)?.as_str().parse().ok()
}

/// A number as a whole one; what comes after the decimal point is dropped.
fn whole_number(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_f64().map(|number| number as i64))
}

/// Free text (a description, a biography) is a plain string or a `{type, value}` object.
fn text_value(field: &Value) -> Option<String> {
    let text = field.as_str().or_else(|| field.get("value").and_then(Value::as_str))?;
    (!is_blank(text)).then(|| strip(text).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wikipedia::testing::*;

    const SEARCH_ENDPOINT: &str = "/search.json";
    const WORK_ENDPOINT: &str = "/works/OL1W.json";
    const AUTHOR_SEARCH_ENDPOINT: &str = "/search/authors.json";
    const AUTHOR_ENDPOINT: &str = "/authors/OL1A.json";

    async fn subject() -> (OpenLibrary, Script) {
        let server = Script::start().await;
        let wikipedia = Arc::new(Wikipedia::new(&wikipedia_config(&server.uri())));
        let config = OpenLibraryConfig {
            base: server.uri(),
            covers_base: "https://covers.openlibrary.org/b/id/".into(),
            author_photo_base: "https://covers.openlibrary.org/a/olid/".into(),
            min_request_interval: std::time::Duration::ZERO,
        };
        (OpenLibrary::new(&config, wikipedia), server)
    }

    fn nl() -> Vec<String> {
        tags(&["nl"])
    }

    fn en_nl() -> Vec<String> {
        tags(&["en", "nl"])
    }

    fn expect_no_wikidata_match(server: &Script) {
        server.expect([starts_with(API)], json(r#"{"search":[]}"#));
    }

    fn expect_author_search_and_fetch(server: &Script, author_json: &str) {
        server.expect([starts_with(AUTHOR_SEARCH_ENDPOINT)], json(r#"{"docs":[{"key":"OL1A","name":"Tommy Wieringa"}]}"#));
        server.expect([is(AUTHOR_ENDPOINT)], json(author_json));
    }

    #[tokio::test]
    async fn returns_cover_description_and_year_for_matching_work() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(SEARCH_ENDPOINT)],
            json(r#"{"docs":[{"key":"/works/OL1W","title":"Dit zijn de namen","cover_i":123,"first_publish_year":2012}]}"#),
        );
        server.expect(
            [is(WORK_ENDPOINT)],
            json(r#"{"description":{"type":"/type/text","value":"Een roman over een steppestadje."}}"#),
        );

        let result = subject.get_book_info("Dit zijn de namen", "Tommy Wieringa", &[]).await.unwrap();

        assert_eq!(result.description.as_deref(), Some("Een roman over een steppestadje."));
        assert_eq!(result.cover_url.as_deref(), Some("https://covers.openlibrary.org/b/id/123-L.jpg"));
        assert_eq!(result.first_publish_year, 2012);
        server.verify();
    }

    /// An ISBN hit is authoritative: the Dutch edition's ISBN rolls up to the original work,
    /// whose English title would never match the local Dutch one, so no title check happens.
    #[tokio::test]
    async fn isbn_search_wins_without_title_matching() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(SEARCH_ENDPOINT), query_param("q", "isbn:9789025747855")],
            json(r#"{"docs":[{"key":"/works/OL1W","title":"The Ruins of Gorlan","cover_i":5,"first_publish_year":2004}]}"#),
        );
        server.expect([is(WORK_ENDPOINT)], json(r#"{"description":"The original work."}"#));

        let result = subject
            .get_book_info("De Grijze Jager - De ruïnes van Gorlan", "John Flanagan", &tags(&["9789025747855"]))
            .await
            .unwrap();

        assert_eq!(result.first_publish_year, 2004);
        assert_eq!(result.work_key.as_deref(), Some("/works/OL1W"));
        server.verify();
    }

    #[tokio::test]
    async fn unknown_isbn_falls_back_to_title_and_author_search() {
        let (subject, server) = subject().await;
        server.expect([starts_with(SEARCH_ENDPOINT), query_param("q", "isbn:9789999999999")], json(r#"{"docs":[]}"#));
        server.expect(
            [starts_with(SEARCH_ENDPOINT), query_param("title", "Dit%20zijn%20de%20namen")],
            json(r#"{"docs":[{"key":"/works/OL1W","title":"Dit zijn de namen","first_publish_year":2012}]}"#),
        );
        server.expect([is(WORK_ENDPOINT)], json(r#"{"description":"x"}"#));

        let result =
            subject.get_book_info("Dit zijn de namen", "Tommy Wieringa", &tags(&["9789999999999"])).await.unwrap();

        assert_eq!(result.first_publish_year, 2012);
        server.verify();
    }

    #[tokio::test]
    async fn plain_string_description_is_supported() {
        let (subject, server) = subject().await;
        server.expect([starts_with(SEARCH_ENDPOINT)], json(r#"{"docs":[{"key":"/works/OL1W","title":"Dit zijn de namen"}]}"#));
        server.expect([is(WORK_ENDPOINT)], json(r#"{"description":"Plain description."}"#));

        let result = subject.get_book_info("Dit zijn de namen", "Tommy Wieringa", &[]).await.unwrap();

        assert_eq!(result.description.as_deref(), Some("Plain description."));
        assert_eq!(result.cover_url, None);
    }

    #[tokio::test]
    async fn non_matching_title_is_rejected() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(SEARCH_ENDPOINT)],
            json(r#"{"docs":[{"key":"/works/OL9W","title":"A completely different book"}]}"#),
        );

        assert_eq!(subject.get_book_info("Dit zijn de namen", "Tommy Wieringa", &[]).await, None);
        server.verify();
    }

    #[tokio::test]
    async fn title_match_ignores_case_and_punctuation() {
        let (subject, server) = subject().await;
        server.expect([starts_with(SEARCH_ENDPOINT)], json(r#"{"docs":[{"key":"/works/OL1W","title":"DIT ZIJN DE NAMEN!"}]}"#));
        server.expect([is(WORK_ENDPOINT)], json(r#"{"description":"x"}"#));

        assert!(subject.get_book_info("Dit zijn de namen", "Tommy Wieringa", &[]).await.is_some());
    }

    #[tokio::test]
    async fn empty_results_return_empty() {
        let (subject, server) = subject().await;
        server.expect([starts_with(SEARCH_ENDPOINT)], json(r#"{"docs":[]}"#));

        assert_eq!(subject.get_book_info("Unknown", "Nobody", &[]).await, None);
    }

    #[tokio::test]
    async fn server_error_returns_empty() {
        let (subject, server) = subject().await;
        server.expect([starts_with(SEARCH_ENDPOINT)], server_error());

        assert_eq!(subject.get_book_info("Dit zijn de namen", "Tommy Wieringa", &[]).await, None);
    }

    #[tokio::test]
    async fn work_without_useful_data_returns_empty() {
        let (subject, server) = subject().await;
        server.expect([starts_with(SEARCH_ENDPOINT)], json(r#"{"docs":[{"key":"/works/OL1W","title":"Dit zijn de namen"}]}"#));
        server.expect([is(WORK_ENDPOINT)], json("{}"));

        assert_eq!(subject.get_book_info("Dit zijn de namen", "Tommy Wieringa", &[]).await, None);
    }

    // ========== get_author_info ==========

    #[tokio::test]
    async fn returns_bio_photo_and_birth_year_for_matching_author() {
        let (subject, server) = subject().await;
        expect_author_search_and_fetch(
            &server,
            r#"{"bio":"Nederlands schrijver.","birth_date":"5 September 1967","photos":[42]}"#,
        );
        expect_no_wikidata_match(&server);

        let result = subject.get_author_info("Tommy Wieringa", &en_nl()).await.unwrap();

        // Open Library prose is English, so it fills the English slot, never the Dutch one, which
        // would show English text to a reader who asked for a Dutch biography.
        assert_eq!(result.bio("en"), Some("Nederlands schrijver."));
        assert_eq!(result.bio_source("en"), Some(MetadataSource::OpenLibrary));
        assert_eq!(result.bio("nl"), None);
        assert_eq!(result.photo_url.as_deref(), Some("https://covers.openlibrary.org/a/olid/OL1A-L.jpg"));
        assert_eq!(result.birth_year, Some(1967));
        assert_eq!(result.source_key, "OL1A");
        server.verify();
    }

    #[tokio::test]
    async fn wikipedia_bio_and_thumbnail_win_when_the_author_links_to_wikidata() {
        let (subject, server) = subject().await;
        expect_author_search_and_fetch(
            &server,
            r#"{"bio":"English bio.","birth_date":"1967","remote_ids":{"wikidata":"Q1"}}"#,
        );
        server.expect(
            [is(format!("{ENTITY}Q1.json"))],
            json(r#"{"entities":{"Q1":{"sitelinks":{"nlwiki":{"title":"Tommy Wieringa"}}}}}"#),
        );
        server.expect(
            [is(format!("{NL_SUMMARY}Tommy%20Wieringa"))],
            json(r#"{"extract":"Nederlandse schrijver.","thumbnail":{"source":"https://wiki/photo.jpg"}}"#),
        );

        let result = subject.get_author_info("Tommy Wieringa", &nl()).await.unwrap();

        assert_eq!(result.bio("nl"), Some("Nederlandse schrijver."));
        assert_eq!(result.bio_source("nl"), Some(MetadataSource::Wikipedia));
        // No "photos" in the Open Library record, so the Wikipedia thumbnail is the portrait.
        assert_eq!(result.photo_url.as_deref(), Some("https://wiki/photo.jpg"));
        server.verify();
    }

    #[tokio::test]
    async fn author_without_photos_has_no_photo_url() {
        let (subject, server) = subject().await;
        expect_author_search_and_fetch(&server, r#"{"bio":"Bio.","photos":[-1]}"#);
        expect_no_wikidata_match(&server);

        let result = subject.get_author_info("Tommy Wieringa", &en_nl()).await.unwrap();

        assert_eq!(result.photo_url, None);
        assert_eq!(result.birth_year, None);
    }

    #[tokio::test]
    async fn author_matches_on_an_alternate_name() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(AUTHOR_SEARCH_ENDPOINT)],
            json(r#"{"docs":[{"key":"OL1A","name":"J. R. R. Tolkien","alternate_names":["J.R.R. Tolkien"]}]}"#),
        );
        server.expect([is(AUTHOR_ENDPOINT)], json(r#"{"bio":"Bio."}"#));
        expect_no_wikidata_match(&server);

        assert!(subject.get_author_info("J.R.R. Tolkien", &en_nl()).await.is_some());
        server.verify();
    }

    #[tokio::test]
    async fn non_matching_author_name_is_rejected() {
        let (subject, server) = subject().await;
        server.expect([starts_with(AUTHOR_SEARCH_ENDPOINT)], json(r#"{"docs":[{"key":"OL9A","name":"Someone Else"}]}"#));

        assert_eq!(subject.get_author_info("Tommy Wieringa", &nl()).await, None);
        server.verify();
    }

    #[tokio::test]
    async fn author_without_useful_data_returns_empty() {
        let (subject, server) = subject().await;
        expect_author_search_and_fetch(&server, "{}");
        expect_no_wikidata_match(&server);

        assert_eq!(subject.get_author_info("Tommy Wieringa", &nl()).await, None);
        // A record that holds nothing ends it at once: Wikidata is not even asked.
        assert_eq!(server.unasked(), 1);
    }

    /// Most Open Library author records are just a name and a birth date, so the author is
    /// looked up on Wikidata by name instead.
    #[tokio::test]
    async fn wikipedia_fills_the_bio_when_open_library_has_no_wikidata_link() {
        let (subject, server) = subject().await;
        expect_author_search_and_fetch(&server, r#"{"birth_date":"1967"}"#);
        server.expect([starts_with(API)], json(r#"{"search":[{"id":"Q7"}]}"#));
        server.expect(
            [is(format!("{ENTITY}Q7.json"))],
            json(
                r#"{"entities":{"Q7":{
                  "claims":{"P31":[{"mainsnak":{"datavalue":{"value":{"id":"Q5"}}}}]},
                  "labels":{"nl":{"value":"Tommy Wieringa"}},
                  "sitelinks":{"nlwiki":{"title":"Tommy Wieringa"}}}}}"#,
            ),
        );
        server.expect(
            [is(format!("{NL_SUMMARY}Tommy%20Wieringa"))],
            json(r#"{"extract":"Nederlandse schrijver.","thumbnail":{"source":"https://wiki/tw.jpg"}}"#),
        );

        let result = subject.get_author_info("Tommy Wieringa", &nl()).await.unwrap();

        assert_eq!(result.bio("nl"), Some("Nederlandse schrijver."));
        assert_eq!(result.photo_url.as_deref(), Some("https://wiki/tw.jpg"));
        assert_eq!(result.birth_year, Some(1967));
        server.verify();
    }

    #[tokio::test]
    async fn author_search_server_error_returns_empty() {
        let (subject, server) = subject().await;
        server.expect([starts_with(AUTHOR_SEARCH_ENDPOINT)], server_error());

        assert_eq!(subject.get_author_info("Tommy Wieringa", &nl()).await, None);
    }

    /// The author has no wikidata link, so Wikidata is searched by name, with no hit here.
    #[tokio::test]
    async fn open_library_bio_is_dropped_when_english_is_not_a_configured_language() {
        let (subject, server) = subject().await;
        expect_author_search_and_fetch(&server, r#"{"bio":"English prose from Open Library.","birth_date":"1967"}"#);
        expect_no_wikidata_match(&server);

        let result = subject.get_author_info("Tommy Wieringa", &nl()).await.unwrap();

        // Better no biography than English text served as the Dutch one.
        assert!(result.bios.is_empty());
        assert_eq!(result.birth_year, Some(1967));
    }

    /// Cyrillic is the empty string for a normaliser that keeps only a-z and 0-9, and two
    /// empty strings are equal, which would hand this author's record to someone else.
    #[tokio::test]
    async fn author_with_a_non_latin_name_only_matches_that_name() {
        let (subject, server) = subject().await;
        server.expect([starts_with(AUTHOR_SEARCH_ENDPOINT)], json(r#"{"docs":[{"key":"OL9A","name":"Лев Толстой"}]}"#));

        assert_eq!(subject.get_author_info("Фёдор Достоевский", &nl()).await, None);
        server.verify();
    }

    #[tokio::test]
    async fn author_with_a_non_latin_name_still_matches_itself() {
        let (subject, server) = subject().await;
        server.expect([starts_with(AUTHOR_SEARCH_ENDPOINT)], json(r#"{"docs":[{"key":"OL1A","name":"Лев Толстой"}]}"#));
        server.expect([is(AUTHOR_ENDPOINT)], json(r#"{"birth_date":"1828"}"#));
        expect_no_wikidata_match(&server);

        let result = subject.get_author_info("Лев Толстой", &nl()).await.unwrap();

        assert_eq!(result.birth_year, Some(1828));
    }

    // ========== what the requests look like, and the answers of the black-box suite ==========

    #[tokio::test]
    async fn understands_the_book_of_the_black_box_suite() {
        let (subject, server) = subject().await;
        server.expect(
            [is("/search.json?q=isbn:9780000000002&limit=1&fields=key,title,cover_i,first_publish_year")],
            json(r#"{"docs": []}"#),
        );
        server.expect(
            [is(
                "/search.json?title=Night%20Flight&author=Ada%20M%C3%BCller&limit=5&fields=key,title,author_name,cover_i,first_publish_year",
            )],
            json(r#"{"docs": [{"key": "/works/OL1W", "title": "Night Flight", "first_publish_year": 2015}]}"#),
        );
        server.expect([is(WORK_ENDPOINT)], json(r#"{"description": "An owl crosses a moonlit country."}"#));

        let result = subject.get_book_info("Night Flight", "Ada Müller", &tags(&["9780000000002"])).await;

        assert_eq!(
            result,
            Some(BookInfo {
                description: Some("An owl crosses a moonlit country.".into()),
                cover_url: None,
                first_publish_year: 2015,
                work_key: Some("/works/OL1W".into()),
            })
        );
        server.verify();
    }

    /// The fake Open Library of the black-box suite knows no authors: it answers 404.
    #[tokio::test]
    async fn an_author_search_that_is_not_found_is_no_author() {
        let (subject, server) = subject().await;
        server.expect([is("/search/authors.json?q=J.R.R.%20Tolkien&limit=5")], status(404));

        assert_eq!(subject.get_author_info("J.R.R. Tolkien", &en_nl()).await, None);
        server.verify();
    }

    #[tokio::test]
    async fn fields_of_another_type_than_expected_are_as_good_as_absent() {
        let (subject, server) = subject().await;
        server.expect(
            [starts_with(SEARCH_ENDPOINT)],
            json(r#"{"docs":["x",{"title":7},{"key":9,"title":"Boek","cover_i":"12","first_publish_year":1999.9}]}"#),
        );

        let result = subject.get_book_info("Boek", "Iemand", &[]).await;

        assert_eq!(
            result,
            Some(BookInfo { description: None, cover_url: None, first_publish_year: 1999, work_key: None })
        );
        server.verify();
    }

    #[test]
    fn free_text_is_a_string_or_an_object_and_never_blank() {
        use serde_json::json as value;
        assert_eq!(text_value(&value!("  text \n")), Some("text".into()));
        assert_eq!(text_value(&value!({"type": "/type/text", "value": " text "})), Some("text".into()));
        assert_eq!(text_value(&value!("   ")), None);
        assert_eq!(text_value(&value!({"value": 3})), None);
        assert_eq!(text_value(&value!(3)), None);
        assert_eq!(parse_year("c. 1929"), Some(1929));
        assert_eq!(parse_year("1929-09-05"), Some(1929));
        assert_eq!(parse_year("unknown"), None);
        assert!(has_photo(&value!({"photos": [-1, 7]})));
        assert!(!has_photo(&value!({"photos": [-1, "7"]})));
    }
}
