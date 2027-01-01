//! Gives a photo with coordinates its place name.
//!
//! A photo taken within about 50 m of one that already has a place takes that place without a
//! request: a holiday is thousands of photos in a handful of spots, so the geocoder is asked
//! once per spot, not once per photo.
//!
//! The geocoder is an optional outside service, so its absence is never an error here: with
//! none configured the event is consumed and dropped, and when it does not answer the photo is
//! left without `place_lookup_at` for the daily backfill instead of being retried into the
//! dead-letter queue.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ister_core::HandlerError;
use ister_core::activity;
use ister_core::messaging::Handler;
use ister_wire::EventType;
use ister_wire::messages::PhotoPlaceLookupData;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::deps::WorkerDeps;
use crate::outbox::Events;
use crate::photoplace::Place;

/// What the lookup needs to know of a photo.
#[derive(Debug, sqlx::FromRow)]
struct Asset {
    file_name: String,
    latitude: Option<f64>,
    longitude: Option<f64>,
    photo_place_entity_id: Option<Uuid>,
}

pub struct PhotoPlaceLookupHandler {
    deps: Arc<WorkerDeps>,
}

impl PhotoPlaceLookupHandler {
    pub fn new(deps: Arc<WorkerDeps>) -> Self {
        Self { deps }
    }

    /// Does the work up to and including its commit; what it returns is published afterwards.
    pub async fn run(&self, message: &PhotoPlaceLookupData) -> Result<Events, HandlerError> {
        let Some(geocoder) = &self.deps.geocoder else {
            return Ok(Events::new());
        };
        let asset_id =
            message.photo_asset_entity_uuid.ok_or_else(|| HandlerError::permanent("place lookup without a photo id"))?;
        let mut conn = self.deps.pool.acquire().await?;
        let asset: Option<Asset> = sqlx::query_as(
            "select file_name, latitude, longitude, photo_place_entity_id from photo_asset_entity where id = $1",
        )
        .bind(asset_id)
        .fetch_optional(&mut *conn)
        .await?;
        let Some(asset) = asset else {
            return Ok(Events::new());
        };
        let (Some(latitude), Some(longitude), None) = (asset.latitude, asset.longitude, asset.photo_place_entity_id)
        else {
            return Ok(Events::new());
        };
        activity::subject(asset.file_name.clone());

        if let Some(nearby) = nearby_place_id(&mut conn, latitude, longitude).await? {
            store(&mut conn, asset_id, Some(nearby)).await?;
            return Ok(Events::new());
        }
        // The connection is not held while the geocoder is waited for.
        drop(conn);
        let place = match geocoder.reverse(latitude, longitude).await {
            Ok(place) => place,
            Err(error) => {
                tracing::warn!("No place for {} yet, the geocoder did not answer: {error}", asset.file_name);
                return Ok(Events::new());
            }
        };
        let place_id = match place {
            Some(place) => {
                let mut tx = self.deps.pool.begin().await?;
                let id = place_for(&mut tx, &place, latitude, longitude).await?;
                tx.commit().await?;
                Some(id)
            }
            None => None,
        };
        let mut conn = self.deps.pool.acquire().await?;
        store(&mut conn, asset_id, place_id).await?;
        Ok(Events::new())
    }
}

/// A place another photo taken within about 50 m already has.
async fn nearby_place_id(conn: &mut PgConnection, latitude: f64, longitude: f64) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        "select a.photo_place_entity_id from photo_asset_entity a
         where a.photo_place_entity_id is not null
           and a.latitude between $1 - 0.0005 and $1 + 0.0005
           and a.longitude between $2 - 0.0005 and $2 + 0.0005
         limit 1",
    )
    .bind(latitude)
    .bind(longitude)
    .fetch_optional(conn)
    .await
}

