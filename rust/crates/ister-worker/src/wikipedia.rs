//! Texts and a portrait per language for something Wikidata knows: the entity's `<tag>wiki`
//! sitelink names the page, the Wikipedia summary of that page gives the extract and the
//! thumbnail. MusicBrainz (artists) and Open Library (authors) both know a Wikidata id, or at
//! least a name, and nothing about a biography.
//!
//! Nothing here ever fails: Wikidata and Wikipedia only add to what is known already, so a
//! request that goes wrong is the same as an answer that holds nothing.

use serde_json::Value;

use crate::config::WikipediaConfig;
use crate::error::ProviderError;
use crate::http::{RequestPacer, expand, get_json, json_client};
use crate::musicbrainz::{is_blank, names_match, normalize_title};

/// "human": the instance-of (P31) value every person carries.
const HUMAN: &[&str] = &["Q5"];
/// The instance-of values a comic or manga series may carry. An item with none of these is
/// turned down, never guessed at: a search for the name of a series also finds the television
/// show, the film and the game.
const COMIC_SERIES_TYPES: &[&str] = &[
    "Q14406742", // comic book series
    "Q21198342", // manga series
    "Q74262765", // comic series
    "Q725377",   // graphic novel
    "Q838795",   // comic strip
    "Q1004",     // comics
    "Q8274",     // manga
];
/// Those of [`COMIC_SERIES_TYPES`] that mean manga, which is read from right to left.
const MANGA_TYPES: &[&str] = &["Q21198342", "Q8274"];
const MAX_CANDIDATES: &str = "3";
/// The label Wikidata keeps for all languages at once.
const ALL_LANGUAGES: &str = "mul";

/// A text per language tag, in the order the languages were asked for, and the first
/// thumbnail there was.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Content {
    pub bios: Vec<(String, String)>,
    pub thumbnail: Option<String>,
}

impl Content {
    pub fn bio(&self, language_tag: &str) -> Option<&str> {
        by_tag(&self.bios, language_tag).map(String::as_str)
    }
}

/// What was found for a series, and whether Wikidata calls it manga.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeriesContent {
    pub content: Content,
    pub manga: bool,
}

struct Summary {
    extract: Option<String>,
    thumbnail: Option<String>,
}

pub struct Wikipedia {
    entity_base: String,
    api_base: String,
    summary_template: String,
    client: reqwest::Client,
    /// Wikimedia asks a client without an account to send its requests one after another,
    /// with some time in between.
    pacer: RequestPacer,
}

impl Wikipedia {
    pub fn new(config: &WikipediaConfig) -> Self {
        Self {
            entity_base: config.wikidata_entity_base.clone(),
            api_base: config.wikidata_api_base.clone(),
            summary_template: config.summary_template.clone(),
            client: json_client(),
            pacer: RequestPacer::new(config.min_request_interval),
        }
    }

    /// The summaries of one Wikidata entity, one per language.
    pub async fn fetch_content(&self, wikidata_id: Option<&str>, language_tags: &[String]) -> Content {
        let Some(wikidata_id) = wikidata_id else { return Content::default() };
        if language_tags.is_empty() {
            return Content::default();
        }
        let entity = self.fetch_wikidata_entity(wikidata_id).await;
        self.content_of(&entity, wikidata_id, language_tags).await
    }

    /// The same for a person of whom only the name is known: the first human Wikidata finds
    /// whose label is that name. Open Library seldom knows the Wikidata id of an author, so
    /// without this most authors would have no biography.
    pub async fn fetch_content_for_person(&self, name: &str, language_tags: &[String]) -> Content {
        let Some(first_tag) = language_tags.first() else { return Content::default() };
        let wanted = normalize_title(name);
        for candidate_id in self.search_entity_ids(name, first_tag).await {
            let entity = self.fetch_wikidata_entity(&candidate_id).await;
            if has_instance_of(&entity, &candidate_id, HUMAN)
                && label_matches(&entity, &candidate_id, &wanted, language_tags)
            {
                return self.content_of(&entity, &candidate_id, language_tags).await;
            }
        }
        tracing::debug!(name, "no matching Wikidata person found");
        Content::default()
    }

