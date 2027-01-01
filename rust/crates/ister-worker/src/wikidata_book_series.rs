//! The place of a book in a series and the year it first appeared, from Wikidata.
//!
//! The item of the book is found by its title and must be part of a series (P179) whose label
//! is the name of the book's series; a search by title also finds the film and the game. Then
//! the "series ordinal" (P1545) of that statement and the earliest publication date (P577: the
//! original edition, not the local reprint) are read. Wikidata knows few translated titles, so
//! finding nothing is normal; what the epub says about its series keeps precedence.
//!
//! [`WikidataBookSeries::discover_series`] works the other way round: for a book of which the
//! series is not known, it reads which of the author's EXISTING series the item belongs to.
//! That finds titles no prefix rule can split ("Harry Potter en de steen der wijzen" has no
//! separator) and books that only exist as an audiobook, without the metadata of an epub.
//!
//! Both ways the label of an author (P50) must match too, so that the film or the game (same
//! title, another creator) never matches. The label of the series cannot tell them apart: a
//! film series ("Harry Potter", Q216930) may carry the very label of the book series (Q8337);
//! without the author the film wins and its premiere replaces the year the book appeared.

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;

use crate::musicbrainz::{is_blank, normalize_title, strip};
use crate::wikipedia::{self, Wikipedia};

const AUTHOR: &str = "P50";
const PART_OF_SERIES: &str = "P179";
const SERIES_ORDINAL: &str = "P1545";
const PUBLICATION_DATE: &str = "P577";

/// A decimal number, as a place in a series is written; fractions ("1.5") are places too.
static DECIMAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[+-]?([0-9]+\.?[0-9]*|\.[0-9]+)([eE][+-]?[0-9]+)?$").expect("the pattern is a constant of this file and compiles")
});

/// What is asked of Wikidata here; the labels are judged by it as well, so that one rule
/// decides everywhere what "the same name" is.
#[async_trait]
pub trait WikidataLookup: Send + Sync {
    /// The ids of the items found for a name, best match first.
    async fn search_entity_ids(&self, name: &str, language_tag: &str) -> Vec<String>;
    /// The document of an entity; `Null` when it could not be had.
    async fn fetch_wikidata_entity(&self, wikidata_id: &str) -> Value;
    /// Whether a label of the entity in one of the languages is the (normalised) wanted name.
    fn label_matches(&self, entity: &Value, wikidata_id: &str, wanted_name: &str, language_tags: &[String]) -> bool;
    /// A field of the entity that was asked for.
    fn entity_field<'a>(&self, entity: &'a Value, wikidata_id: &str, field: &str) -> Option<&'a Value>;
}

#[async_trait]
impl WikidataLookup for Wikipedia {
    async fn search_entity_ids(&self, name: &str, language_tag: &str) -> Vec<String> {
        Wikipedia::search_entity_ids(self, name, language_tag).await
    }

    async fn fetch_wikidata_entity(&self, wikidata_id: &str) -> Value {
        Wikipedia::fetch_wikidata_entity(self, wikidata_id).await
    }

    fn label_matches(&self, entity: &Value, wikidata_id: &str, wanted_name: &str, language_tags: &[String]) -> bool {
        wikipedia::label_matches(entity, wikidata_id, wanted_name, language_tags)
    }

    fn entity_field<'a>(&self, entity: &'a Value, wikidata_id: &str, field: &str) -> Option<&'a Value> {
        wikipedia::entity_field(entity, wikidata_id, field)
    }
}

/// The index and the year may each be unknown: a book can be known to belong to a series
/// without a place in it or a date.
#[derive(Debug, Clone, PartialEq)]
pub struct BookSeriesInfo {
    pub wikidata_id: String,
    pub series_index: Option<f64>,
    pub first_publication_year: Option<i32>,
}

/// `series_name` is the candidate name that matched, exactly as it was given: the series is
/// looked up again by it. The index and the year may each be unknown.
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredSeries {
    pub wikidata_id: String,
    pub series_name: String,
    pub series_index: Option<f64>,
    pub first_publication_year: Option<i32>,
}

