//! The requests Typesense receives, and what is made of its answers.

mod common;

use common::{body_of, client, requests};
use ister_search::{SearchDocument, SearchQueryService, TypesenseError};
use ister_wire::enums::SearchEntityType;
use serde_json::json;
use uuid::Uuid;
use wiremock::matchers::{body_string, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn document(id: &str, entity_type: SearchEntityType, title: &str) -> SearchDocument {
    SearchDocument::builder().id(id).entity_type(entity_type).title(title).build()
}

fn json_answer(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body.to_string(), "application/json")
}

#[tokio::test]
async fn search_sends_query_parameters_and_api_key() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/collections/media/documents/search"))
        .and(header("X-TYPESENSE-API-KEY", "test-key"))
        .and(query_param("q", "matrix"))
        .and(query_param("query_by", "title,context,title_en,description_en,genre_en,title_nl,description_nl,genre_nl"))
        .and(query_param("query_by_weights", "8,4,5,1,1,5,1,1"))
        .and(query_param("per_page", "5"))
        .respond_with(json_answer(r#"{"hits": [{"document": {"id": "abc", "type": "MOVIE"}}]}"#))
        .expect(1)
        .mount(&server)
        .await;

    let answer = client(&server).search("media", "matrix", 5, None, None).await.unwrap().unwrap();

    assert_eq!(answer["hits"][0]["document"]["id"], json!("abc"));
    assert_eq!(
        requests(&server).await,
        ["GET /collections/media/documents/search?q=matrix\
          &query_by=title,context,title_en,description_en,genre_en,title_nl,description_nl,genre_nl\
          &query_by_weights=8,4,5,1,1,5,1,1&per_page=5"]
    );
}

#[tokio::test]
async fn create_collection_builds_per_language_locale_fields() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/collections"))
        .and(header("content-type", "application/json"))
        .and(header("X-TYPESENSE-API-KEY", "test-key"))
        .respond_with(json_answer("{}"))
        .expect(1)
        .mount(&server)
        .await;

    client(&server).create_collection("media_v1").await.unwrap();

    let body = body_of(&server, 0).await;
    for part in [
        "\"name\": \"media_v1\"",
        "\"description_en\"",
        "\"description_nl\"",
        "\"title_en\"",
        "\"genre_nl\"",
        "\"locale\": \"nl\"",
    ] {
        assert!(body.contains(part), "{part} in {body}");
    }
    assert_eq!(body, client(&server).schema("media_v1"));
}

#[tokio::test]
async fn search_with_library_id_adds_filter() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(json_answer(r#"{"hits": []}"#)).mount(&server).await;
    let library_id = Uuid::new_v4();

    client(&server).search("media", "matrix", 5, Some(library_id), None).await.unwrap();

    let sent = requests(&server).await;
    assert!(sent[0].ends_with(&format!("&filter_by=libraryId:%3D{library_id}")), "{sent:?}");
}

#[tokio::test]
async fn search_without_a_library_is_restricted_to_the_allowed_ones() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(json_answer(r#"{"hits": []}"#)).mount(&server).await;
    let (one, two) = (Uuid::new_v4(), Uuid::new_v4());
    let subject = client(&server);

    subject.search("media", "tom & jerry", 5, None, Some(&[one, two])).await.unwrap();
    subject.search("media", "matrix", 5, None, Some(&[])).await.unwrap();

    let sent = requests(&server).await;
    assert!(sent[0].contains("?q=tom%20%26%20jerry&"), "{sent:?}");
    assert!(sent[0].ends_with(&format!("&filter_by=libraryId:%3D%5B{one},{two}%5D")), "{sent:?}");
    assert!(sent[1].ends_with("&filter_by=libraryId:%3D%5B%5D"), "{sent:?}");
}

#[tokio::test]
async fn import_documents_sends_json_lines() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/collections/media_v1/documents/import"))
        .and(query_param("action", "upsert"))
        .and(header("content-type", "text/plain"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{\"success\":true}\n{\"success\":true}"))
        .expect(1)
        .mount(&server)
        .await;

    client(&server)
        .import_documents(
            "media_v1",
            &[document("1", SearchEntityType::Movie, "One"), document("2", SearchEntityType::Show, "Two")],
        )
        .await
        .unwrap();

    assert_eq!(
        body_of(&server, 0).await,
        "{\"id\":\"1\",\"type\":\"MOVIE\",\"title\":\"One\"}\n{\"id\":\"2\",\"type\":\"SHOW\",\"title\":\"Two\"}"
    );
}

#[tokio::test]
async fn import_documents_omits_null_fields() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{\"success\":true}"))
        .mount(&server)
        .await;
    let document = SearchDocument::builder()
        .id("1")
        .entity_type(SearchEntityType::Movie)
        .title("One")
        .context(None)
        .year(None)
        .library_id(None)
        .localized("description", "en", None)
        .build();

    client(&server).import_documents("media_v1", &[document]).await.unwrap();

    assert!(!body_of(&server, 0).await.contains("null"));
}