    /// A description per language (and a thumbnail) for a comic or manga series of which only
    /// the name is known: the first candidate that is a comic series by its type and carries
    /// the name as its label.
    pub async fn fetch_content_for_series(&self, name: &str, language_tags: &[String]) -> SeriesContent {
        let Some(first_tag) = language_tags.first() else { return SeriesContent::default() };
        let wanted = normalize_title(name);
        for candidate_id in self.search_entity_ids(name, first_tag).await {
            let entity = self.fetch_wikidata_entity(&candidate_id).await;
            if has_instance_of(&entity, &candidate_id, COMIC_SERIES_TYPES)
                && label_matches(&entity, &candidate_id, &wanted, language_tags)
            {
                return SeriesContent {
                    content: self.content_of(&entity, &candidate_id, language_tags).await,
                    manga: has_instance_of(&entity, &candidate_id, MANGA_TYPES),
                };
            }
        }
        tracing::debug!(name, "no matching Wikidata comic series found");
        SeriesContent::default()
    }

    async fn content_of(&self, entity: &Value, wikidata_id: &str, language_tags: &[String]) -> Content {
        let mut content = Content::default();
        for tag in language_tags {
            let Some(title) = sitelink_title(entity, wikidata_id, tag) else { continue };
            let Some(summary) = self.fetch_summary(tag, title).await else { continue };
            if let Some(extract) = summary.extract {
                put(&mut content.bios, tag, extract);
            }
            if content.thumbnail.is_none() {
                content.thumbnail = summary.thumbnail;
            }
        }
        content
    }

