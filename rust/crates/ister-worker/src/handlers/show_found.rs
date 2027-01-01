//! A series the scan found: its texts per language, its artwork, its cast over all seasons
//! and the details TMDB has of it.

use std::sync::Arc;

use async_trait::async_trait;
use ister_core::messaging::Handler;
use ister_core::{HandlerError, activity};
use ister_db::rows::Show;
use ister_wire::EventType;
use ister_wire::messages::ShowFoundData;

use super::tmdb_store::{self, Item};
use crate::deps::WorkerDeps;
use crate::outbox::Events;
use crate::store;
use crate::tmdb::credits;

pub struct ShowFoundHandler {
    deps: Arc<WorkerDeps>,
}

impl ShowFoundHandler {
    pub fn new(deps: Arc<WorkerDeps>) -> Self {
        Self { deps }
    }

    /// Does the work up to and including its commit; what it returns is published afterwards.
    /// TMDB is asked and the images are fetched before the transaction opens.
    pub async fn run(&self, message: &ShowFoundData) -> Result<Events, HandlerError> {
        let deps = &*self.deps;
        let mut events = Events::new();
        if !deps.has_tmdb_key() {
            tracing::warn!("No TMDB API key configured, skipping metadata fetch");
            return Ok(events);
        }
        let show_id = message.show_id.ok_or_else(|| HandlerError::permanent("SHOW_FOUND without a show id"))?;
        let found: Option<Show> = {
            let mut conn = deps.pool.acquire().await?;
            store::find(&mut conn, Show::TABLE, Show::COLUMNS, show_id).await?
        };
        let original = found.ok_or_else(|| HandlerError::Other(anyhow::anyhow!("Show {show_id} does not exist")))?;
        activity::subject(original.name.clone());
        activity::context("show", &original.id.to_string(), &original.name);

        // One lookup per configured language; the first answer gives the details.
        let mut show = original.clone();
        let mut results = Vec::new();
        for language in &deps.config.languages {
            let Some(result) = deps.tmdb_metadata.show(&show.name, show.release_year, language).await? else {
                continue;
            };
            if results.is_empty() {
                tmdb_store::apply_show_details(&mut show, &result)?;
            }
            results.push(result);
        }
        let item = Item::Show(show.id);
        let mut cast = None;
        if let Some(first) = results.first() {
            // The cast and the extras are the same in every language.
            let credits = credits::for_show(&deps.tmdb, first.tmdb_id).await?;
            cast = Some(tmdb_store::resolve_cast(deps, &mut events, &credits).await?);
            tmdb_store::apply_show_extras(&mut show, &deps.tmdb_extras.for_show(first.tmdb_id).await);
        }
        for result in &results {
            tmdb_store::save_images(deps, &mut events, result, item).await?;
        }

        let mut tx = deps.pool.begin().await?;
        for result in &results {
            tmdb_store::save_metadata(&mut tx, &mut events, result, item).await?;
        }
        if show != original {
            tmdb_store::update_show(&mut tx, &show).await?;
        }
        if let Some(cast) = &cast {
            tmdb_store::replace_credits(&mut tx, item, cast).await?;
        }
        tx.commit().await?;
        Ok(events)
    }
}

#[async_trait]
impl Handler for ShowFoundHandler {
    type Message = ShowFoundData;

