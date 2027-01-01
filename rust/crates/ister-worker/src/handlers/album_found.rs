//! Gives an album its cover and its description, both from MusicBrainz.

use std::sync::Arc;

use async_trait::async_trait;
use ister_core::HandlerError;
use ister_core::activity;
use ister_core::messaging::Handler;
use ister_db::rows::{Album, Metadata};
use ister_wire::EventType;
use ister_wire::enums::{ImageType, SearchEntityType};
use ister_wire::messages::AlbumFoundData;
use uuid::Uuid;

use crate::deps::WorkerDeps;
use crate::events::ImageOwner;
use crate::images::NewImage;
use crate::musicbrainz::AlbumInfo;
use crate::outbox::Events;
use crate::store::{self, NewMetadata};

const OWNER: &str = "album_entity_id";
/// The language a cover is filed under.
const IMAGE_LANGUAGE: &str = "eng";

/// An album and what MusicBrainz said about it. `cover_url` is only there when the album
/// needs a cover, `info` only when it has no description yet.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Gathered {
    pub album: Album,
    pub existing_metadata: Vec<Metadata>,
    pub cover_url: Option<String>,
    pub info: Option<AlbumInfo>,
}

pub struct AlbumFoundHandler {
    deps: Arc<WorkerDeps>,
}

impl AlbumFoundHandler {
    pub fn new(deps: Arc<WorkerDeps>) -> Self {
        Self { deps }
    }

    /// Does the work up to and including its commit; what it returns is published afterwards.
    pub async fn run(&self, message: &AlbumFoundData) -> Result<Events, HandlerError> {
        let Some(album_id) = message.album_id else {
            return Err(HandlerError::permanent("ALBUM_FOUND without an album id"));
        };
        match self.gather(album_id).await? {
            Some(gathered) => self.apply(&gathered).await,
            None => Ok(Events::new()),
        }
    }

    /// Reads the album and asks MusicBrainz everything before anything is saved: a refusal has
    /// the whole event run again. `None` when the album is gone.
    pub(crate) async fn gather(&self, album_id: Uuid) -> Result<Option<Gathered>, HandlerError> {
        let (album, artist_name, needs_cover, existing_metadata) = {
            let mut conn = self.deps.pool.acquire().await?;
            let Some(album) = store::find::<Album>(&mut conn, Album::TABLE, Album::COLUMNS, album_id).await? else {
                return Ok(None);
            };
            let artist_name: String = sqlx::query_scalar("select name from person_entity where id = $1")
                .bind(album.person_entity_id)
                .fetch_one(&mut *conn)
                .await?;
            // An image an administrator chose does not count: after a forced refresh it is the
            // only row left, and the automatic cover is still to be fetched next to it.
            let needs_cover = store::images_of(&mut conn, OWNER, album.id).await?.iter().all(|image| image.selected);
            let existing_metadata = store::metadata_of(&mut conn, OWNER, album.id).await?;
            (album, artist_name, needs_cover, existing_metadata)
        };
        activity::context("album", &album.id.to_string(), &format!("{artist_name} – {}", album.name));
        activity::subject(album.name.clone());
        let has_description = existing_metadata
            .iter()
            .any(|metadata| metadata.description.as_deref().is_some_and(|description| !description.trim().is_empty()));

        let musicbrainz = &self.deps.musicbrainz;
        let cover_url = if needs_cover {
            let cover_url = musicbrainz.get_cover_art_url(&artist_name, &album.name).await?;
            if cover_url.is_none() {
                tracing::debug!("No cover art found on MusicBrainz for artist={artist_name} album={}", album.name);
            }
            cover_url
        } else {
            None
        };
        let info = if has_description { None } else { musicbrainz.get_album_info(&artist_name, &album.name).await? };
        Ok(Some(Gathered { album, existing_metadata, cover_url, info }))
    }