    /// The ids of the items Wikidata finds for a name, best match first.
    pub async fn search_entity_ids(&self, name: &str, language_tag: &str) -> Vec<String> {
        let url = format!(
            "{}{}",
            self.api_base,
            expand(
                "?action=wbsearchentities&format=json&type=item&limit={limit}&language={lang}&uselang={uselang}&search={name}",
                &[MAX_CANDIDATES, language_tag, language_tag, name],
            )
        );
        self.pacer.acquire().await;
        match get_document(&self.client, &url).await {
            Ok(response) => response
                .get("search")
                .and_then(Value::as_array)
                .map(|results| {
                    results
                        .iter()
                        .filter_map(|result| result.get("id").and_then(Value::as_str))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            Err(error) => {
                tracing::debug!(name, %error, "Wikidata search failed");
                Vec::new()
            }
        }
    }

    /// The document of a Wikidata entity; `Null` when it could not be had.
    pub async fn fetch_wikidata_entity(&self, wikidata_id: &str) -> Value {
        let url = format!("{}{}", self.entity_base, expand("{id}.json", &[wikidata_id]));
        self.pacer.acquire().await;
        match get_document(&self.client, &url).await {
            Ok(entity) => entity,
            Err(error) => {
                tracing::debug!(wikidata_id, %error, "Wikidata fetch failed");
                Value::Null
            }
        }
    }

    async fn fetch_summary(&self, language_tag: &str, page_title: &str) -> Option<Summary> {
        let url = expand(&self.summary_template, &[language_tag, page_title]);
        self.pacer.acquire().await;
        let summary = match get_document(&self.client, &url).await {
            Ok(summary) if summary.is_object() => summary,
            Ok(_) => return None,
            Err(error) => {
                tracing::debug!(language_tag, page_title, %error, "Wikipedia summary fetch failed");
                return None;
            }
        };
        Some(Summary {
            extract: summary.get("extract").and_then(Value::as_str).filter(|text| !is_blank(text)).map(str::to_string),
            thumbnail: summary
                .get("thumbnail")
                .and_then(|thumbnail| thumbnail.get("source"))
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    }
}

/// GETs a JSON object. `Null` for a success without a body; a body that is JSON but not an
/// object is as unreadable as one that is not JSON at all.
pub(crate) async fn get_document(client: &reqwest::Client, url: &str) -> Result<Value, ProviderError> {
    match get_json(client, url).await? {
        None => Ok(Value::Null),
        Some(document) if document.is_object() => Ok(document),
        Some(_) => Err(ProviderError::Parse { url: url.to_string(), message: "not a JSON object".to_string() }),
    }
}

/// Whether one of the entity's instance-of (P31) statements names one of the wanted items.
fn has_instance_of(entity: &Value, wikidata_id: &str, wanted_ids: &[&str]) -> bool {
    entity_field(entity, wikidata_id, "claims")
        .and_then(|claims| claims.get("P31"))
        .and_then(Value::as_array)
        .is_some_and(|instance_of| {
            instance_of.iter().any(|claim| {
                claim
                    .pointer("/mainsnak/datavalue/value/id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| wanted_ids.contains(&id))
            })
        })
}

/// Keeps a namesake out: the entity's label in one of the languages must be the name that was
/// searched for. `wanted_name` is the normalised name.
///
/// Labels that are the same in every language are being moved to the one label for all
/// languages, and the labels per language deleted; an entity like the "Harry Potter" book
/// series may have no English or Dutch label left, so that label counts as well.
pub fn label_matches(entity: &Value, wikidata_id: &str, wanted_name: &str, language_tags: &[String]) -> bool {
    let Some(labels) = entity_field(entity, wikidata_id, "labels").filter(|labels| labels.is_object()) else {
        return false;
    };
    language_tags.iter().map(String::as_str).chain([ALL_LANGUAGES]).any(|tag| {
        labels
            .get(tag)
            .and_then(|label| label.get("value"))
            .and_then(Value::as_str)
            .is_some_and(|value| names_match(wanted_name, value))
    })
}

/// A field of the entity that was asked for.
///
/// Wikidata merges duplicate items, and the document of a merged id comes back under the id it
/// was merged into; looking only under the id that was asked for would find nothing for every
/// person whose item has been merged.
pub fn entity_field<'a>(entity: &'a Value, wikidata_id: &str, field: &str) -> Option<&'a Value> {
    let entities = entity.get("entities")?.as_object()?;
    let requested = entities.get(wikidata_id).filter(|found| !found.is_null());
    let found = match requested {
        Some(found) => found,
        None if entities.len() == 1 => entities.values().next()?,
        None => return None,
    };
    found.as_object()?.get(field)
}

/// The title of the `<tag>wiki` sitelink ("enwiki", "nlwiki") of an entity.
fn sitelink_title<'a>(entity: &'a Value, wikidata_id: &str, language_tag: &str) -> Option<&'a str> {
    entity_field(entity, wikidata_id, "sitelinks")?.get(format!("{language_tag}wiki"))?.get("title")?.as_str()
}

/// The entry for a language tag in a list that keeps the order the languages were asked in.
pub fn by_tag<'a, T>(entries: &'a [(String, T)], language_tag: &str) -> Option<&'a T> {
    entries.iter().find(|(tag, _)| tag == language_tag).map(|(_, value)| value)
}

/// Sets the entry for a language tag; a tag that is there already keeps its place.
pub(crate) fn put<T>(entries: &mut Vec<(String, T)>, language_tag: &str, value: T) {
    match entries.iter_mut().find(|(tag, _)| tag == language_tag) {
        Some(entry) => entry.1 = value,
        None => entries.push((language_tag.to_string(), value)),
    }
}

/// A provider that must be asked exactly these requests, in this order: what the tests of the
/// services that share one mock server use.
#[cfg(test)]
pub(crate) mod testing {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    use crate::config::WikipediaConfig;

    /// What the path and query of a request, as they were sent, must look like.
    #[derive(Debug, Clone)]
    pub(crate) enum Match {
        Is(String),
        StartsWith(String),
        Contains(String),
        /// A query parameter with exactly this value, still percent-encoded.
        QueryParam(&'static str, String),
    }