    fn handles(&self) -> EventType {
        EventType::ShowFound
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let events = self.run(&message).await?;
        events.publish(&self.deps.sender).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use ister_db::rows::{Credit, Metadata};
    use ister_wire::enums::{ImageType, SearchEntityType};
    use ister_wire::messages::{ImageFoundData, SearchIndexRequestedData};
    use serde_json::json;
    use uuid::Uuid;

    use super::super::tmdb_store::fixtures::{answer, answer_in, asked, asked_under, status, world_with_tmdb};
    use super::*;
    use crate::testing::World;

    fn found(show_id: Uuid) -> ShowFoundData {
        ShowFoundData { version: 0, event_type: Some(EventType::ShowFound), show_id: Some(show_id) }
    }

    async fn a_show(world: &World) -> Uuid {
        let library = world.library("SHOW").await;
        world.show(library, "Show", 2024).await
    }

    /// TMDB knows "Show" as series 42, in English and in Dutch.
    async fn tmdb_has_the_show(server: &wiremock::MockServer, details: serde_json::Value) {
        answer(server, "/3/search/tv", json!({"results": [{"id": 42, "name": "Show"}]})).await;
        for (language, name) in [("en", "Show"), ("nl", "Serie")] {
            let mut body = json!({"id": 42, "name": name, "first_air_date": "2024-03-01", "overview": "A great show"});
            for (key, value) in details.as_object().into_iter().flatten() {
                body[key] = value.clone();
            }
            answer_in(server, "/3/tv/42", language, body).await;
        }
    }

    async fn metadata(world: &World, show: Uuid) -> Vec<Metadata> {
        let sql = format!("select {} from metadata_entity where show_entity_id = $1 order by language", Metadata::COLUMNS);
        world.rows(&sql, Some(show)).await
    }

    async fn stored(world: &World, show: Uuid) -> Show {
        world.row(Show::TABLE, Show::COLUMNS, show).await
    }

    #[tokio::test]
    async fn handles_show_found() {
        let Some(world) = World::create().await else { return };
        assert_eq!(ShowFoundHandler::new(world.deps.clone()).handles(), EventType::ShowFound);
        world.close().await;
    }

    #[tokio::test]
    async fn without_an_api_key_nothing_is_asked_or_written() {
        let Some(world) = World::create().await else { return };
        let show = a_show(&world).await;

        let events = ShowFoundHandler::new(world.deps.clone()).run(&found(show)).await.unwrap();

        assert!(events.is_empty());
        assert!(metadata(&world, show).await.is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn every_language_gets_its_metadata_row_and_its_images() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let show = a_show(&world).await;
        tmdb_has_the_show(&server, json!({"poster_path": "/poster.jpg", "backdrop_path": "/backdrop.jpg"})).await;

        let events = ShowFoundHandler::new(world.deps.clone()).run(&found(show)).await.unwrap();

        let rows = metadata(&world, show).await;
        let texts: Vec<_> = rows.iter().map(|row| (row.language.as_deref(), row.title.as_deref())).collect();
        assert_eq!(texts, vec![(Some("eng"), Some("Show")), (Some("nld"), Some("Serie"))]);
        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 4);
        assert!(images.iter().all(|(_, image)| image.show_entity_id == Some(show) && image.movie_entity_id.is_none()));
        let covers = images.iter().filter(|(_, image)| image.image_type == Some(ImageType::Cover)).count();
        let backgrounds = images.iter().filter(|(_, image)| image.image_type == Some(ImageType::Background)).count();
        assert_eq!((covers, backgrounds), (2, 2));
        assert_eq!(asked(&server, "/img/backdrop.jpg").await, 2);
        assert_eq!(asked(&server, "/img/poster.jpg").await, 2);
        let indexed = events.sent::<SearchIndexRequestedData>();
        assert_eq!(indexed.len(), 2);
        assert!(indexed.iter().all(|(_, data)| data.entity_type == Some(SearchEntityType::Show)
            && data.entity_id == Some(show)));
        world.close().await;
    }

    #[tokio::test]
    async fn an_answer_without_images_saves_the_metadata_only() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let show = a_show(&world).await;
        tmdb_has_the_show(&server, json!({})).await;

        let events = ShowFoundHandler::new(world.deps.clone()).run(&found(show)).await.unwrap();

        assert_eq!(metadata(&world, show).await.len(), 2);
        assert!(events.sent::<ImageFoundData>().is_empty());
        assert_eq!(asked_under(&server, "/img/").await, 0);
        world.close().await;
    }

    #[tokio::test]
    async fn the_details_the_credits_and_the_extras_are_taken_once() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let show = a_show(&world).await;
        tmdb_has_the_show(
            &server,
            json!({"vote_average": 8.4, "vote_count": 24000, "status": "Ended", "homepage": "https://example.com",
                   "networks": [{"name": "HBO"}], "production_companies": [{"name": "Revolution Sun Studios"}],
                   "origin_country": ["US", "GB"]}),
        )
        .await;
        answer(
            &server,
            "/3/tv/42/aggregate_credits",
            json!({"cast": [{"id": 5, "name": "Actor", "order": 2,
                             "roles": [{"character": "Role A", "credit_id": "r1"},
                                       {"character": "Role B", "credit_id": "r2"}]}]}),
        )
        .await;
        answer(
            &server,
            "/3/tv/42/content_ratings",
            json!({"results": [{"iso_3166_1": "US", "rating": "TV-MA"}]}),
        )
        .await;
        answer(&server, "/3/tv/42/external_ids", json!({"imdb_id": "tt0944947"})).await;
        answer(
            &server,
            "/3/tv/42/videos",
            json!({"results": [{"key": "show1", "site": "YouTube", "type": "Trailer", "official": true}]}),
        )
        .await;
        answer(&server, "/3/tv/42/keywords", json!({"results": [{"name": "dragons"}]})).await;

