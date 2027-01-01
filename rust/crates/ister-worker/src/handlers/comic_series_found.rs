//! Gives a comic series a description per configured language and a cover image from
//! Wikipedia, and marks a manga as read from right to left.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ister_core::HandlerError;
use ister_core::activity;
use ister_core::messaging::Handler;
use ister_db::rows::Series;
use ister_wire::EventType;
use ister_wire::enums::ImageType;
use ister_wire::messages::ComicSeriesFoundData;
use uuid::Uuid;

use crate::deps::WorkerDeps;
use crate::events::ImageOwner;
use crate::images::NewImage;
use crate::language;
use crate::outbox::Events;
use crate::store::{self, NewMetadata};
use crate::wikipedia::SeriesContent;

const OWNER: &str = "series_entity_id";
/// The language a cover is filed under.
const IMAGE_LANGUAGE: &str = "eng";
const RIGHT_TO_LEFT: &str = "RTL";

/// A series that lacks a description or an image, as it was read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct State {
    pub series: Series,
    pub has_metadata: bool,
    pub has_image: bool,
}

pub struct ComicSeriesFoundHandler {
    deps: Arc<WorkerDeps>,
}

impl ComicSeriesFoundHandler {
    pub fn new(deps: Arc<WorkerDeps>) -> Self {
        Self { deps }
    }

    /// Does the work up to and including its commit; what it returns is published afterwards.
    pub async fn run(&self, message: &ComicSeriesFoundData) -> Result<Events, HandlerError> {
        let Some(series_id) = message.series_id else {
            return Err(HandlerError::permanent("COMIC_SERIES_FOUND without a series id"));
        };
        let Some(state) = self.load(series_id).await? else { return Ok(Events::new()) };
        // Nothing is written and no connection is kept while the provider is asked.
        let content =
            self.deps.comic_series.fetch_series_content(&state.series.name, &self.deps.config.languages).await;
        self.apply(&state, &content).await
    }

    /// Reads the series; `None` when it is gone or has a description and an image already.
    pub(crate) async fn load(&self, series_id: Uuid) -> Result<Option<State>, HandlerError> {
        let mut conn = self.deps.pool.acquire().await?;
        let Some(series) = store::find::<Series>(&mut conn, Series::TABLE, Series::COLUMNS, series_id).await? else {
            return Ok(None);
        };
        activity::subject(series.name.clone());
        let has_metadata = !store::metadata_of(&mut conn, OWNER, series.id).await?.is_empty();
        let has_image = !store::images_of(&mut conn, OWNER, series.id).await?.is_empty();
        if has_metadata && has_image {
            return Ok(None);
        }
        Ok(Some(State { series, has_metadata, has_image }))
    }

    /// Fetches the image and writes what was found, in one transaction.
    pub(crate) async fn apply(&self, state: &State, content: &SeriesContent) -> Result<Events, HandlerError> {
        let series = &state.series;
        let mut events = Events::new();
        if !state.has_image
            && let Some(thumbnail) = &content.content.thumbnail
        {
            let source_uri = format!("wikipedia://{thumbnail}");
            let image = NewImage {
                url: thumbnail,
                image_type: ImageType::Cover,
                language: Some(IMAGE_LANGUAGE),
                source_uri: Some(&source_uri),
                owner: ImageOwner::Series(series.id),
                timeout: None,
            };
            let what = format!("Wikipedia image for comic series={}", series.name);
            self.deps.images.download_if_possible(&mut events, &image, &what).await?;
        }

        let bios: &[(String, String)] = if state.has_metadata { &[] } else { &content.content.bios };
        // What the user chose as reading direction stands.
        let becomes_manga = content.manga && series.default_reading_direction.is_none();
        if bios.is_empty() && !becomes_manga {
            return Ok(events);
        }
        let mut tx = self.deps.pool.begin().await?;
        for (tag, bio) in bios {
            store::insert_metadata(
                &mut tx,
                &NewMetadata {
                    series_entity_id: Some(series.id),
                    language: language::iso3(tag),
                    title: Some(series.name.clone()),
                    description: Some(bio.clone()),
                    source_uri: Some(format!("wikipedia://{}", series.name)),
                    ..Default::default()
                },
            )
            .await?;
        }
        if becomes_manga {
            sqlx::query("update series_entity set default_reading_direction = $2, date_updated = $3 where id = $1")
                .bind(series.id)
                .bind(RIGHT_TO_LEFT)
                .bind(Utc::now())
                .execute(&mut *tx)
                .await?;
            tracing::info!("Comic series {} is manga: default reading direction RTL", series.name);
        }
        tx.commit().await?;
        Ok(events)
    }
}

#[async_trait]
impl Handler for ComicSeriesFoundHandler {
    type Message = ComicSeriesFoundData;