    impl Match {
        fn holds(&self, target: &str) -> bool {
            match self {
                Self::Is(expected) => target == expected,
                Self::StartsWith(prefix) => target.starts_with(prefix),
                Self::Contains(part) => target.contains(part),
                Self::QueryParam(name, value) => target.split_once('?').is_some_and(|(_, query)| {
                    query.split('&').any(|pair| pair.split_once('=') == Some((name, value.as_str())))
                }),
            }
        }
    }

    pub(crate) fn is(target: impl Into<String>) -> Match {
        Match::Is(target.into())
    }

    pub(crate) fn starts_with(prefix: impl Into<String>) -> Match {
        Match::StartsWith(prefix.into())
    }

    pub(crate) fn contains(part: impl Into<String>) -> Match {
        Match::Contains(part.into())
    }

    pub(crate) fn query_param(name: &'static str, value: impl Into<String>) -> Match {
        Match::QueryParam(name, value.into())
    }

    pub(crate) fn json(body: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_raw(body.as_bytes().to_vec(), "application/json")
    }

    /// A success without a body.
    pub(crate) fn empty() -> ResponseTemplate {
        ResponseTemplate::new(200)
    }

    pub(crate) fn status(code: u16) -> ResponseTemplate {
        ResponseTemplate::new(code)
    }

    pub(crate) fn server_error() -> ResponseTemplate {
        status(500)
    }

    #[derive(Default)]
    struct State {
        expected: VecDeque<(Vec<Match>, ResponseTemplate)>,
        problems: Vec<String>,
    }

    struct InOrder(Arc<Mutex<State>>);

    impl Respond for InOrder {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let mut target = request.url.path().to_string();
            if let Some(query) = request.url.query() {
                target.push('?');
                target.push_str(query);
            }
            let mut state = self.0.lock().unwrap();
            if request.method.as_str() != "GET" {
                state.problems.push(format!("{} {target}: not a GET", request.method));
            }
            match state.expected.pop_front() {
                None => {
                    state.problems.push(format!("no further request expected, got {target}"));
                    ResponseTemplate::new(500)
                }
                Some((matches, response)) => {
                    for unmet in matches.iter().filter(|m| !m.holds(&target)) {
                        state.problems.push(format!("expected {unmet:?}, got {target}"));
                    }
                    response
                }
            }
        }
    }

    pub(crate) struct Script {
        server: MockServer,
        state: Arc<Mutex<State>>,
    }

    impl Script {
        pub(crate) async fn start() -> Self {
            let server = MockServer::start().await;
            let state = Arc::new(Mutex::new(State::default()));
            Mock::given(any()).respond_with(InOrder(state.clone())).mount(&server).await;
            Self { server, state }
        }

        pub(crate) fn uri(&self) -> String {
            self.server.uri()
        }

        /// The next request must meet all of `matches` and gets `response`.
        pub(crate) fn expect(&self, matches: impl IntoIterator<Item = Match>, response: ResponseTemplate) {
            self.state.lock().unwrap().expected.push_back((matches.into_iter().collect(), response));
        }

        /// What went differently than expected so far; taking it forgives it.
        pub(crate) fn take_problems(&self) -> Vec<String> {
            std::mem::take(&mut self.state.lock().unwrap().problems)
        }

        /// How many of the expected requests have not been made.
        pub(crate) fn unasked(&self) -> usize {
            self.state.lock().unwrap().expected.len()
        }

        /// Every expected request was made, and no other.
        pub(crate) fn verify(&self) {
            let state = self.state.lock().unwrap();
            assert!(state.problems.is_empty(), "unexpected requests: {:#?}", state.problems);
            let missing: Vec<_> = state.expected.iter().map(|(matches, _)| matches).collect();
            assert!(missing.is_empty(), "requests that were never made: {missing:#?}");
        }
    }

