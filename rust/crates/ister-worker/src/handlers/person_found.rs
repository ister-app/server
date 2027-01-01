//! Gives a person a biography per configured language, a year of birth and a portrait.
//!
//! Where that comes from depends on what the person is: an author of a book library is asked
//! of Open Library, everybody else (a musician, or somebody only TMDB knows and who has no
//! library) of MusicBrainz. Both fall back on Wikipedia for the biographies and the portrait.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ister_core::HandlerError;
use ister_core::activity;
use ister_core::messaging::Handler;
use ister_db::rows::Person;
use ister_wire::EventType;
use ister_wire::enums::{ImageType, SearchEntityType};
use ister_wire::messages::PersonFoundData;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::deps::WorkerDeps;
use crate::events::ImageOwner;
use crate::images::NewImage;
use crate::language;
use crate::metadata_source::MetadataSource;
use crate::musicbrainz::ArtistInfo;
use crate::openlibrary::AuthorInfo;
use crate::outbox::Events;
use crate::store::{self, NewMetadata};

const OWNER: &str = "person_entity_id";
/// The language a portrait is filed under.
const IMAGE_LANGUAGE: &str = "eng";

/// What the person's provider said.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Found {
    Author(AuthorInfo),
    Artist(ArtistInfo),
}

/// A person that lacks something, and what was found for it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Gathered {
    pub person: Person,
    pub has_metadata: bool,
    pub has_image: bool,
    pub found: Found,
}

/// The rows to write for one person, put together from what a provider said.
struct Changes<'a> {
    birth_year: Option<i32>,
    bios: &'a [(String, String)],
    bio_sources: &'a [(String, MetadataSource)],
    genre: Option<&'a str>,
    metadata_source_uri: String,
    /// The image to fetch and the source it is recorded with.
    image: Option<(&'a str, String)>,
}

pub struct PersonFoundHandler {
    deps: Arc<WorkerDeps>,
}

impl PersonFoundHandler {
    pub fn new(deps: Arc<WorkerDeps>) -> Self {
        Self { deps }
    }

    /// Does the work up to and including its commit; what it returns is published afterwards.
    pub async fn run(&self, message: &PersonFoundData) -> Result<Events, HandlerError> {
        let Some(person_id) = message.person_id else {
            return Err(HandlerError::permanent("PERSON_FOUND without a person id"));
        };
        match self.gather(person_id).await? {
            Some(gathered) => self.apply(&gathered).await,
            None => Ok(Events::new()),
        }
    }

    /// Reads the person and asks the provider; `None` when the person is gone, complete, or
    /// unknown to the provider. Nothing is written and no connection is kept while asking.
    pub(crate) async fn gather(&self, person_id: Uuid) -> Result<Option<Gathered>, HandlerError> {
        let (person, has_metadata, has_image, is_author) = {
            let mut conn = self.deps.pool.acquire().await?;
            let Some(person) = store::find::<Person>(&mut conn, Person::TABLE, Person::COLUMNS, person_id).await? else {
                return Ok(None);
            };
            let has_metadata = !store::metadata_of(&mut conn, OWNER, person.id).await?.is_empty();
            // An image an administrator chose does not count: the automatic portrait is still fetched.
            let has_image = !store::images_of(&mut conn, OWNER, person.id).await?.iter().all(|image| image.selected);
            let is_author = is_author(&mut conn, &person).await?;
            (person, has_metadata, has_image, is_author)
        };
        activity::subject(person.name.clone());
        activity::context("person", &person.id.to_string(), &person.name);
        // A missing year of birth is reason enough to ask: that year is what makes a musician
        // and an actor of the same name one person.
        if has_metadata && has_image && person.birth_year.is_some() {
            return Ok(None);
        }
        let languages = &self.deps.config.languages;
        let found = if is_author {
            self.deps.openlibrary.get_author_info(&person.name, languages).await.map(Found::Author)
        } else {
            self.deps.musicbrainz.get_artist_info(&person.name, languages).await?.map(Found::Artist)
        };
        Ok(found.map(|found| Gathered { person, has_metadata, has_image, found }))
    }