    fn handles(&self) -> EventType {
        EventType::ComicSeriesFound
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let events = self.run(&message).await?;
        events.publish(&self.deps.sender).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{V, World};
    use crate::wikipedia::Content;
    use ister_db::rows::Metadata;
    use ister_wire::messages::ImageFoundData;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const NAME: &str = "Attack on Titan";

    fn message(series_id: Uuid) -> ComicSeriesFoundData {
        ComicSeriesFoundData {
            event_type: Some(EventType::ComicSeriesFound),
            series_id: Some(series_id),
            ..Default::default()
        }
    }

    fn json(body: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_raw(body.as_bytes().to_vec(), "application/json")
    }

    fn content(bios: &[(&str, &str)], thumbnail: Option<&str>, manga: bool) -> SeriesContent {
        SeriesContent {
            content: Content {
                bios: bios.iter().map(|(tag, bio)| (tag.to_string(), bio.to_string())).collect(),
                thumbnail: thumbnail.map(str::to_string),
            },
            manga,
        }
    }

    /// One server stands in for Wikidata, Wikipedia and the host of the thumbnail.
    struct Scene {
        world: World,
        server: MockServer,
        handler: ComicSeriesFoundHandler,
        series_id: Uuid,
    }

    impl Scene {
        async fn create() -> Option<Self> {
            let server = MockServer::start().await;
            let at = |path: &str| format!("{}{path}", server.uri());
            let world = World::with(&[
                ("app.ister.worker.wikidata.api-base", at("/wd/api.php").as_str()),
                ("app.ister.worker.wikidata.entity-base", at("/wd/entity/").as_str()),
                ("app.ister.worker.wikipedia.summary-template", at("/wiki/{lang}/{title}").as_str()),
            ])
            .await?;
            let library = world.library("COMIC").await;
            let series_id = world.series(library, None, NAME).await;
            let handler = ComicSeriesFoundHandler::new(world.deps.clone());
            Some(Self { world, server, handler, series_id })
        }

        async fn thumbnail(&self) -> String {
            Mock::given(method("GET"))
                .and(path("/aot.jpg"))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(b"jpeg".to_vec()))
                .mount(&self.server)
                .await;
            format!("{}/aot.jpg", self.server.uri())
        }

        async fn series(&self) -> Series {
            self.world.row(Series::TABLE, Series::COLUMNS, self.series_id).await
        }

        async fn metadata(&self) -> Vec<Metadata> {
            let mut conn = self.world.conn().await;
            store::metadata_of(&mut conn, OWNER, self.series_id).await.unwrap()
        }

        async fn existing_metadata(&self) {
            let mut conn = self.world.conn().await;
            let row = NewMetadata { series_entity_id: Some(self.series_id), ..Default::default() };
            store::insert_metadata(&mut conn, &row).await.unwrap();
        }

        async fn state(&self) -> State {
            self.handler.load(self.series_id).await.unwrap().unwrap()
        }

        async fn requests(&self) -> usize {
            self.server.received_requests().await.unwrap_or_default().len()
        }
    }

    #[tokio::test]
    async fn handles_comic_series_found() {
        let Some(scene) = Scene::create().await else { return };
        assert_eq!(scene.handler.handles(), EventType::ComicSeriesFound);
        assert!(scene.handler.run(&message(Uuid::new_v4())).await.unwrap().is_empty());
        assert!(matches!(scene.handler.run(&ComicSeriesFoundData::default()).await, Err(HandlerError::Permanent(_))));
        assert_eq!(scene.requests().await, 0);
        scene.world.close().await;
    }

    /// Wikidata knows the series as a manga with an English article: description, thumbnail
    /// and reading direction all come from one run.
    #[tokio::test]
    async fn a_series_is_enriched_from_wikidata_and_wikipedia() {
        let Some(scene) = Scene::create().await else { return };
        let thumbnail = scene.thumbnail().await;
        Mock::given(method("GET"))
            .and(path("/wd/api.php"))
            .and(query_param("search", NAME))
            .respond_with(json(r#"{"search":[{"id":"Q586025"}]}"#))
            .mount(&scene.server)
            .await;
        Mock::given(method("GET"))
            .and(path("/wd/entity/Q586025.json"))
            .respond_with(json(
                r#"{"entities":{"Q586025":{
                    "labels":{"en":{"value":"Attack on Titan"}},
                    "claims":{"P31":[{"mainsnak":{"datavalue":{"value":{"id":"Q21198342"}}}}]},
                    "sitelinks":{"enwiki":{"title":"Attack on Titan"}}}}}"#,
            ))
            .mount(&scene.server)
            .await;
        Mock::given(method("GET"))
            .and(path("/wiki/en/Attack%20on%20Titan"))
            .respond_with(json(&format!(r#"{{"extract":"A manga series.","thumbnail":{{"source":"{thumbnail}"}}}}"#)))
            .mount(&scene.server)
            .await;

        let events = scene.handler.run(&message(scene.series_id)).await.unwrap();

        let metadata = scene.metadata().await;
        assert_eq!(metadata.len(), 1, "{metadata:?}");
        assert_eq!(metadata[0].language.as_deref(), Some("eng"));
        assert_eq!(metadata[0].description.as_deref(), Some("A manga series."));
        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].1.series_entity_id, Some(scene.series_id));
        assert_eq!(scene.series().await.default_reading_direction.as_deref(), Some("RTL"));
        scene.world.close().await;
    }

