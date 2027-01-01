//! An episode the scan found: its texts per language, its still, its cast with the guest
//! stars, and its runtime and votes.

use std::sync::Arc;

use async_trait::async_trait;
use ister_core::messaging::Handler;
use ister_core::{HandlerError, activity};
use ister_db::rows::{Episode, Season, Show};
use ister_wire::EventType;
use ister_wire::messages::EpisodeFoundData;

use super::tmdb_store::{self, Item};
use crate::deps::WorkerDeps;
use crate::outbox::Events;
use crate::store;
use crate::tmdb::credits;

pub struct EpisodeFoundHandler {
    deps: Arc<WorkerDeps>,
}

impl EpisodeFoundHandler {
    pub fn new(deps: Arc<WorkerDeps>) -> Self {
        Self { deps }
    }

    /// Does the work up to and including its commit; what it returns is published afterwards.
    /// TMDB is asked and the images are fetched before the transaction opens.
    pub async fn run(&self, message: &EpisodeFoundData) -> Result<Events, HandlerError> {
        let deps = &*self.deps;
        let mut events = Events::new();
        if !deps.has_tmdb_key() {
            tracing::warn!("No TMDB API key configured, skipping metadata fetch");
            return Ok(events);
        }
        let episode_id =
            message.episode_id.ok_or_else(|| HandlerError::permanent("EPISODE_FOUND without an episode id"))?;
        let (original, show, season) = {
            let mut conn = deps.pool.acquire().await?;
            let episode: Option<Episode> = store::find(&mut conn, Episode::TABLE, Episode::COLUMNS, episode_id).await?;
            let episode = episode.ok_or_else(|| missing("Episode", episode_id))?;
            let show: Option<Show> = store::find(&mut conn, Show::TABLE, Show::COLUMNS, episode.show_entity_id).await?;
            let show = show.ok_or_else(|| missing("Show", episode.show_entity_id))?;
            let season: Option<Season> =
                store::find(&mut conn, Season::TABLE, Season::COLUMNS, episode.season_entity_id).await?;
            let season = season.ok_or_else(|| missing("Season", episode.season_entity_id))?;
            (episode, show, season)
        };
        activity::subject(format!("S{:02}E{:02}", season.number, original.number));
        activity::context("show", &show.id.to_string(), &show.name);

        // One lookup per configured language; the first answer gives the details and the
        // series the cast is asked of.
        let mut episode = original.clone();
        let mut results = Vec::new();
        for language in &deps.config.languages {
            let answer = deps
                .tmdb_metadata
                .episode(&show.name, show.release_year, season.number, episode.number, language)
                .await?;
            let Some(result) = answer else { continue };
            if results.is_empty() {
                tmdb_store::apply_episode_details(&mut episode, &result);
            }
            results.push(result);
        }
        let item = Item::Episode(episode.id);
        let mut cast = None;
        if let Some(series_tmdb_id) = results.first().and_then(|first| first.series_tmdb_id) {
            // The cast is the same in every language.
            let credits = credits::for_episode(&deps.tmdb, series_tmdb_id, season.number, episode.number).await?;
            cast = Some(tmdb_store::resolve_cast(deps, &mut events, &credits).await?);
        }
        for result in &results {
            tmdb_store::save_images(deps, &mut events, result, item).await?;
        }

        let mut tx = deps.pool.begin().await?;
        for result in &results {
            tmdb_store::save_metadata(&mut tx, &mut events, result, item).await?;
        }
        if episode != original {
            tmdb_store::update_episode(&mut tx, &episode).await?;
        }
        if let Some(cast) = &cast {
            tmdb_store::replace_credits(&mut tx, item, cast).await?;
        }
        tx.commit().await?;
        Ok(events)
    }
}

fn missing(kind: &str, id: uuid::Uuid) -> HandlerError {
    HandlerError::Other(anyhow::anyhow!("{kind} {id} does not exist"))
}

#[async_trait]
impl Handler for EpisodeFoundHandler {
    type Message = EpisodeFoundData;

