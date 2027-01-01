//! Where the description of a comic series comes from.

use std::sync::Arc;

use async_trait::async_trait;

use crate::wikipedia::{SeriesContent, Wikipedia};

/// A source of metadata about a comic series, asked by the name of the series. Wikipedia by
/// way of Wikidata is the only one today; ComicVine, Metron or MangaDex fit behind the same
/// question.
#[async_trait]
pub trait ComicSeriesMetadataProvider: Send + Sync {
    /// A description per language and a thumbnail, and whether the source calls the series
    /// manga; an empty [`SeriesContent`] when nothing matched.
    async fn fetch_series_content(&self, series_name: &str, language_tags: &[String]) -> SeriesContent;
}

pub struct WikipediaComicSeriesProvider {
    wikipedia: Arc<Wikipedia>,
}

impl WikipediaComicSeriesProvider {
    pub fn new(wikipedia: Arc<Wikipedia>) -> Self {
        Self { wikipedia }
    }
}

#[async_trait]
impl ComicSeriesMetadataProvider for WikipediaComicSeriesProvider {
    async fn fetch_series_content(&self, series_name: &str, language_tags: &[String]) -> SeriesContent {
        self.wikipedia.fetch_content_for_series(series_name, language_tags).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wikipedia::testing::*;

    #[tokio::test]
    async fn asks_wikipedia_for_the_series() {
        let server = Script::start().await;
        let provider: Box<dyn ComicSeriesMetadataProvider> =
            Box::new(WikipediaComicSeriesProvider::new(Arc::new(Wikipedia::new(&wikipedia_config(&server.uri())))));
        server.expect(
            [is(format!("{API}?action=wbsearchentities&format=json&type=item&limit=3&language=nl&uselang=nl&search=Blame%21"))],
            json(r#"{"search":[{"id":"Q11"}]}"#),
        );
        server.expect(
            [is(format!("{ENTITY}Q11.json"))],
            json(
                r#"{"entities":{"Q11":{
                  "claims":{"P31":[{"mainsnak":{"datavalue":{"value":{"id":"Q8274"}}}}]},
                  "labels":{"mul":{"value":"Blame!"}},
                  "sitelinks":{"enwiki":{"title":"Blame!"}}}}}"#,
            ),
        );
        server.expect([is(format!("{EN_SUMMARY}Blame%21"))], json(r#"{"extract":"A manga."}"#));

        let found = provider.fetch_series_content("Blame!", &tags(&["nl", "en"])).await;

        assert_eq!(found.content.bios, vec![("en".to_string(), "A manga.".to_string())]);
        assert!(found.manga);
        server.verify();
    }

    /// What the fake Wikidata of the black-box suite answers: nothing found.
    #[tokio::test]
    async fn a_series_wikidata_does_not_know_is_empty() {
        let server = Script::start().await;
        let provider = WikipediaComicSeriesProvider::new(Arc::new(Wikipedia::new(&wikipedia_config(&server.uri()))));
        server.expect([starts_with(API)], json(r#"{"search": []}"#));

        assert_eq!(provider.fetch_series_content("Nothing", &tags(&["en"])).await, SeriesContent::default());
        server.verify();
    }
}
