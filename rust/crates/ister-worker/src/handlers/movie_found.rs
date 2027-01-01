//! A film the scan found: its texts per language, its artwork, its cast and the details TMDB
//! has of it. A film that turns out to be one the library already has is folded into that one.

use std::sync::Arc;

use async_trait::async_trait;
use ister_core::messaging::Handler;
use ister_core::{HandlerError, activity};
use ister_db::rows::Movie;
use ister_domain::events::Outbox as DomainOutbox;
use ister_domain::merge;
use ister_wire::EventType;
use ister_wire::messages::MovieFoundData;
use sqlx::PgPool;

use super::tmdb_store::{self, Item};
use crate::deps::WorkerDeps;
use crate::outbox::Events;
use crate::store;
use crate::tmdb::credits;

pub struct MovieFoundHandler {
    deps: Arc<WorkerDeps>,
}

impl MovieFoundHandler {
    pub fn new(deps: Arc<WorkerDeps>) -> Self {
        Self { deps }
    }

    /// Does the work up to and including its commit; what it returns is published afterwards.
    /// TMDB is asked and the images are fetched before the transaction opens.
    pub async fn run(&self, message: &MovieFoundData) -> Result<Events, HandlerError> {
        let deps = &*self.deps;
        let mut events = Events::new();
        if !deps.has_tmdb_key() {
            tracing::warn!("No TMDB API key configured, skipping metadata fetch");
            return Ok(events);
        }
        let movie_id = message.movie_id.ok_or_else(|| HandlerError::permanent("MOVIE_FOUND without a movie id"))?;
        let found: Option<Movie> = {
            let mut conn = deps.pool.acquire().await?;
            store::find(&mut conn, Movie::TABLE, Movie::COLUMNS, movie_id).await?
        };
        let Some(original) = found else {
            // Folded into its twin by an earlier event, or deleted: nothing left to enrich.
            tracing::info!("Movie {movie_id} no longer exists, skipping metadata fetch");
            return Ok(events);
        };
        activity::subject(original.name.clone());
        activity::context("movie", &original.id.to_string(), &title_with_year(&original.name, original.release_year));

        // One lookup per configured language; the first answer decides the TMDB id, a
        // possible merge and the details.
        let mut movie = original.clone();
        let mut results = Vec::new();
        for language in &deps.config.languages {
            let Some(result) = deps.tmdb_metadata.movie(&movie.name, movie.release_year, language).await? else {
                continue;
            };
            if results.is_empty() {
                let tmdb_id = tmdb_store::row_tmdb_id(result.tmdb_id)?;
                if let Some(twin) = find_twin(&deps.pool, &movie, tmdb_id).await? {
                    return self.merge_into(&movie, &twin).await;
                }
                tmdb_store::apply_movie_details(&mut movie, &result)?;
            }
            results.push(result);
        }
        let item = Item::Movie(movie.id);
        let mut cast = None;
        if let Some(first) = results.first() {
            // The cast and the extras are the same in every language.
            let credits = credits::for_movie(&deps.tmdb, first.tmdb_id).await?;
            cast = Some(tmdb_store::resolve_cast(deps, &mut events, &credits).await?);
            tmdb_store::apply_movie_extras(&mut movie, &deps.tmdb_extras.for_movie(first.tmdb_id).await);
        }
        for result in &results {
            tmdb_store::save_images(deps, &mut events, result, item).await?;
        }

        let mut tx = deps.pool.begin().await?;
        for result in &results {
            tmdb_store::save_metadata(&mut tx, &mut events, result, item).await?;
        }
        if movie != original {
            tmdb_store::update_movie(&mut tx, &movie).await?;
        }
        if let Some(cast) = &cast {
            tmdb_store::replace_credits(&mut tx, item, cast).await?;
        }
        tx.commit().await?;
        Ok(events)
    }

    /// The same film under another directory title: this row goes into the one that already
    /// carries the TMDB id, and nothing is written for it.
    async fn merge_into(&self, movie: &Movie, twin: &Movie) -> Result<Events, HandlerError> {
        let mut raised = DomainOutbox::new();
        let mut tx = self.deps.pool.begin().await?;
        merge::merge_movie_into(&mut tx, &mut raised, movie, twin).await?;
        tx.commit().await?;
        let mut events = Events::new();
        events.absorb(raised);
        Ok(events)
    }
}

fn title_with_year(name: &str, year: i32) -> String {
    if year > 0 { format!("{name} ({year})") } else { name.to_string() }
}