    /// Fetches the portrait and writes the rows, in one transaction.
    pub(crate) async fn apply(&self, gathered: &Gathered) -> Result<Events, HandlerError> {
        let person = &gathered.person;
        let changes = match &gathered.found {
            Found::Author(info) => Changes {
                birth_year: info.birth_year.filter(|_| person.birth_year.is_none()),
                bios: &info.bios,
                bio_sources: &info.bio_sources,
                genre: None,
                metadata_source_uri: format!("openlibrary://author/{}", info.source_key),
                // The source carries the address of the photo, so that where it came from can be
                // told by its host: an Open Library photo or a Wikipedia thumbnail.
                image: info.photo_url.as_deref().map(|url| {
                    let scheme = if url.contains("openlibrary.org") { "openlibrary://" } else { "wikipedia://" };
                    (url, format!("{scheme}{url}"))
                }),
            },
            Found::Artist(info) => Changes {
                birth_year: artist_birth_year(person, info),
                bios: &info.bios,
                bio_sources: &info.bio_sources,
                genre: info.genre.as_deref(),
                metadata_source_uri: format!("musicbrainz://artist/{}", person.name),
                image: info.image_url.as_deref().map(|url| (url, format!("wikipedia://{url}"))),
            },
        };

        let mut events = Events::new();
        if !gathered.has_image
            && let Some((url, source_uri)) = &changes.image
        {
            let image = NewImage {
                url,
                image_type: ImageType::Cover,
                language: Some(IMAGE_LANGUAGE),
                source_uri: Some(source_uri),
                owner: ImageOwner::Person(person.id),
                timeout: None,
            };
            let what = format!("image for person={}", person.name);
            self.deps.images.download_if_possible(&mut events, &image, &what).await?;
        }

        let mut tx = self.deps.pool.begin().await?;
        if let Some(birth_year) = changes.birth_year {
            sqlx::query("update person_entity set birth_year = $2, date_updated = $3 where id = $1")
                .bind(person.id)
                .bind(birth_year)
                .bind(Utc::now())
                .execute(&mut *tx)
                .await?;
        }
        if !gathered.has_metadata && !changes.bios.is_empty() {
            // One row per language, in place of whatever was there.
            store::delete_metadata_of(&mut tx, OWNER, person.id).await?;
            for (tag, bio) in changes.bios {
                let source =
                    changes.bio_sources.iter().find(|(source_tag, _)| source_tag == tag).map(|(_, source)| *source);
                store::insert_metadata(
                    &mut tx,
                    &NewMetadata {
                        person_entity_id: Some(person.id),
                        description: Some(bio.clone()),
                        genre: changes.genre.map(str::to_string),
                        language: language::iso3(tag),
                        source_uri: Some(changes.metadata_source_uri.clone()),
                        // Whose text it is; the source uri stays the provider's key.
                        source: source.map(|source| source.as_str().to_string()),
                        ..Default::default()
                    },
                )
                .await?;
            }
        }
        tx.commit().await?;
        events.search_index(SearchEntityType::Person, person.id);
        Ok(events)
    }
}

/// Whether the person belongs to a book library.
async fn is_author(conn: &mut PgConnection, person: &Person) -> sqlx::Result<bool> {
    let Some(library_id) = person.library_entity_id else { return Ok(false) };
    let library_type: Option<String> = sqlx::query_scalar("select library_type from library_entity where id = $1")
        .bind(library_id)
        .fetch_optional(conn)
        .await?;
    Ok(library_type.as_deref() == Some("BOOK"))
}