    fn handles(&self) -> EventType {
        EventType::EpisodeFound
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

    const EPISODE: &str = "/3/tv/42/season/1/episode/1";

    fn found(episode_id: Uuid) -> EpisodeFoundData {
        EpisodeFoundData { version: 0, event_type: Some(EventType::EpisodeFound), episode_id: Some(episode_id) }
    }

    /// The first episode of the first season of "Show".
    async fn an_episode(world: &World) -> Uuid {
        let library = world.library("SHOW").await;
        let show = world.show(library, "Show", 2024).await;
        let season = world.season(show, 1).await;
        world.episode(show, season, 1).await
    }

    /// TMDB knows "Show" as series 42 and has its first episode, in English and in Dutch.
    async fn tmdb_has_the_episode(server: &wiremock::MockServer, details: serde_json::Value) {
        answer(server, "/3/search/tv", json!({"results": [{"id": 42, "name": "Show"}]})).await;
        for (language, name) in [("en", "Pilot"), ("nl", "Proefaflevering")] {
            let mut body =
                json!({"id": 7, "name": name, "air_date": "2024-04-01", "overview": "overview", "episode_number": 1});
            for (key, value) in details.as_object().into_iter().flatten() {
                body[key] = value.clone();
            }
            answer_in(server, EPISODE, language, body).await;
        }
    }

    async fn metadata(world: &World, episode: Uuid) -> Vec<Metadata> {
        let sql =
            format!("select {} from metadata_entity where episode_entity_id = $1 order by language", Metadata::COLUMNS);
        world.rows(&sql, Some(episode)).await
    }

    async fn stored(world: &World, episode: Uuid) -> Episode {
        world.row(Episode::TABLE, Episode::COLUMNS, episode).await
    }

    #[tokio::test]
    async fn handles_episode_found() {
        let Some(world) = World::create().await else { return };
        assert_eq!(EpisodeFoundHandler::new(world.deps.clone()).handles(), EventType::EpisodeFound);
        world.close().await;
    }

    #[tokio::test]
    async fn without_an_api_key_nothing_is_asked_or_written() {
        let Some(world) = World::create().await else { return };
        let episode = an_episode(&world).await;

        let events = EpisodeFoundHandler::new(world.deps.clone()).run(&found(episode)).await.unwrap();

        assert!(events.is_empty());
        assert!(metadata(&world, episode).await.is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn every_language_gets_its_metadata_row_and_the_still() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let episode = an_episode(&world).await;
        tmdb_has_the_episode(&server, json!({"still_path": "/still.jpg"})).await;

        let events = EpisodeFoundHandler::new(world.deps.clone()).run(&found(episode)).await.unwrap();

        let rows = metadata(&world, episode).await;
        let texts: Vec<_> = rows.iter().map(|row| (row.language.as_deref(), row.title.as_deref())).collect();
        assert_eq!(texts, vec![(Some("eng"), Some("Pilot")), (Some("nld"), Some("Proefaflevering"))]);
        assert_eq!(rows[0].source_uri.as_deref(), Some("TMDB://7"));
        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 2);
        let source_uri = format!("TMDB://{}/img/still.jpg", server.uri());
        assert!(images.iter().all(|(_, image)| image.episode_entity_id == Some(episode)
            && image.image_type == Some(ImageType::Background)
            && image.source_uri.as_deref() == Some(source_uri.as_str())));
        assert_eq!(asked(&server, "/img/still.jpg").await, 2);
        let indexed = events.sent::<SearchIndexRequestedData>();
        assert_eq!(indexed.len(), 2);
        assert!(indexed.iter().all(|(_, data)| data.entity_type == Some(SearchEntityType::Episode)
            && data.entity_id == Some(episode)));
        world.close().await;
    }

    #[tokio::test]
    async fn an_answer_without_a_still_saves_the_metadata_only() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let episode = an_episode(&world).await;
        tmdb_has_the_episode(&server, json!({})).await;

        let events = EpisodeFoundHandler::new(world.deps.clone()).run(&found(episode)).await.unwrap();

        assert_eq!(metadata(&world, episode).await.len(), 2);
        assert!(events.sent::<ImageFoundData>().is_empty());
        assert_eq!(asked_under(&server, "/img/").await, 0);
        world.close().await;
    }