    /// A request nobody expected fails the test, also one that never asks whether all the
    /// expected ones were made.
    impl Drop for Script {
        fn drop(&mut self) {
            if std::thread::panicking() {
                return;
            }
            let state = self.state.lock().unwrap();
            assert!(state.problems.is_empty(), "unexpected requests: {:#?}", state.problems);
        }
    }

    pub(crate) const ENTITY: &str = "/wiki/Special:EntityData/";
    pub(crate) const API: &str = "/w/api.php";
    pub(crate) const EN_SUMMARY: &str = "/en.wikipedia.org/api/rest_v1/page/summary/";
    pub(crate) const NL_SUMMARY: &str = "/nl.wikipedia.org/api/rest_v1/page/summary/";

    /// Wikidata and both Wikipedias on the mock server, under the paths above.
    pub(crate) fn wikipedia_config(uri: &str) -> WikipediaConfig {
        WikipediaConfig {
            wikidata_entity_base: format!("{uri}{ENTITY}"),
            wikidata_api_base: format!("{uri}{API}"),
            summary_template: format!("{uri}/{{lang}}.wikipedia.org/api/rest_v1/page/summary/{{title}}"),
            min_request_interval: Duration::ZERO,
        }
    }

    pub(crate) fn tags(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| tag.to_string()).collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::testing::*;
    use super::*;

    async fn subject() -> (Wikipedia, Script) {
        let server = Script::start().await;
        (Wikipedia::new(&wikipedia_config(&server.uri())), server)
    }

    fn en_nl() -> Vec<String> {
        tags(&["en", "nl"])
    }

    // ===== label_matches =====

    /// Labels that are the same in every language are moved to the one label for all
    /// languages, so an entity like the "Harry Potter" book series may have no en/nl label
    /// left: that label must count as a match.
    #[test]
    fn a_label_only_present_as_mul_still_matches() {
        let entity = json!({"entities": {"Q8337": {"labels": {"mul": {"value": "Harry Potter"}}}}});

        assert!(label_matches(&entity, "Q8337", "harrypotter", &en_nl()));
        assert!(!label_matches(&entity, "Q8337", "harrypotterfilmserie", &en_nl()));
    }

    // ===== fetch_content_for_series =====

    #[tokio::test]
    async fn finds_a_comic_series_by_name_and_type_check() {
        let (subject, server) = subject().await;
        server.expect([starts_with(API)], json(r#"{"search":[{"id":"Q11"}]}"#));
        server.expect(
            [is(format!("{ENTITY}Q11.json"))],
            json(
                r#"{"entities":{"Q11":{
                  "claims":{"P31":[{"mainsnak":{"datavalue":{"value":{"id":"Q21198342"}}}}]},
                  "labels":{"en":{"value":"Attack on Titan"}},
                  "sitelinks":{"enwiki":{"title":"Attack on Titan"}}}}}"#,
            ),
        );
        server.expect(
            [is(format!("{EN_SUMMARY}Attack%20on%20Titan"))],
            json(r#"{"extract":"A manga series.","thumbnail":{"source":"https://wiki/aot.jpg"}}"#),
        );

        let series_content = subject.fetch_content_for_series("Attack on Titan", &tags(&["en"])).await;

        assert_eq!(series_content.content.bio("en"), Some("A manga series."));
        assert_eq!(series_content.content.thumbnail.as_deref(), Some("https://wiki/aot.jpg"));
        assert!(series_content.manga);
        server.verify();
    }