pub struct WikidataBookSeries<W: WikidataLookup = Wikipedia> {
    wikidata: Arc<W>,
}

impl<W: WikidataLookup> WikidataBookSeries<W> {
    pub fn new(wikidata: Arc<W>) -> Self {
        Self { wikidata }
    }

    pub async fn find_book_in_series(
        &self,
        book_title: &str,
        author_name: &str,
        series_name: &str,
        language_tags: &[String],
    ) -> Option<BookSeriesInfo> {
        if is_blank(series_name) {
            return None;
        }
        let found = self.discover_series(book_title, author_name, &[series_name.to_string()], language_tags).await?;
        Some(BookSeriesInfo {
            wikidata_id: found.wikidata_id,
            series_index: found.series_index,
            first_publication_year: found.first_publication_year,
        })
    }

    /// Which of the author's known series a book belongs to, by its item on Wikidata. An item
    /// is taken only when a label is the title, a label of one of its series (P179) is one of
    /// `candidate_series_names`, AND a label of one of its authors (P50) is `author_name`; an
    /// item that names no author is turned down, never guessed at.
    pub async fn discover_series(
        &self,
        book_title: &str,
        author_name: &str,
        candidate_series_names: &[String],
        language_tags: &[String],
    ) -> Option<DiscoveredSeries> {
        if is_blank(book_title) || is_blank(author_name) || candidate_series_names.is_empty() || language_tags.is_empty() {
            return None;
        }
        let wanted_title = normalize_title(book_title);
        for tag in language_tags {
            for candidate_id in self.wikidata.search_entity_ids(book_title, tag).await {
                let entity = self.wikidata.fetch_wikidata_entity(&candidate_id).await;
                if !self.wikidata.label_matches(&entity, &candidate_id, &wanted_title, language_tags) {
                    continue;
                }
                let Some(claims) = self.wikidata.entity_field(&entity, &candidate_id, "claims").filter(|c| c.is_object())
                else {
                    continue;
                };
                // The series first: most wrong candidates (the film, the game) fail there,
                // before the entity of an author has to be fetched.
                let Some(found) =
                    self.series_from_claims(claims, &candidate_id, candidate_series_names, language_tags).await
                else {
                    continue;
                };
                if self.author_matches(claims, author_name, language_tags).await {
                    return Some(found);
                }
            }
        }
        tracing::debug!(book_title, author_name, "no Wikidata series discovered");
        None
    }

    /// The first part-of-series statement whose series carries one of the candidate names.
    async fn series_from_claims(
        &self,
        claims: &Value,
        entity_id: &str,
        candidate_series_names: &[String],
        language_tags: &[String],
    ) -> Option<DiscoveredSeries> {
        for statement in claims.get(PART_OF_SERIES)?.as_array()? {
            let Some(series_id) = mainsnak_item_id(statement) else { continue };
            let series_entity = self.wikidata.fetch_wikidata_entity(series_id).await;
            let matching = candidate_series_names.iter().find(|candidate| {
                self.wikidata.label_matches(&series_entity, series_id, &normalize_title(candidate), language_tags)
            });
            if let Some(series_name) = matching {
                return Some(DiscoveredSeries {
                    wikidata_id: entity_id.to_string(),
                    series_name: series_name.clone(),
                    series_index: ordinal_of(statement),
                    first_publication_year: earliest_publication_year(claims),
                });
            }
        }
        None
    }

    /// Whether one of the item's author statements leads to a label that is the name.
    async fn author_matches(&self, claims: &Value, author_name: &str, language_tags: &[String]) -> bool {
        let Some(author_claims) = claims.get(AUTHOR).and_then(Value::as_array) else { return false };
        let wanted_author = normalize_title(author_name);
        for statement in author_claims {
            let Some(author_id) = mainsnak_item_id(statement) else { continue };
            let author_entity = self.wikidata.fetch_wikidata_entity(author_id).await;
            if self.wikidata.label_matches(&author_entity, author_id, &wanted_author, language_tags) {
                return true;
            }
        }
        false
    }
}