        let _events = ShowFoundHandler::new(world.deps.clone()).run(&found(show)).await.unwrap();

        let row = stored(&world, show).await;
        assert_eq!(row.tmdb_id, Some(42));
        assert_eq!(row.vote_average, Some("8.4".parse().unwrap()));
        assert_eq!(row.vote_count, Some(24000));
        assert_eq!(row.status.as_deref(), Some("Ended"));
        assert_eq!(row.homepage.as_deref(), Some("https://example.com"));
        assert_eq!(row.networks.as_deref(), Some("HBO"));
        assert_eq!(row.studios.as_deref(), Some("Revolution Sun Studios"));
        assert_eq!(row.origin_country.as_deref(), Some("US, GB"));
        assert_eq!(row.content_rating.as_deref(), Some("TV-MA"));
        assert_eq!(row.imdb_id.as_deref(), Some("tt0944947"));
        assert_eq!(row.trailer_key.as_deref(), Some("show1"));
        assert_eq!(row.trailer_site.as_deref(), Some("YouTube"));
        assert_eq!(row.keywords.as_deref(), Some("dragons"));
        let sql = format!("select {} from credit_entity where show_entity_id = $1 order by date_created", Credit::COLUMNS);
        let credits: Vec<Credit> = world.rows(&sql, Some(show)).await;
        let roles: Vec<_> = credits.iter().map(|credit| credit.character_name.as_deref()).collect();
        assert_eq!(roles, vec![Some("Role A"), Some("Role B")]);
        assert_eq!(asked(&server, "/3/tv/42/aggregate_credits").await, 1);
        assert_eq!(asked(&server, "/3/tv/42/keywords").await, 1);
        world.close().await;
    }

    #[tokio::test]
    async fn a_show_tmdb_does_not_have_stays_as_it_is() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let show = a_show(&world).await;
        let before = stored(&world, show).await;

        let events = ShowFoundHandler::new(world.deps.clone()).run(&found(show)).await.unwrap();

        assert!(events.is_empty());
        assert!(metadata(&world, show).await.is_empty());
        assert_eq!(stored(&world, show).await, before);
        assert_eq!(asked_under(&server, "/3/tv/").await, 0, "no credits and no extras either");
        world.close().await;
    }

    #[tokio::test]
    async fn a_failing_tmdb_is_the_events_failure() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let show = a_show(&world).await;
        status(&server, "/3/search/tv", 500).await;

        let outcome = ShowFoundHandler::new(world.deps.clone()).run(&found(show)).await;

        assert!(matches!(outcome, Err(HandlerError::Other(_))));
        world.close().await;
    }

    #[tokio::test]
    async fn an_image_that_cannot_be_fetched_fails_the_event_and_writes_nothing() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let show = a_show(&world).await;
        tmdb_has_the_show(&server, json!({"poster_path": "/poster.jpg"})).await;
        status(&server, "/img/poster.jpg", 404).await;

        let outcome = ShowFoundHandler::new(world.deps.clone()).run(&found(show)).await;

        assert!(matches!(outcome, Err(HandlerError::Other(_))));
        assert!(metadata(&world, show).await.is_empty());
        assert_eq!(stored(&world, show).await.tmdb_id, None);
        world.close().await;
    }

    #[tokio::test]
    async fn a_show_that_does_not_exist_is_a_failure() {
        let Some((world, server)) = world_with_tmdb().await else { return };

        let outcome = ShowFoundHandler::new(world.deps.clone()).run(&found(Uuid::new_v4())).await;

        assert!(matches!(outcome, Err(HandlerError::Other(_))));
        assert!(server.received_requests().await.unwrap().is_empty());
        world.close().await;
    }
}