    /// A western comic series (Q14406742) is a valid match but not manga.
    #[tokio::test]
    async fn a_comic_book_series_is_not_flagged_as_manga() {
        let (subject, server) = subject().await;
        server.expect([starts_with(API)], json(r#"{"search":[{"id":"Q13"}]}"#));
        server.expect(
            [is(format!("{ENTITY}Q13.json"))],
            json(
                r#"{"entities":{"Q13":{
                  "claims":{"P31":[{"mainsnak":{"datavalue":{"value":{"id":"Q14406742"}}}}]},
                  "labels":{"en":{"value":"Lucky Luke"}},
                  "sitelinks":{"enwiki":{"title":"Lucky Luke"}}}}}"#,
            ),
        );
        server.expect([is(format!("{EN_SUMMARY}Lucky%20Luke"))], json(r#"{"extract":"A comic series."}"#));

        let series_content = subject.fetch_content_for_series("Lucky Luke", &tags(&["en"])).await;

        assert_eq!(series_content.content.bio("en"), Some("A comic series."));
        assert!(!series_content.manga);
        server.verify();
    }

    /// A series-name search also finds the TV show or a same-named human; only series types pass.
    #[tokio::test]
    async fn rejects_a_non_series_entity_with_the_same_name() {
        let (subject, server) = subject().await;
        server.expect([starts_with(API)], json(r#"{"search":[{"id":"Q12"}]}"#));
        server.expect(
            [is(format!("{ENTITY}Q12.json"))],
            json(
                r#"{"entities":{"Q12":{
                  "claims":{"P31":[{"mainsnak":{"datavalue":{"value":{"id":"Q5"}}}}]},
                  "labels":{"en":{"value":"Attack on Titan"}},
                  "sitelinks":{"enwiki":{"title":"Attack on Titan"}}}}}"#,
            ),
        );

        let series_content = subject.fetch_content_for_series("Attack on Titan", &tags(&["en"])).await;

        assert!(series_content.content.bios.is_empty());
        assert_eq!(series_content.content.thumbnail, None);
        assert!(!series_content.manga);
        server.verify();
    }