#[tokio::test]
async fn import_documents_tolerates_failed_lines() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string("{\"success\":true}\n{\"success\":false,\"error\":\"bad\"}"),
        )
        .expect(1)
        .mount(&server)
        .await;

    client(&server)
        .import_documents(
            "media_v1",
            &[document("1", SearchEntityType::Movie, "One"), document("2", SearchEntityType::Show, "Two")],
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn delete_document_ignores_not_found() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path("/collections/media/documents/gone"))
        .respond_with(ResponseTemplate::new(404).set_body_raw("{}", "application/json"))
        .expect(1)
        .mount(&server)
        .await;

    client(&server).delete_document("media", "gone").await.unwrap();
}

#[tokio::test]
async fn delete_document_fails_on_any_other_refusal() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE")).respond_with(ResponseTemplate::new(503)).mount(&server).await;

    let error = client(&server).delete_document("media", "gone").await.unwrap_err();

    assert!(matches!(error, TypesenseError::Status { status, .. } if status.as_u16() == 503), "{error}");
    assert!(!error.is_not_found());
}

#[tokio::test]
async fn alias_target_is_none_on_not_found() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/aliases/media"))
        .respond_with(ResponseTemplate::new(404).set_body_raw("{}", "application/json"))
        .mount(&server)
        .await;

    assert_eq!(client(&server).alias_target("media").await.unwrap(), None);
}

#[tokio::test]
async fn alias_target_is_the_collection_name() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/aliases/media"))
        .respond_with(json_answer(r#"{"name": "media", "collection_name": "media_v1"}"#))
        .mount(&server)
        .await;

    assert_eq!(client(&server).alias_target("media").await.unwrap().as_deref(), Some("media_v1"));
}

#[tokio::test]
async fn alias_target_fails_when_typesense_fails() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(500)).mount(&server).await;

    assert!(client(&server).alias_target("media").await.is_err());
}

#[tokio::test]
async fn list_collection_names_parses_names() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/collections"))
        .respond_with(json_answer(r#"[{"name": "media_v1"}, {"name": "media_v2"}]"#))
        .mount(&server)
        .await;

    assert_eq!(client(&server).list_collection_names().await.unwrap(), ["media_v1", "media_v2"]);
}

#[tokio::test]
async fn list_collection_names_is_empty_on_an_empty_body() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/collections")).respond_with(ResponseTemplate::new(200)).mount(&server).await;

    assert!(client(&server).list_collection_names().await.unwrap().is_empty());
    assert_eq!(requests(&server).await, ["GET /collections"]);
}

#[tokio::test]
async fn upsert_alias_points_alias_at_collection() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/aliases/media"))
        .and(header("X-TYPESENSE-API-KEY", "test-key"))
        .and(header("content-type", "application/json"))
        .and(body_string("{\"collection_name\": \"media_v2\"}"))
        .respond_with(json_answer("{}"))
        .expect(1)
        .mount(&server)
        .await;

    client(&server).upsert_alias("media", "media_v2").await.unwrap();
}

#[tokio::test]
async fn drop_collection_deletes_collection() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path("/collections/media_v1"))
        .respond_with(json_answer("{}"))
        .expect(1)
        .mount(&server)
        .await;

    client(&server).drop_collection("media_v1").await.unwrap();
}