    /// Fetches the cover and writes the description, in one transaction.
    pub(crate) async fn apply(&self, gathered: &Gathered) -> Result<Events, HandlerError> {
        let album = &gathered.album;
        let mut events = Events::new();
        if let Some(url) = &gathered.cover_url {
            let source_uri = format!("MusicBrainz://{url}");
            let image = NewImage {
                url,
                image_type: ImageType::Cover,
                language: Some(IMAGE_LANGUAGE),
                source_uri: Some(&source_uri),
                owner: ImageOwner::Album(album.id),
                timeout: None,
            };
            let what = format!("cover art for album={}", album.name);
            self.deps.images.download_if_possible(&mut events, &image, &what).await?;
        }
        let Some(info) = &gathered.info else { return Ok(events) };

        let row = match gathered.existing_metadata.first() {
            None => NewMetadata {
                album_entity_id: Some(album.id),
                description: Some(info.description.clone()),
                source_uri: Some(format!("musicbrainz://album/{}", album.name)),
                ..Default::default()
            },
            // One row takes the place of all: what the first one said, and the description.
            Some(existing) => NewMetadata {
                album_entity_id: Some(album.id),
                title: existing.title.clone(),
                description: Some(info.description.clone()),
                released: existing.released,
                genre: existing.genre.clone(),
                language: existing.language.clone(),
                source_uri: existing.source_uri.clone(),
                ..Default::default()
            },
        };
        let mut tx = self.deps.pool.begin().await?;
        if !gathered.existing_metadata.is_empty() {
            let ids: Vec<Uuid> = gathered.existing_metadata.iter().map(|metadata| metadata.id).collect();
            store::delete_metadata(&mut tx, &ids).await?;
        }
        store::insert_metadata(&mut tx, &row).await?;
        tx.commit().await?;
        events.search_index(SearchEntityType::Album, album.id);
        Ok(events)
    }
}

#[async_trait]
impl Handler for AlbumFoundHandler {
    type Message = AlbumFoundData;