    #[tokio::test]
    async fn the_details_and_the_credits_are_taken_once() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let episode = an_episode(&world).await;
        tmdb_has_the_episode(&server, json!({"runtime": 45, "vote_average": 8.1, "vote_count": 321})).await;
        let credits_path = format!("{EPISODE}/credits");
        answer(
            &server,
            &credits_path,
            json!({"cast": [{"id": 5, "name": "Actor", "character": "Lead", "order": 0, "credit_id": "c1"}],
                   "guest_stars": [{"id": 9, "name": "Guest", "character": "Villain", "order": 1, "credit_id": "g1"}]}),
        )
        .await;

        let _events = EpisodeFoundHandler::new(world.deps.clone()).run(&found(episode)).await.unwrap();

        let row = stored(&world, episode).await;
        assert_eq!(row.runtime, Some(45));
        assert_eq!(row.vote_average, Some("8.1".parse().unwrap()));
        assert_eq!(row.vote_count, Some(321));
        let sql =
            format!("select {} from credit_entity where episode_entity_id = $1 order by date_created", Credit::COLUMNS);
        let credits: Vec<Credit> = world.rows(&sql, Some(episode)).await;
        let kinds: Vec<_> = credits.iter().map(|credit| credit.credit_type.as_str()).collect();
        assert_eq!(kinds, vec!["CAST", "GUEST_STAR"]);
        assert_eq!(asked(&server, &credits_path).await, 1);
        world.close().await;
    }

    #[tokio::test]
    async fn an_episode_tmdb_does_not_have_stays_as_it_is() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let episode = an_episode(&world).await;
        let before = stored(&world, episode).await;
        answer(&server, "/3/search/tv", json!({"results": [{"id": 42, "name": "Show"}]})).await;
        status(&server, EPISODE, 404).await;

        let events = EpisodeFoundHandler::new(world.deps.clone()).run(&found(episode)).await.unwrap();

        assert!(events.is_empty());
        assert!(metadata(&world, episode).await.is_empty());
        assert_eq!(stored(&world, episode).await, before);
        assert_eq!(asked(&server, &format!("{EPISODE}/credits")).await, 0);
        world.close().await;
    }

    #[tokio::test]
    async fn a_failing_tmdb_is_the_events_failure() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let episode = an_episode(&world).await;
        status(&server, "/3/search/tv", 500).await;

        let outcome = EpisodeFoundHandler::new(world.deps.clone()).run(&found(episode)).await;

        assert!(matches!(outcome, Err(HandlerError::Other(_))));
        world.close().await;
    }

    #[tokio::test]
    async fn a_still_that_cannot_be_fetched_fails_the_event_and_writes_nothing() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let episode = an_episode(&world).await;
        tmdb_has_the_episode(&server, json!({"still_path": "/still.jpg", "runtime": 45})).await;
        status(&server, "/img/still.jpg", 404).await;

        let outcome = EpisodeFoundHandler::new(world.deps.clone()).run(&found(episode)).await;

        assert!(matches!(outcome, Err(HandlerError::Other(_))));
        assert!(metadata(&world, episode).await.is_empty());
        assert_eq!(stored(&world, episode).await.runtime, None);
        world.close().await;
    }

    #[tokio::test]
    async fn an_episode_that_does_not_exist_is_a_failure() {
        let Some((world, server)) = world_with_tmdb().await else { return };

        let outcome = EpisodeFoundHandler::new(world.deps.clone()).run(&found(Uuid::new_v4())).await;

        assert!(matches!(outcome, Err(HandlerError::Other(_))));
        assert!(server.received_requests().await.unwrap().is_empty());
        world.close().await;
    }
}
