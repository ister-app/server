//! The two consumers: what they ask of the index, and that they ask nothing with search off.

mod common;

use std::sync::Arc;

use common::{requests, service};
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_db::testing::TestDb;
use ister_search::{SearchIndexRequestedHandler, SearchReindexRequestedHandler, listeners};
use ister_wire::EventType;
use ister_wire::enums::{SearchEntityType, SearchIndexAction};
use ister_wire::messages::{SearchIndexRequestedData, SearchReindexRequestedData};
use uuid::Uuid;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn typesense() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_raw("[]", "application/json"))
        .mount(&server)
        .await;
    server
}

fn index_request(entity_type: SearchEntityType, id: Uuid, action: SearchIndexAction) -> SearchIndexRequestedData {
    SearchIndexRequestedData {
        event_type: Some(EventType::SearchIndexRequested),
        entity_type: Some(entity_type),
        entity_id: Some(id),
        action: Some(action),
        ..SearchIndexRequestedData::default()
    }
}

fn reindex_request() -> SearchReindexRequestedData {
    SearchReindexRequestedData { event_type: Some(EventType::SearchReindexRequested), ..Default::default() }
}

#[tokio::test]
async fn handles_their_events_on_their_queues() {
    let server = typesense().await;
    let service = Arc::new(service(common::no_database(), &server, true));
    assert_eq!(SearchIndexRequestedHandler::new(service.clone()).handles(), EventType::SearchIndexRequested);
    assert_eq!(SearchReindexRequestedHandler::new(service.clone()).handles(), EventType::SearchReindexRequested);

    let listeners = listeners(service, 3);
    assert_eq!(listeners.len(), 2);
    assert_eq!(listeners[0].event(), EventType::SearchIndexRequested);
    assert_eq!(listeners[0].queues(), ["app.ister.server.SearchIndexRequested"]);
    assert_eq!(listeners[1].event(), EventType::SearchReindexRequested);
    assert_eq!(listeners[1].queues(), ["app.ister.server.SearchReindexRequested"]);
}

#[tokio::test]
async fn upsert_action_upserts() {
    let Some(db) = TestDb::create().await else { return };
    let server = typesense().await;
    let library = common::library(&db.pool, "MOVIE").await;
    let movie = common::movie(&db.pool, library, "The Matrix", 1999).await;
    let subject = SearchIndexRequestedHandler::new(Arc::new(service(db.pool.clone(), &server, true)));

    subject.handle(index_request(SearchEntityType::Movie, movie, SearchIndexAction::Upsert)).await.unwrap();

    assert_eq!(requests(&server).await, ["POST /collections/media/documents?action=upsert"]);
    assert!(common::body_of(&server, 0).await.contains(&movie.to_string()));
    db.close().await;
}

#[tokio::test]
async fn delete_action_deletes() {
    let server = typesense().await;
    let subject = SearchIndexRequestedHandler::new(Arc::new(service(common::no_database(), &server, true)));
    let id = Uuid::new_v4();

    subject.handle(index_request(SearchEntityType::Track, id, SearchIndexAction::Delete)).await.unwrap();

    assert_eq!(requests(&server).await, [format!("DELETE /collections/media/documents/{id}")]);
}

#[tokio::test]
async fn skips_event_when_typesense_is_disabled() {
    let server = typesense().await;
    let subject = SearchIndexRequestedHandler::new(Arc::new(service(common::no_database(), &server, false)));

    subject.handle(index_request(SearchEntityType::Movie, Uuid::new_v4(), SearchIndexAction::Upsert)).await.unwrap();
    subject.handle(index_request(SearchEntityType::Movie, Uuid::new_v4(), SearchIndexAction::Delete)).await.unwrap();
    // Not even a message that could not be handled is looked at.
    subject.handle(SearchIndexRequestedData::default()).await.unwrap();

    assert!(requests(&server).await.is_empty());
}

#[tokio::test]
async fn a_request_that_misses_a_value_is_refused_for_good() {
    let server = typesense().await;
    let subject = SearchIndexRequestedHandler::new(Arc::new(service(common::no_database(), &server, true)));
    let complete = index_request(SearchEntityType::Movie, Uuid::new_v4(), SearchIndexAction::Upsert);

    for incomplete in [
        SearchIndexRequestedData { action: None, ..complete.clone() },
        SearchIndexRequestedData { entity_id: None, ..complete.clone() },
        SearchIndexRequestedData { entity_type: None, ..complete.clone() },
    ] {
        let error = subject.handle(incomplete).await.unwrap_err();
        assert!(matches!(error, HandlerError::Permanent(_)), "{error}");
    }
    assert!(requests(&server).await.is_empty());

    // A delete needs no type.
    let delete = SearchIndexRequestedData { entity_type: None, action: Some(SearchIndexAction::Delete), ..complete };
    subject.handle(delete).await.unwrap();
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn a_typesense_that_fails_has_the_message_tried_again() {
    let server = MockServer::start().await;
    Mock::given(any()).respond_with(ResponseTemplate::new(500)).mount(&server).await;
    let subject = SearchIndexRequestedHandler::new(Arc::new(service(common::no_database(), &server, true)));

    let request = index_request(SearchEntityType::Movie, Uuid::new_v4(), SearchIndexAction::Delete);
    let error = subject.handle(request).await.unwrap_err();

    assert!(error.is_retryable(), "{error}");
}

#[tokio::test]
async fn reindex_handler_triggers_reindex() {
    let Some(db) = TestDb::create().await else { return };
    let server = typesense().await;
    let subject = SearchReindexRequestedHandler::new(Arc::new(service(db.pool.clone(), &server, true)));

    subject.handle(reindex_request()).await.unwrap();

    // An empty database: a collection, its alias, and a look for older collections.
    assert_eq!(requests(&server).await, ["POST /collections", "PUT /aliases/media", "GET /collections"]);
    db.close().await;
}

#[tokio::test]
async fn reindex_handler_skips_when_typesense_is_disabled() {
    let server = typesense().await;
    let subject = SearchReindexRequestedHandler::new(Arc::new(service(common::no_database(), &server, false)));

    subject.handle(reindex_request()).await.unwrap();

    assert!(requests(&server).await.is_empty());
}