/// Another film of the library that was already matched to this TMDB id.
async fn find_twin(pool: &PgPool, movie: &Movie, tmdb_id: i32) -> sqlx::Result<Option<Movie>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from movie_entity where library_entity_id = $1 and tmdb_id = $2 and id <> $3
         order by date_created, id limit 1",
        Movie::COLUMNS
    )))
    .bind(movie.library_entity_id)
    .bind(tmdb_id)
    .bind(movie.id)
    .fetch_optional(pool)
    .await
}

#[async_trait]
impl Handler for MovieFoundHandler {
    type Message = MovieFoundData;

    fn handles(&self) -> EventType {
        EventType::MovieFound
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
    use crate::testing::{V, World};

    fn found(movie_id: Uuid) -> MovieFoundData {
        MovieFoundData { version: 0, event_type: Some(EventType::MovieFound), movie_id: Some(movie_id) }
    }

    async fn a_movie(world: &World) -> Uuid {
        let library = world.library("MOVIE").await;
        world.movie(library, "Movie", 2024).await
    }

    /// TMDB knows "Movie" as film 99, in English and in Dutch.
    async fn tmdb_has_the_movie(server: &wiremock::MockServer, details: serde_json::Value) {
        answer(server, "/3/search/movie", json!({"results": [{"id": 99, "title": "Movie"}]})).await;
        for (language, title) in [("en", "Movie"), ("nl", "Film")] {
            let mut body = json!({"id": 99, "title": title, "release_date": "2024-06-15", "overview": "A great movie"});
            for (key, value) in details.as_object().into_iter().flatten() {
                body[key] = value.clone();
            }
            answer_in(server, "/3/movie/99", language, body).await;
        }
    }

    async fn metadata(world: &World, movie: Uuid) -> Vec<Metadata> {
        let sql = format!("select {} from metadata_entity where movie_entity_id = $1 order by language", Metadata::COLUMNS);
        world.rows(&sql, Some(movie)).await
    }

    async fn stored(world: &World, movie: Uuid) -> Movie {
        world.row(Movie::TABLE, Movie::COLUMNS, movie).await
    }

    #[tokio::test]
    async fn handles_movie_found() {
        let Some(world) = World::create().await else { return };
        assert_eq!(MovieFoundHandler::new(world.deps.clone()).handles(), EventType::MovieFound);
        world.close().await;
    }

    #[tokio::test]
    async fn without_an_api_key_nothing_is_asked_or_written() {
        let Some(world) = World::create().await else { return };
        let movie = a_movie(&world).await;

        let events = MovieFoundHandler::new(world.deps.clone()).run(&found(movie)).await.unwrap();

        assert!(events.is_empty());
        assert!(metadata(&world, movie).await.is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn every_language_gets_its_metadata_row_and_its_images() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let movie = a_movie(&world).await;
        tmdb_has_the_movie(&server, json!({"poster_path": "/poster.jpg", "backdrop_path": "/backdrop.jpg"})).await;

        let events = MovieFoundHandler::new(world.deps.clone()).run(&found(movie)).await.unwrap();

        let rows = metadata(&world, movie).await;
        let texts: Vec<_> = rows.iter().map(|row| (row.language.as_deref(), row.title.as_deref())).collect();
        assert_eq!(texts, vec![(Some("eng"), Some("Movie")), (Some("nld"), Some("Film"))]);
        assert_eq!(rows[0].description.as_deref(), Some("A great movie"));
        assert_eq!(rows[0].source_uri.as_deref(), Some("TMDB://99"));
        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 4);
        for language in ["eng", "nld"] {
            for (image_type, file) in [(ImageType::Background, "backdrop.jpg"), (ImageType::Cover, "poster.jpg")] {
                let source_uri = format!("TMDB://{}/img/{file}", server.uri());
                assert!(
                    images.iter().any(|(_, image)| image.language.as_deref() == Some(language)
                        && image.image_type == Some(image_type)
                        && image.source_uri.as_deref() == Some(source_uri.as_str())
                        && image.movie_entity_id == Some(movie)),
                    "{language} {file}"
                );
            }
        }
        assert_eq!(asked(&server, "/img/backdrop.jpg").await, 2);
        assert_eq!(asked(&server, "/img/poster.jpg").await, 2);
        let indexed = events.sent::<SearchIndexRequestedData>();
        assert_eq!(indexed.len(), 2);
        assert!(indexed.iter().all(|(_, data)| data.entity_type == Some(SearchEntityType::Movie)
            && data.entity_id == Some(movie)));
        world.close().await;
    }

    #[tokio::test]
    async fn an_answer_without_images_saves_the_metadata_only() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let movie = a_movie(&world).await;
        tmdb_has_the_movie(&server, json!({})).await;

        let events = MovieFoundHandler::new(world.deps.clone()).run(&found(movie)).await.unwrap();

        assert_eq!(metadata(&world, movie).await.len(), 2);
        assert!(events.sent::<ImageFoundData>().is_empty());
        assert_eq!(asked_under(&server, "/img/").await, 0);
        world.close().await;
    }