/// Only a person gets a year of birth. A group keeps none, so that an actor of the same name
/// can still take the row over.
fn artist_birth_year(person: &Person, info: &ArtistInfo) -> Option<i32> {
    if person.birth_year.is_some() || info.artist_type.as_deref() != Some("Person") {
        return None;
    }
    let begin = info.life_span_begin.as_deref()?;
    let year = begin.get(..4).and_then(|year| year.parse().ok());
    if year.is_none() && begin.len() >= 4 {
        tracing::debug!("Unparsable life-span begin '{begin}' for artist={}", person.name);
    }
    year
}

#[async_trait]
impl Handler for PersonFoundHandler {
    type Message = PersonFoundData;

    fn handles(&self) -> EventType {
        EventType::PersonFound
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
    use ister_db::rows::Metadata;
    use ister_wire::messages::{ImageFoundData, SearchIndexRequestedData};
    use wiremock::matchers::{method, path, path_regex};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn message(person_id: Uuid) -> PersonFoundData {
        PersonFoundData { event_type: Some(EventType::PersonFound), person_id: Some(person_id), ..Default::default() }
    }

    fn json(body: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_raw(body.as_bytes().to_vec(), "application/json")
    }

    /// A server that hands out one image under `/img.jpg` and under a path that names Open Library.
    async fn image_server() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/(img|openlibrary\.org/photo)\.jpg$"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"jpeg".to_vec()))
            .mount(&server)
            .await;
        server
    }

    fn artist_info(
        bio: Option<&str>,
        image_url: Option<&str>,
        artist_type: Option<&str>,
        begin: Option<&str>,
    ) -> ArtistInfo {
        ArtistInfo {
            bios: bio.iter().map(|bio| ("en".to_string(), bio.to_string())).collect(),
            bio_sources: bio.iter().map(|_| ("en".to_string(), MetadataSource::Wikipedia)).collect(),
            genre: Some("rock".into()),
            image_url: image_url.map(str::to_string),
            artist_type: artist_type.map(str::to_string),
            life_span_begin: begin.map(str::to_string),
        }
    }

    struct Scene {
        world: World,
        handler: PersonFoundHandler,
        person_id: Uuid,
    }

    impl Scene {
        /// A person called "Artist": without a library, or in a library of the given type.
        async fn with(settings: &[(&str, &str)], library_type: Option<&str>) -> Option<Self> {
            let world = World::with(settings).await?;
            let library = match library_type {
                Some(library_type) => Some(world.library(library_type).await),
                None => None,
            };
            let person_id = world.person(library, "Artist").await;
            let handler = PersonFoundHandler::new(world.deps.clone());
            Some(Self { world, handler, person_id })
        }

        async fn person(&self) -> Person {
            self.world.row(Person::TABLE, Person::COLUMNS, self.person_id).await
        }

        async fn metadata(&self) -> Vec<Metadata> {
            let mut conn = self.world.conn().await;
            store::metadata_of(&mut conn, OWNER, self.person_id).await.unwrap()
        }

        async fn existing_metadata(&self) {
            let mut conn = self.world.conn().await;
            let row = NewMetadata { person_entity_id: Some(self.person_id), ..Default::default() };
            store::insert_metadata(&mut conn, &row).await.unwrap();
        }

        async fn gathered(&self, has_metadata: bool, has_image: bool, found: Found) -> Gathered {
            Gathered { person: self.person().await, has_metadata, has_image, found }
        }
    }

    fn assert_indexed(events: &Events, person_id: Uuid) {
        let indexed = events.sent::<SearchIndexRequestedData>();
        assert_eq!(indexed.len(), 1);
        assert_eq!(indexed[0].1.entity_type, Some(SearchEntityType::Person));
        assert_eq!(indexed[0].1.entity_id, Some(person_id));
    }

    #[tokio::test]
    async fn handles_person_found() {
        let Some(scene) = Scene::with(&[], None).await else { return };
        assert_eq!(scene.handler.handles(), EventType::PersonFound);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn a_busy_musicbrainz_is_not_taken_for_nothing_found_and_writes_nothing() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(503)).mount(&server).await;
        let Some(scene) =
            Scene::with(&[("app.ister.worker.musicbrainz.base", &server.uri())], None).await
        else {
            return;
        };