    #[tokio::test]
    async fn series_search_without_results_is_empty() {
        let (subject, server) = subject().await;
        server.expect([starts_with(API)], json(r#"{"search":[]}"#));

        assert!(subject.fetch_content_for_series("Unknown Series", &tags(&["en"])).await.content.bios.is_empty());
    }

    #[tokio::test]
    async fn returns_a_bio_per_language_and_the_first_thumbnail() {
        let (subject, server) = subject().await;
        server.expect(
            [is(format!("{ENTITY}Q1.json"))],
            json(
                r#"{"entities":{"Q1":{"sitelinks":{
                  "enwiki":{"title":"Kate Bush"},
                  "nlwiki":{"title":"Kate Bush (zangeres)"}}}}}"#,
            ),
        );
        server.expect(
            [is(format!("{EN_SUMMARY}Kate%20Bush"))],
            json(r#"{"extract":"English singer.","thumbnail":{"source":"https://wiki/kate.jpg"}}"#),
        );
        server.expect([starts_with(format!("{NL_SUMMARY}Kate%20Bush"))], json(r#"{"extract":"Engelse zangeres."}"#));

        let content = subject.fetch_content(Some("Q1"), &en_nl()).await;

        assert_eq!(content.bio("en"), Some("English singer."));
        assert_eq!(content.bio("nl"), Some("Engelse zangeres."));
        assert_eq!(content.thumbnail.as_deref(), Some("https://wiki/kate.jpg"));
        server.verify();
    }

    #[tokio::test]
    async fn skips_languages_the_entity_has_no_wiki_for() {
        let (subject, server) = subject().await;
        server.expect(
            [is(format!("{ENTITY}Q1.json"))],
            json(r#"{"entities":{"Q1":{"sitelinks":{"enwiki":{"title":"Kate Bush"}}}}}"#),
        );
        server.expect([is(format!("{EN_SUMMARY}Kate%20Bush"))], json(r#"{"extract":"English singer."}"#));

        let content = subject.fetch_content(Some("Q1"), &en_nl()).await;

        assert_eq!(content.bios.len(), 1);
        assert_eq!(content.thumbnail, None);
        server.verify();
    }

    #[tokio::test]
    async fn returns_empty_without_a_wikidata_id() {
        let (subject, server) = subject().await;
        assert!(subject.fetch_content(None, &en_nl()).await.bios.is_empty());
        server.verify();
    }

    // ========== fetch_content_for_person ==========

    #[tokio::test]
    async fn finds_a_person_by_name_and_skips_non_human_and_same_named_candidates() {
        let (subject, server) = subject().await;
        server.expect([starts_with(API)], json(r#"{"search":[{"id":"Q8"},{"id":"Q9"}]}"#));
        // Q8 is the novel named after the author, not a human.
        server.expect(
            [is(format!("{ENTITY}Q8.json"))],
            json(
                r#"{"entities":{"Q8":{"claims":{"P31":[{"mainsnak":{"datavalue":{"value":{"id":"Q571"}}}}]},
                  "labels":{"en":{"value":"Kate Bush"}}}}}"#,
            ),
        );
        server.expect(
            [is(format!("{ENTITY}Q9.json"))],
            json(
                r#"{"entities":{"Q9":{"claims":{"P31":[{"mainsnak":{"datavalue":{"value":{"id":"Q5"}}}}]},
                  "labels":{"en":{"value":"Kate Bush"}},
                  "sitelinks":{"enwiki":{"title":"Kate Bush"}}}}}"#,
            ),
        );
        server.expect([is(format!("{EN_SUMMARY}Kate%20Bush"))], json(r#"{"extract":"English singer."}"#));

        let content = subject.fetch_content_for_person("Kate Bush", &en_nl()).await;

        assert_eq!(content.bio("en"), Some("English singer."));
        server.verify();
    }

    #[tokio::test]
    async fn rejects_a_human_whose_label_is_a_different_name() {
        let (subject, server) = subject().await;
        server.expect([starts_with(API)], json(r#"{"search":[{"id":"Q9"}]}"#));
        server.expect(
            [is(format!("{ENTITY}Q9.json"))],
            json(
                r#"{"entities":{"Q9":{"claims":{"P31":[{"mainsnak":{"datavalue":{"value":{"id":"Q5"}}}}]},
                  "labels":{"en":{"value":"Someone Else"}},
                  "sitelinks":{"enwiki":{"title":"Someone Else"}}}}}"#,
            ),
        );

        assert!(subject.fetch_content_for_person("Kate Bush", &en_nl()).await.bios.is_empty());
        server.verify();
    }

    /// Wikidata merges duplicate items: asking for the old id answers with a document keyed by
    /// the id it was merged into. Reading only under the requested key loses every merged person.
    #[tokio::test]
    async fn follows_a_wikidata_redirect_to_the_merged_entity() {
        let (subject, server) = subject().await;
        server.expect(
            [is(format!("{ENTITY}Q1.json"))],
            json(r#"{"entities":{"Q42":{"sitelinks":{"enwiki":{"title":"Kate Bush"}}}}}"#),
        );
        server.expect([is(format!("{EN_SUMMARY}Kate%20Bush"))], json(r#"{"extract":"English singer."}"#));

        let content = subject.fetch_content(Some("Q1"), &tags(&["en"])).await;

        assert_eq!(content.bio("en"), Some("English singer."));
        server.verify();
    }

    /// Both names are Cyrillic: a normaliser that keeps only a-z and 0-9 reduces both to ""
    /// and they compare equal, so Dostoevsky would be handed Tolstoy's biography and portrait.
    #[tokio::test]
    async fn non_latin_name_does_not_match_an_unrelated_person() {
        let (subject, server) = subject().await;
        server.expect([starts_with(API)], json(r#"{"search":[{"id":"Q9"}]}"#));
        server.expect(
            [is(format!("{ENTITY}Q9.json"))],
            json(
                r#"{"entities":{"Q9":{"claims":{"P31":[{"mainsnak":{"datavalue":{"value":{"id":"Q5"}}}}]},
                  "labels":{"en":{"value":"Лев Толстой"}},
                  "sitelinks":{"enwiki":{"title":"Leo Tolstoy"}}}}}"#,
            ),
        );

        assert!(subject.fetch_content_for_person("Фёдор Достоевский", &en_nl()).await.bios.is_empty());
        server.verify();
    }

    #[tokio::test]
    async fn wikidata_error_returns_empty() {
        let (subject, server) = subject().await;
        server.expect([is(format!("{ENTITY}Q1.json"))], server_error());

        let content = subject.fetch_content(Some("Q1"), &en_nl()).await;

        assert!(content.bios.is_empty());
        assert_eq!(content.thumbnail, None);
    }

    // ===== what the requests look like =====

    /// The search is asked in the first language, for three candidates, with the name encoded.
    #[tokio::test]
    async fn the_search_request_carries_its_parameters_in_a_fixed_order() {
        let (subject, server) = subject().await;
        server.expect(
            [is(format!(
                "{API}?action=wbsearchentities&format=json&type=item&limit=3&language=nl&uselang=nl&search=Tolkien%20%26%20zoon"
            ))],
            // The answer of the fake Wikidata of the black-box suite.
            json(r#"{"search": []}"#),
        );

        assert_eq!(subject.search_entity_ids("Tolkien & zoon", "nl").await, Vec::<String>::new());
        server.verify();
    }

    /// A page title is one path segment, whatever it holds.
    #[tokio::test]
    async fn a_page_title_with_a_slash_stays_one_path_segment() {
        let (subject, server) = subject().await;
        server.expect(
            [is(format!("{ENTITY}Q2.json"))],
            json(r#"{"entities":{"Q2":{"sitelinks":{"enwiki":{"title":"AC/DC"}}}}}"#),
        );
        server.expect([is(format!("{EN_SUMMARY}AC%2FDC"))], json(r#"{"extract":"   "}"#));

        let content = subject.fetch_content(Some("Q2"), &tags(&["en"])).await;

        // An extract of nothing but white space is no biography.
        assert_eq!(content, Content::default());
        server.verify();
    }

    #[tokio::test]
    async fn an_answer_that_is_not_an_object_or_has_fields_of_another_type_is_nothing() {
        let (subject, server) = subject().await;
        server.expect([starts_with(API)], json(r#"{"search":[{"id":7},"Q1",{"id":"Q3"}]}"#));
        assert_eq!(subject.search_entity_ids("x", "en").await, vec!["Q3"]);

        server.expect([starts_with(API)], json(r#"[1,2]"#));
        assert!(subject.search_entity_ids("x", "en").await.is_empty());

        server.expect([is(format!("{ENTITY}Q4.json"))], empty());
        assert_eq!(subject.fetch_wikidata_entity("Q4").await, Value::Null);
        server.verify();
    }

    /// The tests of the providers lean on this: a request that was not expected, or looks
    /// different, or comes too early, does not go unnoticed.
    #[tokio::test]
    async fn the_scripted_server_notices_what_was_not_expected() {
        let (subject, server) = subject().await;
        server.expect([is(format!("{ENTITY}Q1.json"))], json("{}"));
        server.expect([starts_with(API)], json("{}"));

        subject.fetch_wikidata_entity("Q2").await;
        assert_eq!(server.take_problems().len(), 1);
        assert_eq!(server.unasked(), 1);
        subject.search_entity_ids("x", "en").await;
        assert!(server.take_problems().is_empty());
        subject.fetch_wikidata_entity("Q1").await;
        assert_eq!(server.take_problems(), vec![format!("no further request expected, got {ENTITY}Q1.json")]);
    }

    #[test]
    fn an_entity_is_only_looked_up_under_another_id_when_it_is_the_only_one() {
        let two = json!({"entities": {"Q1": {"labels": 1}, "Q2": {"labels": 2}}});
        assert_eq!(entity_field(&two, "Q2", "labels"), Some(&json!(2)));
        assert_eq!(entity_field(&two, "Q3", "labels"), None);
        assert_eq!(entity_field(&json!({"entities": {}}), "Q1", "labels"), None);
        assert_eq!(entity_field(&Value::Null, "Q1", "labels"), None);
        assert_eq!(entity_field(&json!({"entities": {"Q9": "text"}}), "Q1", "labels"), None);
    }
}