    #[tokio::test]
    async fn the_details_the_credits_and_the_extras_are_taken_once() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let movie = a_movie(&world).await;
        tmdb_has_the_movie(
            &server,
            json!({"runtime": 138, "vote_average": 7.8, "vote_count": 1234, "status": "Released",
                   "homepage": "https://example.com", "imdb_id": "tt1234567",
                   "belongs_to_collection": {"id": 10, "name": "The Movie Collection"},
                   "production_companies": [{"name": "Warner Bros. Pictures"}],
                   "production_countries": [{"iso_3166_1": "US"}]}),
        )
        .await;
        answer(
            &server,
            "/3/movie/99/credits",
            json!({"cast": [{"id": 5, "name": "Actor", "character": "Neo", "order": 0, "credit_id": "c1"}]}),
        )
        .await;
        answer(&server, "/3/person/5", json!({"birthday": "1964-09-02"})).await;
        answer(
            &server,
            "/3/movie/99/release_dates",
            json!({"results": [{"iso_3166_1": "US", "release_dates": [{"certification": "PG-13", "type": 3}]}]}),
        )
        .await;
        answer(
            &server,
            "/3/movie/99/videos",
            json!({"results": [{"key": "trailer", "site": "YouTube", "type": "Trailer", "official": true}]}),
        )
        .await;
        answer(&server, "/3/movie/99/keywords", json!({"keywords": [{"name": "space"}, {"name": "time travel"}]})).await;

        let events = MovieFoundHandler::new(world.deps.clone()).run(&found(movie)).await.unwrap();