/// The row of this place: the one with the same name, state and country code, or a new one at
/// the coordinates of the photo that first named it.
async fn place_for(conn: &mut PgConnection, place: &Place, latitude: f64, longitude: f64) -> sqlx::Result<Uuid> {
    let known: Option<Uuid> = sqlx::query_scalar(
        "select id from photo_place_entity
         where name = $1 and coalesce(state, '') = coalesce($2, '') and coalesce(country_code, '') = coalesce($3, '')
         order by date_created, id
         limit 1",
    )
    .bind(&place.name)
    .bind(&place.state)
    .bind(&place.country_code)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(id) = known {
        return Ok(id);
    }
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into photo_place_entity
           (id, date_created, date_updated, name, state, country, country_code, latitude, longitude)
         values ($1, $2, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(Utc::now())
    .bind(&place.name)
    .bind(&place.state)
    .bind(&place.country)
    .bind(&place.country_code)
    .bind(latitude)
    .bind(longitude)
    .execute(conn)
    .await?;
    Ok(id)
}

/// Marks the photo as looked up, with the place that was found, if any: a photo where nothing
/// is known is not asked for again every night.
async fn store(conn: &mut PgConnection, asset_id: Uuid, place_id: Option<Uuid>) -> sqlx::Result<()> {
    sqlx::query(
        "update photo_asset_entity set photo_place_entity_id = $2, place_lookup_at = $3, date_updated = $3
         where id = $1",
    )
    .bind(asset_id)
    .bind(place_id)
    .bind(Utc::now())
    .execute(conn)
    .await?;
    Ok(())
}

#[async_trait]
impl Handler for PhotoPlaceLookupHandler {
    type Message = PhotoPlaceLookupData;

    fn handles(&self) -> EventType {
        EventType::PhotoPlaceLookup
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
    use chrono::DateTime;
    use ister_db::rows::PhotoPlace;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const AMSTERDAM: &str = r#"{"features":[{"properties":{"type":"house","city":"Amsterdam",
        "state":"Noord-Holland","country":"Nederland","countrycode":"nl"}}]}"#;

    struct Fixture {
        world: World,
        geocoder: MockServer,
        directory: Uuid,
        root: Uuid,
    }

    impl Fixture {
        async fn create() -> Option<Self> {
            let geocoder = MockServer::start().await;
            let url = geocoder.uri();
            Self::with_geocoder_at(geocoder, &url).await
        }

        async fn with_geocoder_at(geocoder: MockServer, url: &str) -> Option<Self> {
            let world = World::with(&[("app.ister.photos.geocoder.url", url)]).await?;
            let library = world.library("PHOTO").await;
            let directory = world.directory("photos-1", Some(library)).await;
            let root = world
                .insert("photo_root_entity", &[("directory_entity_id", V::from(directory)), ("name", V::from("anna"))])
                .await;
            Some(Self { world, geocoder, directory, root })
        }

        async fn photo(&self, latitude: Option<f64>, longitude: Option<f64>, place: Option<Uuid>) -> Uuid {
            let name = format!("IMG_{}.jpg", Uuid::new_v4().simple());
            let id = self
                .world
                .insert(
                    "photo_asset_entity",
                    &[
                        ("directory_entity_id", V::from(self.directory)),
                        ("path", V::from(format!("/media/photos-1/anna/{name}"))),
                        ("photo_root_entity_id", V::from(self.root)),
                        ("folder", V::from("anna")),
                        ("file_name", V::from(name)),
                        ("kind", V::from("PHOTO")),
                        ("taken_at", V::from(Utc::now())),
                        ("latitude", latitude.map_or(V::Null, V::from)),
                        ("longitude", longitude.map_or(V::Null, V::from)),
                        ("photo_place_entity_id", V::from(place)),
                    ],
                )
                .await;
            id
        }

        async fn place(&self, name: &str, state: Option<&str>, country_code: Option<&str>) -> Uuid {
            self.world
                .insert(
                    "photo_place_entity",
                    &[
                        ("name", V::from(name)),
                        ("state", state.map_or(V::Null, V::from)),
                        ("country_code", country_code.map_or(V::Null, V::from)),
                        ("latitude", V::from(1.0)),
                        ("longitude", V::from(2.0)),
                    ],
                )
                .await
        }

        /// The place and the moment of the lookup the photo's row has.
        async fn looked_up(&self, photo: Uuid) -> (Option<Uuid>, Option<DateTime<Utc>>) {
            sqlx::query_as("select photo_place_entity_id, place_lookup_at from photo_asset_entity where id = $1")
                .bind(photo)
                .fetch_one(self.world.pool())
                .await
                .unwrap()
        }

        async fn answers(&self, status: u16, body: &str) {
            Mock::given(method("GET"))
                .and(path("/reverse"))
                .and(query_param("lat", "52.300000"))
                .and(query_param("lon", "4.900000"))
                .respond_with(ResponseTemplate::new(status).set_body_string(body))
                .mount(&self.geocoder)
                .await;
        }

        async fn requests(&self) -> usize {
            self.geocoder.received_requests().await.unwrap().len()
        }

        async fn handle(&self, photo: Uuid) {
            let events = PhotoPlaceLookupHandler::new(self.world.deps.clone()).run(&event(photo)).await.unwrap();
            assert!(events.is_empty());
        }
    }

    fn event(photo: Uuid) -> PhotoPlaceLookupData {
        PhotoPlaceLookupData {
            event_type: Some(EventType::PhotoPlaceLookup),
            photo_asset_entity_uuid: Some(photo),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn it_handles_the_place_lookup() {
        let Some(world) = World::create().await else { return };
        assert_eq!(PhotoPlaceLookupHandler::new(world.deps.clone()).handles(), EventType::PhotoPlaceLookup);
        world.close().await;
    }

    #[tokio::test]
    async fn without_a_geocoder_the_event_is_dropped() {
        let Some(world) = World::with(&[("app.ister.photos.geocoder.url", " ")]).await else { return };
        // Not even the photo is looked at: an id that names nothing, and a message without one.
        let handler = PhotoPlaceLookupHandler::new(world.deps.clone());
        assert!(handler.run(&event(Uuid::new_v4())).await.unwrap().is_empty());
        assert!(handler.run(&PhotoPlaceLookupData::default()).await.unwrap().is_empty());
        world.close().await;
    }

    #[tokio::test]
    async fn a_photo_that_is_gone_has_no_coordinates_or_has_a_place_is_left_alone() {
        let Some(fixture) = Fixture::create().await else { return };
        let known = fixture.place("Amsterdam", None, Some("NL")).await;
        let without_latitude = fixture.photo(None, Some(4.9), None).await;
        let without_longitude = fixture.photo(Some(52.3), None, None).await;
        // Far from the others, so that it is no neighbour of them.
        let with_place = fixture.photo(Some(10.0), Some(10.0), Some(known)).await;

        fixture.handle(Uuid::new_v4()).await;
        fixture.handle(without_latitude).await;
        fixture.handle(without_longitude).await;
        fixture.handle(with_place).await;

        assert_eq!(fixture.requests().await, 0);
        assert_eq!(fixture.looked_up(without_latitude).await, (None, None));
        assert_eq!(fixture.looked_up(without_longitude).await, (None, None));
        assert_eq!(fixture.looked_up(with_place).await, (Some(known), None));
        let handler = PhotoPlaceLookupHandler::new(fixture.world.deps.clone());
        assert!(matches!(
            handler.run(&PhotoPlaceLookupData::default()).await,
            Err(HandlerError::Permanent(_))
        ));
        fixture.world.close().await;
    }

    #[tokio::test]
    async fn a_photo_next_to_one_with_a_place_takes_that_place_without_asking_the_geocoder() {
        let Some(fixture) = Fixture::create().await else { return };
        let nearby = fixture.place("Amsterdam", None, Some("NL")).await;
        fixture.photo(Some(52.3003), Some(4.8997), Some(nearby)).await;
        let photo = fixture.photo(Some(52.3), Some(4.9), None).await;

        fixture.handle(photo).await;

        let (place, at) = fixture.looked_up(photo).await;
        assert_eq!(place, Some(nearby));
        assert!(at.is_some());
        assert_eq!(fixture.requests().await, 0);
        fixture.world.close().await;
    }

    #[tokio::test]
    async fn a_new_place_is_stored_with_the_coordinates_of_the_photo() {
        let Some(fixture) = Fixture::create().await else { return };
        // Too far away to be a neighbour.
        let elsewhere = fixture.place("Utrecht", None, Some("NL")).await;
        fixture.photo(Some(52.09), Some(5.12), Some(elsewhere)).await;
        fixture.answers(200, AMSTERDAM).await;
        let photo = fixture.photo(Some(52.3), Some(4.9), None).await;

        fixture.handle(photo).await;

        let (place, at) = fixture.looked_up(photo).await;
        assert!(at.is_some());
        let stored: PhotoPlace =
            fixture.world.row(PhotoPlace::TABLE, PhotoPlace::COLUMNS, place.expect("a place")).await;
        assert_eq!(stored.name, "Amsterdam");
        assert_eq!(stored.state.as_deref(), Some("Noord-Holland"));
        assert_eq!(stored.country.as_deref(), Some("Nederland"));
        assert_eq!(stored.country_code.as_deref(), Some("NL"));
        assert_eq!(stored.latitude, 52.3);
        assert_eq!(stored.longitude, 4.9);
        assert_eq!(fixture.requests().await, 1);
        fixture.world.close().await;
    }

    #[tokio::test]
    async fn a_place_that_is_known_already_is_used_again() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture.place("Amsterdam", Some("Elsewhere"), Some("NL")).await;
        let known = fixture.place("Amsterdam", None, Some("NL")).await;
        fixture
            .answers(
                200,
                r#"{"features":[{"properties":{"city":"Amsterdam","country":"Nederland","countrycode":"NL"}}]}"#,
            )
            .await;
        let photo = fixture.photo(Some(52.3), Some(4.9), None).await;

        fixture.handle(photo).await;

        assert_eq!(fixture.looked_up(photo).await.0, Some(known));
        assert_eq!(fixture.world.count("select count(*) from photo_place_entity", None).await, 2);
        fixture.world.close().await;
    }

    #[tokio::test]
    async fn where_the_geocoder_knows_no_place_the_photo_is_marked_as_looked_up() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture.answers(200, r#"{"features":[]}"#).await;
        let photo = fixture.photo(Some(52.3), Some(4.9), None).await;

        fixture.handle(photo).await;

        let (place, at) = fixture.looked_up(photo).await;
        assert_eq!(place, None);
        assert!(at.is_some(), "not asked again every night");
        fixture.world.close().await;
    }

    #[tokio::test]
    async fn a_geocoder_that_does_not_answer_leaves_the_photo_for_the_backfill() {
        let Some(fixture) = Fixture::create().await else { return };
        fixture.answers(503, "busy").await;
        let photo = fixture.photo(Some(52.3), Some(4.9), None).await;

        fixture.handle(photo).await;
        assert_eq!(fixture.looked_up(photo).await, (None, None));
        fixture.world.close().await;

        // Nothing listens at all.
        let Some(fixture) = Fixture::with_geocoder_at(MockServer::start().await, crate::testing::NOWHERE).await else {
            return;
        };
        let photo = fixture.photo(Some(52.3), Some(4.9), None).await;

        fixture.handle(photo).await;

        assert_eq!(fixture.looked_up(photo).await, (None, None));
        assert_eq!(fixture.world.count("select count(*) from photo_place_entity", None).await, 0);
        fixture.world.close().await;
    }
}