fn mainsnak_item_id(statement: &Value) -> Option<&str> {
    statement.as_object()?.get("mainsnak")?.get("datavalue")?.get("value")?.as_object()?.get("id")?.as_str()
}

/// The series ordinal that qualifies a part-of-series statement: the first that is a number.
fn ordinal_of(statement: &Value) -> Option<f64> {
    let ordinals = statement.as_object()?.get("qualifiers")?.get(SERIES_ORDINAL)?.as_array()?;
    ordinals.iter().filter_map(|snak| snak.get("datavalue")?.get("value")?.as_str()).find_map(|text| {
        let number = strip(text);
        let parsed = if DECIMAL.is_match(number) { number.parse().ok() } else { None };
        if parsed.is_none() {
            tracing::debug!(ordinal = text, "unparseable series ordinal");
        }
        parsed
    })
}

/// The earliest year of publication: of several dates, the first edition is the original one.
fn earliest_publication_year(claims: &Value) -> Option<i32> {
    claims.get(PUBLICATION_DATE)?.as_array()?.iter().filter_map(year_of).filter(|year| *year > 0).min()
}

/// A time on Wikidata looks like "+2004-11-01T00:00:00Z"; only the year is trusted.
fn year_of(date_claim: &Value) -> Option<i32> {
    let text = date_claim.as_object()?.get("mainsnak")?.get("datavalue")?.get("value")?.get("time")?.as_str()?;
    let after_sign = text.char_indices().nth(1)?.0;
    let end = after_sign + text[after_sign..].find('-')?;
    text[after_sign..end].parse().ok()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;

    use super::*;
    use crate::wikipedia::testing::*;

    fn tags_en_nl() -> Vec<String> {
        tags(&["en", "nl"])
    }

    /// What `label_matches` answers.
    enum Labels {
        Always(bool),
        /// Only for exactly this entity, id and wanted name; everything else does not match.
        Only(Vec<(Value, &'static str, &'static str, bool)>),
    }

    /// A Wikidata that answers what it was told to and remembers what it was asked.
    struct Fake {
        /// `None` answers every search; otherwise only the one for this title and language.
        search: (Option<(&'static str, &'static str)>, Vec<&'static str>),
        entities: HashMap<&'static str, Value>,
        labels: Labels,
        fetched: Mutex<Vec<String>>,
        fields_read: AtomicUsize,
    }

    impl Fake {
        fn new(
            search: (Option<(&'static str, &'static str)>, Vec<&'static str>),
            entities: Vec<(&'static str, Value)>,
            labels: Labels,
        ) -> Arc<Self> {
            Arc::new(Self {
                search,
                entities: entities.into_iter().collect(),
                labels,
                fetched: Mutex::new(Vec::new()),
                fields_read: AtomicUsize::new(0),
            })
        }
    }

    #[async_trait]
    impl WikidataLookup for Fake {
        async fn search_entity_ids(&self, name: &str, language_tag: &str) -> Vec<String> {
            match self.search.0 {
                Some(only) if only != (name, language_tag) => Vec::new(),
                _ => self.search.1.iter().map(|id| id.to_string()).collect(),
            }
        }

        async fn fetch_wikidata_entity(&self, wikidata_id: &str) -> Value {
            self.fetched.lock().unwrap().push(wikidata_id.to_string());
            self.entities.get(wikidata_id).cloned().unwrap_or_else(|| panic!("{wikidata_id} was not to be fetched"))
        }

        fn label_matches(&self, entity: &Value, wikidata_id: &str, wanted_name: &str, language_tags: &[String]) -> bool {
            assert_eq!(language_tags, tags_en_nl());
            match &self.labels {
                Labels::Always(answer) => *answer,
                Labels::Only(known) => known
                    .iter()
                    .find(|(known_entity, id, wanted, _)| known_entity == entity && *id == wikidata_id && *wanted == wanted_name)
                    .is_some_and(|(_, _, _, answer)| *answer),
            }
        }

        /// Only under the id that was asked for.
        fn entity_field<'a>(&self, entity: &'a Value, wikidata_id: &str, field: &str) -> Option<&'a Value> {
            self.fields_read.fetch_add(1, Ordering::Relaxed);
            entity.get("entities")?.get(wikidata_id)?.as_object()?.get(field)
        }
    }

    /// A Wikidata entity document as Special:EntityData returns it.
    fn entity(id: &str, labels: Value, claims: Value) -> Value {
        json!({"entities": {id: {"labels": labels, "claims": claims}}})
    }

    fn label(language: &str, value: &str) -> Value {
        json!({language: {"language": language, "value": value}})
    }

    fn mainsnak(item_id: &str) -> Value {
        json!({"datavalue": {"value": {"id": item_id}}})
    }

    fn part_of_series_claim(series_id: &str, ordinal: Option<&str>) -> Value {
        let statement = match ordinal {
            None => json!({"mainsnak": mainsnak(series_id)}),
            Some(ordinal) => json!({
                "mainsnak": mainsnak(series_id),
                "qualifiers": {"P1545": [{"datavalue": {"value": ordinal}}]},
            }),
        };
        json!({"P179": [statement]})
    }

    fn publication_dates(times: &[&str]) -> Value {
        let dates: Vec<Value> =
            times.iter().map(|time| json!({"mainsnak": {"datavalue": {"value": {"time": time}}}})).collect();
        json!({"P577": dates})
    }

    fn author_claim(author_id: &str) -> Value {
        json!({"P50": [{"mainsnak": mainsnak(author_id)}]})
    }

    fn merged(parts: &[Value]) -> Value {
        let mut all = serde_json::Map::new();
        for part in parts {
            all.extend(part.as_object().unwrap().clone());
        }
        Value::Object(all)
    }

    fn book_claims(series_id: &str, ordinal: Option<&str>, author_id: Option<&str>) -> Value {
        let mut parts = vec![part_of_series_claim(series_id, ordinal)];
        if let Some(author_id) = author_id {
            parts.push(author_claim(author_id));
        }
        parts.push(publication_dates(&["+2003-06-21T00:00:00Z"]));
        merged(&parts)
    }

    fn names(names: &[&str]) -> Vec<String> {
        tags(names)
    }

    #[tokio::test]
    async fn finds_ordinal_and_earliest_publication_year() {
        let claims = merged(&[
            part_of_series_claim("Q2195491", Some("7")),
            author_claim("Q816577"),
            publication_dates(&["+2011-05-01T00:00:00Z", "+2007-11-01T00:00:00Z"]),
        ]);
        let book_entity = entity("Q3497559", label("en", "Erak's Ransom"), claims);
        let series_entity = entity("Q2195491", label("nl", "De Grijze Jager"), json!({}));
        let wikidata = Fake::new(
            (Some(("Losgeld voor Erak", "en")), vec!["Q3497559"]),
            vec![("Q3497559", book_entity), ("Q2195491", series_entity), ("Q816577", json!({}))],
            Labels::Always(true),
        );
        let subject = WikidataBookSeries::new(wikidata);

        let info = subject
            .find_book_in_series("Losgeld voor Erak", "John Flanagan", "De Grijze Jager", &tags_en_nl())
            .await
            .unwrap();

        assert_eq!(info.wikidata_id, "Q3497559");
        assert_eq!(info.series_index, Some(7.0));
        assert_eq!(info.first_publication_year, Some(2007));
    }

    /// The film adaptation's series may carry exactly the same label as the book series ("Harry
    /// Potter"), so the series match alone cannot reject the film: only the missing P50 does.
    #[tokio::test]
    async fn rejects_the_film_whose_film_series_carries_the_same_label() {
        let film_entity =
            entity("Q102438", label("nl", "Harry Potter en de steen der wijzen"), part_of_series_claim("Q216930", Some("1")));
        let film_series = entity("Q216930", label("nl", "Harry Potter"), json!({}));
        let wikidata = Fake::new(
            (None, vec!["Q102438"]),
            vec![("Q102438", film_entity), ("Q216930", film_series)],
            Labels::Always(true),
        );
        let subject = WikidataBookSeries::new(wikidata);

        assert_eq!(
            subject
                .find_book_in_series("Harry Potter en de steen der wijzen", "J.K. Rowling", "Harry Potter", &tags_en_nl())
                .await,
            None
        );
    }

    /// A same-titled item in another series (the film, the game) must not slip through.
    #[tokio::test]
    async fn rejects_candidate_whose_part_of_points_at_another_series() {
        let book_entity = entity("Q999", label("en", "Losgeld voor Erak"), part_of_series_claim("Q555", Some("3")));
        let other_series = entity("Q555", label("en", "Some Other Series"), json!({}));
        let wikidata = Fake::new(
            (None, vec!["Q999"]),
            vec![("Q999", book_entity.clone()), ("Q555", other_series.clone())],
            // The book label matches, the series label does not.
            Labels::Only(vec![
                (book_entity, "Q999", "losgeldvoorerak", true),
                (other_series, "Q555", "degrijzejager", false),
            ]),
        );
        let subject = WikidataBookSeries::new(wikidata);

        assert_eq!(
            subject.find_book_in_series("Losgeld voor Erak", "John Flanagan", "De Grijze Jager", &tags_en_nl()).await,
            None
        );
    }

    /// Membership without an ordinal still yields the year; series position stays unknown.
    #[tokio::test]
    async fn confirms_membership_without_an_ordinal() {
        let claims = merged(&[
            part_of_series_claim("Q2195491", None),
            author_claim("Q816577"),
            publication_dates(&["+2017-01-01T00:00:00Z"]),
        ]);
        let book_entity = entity("Q1", label("nl", "De jacht op het schaduwdier"), claims);
        let wikidata = Fake::new(
            (None, vec!["Q1"]),
            vec![("Q1", book_entity), ("Q2195491", json!({})), ("Q816577", json!({}))],
            Labels::Always(true),
        );
        let subject = WikidataBookSeries::new(wikidata);

        let info = subject
            .find_book_in_series("De jacht op het schaduwdier", "John Flanagan", "De Grijze Jager", &tags_en_nl())
            .await
            .unwrap();

        assert_eq!(info.series_index, None);
        assert_eq!(info.first_publication_year, Some(2017));
    }

    #[tokio::test]
    async fn skips_candidates_whose_label_does_not_match() {
        let wikidata = Fake::new((None, vec!["Q1"]), vec![("Q1", json!({}))], Labels::Always(false));
        let subject = WikidataBookSeries::new(wikidata.clone());

        assert_eq!(subject.find_book_in_series("Some Book", "The Author", "Some Series", &tags_en_nl()).await, None);
        assert_eq!(wikidata.fields_read.load(Ordering::Relaxed), 0);
    }

    /// A title, author or series that is not known is an empty one here.
    #[tokio::test]
    async fn returns_empty_on_blank_input() {
        let subject = WikidataBookSeries::new(Fake::new((None, vec![]), vec![], Labels::Always(true)));

        assert_eq!(subject.find_book_in_series("", "Author", "Series", &tags_en_nl()).await, None);
        assert_eq!(subject.find_book_in_series("Book", " ", "Series", &tags_en_nl()).await, None);
        assert_eq!(subject.find_book_in_series("Book", "Author", " ", &tags_en_nl()).await, None);
        assert_eq!(subject.find_book_in_series("Book", "Author", "Series", &[]).await, None);
    }

    // ===== discover_series =====

    #[tokio::test]
    async fn discovers_which_of_the_authors_series_the_book_belongs_to() {
        let book_entity = entity(
            "Q102225",
            label("nl", "Harry Potter en de Orde van de Feniks"),
            book_claims("Q8337", Some("5"), Some("Q34660")),
        );
        let series_entity = entity("Q8337", label("en", "Harry Potter"), json!({}));
        let author_entity = entity("Q34660", label("en", "J. K. Rowling"), json!({}));
        let wikidata = Fake::new(
            (Some(("Harry Potter en de Orde van de Feniks", "en")), vec!["Q102225"]),
            vec![("Q102225", book_entity.clone()), ("Q8337", series_entity.clone()), ("Q34660", author_entity.clone())],
            Labels::Only(vec![
                (book_entity, "Q102225", "harrypotterendeordevandefeniks", true),
                (series_entity.clone(), "Q8337", "degrijzejager", false),
                (series_entity, "Q8337", "harrypotter", true),
                (author_entity, "Q34660", "jkrowling", true),
            ]),
        );
        let subject = WikidataBookSeries::new(wikidata);

        let found = subject
            .discover_series(
                "Harry Potter en de Orde van de Feniks",
                "J.K. Rowling",
                &names(&["De Grijze Jager", "Harry Potter"]),
                &tags_en_nl(),
            )
            .await
            .unwrap();

        assert_eq!(found.wikidata_id, "Q102225");
        assert_eq!(found.series_name, "Harry Potter");
        assert_eq!(found.series_index, Some(5.0));
        assert_eq!(found.first_publication_year, Some(2003));
    }

    /// The series matches, but the item's P50 is another writer: the match is rejected.
    #[tokio::test]
    async fn discovery_rejects_an_item_whose_author_does_not_match() {
        let book_entity = entity("Q1", label("en", "Some Book"), book_claims("Q2", Some("1"), Some("Q3")));
        let series_entity = entity("Q2", label("en", "Some Series"), json!({}));
        let other_author = entity("Q3", label("en", "Somebody Else"), json!({}));
        let wikidata = Fake::new(
            (None, vec!["Q1"]),
            vec![("Q1", book_entity.clone()), ("Q2", series_entity.clone()), ("Q3", other_author)],
            // The author label does not match.
            Labels::Only(vec![(book_entity, "Q1", "somebook", true), (series_entity, "Q2", "someseries", true)]),
        );
        let subject = WikidataBookSeries::new(wikidata);

        assert_eq!(
            subject.discover_series("Some Book", "The Author", &names(&["Some Series"]), &tags_en_nl()).await,
            None
        );
    }

    /// An item without any P50 statement is never trusted: the film has no author either.
    #[tokio::test]
    async fn discovery_rejects_an_item_without_an_author_statement() {
        let book_entity = entity("Q1", label("en", "Some Book"), book_claims("Q2", Some("1"), None));
        let series_entity = entity("Q2", label("en", "Some Series"), json!({}));
        let wikidata = Fake::new(
            (None, vec!["Q1"]),
            vec![("Q1", book_entity.clone()), ("Q2", series_entity.clone())],
            Labels::Only(vec![(book_entity, "Q1", "somebook", true), (series_entity, "Q2", "someseries", true)]),
        );
        let subject = WikidataBookSeries::new(wikidata);

        assert_eq!(
            subject.discover_series("Some Book", "The Author", &names(&["Some Series"]), &tags_en_nl()).await,
            None
        );
    }

    /// Series check runs before the author check: no candidate series match, no author fetch.
    #[tokio::test]
    async fn discovery_rejects_when_the_series_is_not_among_the_candidates() {
        let book_entity = entity("Q1", label("en", "Some Book"), book_claims("Q2", Some("1"), Some("Q3")));
        let series_entity = entity("Q2", label("en", "Unrelated Series"), json!({}));
        let wikidata = Fake::new(
            (None, vec!["Q1"]),
            vec![("Q1", book_entity.clone()), ("Q2", series_entity)],
            // The series label matches no candidate.
            Labels::Only(vec![(book_entity, "Q1", "somebook", true)]),
        );
        let subject = WikidataBookSeries::new(wikidata.clone());

        assert_eq!(
            subject.discover_series("Some Book", "The Author", &names(&["Some Series"]), &tags_en_nl()).await,
            None
        );
        assert!(!wikidata.fetched.lock().unwrap().contains(&"Q3".to_string()));
    }

    #[tokio::test]
    async fn discovery_returns_empty_on_blank_input() {
        let subject = WikidataBookSeries::new(Fake::new((None, vec![]), vec![], Labels::Always(true)));

        assert_eq!(subject.discover_series("", "Author", &names(&["Series"]), &tags_en_nl()).await, None);
        assert_eq!(subject.discover_series("Book", " ", &names(&["Series"]), &tags_en_nl()).await, None);
        assert_eq!(subject.discover_series("Book", "Author", &[], &tags_en_nl()).await, None);
        assert_eq!(subject.discover_series("Book", "Author", &names(&["Series"]), &[]).await, None);
    }

    // ===== over HTTP, with the labels really judged =====

    /// The whole road against a Wikidata on a mock server: search per language, the book, its
    /// series, its author.
    #[tokio::test]
    async fn finds_a_book_through_the_real_wikidata_client() {
        let server = Script::start().await;
        let subject = WikidataBookSeries::new(Arc::new(Wikipedia::new(&wikipedia_config(&server.uri()))));
        // Nothing in English, as the fake Wikidata of the black-box suite answers.
        server.expect(
            [is(format!("{API}?action=wbsearchentities&format=json&type=item&limit=3&language=en&uselang=en&search=Losgeld%20voor%20Erak"))],
            json(r#"{"search": []}"#),
        );
        server.expect([starts_with(API), query_param("language", "nl")], json(r#"{"search":[{"id":"Q3497559"}]}"#));
        server.expect(
            [is(format!("{ENTITY}Q3497559.json"))],
            json(
                r#"{"entities":{"Q3497559":{
                  "labels":{"nl":{"value":"Losgeld voor Erak"}},
                  "claims":{
                    "P179":[{"mainsnak":{"datavalue":{"value":{"id":"Q2195491"}}},
                             "qualifiers":{"P1545":[{"datavalue":{"value":"zeven"}},{"datavalue":{"value":" 7 "}}]}}],
                    "P50":[{"mainsnak":{"datavalue":{"value":{"id":"Q816577"}}}}],
                    "P577":[{"mainsnak":{"datavalue":{"value":{"time":"+2011-05-01T00:00:00Z"}}}},
                            {"mainsnak":{"datavalue":{"value":{"time":"+2007-11-01T00:00:00Z"}}}}]}}}}"#,
            ),
        );
        server.expect(
            [is(format!("{ENTITY}Q2195491.json"))],
            json(r#"{"entities":{"Q2195491":{"labels":{"nl":{"value":"De Grijze Jager"}}}}}"#),
        );
        server.expect(
            [is(format!("{ENTITY}Q816577.json"))],
            json(r#"{"entities":{"Q816577":{"labels":{"mul":{"value":"John Flanagan"}}}}}"#),
        );

        let info =
            subject.find_book_in_series("Losgeld voor Erak", "John Flanagan", "De grijze jager", &tags_en_nl()).await;

        assert_eq!(
            info,
            Some(BookSeriesInfo {
                wikidata_id: "Q3497559".into(),
                series_index: Some(7.0),
                first_publication_year: Some(2007),
            })
        );
        server.verify();
    }

    #[test]
    fn reads_ordinals_and_years_only_when_they_are_numbers() {
        let ordinal = |text: &str| ordinal_of(&json!({"qualifiers": {"P1545": [{"datavalue": {"value": text}}]}}));
        assert_eq!(ordinal("1.5"), Some(1.5));
        assert_eq!(ordinal("+3"), Some(3.0));
        assert_eq!(ordinal(".5"), Some(0.5));
        assert_eq!(ordinal("2."), Some(2.0));
        assert_eq!(ordinal("III"), None);
        assert_eq!(ordinal("nan"), None);
        assert_eq!(ordinal("inf"), None);
        assert_eq!(ordinal_of(&json!({"qualifiers": {"P1545": [{"datavalue": {"value": 4}}]}})), None);

        let year = |time: Value| year_of(&json!({"mainsnak": {"datavalue": {"value": {"time": time}}}}));
        assert_eq!(year(json!("+2004-11-01T00:00:00Z")), Some(2004));
        assert_eq!(year(json!("+2004")), None);
        assert_eq!(year(json!("")), None);
        assert_eq!(year(json!(2004)), None);
        assert_eq!(
            earliest_publication_year(&publication_dates(&["+0000-00-00T00:00:00Z", "+1997-06-26T00:00:00Z"])),
            Some(1997)
        );
        assert_eq!(earliest_publication_year(&json!({})), None);
    }
}