        let row = stored(&world, movie).await;
        assert_eq!(row.tmdb_id, Some(99));
        assert_eq!(row.imdb_id.as_deref(), Some("tt1234567"));
        assert_eq!(row.vote_average, Some("7.8".parse().unwrap()));
        assert_eq!(row.vote_count, Some(1234));
        assert_eq!(row.runtime, Some(138));
        assert_eq!(row.status.as_deref(), Some("Released"));
        assert_eq!(row.homepage.as_deref(), Some("https://example.com"));
        assert_eq!(row.collection_tmdb_id, Some(10));
        assert_eq!(row.collection_name.as_deref(), Some("The Movie Collection"));
        assert_eq!(row.studios.as_deref(), Some("Warner Bros. Pictures"));
        assert_eq!(row.origin_country.as_deref(), Some("US"));
        assert_eq!(row.content_rating.as_deref(), Some("PG-13"));
        assert_eq!(row.trailer_key.as_deref(), Some("trailer"));
        assert_eq!(row.trailer_site.as_deref(), Some("YouTube"));
        assert_eq!(row.keywords.as_deref(), Some("space, time travel"));
        let sql = format!("select {} from credit_entity where movie_entity_id = $1", Credit::COLUMNS);
        let credits: Vec<Credit> = world.rows(&sql, Some(movie)).await;
        assert_eq!(credits.len(), 1);
        assert_eq!(credits[0].character_name.as_deref(), Some("Neo"));
        assert_eq!(asked(&server, "/3/movie/99/credits").await, 1);
        assert_eq!(asked(&server, "/3/movie/99/keywords").await, 1);
        let persons: Vec<_> = events
            .sent::<SearchIndexRequestedData>()
            .into_iter()
            .filter(|(_, data)| data.entity_type == Some(SearchEntityType::Person))
            .collect();
        assert_eq!(persons.len(), 1);
        assert_eq!(persons[0].1.entity_id, Some(credits[0].person_entity_id));
        world.close().await;
    }

    #[tokio::test]
    async fn a_second_run_replaces_what_the_first_wrote() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let movie = a_movie(&world).await;
        tmdb_has_the_movie(&server, json!({})).await;
        answer(&server, "/3/movie/99/credits", json!({"cast": [{"id": 5, "name": "Actor", "character": "Neo"}]})).await;
        let handler = MovieFoundHandler::new(world.deps.clone());

        let _events = handler.run(&found(movie)).await.unwrap();
        let _events = handler.run(&found(movie)).await.unwrap();

        assert_eq!(metadata(&world, movie).await.len(), 2);
        assert_eq!(world.count("select count(*) from credit_entity where movie_entity_id = $1", Some(movie)).await, 1);
        assert_eq!(world.count("select count(*) from person_entity", None).await, 1);
        world.close().await;
    }

    #[tokio::test]
    async fn a_movie_tmdb_does_not_have_stays_as_it_is() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let movie = a_movie(&world).await;
        let before = stored(&world, movie).await;

        let events = MovieFoundHandler::new(world.deps.clone()).run(&found(movie)).await.unwrap();

        assert!(events.is_empty());
        assert!(metadata(&world, movie).await.is_empty());
        assert_eq!(stored(&world, movie).await, before);
        assert_eq!(asked_under(&server, "/3/movie/").await, 0, "no credits and no extras either");
        world.close().await;
    }

    #[tokio::test]
    async fn a_failing_tmdb_is_the_events_failure() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let movie = a_movie(&world).await;
        status(&server, "/3/search/movie", 500).await;

        let outcome = MovieFoundHandler::new(world.deps.clone()).run(&found(movie)).await;

        assert!(matches!(outcome, Err(HandlerError::Other(_))));
        assert!(metadata(&world, movie).await.is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn an_image_that_cannot_be_fetched_fails_the_event_and_writes_nothing() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let movie = a_movie(&world).await;
        tmdb_has_the_movie(&server, json!({"backdrop_path": "/backdrop.jpg"})).await;
        status(&server, "/img/backdrop.jpg", 404).await;

        let outcome = MovieFoundHandler::new(world.deps.clone()).run(&found(movie)).await;

        assert!(matches!(outcome, Err(HandlerError::Other(_))));
        assert!(metadata(&world, movie).await.is_empty());
        assert_eq!(stored(&world, movie).await.tmdb_id, None);
        world.close().await;
    }

    #[tokio::test]
    async fn a_movie_that_is_the_librarys_other_movie_is_folded_into_it() {
        let Some((world, server)) = world_with_tmdb().await else { return };
        let library = world.library("MOVIE").await;
        let movie = world.movie(library, "De Smurfen", 2011).await;
        let twin = world.movie(library, "The Smurfs", 2011).await;
        world.update("movie_entity", twin, &[("tmdb_id", V::Int(41513))]).await;
        let elsewhere = world.library("MOVIE").await;
        let other_library = world.movie(elsewhere, "The Smurfs", 2011).await;
        world.update("movie_entity", other_library, &[("tmdb_id", V::Int(41513))]).await;
        answer(&server, "/3/search/movie", json!({"results": [{"id": 41513, "title": "The Smurfs"}]})).await;
        answer(
            &server,
            "/3/movie/41513",
            json!({"id": 41513, "title": "The Smurfs", "release_date": "2011-07-29", "overview": "Blue.",
                   "poster_path": "/poster.jpg"}),
        )
        .await;

        let events = MovieFoundHandler::new(world.deps.clone()).run(&found(movie)).await.unwrap();

        assert!(!events.is_empty(), "the search index hears of the folded row");
        assert!(events.sent::<ImageFoundData>().is_empty());
        assert_eq!(world.count("select count(*) from movie_entity where id = $1", Some(movie)).await, 0);
        assert_eq!(world.count("select count(*) from movie_entity where id = $1", Some(twin)).await, 1);
        assert_eq!(world.count("select count(*) from movie_entity where id = $1", Some(other_library)).await, 1);
        assert_eq!(world.count("select count(*) from metadata_entity", None).await, 0);
        assert_eq!(world.count("select count(*) from credit_entity", None).await, 0);
        assert_eq!(asked_under(&server, "/img/").await, 0);
        assert_eq!(asked(&server, "/3/movie/41513/credits").await, 0);
        assert_eq!(asked(&server, "/3/movie/41513/keywords").await, 0);
        assert_eq!(asked(&server, "/3/movie/41513").await, 1, "the other languages are not asked any more");
        world.close().await;
    }

    #[tokio::test]
    async fn a_movie_that_no_longer_exists_is_skipped() {
        let Some((world, server)) = world_with_tmdb().await else { return };

        let events = MovieFoundHandler::new(world.deps.clone()).run(&found(Uuid::new_v4())).await.unwrap();

        assert!(events.is_empty());
        assert!(server.received_requests().await.unwrap().is_empty());
        world.close().await;
    }

    #[test]
    fn the_title_shown_carries_the_year_when_there_is_one() {
        assert_eq!(display("Movie", 2024), "Movie (2024)");
        assert_eq!(display("Movie", 0), "Movie");
    }

    fn display(name: &str, year: i32) -> String {
        super::title_with_year(name, year)
    }
}