    #[tokio::test]
    async fn a_row_per_language_and_the_thumbnail_are_saved() {
        let Some(scene) = Scene::create().await else { return };
        let thumbnail = scene.thumbnail().await;
        let state = scene.state().await;
        let found = content(&[("en", "A manga series."), ("nl", "Een mangareeks.")], Some(&thumbnail), false);

        let events = scene.handler.apply(&state, &found).await.unwrap();

        let metadata = scene.metadata().await;
        assert_eq!(metadata.len(), 2);
        let languages: Vec<_> = metadata.iter().map(|row| row.language.as_deref()).collect();
        assert_eq!(languages, vec![Some("eng"), Some("nld")]);
        assert_eq!(metadata[0].description.as_deref(), Some("A manga series."));
        assert_eq!(metadata[1].description.as_deref(), Some("Een mangareeks."));
        for row in &metadata {
            assert_eq!(row.title.as_deref(), Some(NAME));
            assert_eq!(row.source_uri.as_deref(), Some("wikipedia://Attack on Titan"));
            assert_eq!(row.series_entity_id, Some(scene.series_id));
        }
        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].1.image_type, Some(ImageType::Cover));
        assert_eq!(images[0].1.language.as_deref(), Some("eng"));
        assert_eq!(images[0].1.source_uri, Some(format!("wikipedia://{thumbnail}")));
        assert_eq!(images[0].1.series_entity_id, Some(scene.series_id));
        assert_eq!(events.messages().len(), 1);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn nobody_is_asked_when_metadata_and_image_exist() {
        let Some(scene) = Scene::create().await else { return };
        scene.existing_metadata().await;
        scene.world.image(OWNER, scene.series_id, "COVER", false).await;

        let events = scene.handler.run(&message(scene.series_id)).await.unwrap();

        assert!(events.is_empty());
        assert_eq!(scene.requests().await, 0);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn the_thumbnail_is_not_fetched_when_the_series_has_an_image() {
        let Some(scene) = Scene::create().await else { return };
        scene.world.image(OWNER, scene.series_id, "COVER", false).await;
        let thumbnail = scene.thumbnail().await;
        let state = scene.state().await;

        let events =
            scene.handler.apply(&state, &content(&[("en", "A manga series.")], Some(&thumbnail), false)).await.unwrap();

        assert_eq!(scene.metadata().await.len(), 1);
        assert!(events.is_empty());
        assert_eq!(scene.requests().await, 0);
        scene.world.close().await;
    }

    /// A series with a description only lacks its image: the description is not written again.
    #[tokio::test]
    async fn the_description_is_not_written_again_when_the_series_has_one() {
        let Some(scene) = Scene::create().await else { return };
        scene.existing_metadata().await;
        let thumbnail = format!("{}/gone.jpg", scene.server.uri());
        let state = scene.state().await;

        let events =
            scene.handler.apply(&state, &content(&[("en", "A manga series.")], Some(&thumbnail), false)).await.unwrap();

        // The image could not be had, which is no failure.
        assert!(events.is_empty());
        let metadata = scene.metadata().await;
        assert_eq!(metadata.len(), 1);
        assert_eq!(metadata[0].description, None);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn nothing_is_saved_when_wikipedia_does_not_know_the_series() {
        let Some(scene) = Scene::create().await else { return };

        let events = scene.handler.run(&message(scene.series_id)).await.unwrap();

        assert!(events.is_empty());
        assert!(scene.metadata().await.is_empty());
        assert!(scene.requests().await > 0);
        assert_eq!(scene.series().await.default_reading_direction, None);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn a_manga_is_read_from_right_to_left() {
        let Some(scene) = Scene::create().await else { return };
        let state = scene.state().await;

        let _ = scene.handler.apply(&state, &content(&[("en", "A manga series.")], None, true)).await.unwrap();

        assert_eq!(scene.series().await.default_reading_direction.as_deref(), Some("RTL"));
        scene.world.close().await;
    }

    #[tokio::test]
    async fn an_existing_reading_direction_is_not_overwritten() {
        let Some(scene) = Scene::create().await else { return };
        scene.world.update("series_entity", scene.series_id, &[("default_reading_direction", V::from("LTR"))]).await;
        let state = scene.state().await;

        let _ = scene.handler.apply(&state, &content(&[], None, true)).await.unwrap();

        assert_eq!(scene.series().await, state.series);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn a_series_that_is_no_manga_keeps_its_reading_direction_empty() {
        let Some(scene) = Scene::create().await else { return };
        let state = scene.state().await;

        let _ = scene.handler.apply(&state, &content(&[("en", "A comic series.")], None, false)).await.unwrap();

        assert_eq!(scene.series().await.default_reading_direction, None);
        scene.world.close().await;
    }
}