    fn handles(&self) -> EventType {
        EventType::AlbumFound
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
    use crate::testing::World;
    use chrono::NaiveDate;
    use ister_wire::messages::{ImageFoundData, SearchIndexRequestedData};
    use wiremock::matchers::{method, path, query_param_contains};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const RELEASE_GROUPS: &str = "/ws/2/release-group";

    fn message(album_id: Uuid) -> AlbumFoundData {
        AlbumFoundData { event_type: Some(EventType::AlbumFound), album_id: Some(album_id), ..Default::default() }
    }

    fn json(body: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_raw(body.as_bytes().to_vec(), "application/json")
    }

    struct Scene {
        world: World,
        server: MockServer,
        handler: AlbumFoundHandler,
        album_id: Uuid,
    }

    impl Scene {
        /// The album "Album" of "Artist", with MusicBrainz and the Cover Art Archive on one stub.
        async fn create() -> Option<Self> {
            let server = MockServer::start().await;
            let base = format!("{}/ws/2", server.uri());
            let covers = format!("{}/cover", server.uri());
            let world = World::with(&[
                ("app.ister.worker.musicbrainz.base", base.as_str()),
                ("app.ister.worker.musicbrainz.coverart-release-group-base", covers.as_str()),
            ])
            .await?;
            let library = world.library("MUSIC").await;
            let artist = world.person(Some(library), "Artist").await;
            let album_id = world.album(library, artist, "Album", 2020).await;
            let handler = AlbumFoundHandler::new(world.deps.clone());
            Some(Self { world, server, handler, album_id })
        }

        /// MusicBrainz knows the release group, with or without an annotation.
        async fn release_group(&self, annotation: Option<&str>) {
            let annotation = annotation.map(|text| format!(r#","annotation":{{"text":"{text}"}}"#)).unwrap_or_default();
            Mock::given(method("GET"))
                .and(path(RELEASE_GROUPS))
                .and(query_param_contains("query", "Album"))
                .respond_with(json(&format!(r#"{{"release-groups":[{{"id":"rg-1","title":"Album"{annotation}}}]}}"#)))
                .mount(&self.server)
                .await;
        }

        async fn nothing_known(&self) {
            Mock::given(method("GET"))
                .and(path(RELEASE_GROUPS))
                .respond_with(json(r#"{"release-groups":[]}"#))
                .mount(&self.server)
                .await;
            Mock::given(method("GET"))
                .and(path("/ws/2/release"))
                .respond_with(json(r#"{"releases":[]}"#))
                .mount(&self.server)
                .await;
        }

        async fn cover(&self, status: u16) {
            Mock::given(method("GET"))
                .and(path("/cover/rg-1/front"))
                .respond_with(ResponseTemplate::new(status).set_body_bytes(b"jpeg".to_vec()))
                .mount(&self.server)
                .await;
        }

        fn cover_url(&self) -> String {
            format!("{}/cover/rg-1/front", self.server.uri())
        }

        async fn metadata(&self) -> Vec<Metadata> {
            let mut conn = self.world.conn().await;
            store::metadata_of(&mut conn, OWNER, self.album_id).await.unwrap()
        }

        async fn existing_metadata(&self, row: NewMetadata) -> Uuid {
            let mut conn = self.world.conn().await;
            let row = NewMetadata { album_entity_id: Some(self.album_id), ..row };
            store::insert_metadata(&mut conn, &row).await.unwrap()
        }

        async fn requests(&self) -> usize {
            self.server.received_requests().await.unwrap_or_default().len()
        }
    }

    #[tokio::test]
    async fn handles_album_found() {
        let Some(scene) = Scene::create().await else { return };
        assert_eq!(scene.handler.handles(), EventType::AlbumFound);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn a_busy_musicbrainz_is_not_taken_for_nothing_found_and_writes_nothing() {
        let Some(scene) = Scene::create().await else { return };
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(503)).mount(&scene.server).await;

        let error = scene.handler.run(&message(scene.album_id)).await.unwrap_err();

        assert!(matches!(error, HandlerError::ProviderBusy(_)), "{error}");
        assert!(scene.metadata().await.is_empty());
        scene.world.close().await;
    }

    #[tokio::test]
    async fn does_nothing_when_the_album_is_not_found() {
        let Some(scene) = Scene::create().await else { return };

        let events = scene.handler.run(&message(Uuid::new_v4())).await.unwrap();

        assert!(events.is_empty());
        assert_eq!(scene.requests().await, 0);
        assert!(matches!(scene.handler.run(&AlbumFoundData::default()).await, Err(HandlerError::Permanent(_))));
        scene.world.close().await;
    }

    #[tokio::test]
    async fn downloads_the_cover_and_saves_metadata() {
        let Some(scene) = Scene::create().await else { return };
        scene.release_group(Some("A great album")).await;
        scene.cover(200).await;

        let events = scene.handler.run(&message(scene.album_id)).await.unwrap();

        let images = events.sent::<ImageFoundData>();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].1.image_type, Some(ImageType::Cover));
        assert_eq!(images[0].1.language.as_deref(), Some("eng"));
        assert_eq!(images[0].1.source_uri, Some(format!("MusicBrainz://{}", scene.cover_url())));
        assert_eq!(images[0].1.album_entity_id, Some(scene.album_id));
        let metadata = scene.metadata().await;
        assert_eq!(metadata.len(), 1);
        assert_eq!(metadata[0].description.as_deref(), Some("A great album"));
        assert_eq!(metadata[0].album_entity_id, Some(scene.album_id));
        assert_eq!(metadata[0].source_uri.as_deref(), Some("musicbrainz://album/Album"));
        let indexed = events.sent::<SearchIndexRequestedData>();
        assert_eq!(indexed.len(), 1);
        assert_eq!(indexed[0].1.entity_type, Some(SearchEntityType::Album));
        assert_eq!(indexed[0].1.entity_id, Some(scene.album_id));
        scene.world.close().await;
    }

    #[tokio::test]
    async fn a_failed_cover_download_is_swallowed_and_the_metadata_is_still_saved() {
        let Some(scene) = Scene::create().await else { return };
        scene.release_group(Some("A great album")).await;
        scene.cover(500).await;

        let events = scene.handler.run(&message(scene.album_id)).await.unwrap();

        assert!(events.sent::<ImageFoundData>().is_empty());
        assert_eq!(scene.metadata().await.len(), 1);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn the_cover_is_not_asked_for_when_an_image_exists() {
        let Some(scene) = Scene::create().await else { return };
        scene.world.image(OWNER, scene.album_id, "COVER", false).await;
        scene.nothing_known().await;

        let events = scene.handler.run(&message(scene.album_id)).await.unwrap();

        assert!(events.is_empty());
        assert!(scene.metadata().await.is_empty());
        // Only the search for the description.
        assert_eq!(scene.requests().await, 1);
        scene.world.close().await;
    }

    /// The image an administrator chose is not the automatic cover.
    #[tokio::test]
    async fn a_selected_image_does_not_count_as_a_cover() {
        let Some(scene) = Scene::create().await else { return };
        scene.world.image(OWNER, scene.album_id, "COVER", true).await;
        let described = NewMetadata { description: Some("Already there".into()), ..Default::default() };
        scene.existing_metadata(described).await;
        scene.release_group(None).await;
        scene.cover(200).await;

        let events = scene.handler.run(&message(scene.album_id)).await.unwrap();

        assert_eq!(events.sent::<ImageFoundData>().len(), 1);
        assert!(events.sent::<SearchIndexRequestedData>().is_empty());
        scene.world.close().await;
    }

    #[tokio::test]
    async fn musicbrainz_is_not_asked_when_cover_and_description_exist() {
        let Some(scene) = Scene::create().await else { return };
        scene.world.image(OWNER, scene.album_id, "COVER", false).await;
        let described = NewMetadata { description: Some("Already there".into()), ..Default::default() };
        let existing = scene.existing_metadata(described).await;

        let events = scene.handler.run(&message(scene.album_id)).await.unwrap();

        assert!(events.is_empty());
        assert_eq!(scene.requests().await, 0);
        let metadata = scene.metadata().await;
        assert_eq!(metadata.iter().map(|row| row.id).collect::<Vec<_>>(), vec![existing]);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn the_description_is_merged_into_existing_metadata_without_one() {
        let Some(scene) = Scene::create().await else { return };
        scene.world.image(OWNER, scene.album_id, "COVER", false).await;
        let existing = scene
            .existing_metadata(NewMetadata {
                title: Some("Album Title".into()),
                released: NaiveDate::from_ymd_opt(2020, 1, 1),
                genre: Some("Rock".into()),
                language: Some("eng".into()),
                source_uri: Some("tag://album".into()),
                ..Default::default()
            })
            .await;
        scene.release_group(Some("New description")).await;

        let events = scene.handler.run(&message(scene.album_id)).await.unwrap();

        let metadata = scene.metadata().await;
        assert_eq!(metadata.len(), 1);
        let saved = &metadata[0];
        assert_ne!(saved.id, existing);
        assert_eq!(saved.title.as_deref(), Some("Album Title"));
        assert_eq!(saved.description.as_deref(), Some("New description"));
        assert_eq!(saved.released, NaiveDate::from_ymd_opt(2020, 1, 1));
        assert_eq!(saved.genre.as_deref(), Some("Rock"));
        assert_eq!(saved.language.as_deref(), Some("eng"));
        assert_eq!(saved.source_uri.as_deref(), Some("tag://album"));
        assert_eq!(saved.album_entity_id, Some(scene.album_id));
        assert_eq!(events.sent::<SearchIndexRequestedData>().len(), 1);
        scene.world.close().await;
    }

    #[tokio::test]
    async fn nothing_is_saved_when_musicbrainz_has_nothing() {
        let Some(scene) = Scene::create().await else { return };
        scene.nothing_known().await;

        let events = scene.handler.run(&message(scene.album_id)).await.unwrap();

        assert!(events.is_empty());
        assert!(scene.metadata().await.is_empty());
        scene.world.close().await;
    }
}