#[tokio::test]
async fn upsert_document_posts_document_to_collection() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/collections/media/documents"))
        .and(query_param("action", "upsert"))
        .and(header("content-type", "application/json"))
        .respond_with(json_answer("{}"))
        .expect(1)
        .mount(&server)
        .await;

    client(&server).upsert_document("media", &document("abc", SearchEntityType::Movie, "The Matrix")).await.unwrap();

    let body = body_of(&server, 0).await;
    assert!(body.contains("\"id\":\"abc\""), "{body}");
    assert!(body.contains("\"title\":\"The Matrix\""), "{body}");
    assert_eq!(requests(&server).await, ["POST /collections/media/documents?action=upsert"]);
}

#[tokio::test]
async fn a_refusal_and_an_unreachable_typesense_are_errors() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400).set_body_string("bad schema"))
        .mount(&server)
        .await;
    let subject = client(&server);

    let refused = subject.create_collection("media_v1").await.unwrap_err();
    assert!(matches!(&refused, TypesenseError::Status { body, .. } if body == "bad schema"), "{refused}");

    let nowhere = ister_search::TypesenseProperties { port: 1, ..common::properties(&server, true) };
    let subject = ister_search::TypesenseClient::new(&nowhere, common::languages());
    let unreachable = subject.create_collection("media_v1").await.unwrap_err();
    assert!(matches!(unreachable, TypesenseError::Transport { .. }), "{unreachable}");
}

fn query_service(server: &MockServer) -> SearchQueryService {
    SearchQueryService::new(client(server), common::properties(server, true))
}

#[tokio::test]
async fn search_maps_hits_to_typed_ids_in_order() {
    let server = MockServer::start().await;
    let (movie_id, show_id) = (Uuid::new_v4(), Uuid::new_v4());
    let answer = format!(
        r#"{{"hits": [
            {{"document": {{"id": "{movie_id}", "type": "MOVIE", "title": "The Matrix"}}}},
            {{"document": {{"id": "{show_id}", "type": "SHOW", "title": "The Matrix Show"}}}}
        ]}}"#
    );
    Mock::given(method("GET"))
        .and(path("/collections/media/documents/search"))
        .and(query_param("q", "matrix"))
        .and(query_param("per_page", "10"))
        .respond_with(json_answer(&answer))
        .expect(1)
        .mount(&server)
        .await;
    let subject = query_service(&server);

    let hits = subject.search("matrix", 10, None, None).await.unwrap();

    assert_eq!(
        hits,
        [
            ister_search::SearchHit { entity_type: SearchEntityType::Movie, entity_id: movie_id },
            ister_search::SearchHit { entity_type: SearchEntityType::Show, entity_id: show_id },
        ]
    );
    assert!(subject.is_enabled());
    assert!(!requests(&server).await[0].contains("filter_by"));
}

#[tokio::test]
async fn search_is_empty_when_there_are_no_hits() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(json_answer(r#"{"hits": []}"#)).mount(&server).await;

    assert!(query_service(&server).search("nothing", 10, None, None).await.unwrap().is_empty());
}

#[tokio::test]
async fn search_is_empty_on_an_empty_answer_and_passes_the_libraries_on() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
    let library = Uuid::new_v4();

    assert!(query_service(&server).search("nothing", 10, None, Some(&[library])).await.unwrap().is_empty());
    assert!(requests(&server).await[0].ends_with(&format!("&filter_by=libraryId:%3D%5B{library}%5D")));
}

#[tokio::test]
async fn a_hit_of_an_unknown_type_or_without_an_id_fails_the_search() {
    for document in [r#"{"id": "not-a-uuid", "type": "MOVIE"}"#, r#"{"type": "MOVIE"}"#] {
        let server = MockServer::start().await;
        let answer = format!(r#"{{"hits": [{{"document": {document}}}]}}"#);
        Mock::given(method("GET")).respond_with(json_answer(&answer)).mount(&server).await;
        let error = query_service(&server).search("matrix", 10, None, None).await.unwrap_err();
        assert!(matches!(error, TypesenseError::Hit(_)), "{error}");
    }
    let server = MockServer::start().await;
    let answer = format!(r#"{{"hits": [{{"document": {{"id": "{}", "type": "PLAYLIST"}}}}]}}"#, Uuid::new_v4());
    Mock::given(method("GET")).respond_with(json_answer(&answer)).mount(&server).await;
    assert!(query_service(&server).search("matrix", 10, None, None).await.is_err());
}