        let error = scene.handler.run(&message(scene.person_id)).await.unwrap_err();

        assert!(matches!(error, HandlerError::ProviderBusy(_)), "{error}");
        assert!(scene.metadata().await.is_empty());
        assert_eq!(scene.person().await.birth_year, None);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn does_nothing_when_the_person_is_not_found() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&server).await;
        let Some(scene) =
            Scene::with(&[("app.ister.worker.musicbrainz.base", &server.uri())], None).await
        else {
            return;
        };

        let events = scene.handler.run(&message(Uuid::new_v4())).await.unwrap();

        assert!(events.is_empty());
        assert!(matches!(scene.handler.run(&PersonFoundData::default()).await, Err(HandlerError::Permanent(_))));
        scene.world.close().await;
    }

    /// The artist is searched, looked up by id, and the annotation becomes the English biography.
    #[tokio::test]
    async fn an_artist_is_enriched_from_musicbrainz() {
        let server = image_server().await;
        Mock::given(method("GET"))
            .and(path("/ws/2/artist"))
            .respond_with(json(
                r#"{"artists":[{"id":"mb-1","name":"Artist","type":"Person","life-span":{"begin":"1946-05-31"},
                    "tags":[{"name":"rock"}]}]}"#,
            ))
            .expect(1)
            .mount(&server)
            .await;
        let details = r#"{"annotation":{"text":"A bio"},"relations":[{"type":"image","url":{"resource":
            "https://commons.wikimedia.org/wiki/File:img.jpg"}}]}"#;
        Mock::given(method("GET"))
            .and(path("/ws/2/artist/mb-1"))
            .respond_with(json(details))
            .expect(1)
            .mount(&server)
            .await;
        let base = format!("{}/ws/2", server.uri());
        let commons = format!("{}/", server.uri());
        let settings = [
            ("app.ister.worker.musicbrainz.base", base.as_str()),
            ("app.ister.worker.musicbrainz.commons-filepath-base", commons.as_str()),
        ];
        let Some(scene) = Scene::with(&settings, Some("MUSIC")).await else { return };

        let events = scene.handler.run(&message(scene.person_id)).await.unwrap();

        let metadata = scene.metadata().await;
        assert_eq!(metadata.len(), 1);
        assert_eq!(metadata[0].description.as_deref(), Some("A bio"));
        assert_eq!(metadata[0].genre.as_deref(), Some("rock"));
        assert_eq!(metadata[0].language.as_deref(), Some("eng"));
        assert_eq!(metadata[0].source_uri.as_deref(), Some("musicbrainz://artist/Artist"));
        assert_eq!(metadata[0].source.as_deref(), Some("MUSICBRAINZ"));
        assert_eq!(scene.person().await.birth_year, Some(1946));
        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].1.person_entity_id, Some(scene.person_id));
        assert!(images[0].1.source_uri.as_deref().unwrap().starts_with("wikipedia://http://127.0.0.1"));
        assert_indexed(&events, scene.person_id);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn saves_metadata_and_downloads_the_image() {
        let server = image_server().await;
        let Some(scene) = Scene::with(&[], None).await else { return };
        let image_url = format!("{}/img.jpg", server.uri());
        // A stale row: the biographies replace whatever was there.
        scene.existing_metadata().await;
        let gathered =
            scene.gathered(false, false, Found::Artist(artist_info(Some("A bio"), Some(&image_url), None, None))).await;

        let events = scene.handler.apply(&gathered).await.unwrap();

        let metadata = scene.metadata().await;
        assert_eq!(metadata.len(), 1);
        assert_eq!(metadata[0].description.as_deref(), Some("A bio"));
        assert_eq!(metadata[0].genre.as_deref(), Some("rock"));
        assert_eq!(metadata[0].language.as_deref(), Some("eng"));
        assert_eq!(metadata[0].person_entity_id, Some(scene.person_id));
        assert_eq!(metadata[0].source_uri.as_deref(), Some("musicbrainz://artist/Artist"));
        assert_eq!(metadata[0].source.as_deref(), Some("WIKIPEDIA"));
        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].1.image_type, Some(ImageType::Cover));
        assert_eq!(images[0].1.language.as_deref(), Some("eng"));
        assert_eq!(images[0].1.source_uri, Some(format!("wikipedia://{image_url}")));
        assert_eq!(images[0].1.person_entity_id, Some(scene.person_id));
        assert_indexed(&events, scene.person_id);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn sets_the_birth_year_for_a_person_and_keeps_it_unset_for_a_group() {
        let Some(scene) = Scene::with(&[], None).await else { return };
        let band = Found::Artist(artist_info(Some("A bio"), None, Some("Group"), Some("1985")));
        let _ = scene.handler.apply(&scene.gathered(false, false, band).await).await.unwrap();
        assert_eq!(scene.person().await.birth_year, None);

        let unparsable = Found::Artist(artist_info(None, None, Some("Person"), Some("19xx-01")));
        let _ = scene.handler.apply(&scene.gathered(true, false, unparsable).await).await.unwrap();
        assert_eq!(scene.person().await.birth_year, None);

        let solo = Found::Artist(artist_info(Some("A bio"), None, Some("Person"), Some("1946-05-31")));
        let _ = scene.handler.apply(&scene.gathered(true, false, solo).await).await.unwrap();
        assert_eq!(scene.person().await.birth_year, Some(1946));

        // A year that is there is kept.
        let other = Found::Artist(artist_info(None, None, Some("Person"), Some("1950")));
        let _ = scene.handler.apply(&scene.gathered(true, false, other).await).await.unwrap();
        assert_eq!(scene.person().await.birth_year, Some(1946));
        scene.world.close().await;
    }

    #[tokio::test]
    async fn skips_when_metadata_image_and_birth_year_all_exist() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&server).await;
        let Some(scene) =
            Scene::with(&[("app.ister.worker.musicbrainz.base", &server.uri())], None).await
        else {
            return;
        };
        scene.world.update("person_entity", scene.person_id, &[("birth_year", V::from(1980))]).await;
        scene.existing_metadata().await;
        scene.world.image(OWNER, scene.person_id, "COVER", false).await;

        let events = scene.handler.run(&message(scene.person_id)).await.unwrap();

        assert!(events.is_empty());
        assert_eq!(scene.metadata().await.len(), 1);
        scene.world.close().await;
    }

    /// The image an administrator chose is not the automatic portrait: the provider is still asked.
    #[tokio::test]
    async fn a_selected_image_does_not_count_as_having_an_image() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/artist"))
            .respond_with(json(r#"{"artists":[]}"#))
            .expect(1)
            .mount(&server)
            .await;
        let Some(scene) =
            Scene::with(&[("app.ister.worker.musicbrainz.base", &server.uri())], None).await
        else {
            return;
        };
        scene.world.update("person_entity", scene.person_id, &[("birth_year", V::from(1980))]).await;
        scene.existing_metadata().await;
        scene.world.image(OWNER, scene.person_id, "COVER", true).await;

        assert!(scene.handler.run(&message(scene.person_id)).await.unwrap().is_empty());
        scene.world.close().await;
    }

    #[tokio::test]
    async fn still_fetches_the_birth_year_when_metadata_and_image_exist_but_the_year_is_missing() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/artist"))
            .respond_with(json(r#"{"artists":[{"name":"Artist","type":"Person","life-span":{"begin":"1993-06-26"}}]}"#))
            .expect(1)
            .mount(&server)
            .await;
        let Some(scene) =
            Scene::with(&[("app.ister.worker.musicbrainz.base", &server.uri())], None).await
        else {
            return;
        };
        scene.existing_metadata().await;
        scene.world.image(OWNER, scene.person_id, "COVER", false).await;

        let events = scene.handler.run(&message(scene.person_id)).await.unwrap();

        assert_eq!(scene.person().await.birth_year, Some(1993));
        // Metadata and image are there: not written or fetched again.
        let metadata = scene.metadata().await;
        assert_eq!(metadata.len(), 1);
        assert_eq!(metadata[0].description, None);
        assert!(events.sent::<ImageFoundData>().is_empty());
        assert_indexed(&events, scene.person_id);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn a_failed_image_download_is_swallowed_and_the_metadata_is_still_saved() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(500)).mount(&server).await;
        let Some(scene) = Scene::with(&[], None).await else { return };
        let image_url = format!("{}/img.jpg", server.uri());
        let gathered =
            scene.gathered(false, false, Found::Artist(artist_info(Some("A bio"), Some(&image_url), None, None))).await;

        let events = scene.handler.apply(&gathered).await.unwrap();

        assert_eq!(scene.metadata().await.len(), 1);
        assert!(events.sent::<ImageFoundData>().is_empty());
        scene.world.close().await;
    }

    #[tokio::test]
    async fn saves_only_metadata_when_there_is_no_image_url() {
        let Some(scene) = Scene::with(&[], None).await else { return };
        let gathered = scene.gathered(false, false, Found::Artist(artist_info(Some("A bio"), None, None, None))).await;

        let events = scene.handler.apply(&gathered).await.unwrap();

        assert_eq!(scene.metadata().await.len(), 1);
        assert!(events.sent::<ImageFoundData>().is_empty());
        scene.world.close().await;
    }

    #[tokio::test]
    async fn downloads_only_the_image_when_metadata_already_exists() {
        let server = image_server().await;
        let Some(scene) = Scene::with(&[], None).await else { return };
        scene.existing_metadata().await;
        let image_url = format!("{}/img.jpg", server.uri());
        let gathered =
            scene.gathered(true, false, Found::Artist(artist_info(Some("A bio"), Some(&image_url), None, None))).await;

        let events = scene.handler.apply(&gathered).await.unwrap();

        let metadata = scene.metadata().await;
        assert_eq!(metadata.len(), 1);
        assert_eq!(metadata[0].description, None);
        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].1.source_uri, Some(format!("wikipedia://{image_url}")));
        scene.world.close().await;
    }

    #[tokio::test]
    async fn does_not_save_metadata_without_a_biography() {
        let server = image_server().await;
        let Some(scene) = Scene::with(&[], None).await else { return };
        let image_url = format!("{}/img.jpg", server.uri());
        let gathered =
            scene.gathered(false, false, Found::Artist(artist_info(None, Some(&image_url), None, None))).await;

        let events = scene.handler.apply(&gathered).await.unwrap();

        assert!(scene.metadata().await.is_empty());
        assert_eq!(events.sent::<ImageFoundData>().len(), 1);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn does_nothing_when_no_artist_is_found() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/artist"))
            .respond_with(json(r#"{"artists":[]}"#))
            .expect(1)
            .mount(&server)
            .await;
        let Some(scene) =
            Scene::with(&[("app.ister.worker.musicbrainz.base", &server.uri())], None).await
        else {
            return;
        };

        let events = scene.handler.run(&message(scene.person_id)).await.unwrap();

        assert!(events.is_empty());
        assert!(scene.metadata().await.is_empty());
        scene.world.close().await;
    }

    // ========== book authors ==========

    /// Open Library knows the author, the year and a biography; MusicBrainz is never asked.
    #[tokio::test]
    async fn an_author_is_asked_of_open_library_instead_of_musicbrainz() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/ol/search/authors.json"))
            .respond_with(json(r#"{"docs":[{"key":"OL1A","name":"Artist"}]}"#))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/ol/authors/OL1A.json"))
            .respond_with(json(r#"{"bio":"A writer.","birth_date":"1967","remote_ids":{"wikidata":"Q1"}}"#))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path_regex("^/mb/.*"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;
        let (openlibrary, musicbrainz) = (format!("{}/ol", server.uri()), format!("{}/mb", server.uri()));
        let settings = [
            ("app.ister.worker.openlibrary.base", openlibrary.as_str()),
            ("app.ister.worker.musicbrainz.base", musicbrainz.as_str()),
        ];
        let Some(scene) = Scene::with(&settings, Some("BOOK")).await else { return };

        let events = scene.handler.run(&message(scene.person_id)).await.unwrap();

        assert_eq!(scene.person().await.birth_year, Some(1967));
        let metadata = scene.metadata().await;
        assert_eq!(metadata.len(), 1);
        assert_eq!(metadata[0].description.as_deref(), Some("A writer."));
        assert_eq!(metadata[0].language.as_deref(), Some("eng"));
        assert_eq!(metadata[0].source_uri.as_deref(), Some("openlibrary://author/OL1A"));
        assert_eq!(metadata[0].source.as_deref(), Some("OPEN_LIBRARY"));
        assert_eq!(metadata[0].genre, None);
        assert_indexed(&events, scene.person_id);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn the_source_of_an_authors_photo_is_told_by_its_host() {
        let server = image_server().await;
        let Some(scene) = Scene::with(&[], Some("BOOK")).await else { return };
        let author = |photo_url: String| {
            Found::Author(AuthorInfo {
                bios: vec![("en".into(), "A writer.".into())],
                bio_sources: vec![("en".into(), MetadataSource::OpenLibrary)],
                photo_url: Some(photo_url),
                birth_year: Some(1967),
                source_key: "OL1A".into(),
            })
        };
        let photo_url = format!("{}/openlibrary.org/photo.jpg", server.uri());

        let events = scene.handler.apply(&scene.gathered(false, false, author(photo_url.clone())).await).await.unwrap();

        assert_eq!(scene.person().await.birth_year, Some(1967));
        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].1.image_type, Some(ImageType::Cover));
        assert_eq!(images[0].1.language.as_deref(), Some("eng"));
        assert_eq!(images[0].1.source_uri, Some(format!("openlibrary://{photo_url}")));
        assert_eq!(images[0].1.person_entity_id, Some(scene.person_id));

        let thumbnail_url = format!("{}/img.jpg", server.uri());
        let events =
            scene.handler.apply(&scene.gathered(true, false, author(thumbnail_url.clone())).await).await.unwrap();
        assert_eq!(events.sent::<ImageFoundData>()[0].1.source_uri, Some(format!("wikipedia://{thumbnail_url}")));
        scene.world.close().await;
    }

    #[tokio::test]
    async fn an_existing_birth_year_of_an_author_is_kept() {
        let Some(scene) = Scene::with(&[], Some("BOOK")).await else { return };
        scene.world.update("person_entity", scene.person_id, &[("birth_year", V::from(1900))]).await;
        let before = scene.person().await;
        let found = Found::Author(AuthorInfo {
            bios: vec![],
            bio_sources: vec![],
            photo_url: None,
            birth_year: Some(1967),
            source_key: "OL1A".into(),
        });

        let events = scene.handler.apply(&scene.gathered(false, false, found).await).await.unwrap();

        assert_eq!(scene.person().await, before);
        assert!(scene.metadata().await.is_empty());
        assert!(events.sent::<ImageFoundData>().is_empty());
        scene.world.close().await;
    }

    #[tokio::test]
    async fn does_nothing_when_no_author_is_found() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/search/authors.json"))
            .respond_with(json(r#"{"docs":[]}"#))
            .expect(1)
            .mount(&server)
            .await;
        let Some(scene) =
            Scene::with(&[("app.ister.worker.openlibrary.base", &server.uri())], Some("BOOK")).await else {
            return;
        };

        let events = scene.handler.run(&message(scene.person_id)).await.unwrap();

        assert!(events.is_empty());
        assert!(scene.metadata().await.is_empty());
        scene.world.close().await;
    }
}
