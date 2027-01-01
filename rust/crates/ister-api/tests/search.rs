mod common;

use common::{admin, api, api_with, principal, user};
use ister_web::Role;
use serde_json::json;
use uuid::Uuid;
use wiremock::matchers::{method, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

const QUERY: &str = "{ search(term: \"aurora\") { __typename ... on Movie { id name releaseYear } ... on Show { id name } } }";

#[tokio::test]
async fn without_typesense_there_is_no_search() {
    let Some(api) = api().await else { return };
    let answer = api.run(QUERY, Some(&user("u"))).await;
    assert_eq!(answer["errors"][0]["message"], "Search is not configured on this server");
    assert_eq!(answer["errors"][0]["extensions"]["classification"], "BAD_REQUEST");
    assert_eq!(api.refusal("mutation { rebuildSearchIndex }", Some(&user("u"))).await, "FORBIDDEN");
    assert_eq!(api.refusal("mutation { rebuildSearchIndex }", Some(&admin("boss"))).await, "BAD_REQUEST");
    assert_eq!(api.refusal(QUERY, Some(&principal("n", &[Role::Node]))).await, "FORBIDDEN");
    api.db.close().await;
}

#[tokio::test]
async fn hits_come_back_as_their_rows_in_the_order_of_the_ranking() {
    let typesense = MockServer::start().await;
    let address = typesense.address().to_string();
    let Some(api) = api_with(|config| {
        let (host, port) = address.split_once(':').unwrap();
        config.set("app.ister.typesense.enabled", "true");
        config.set("app.ister.typesense.host", host);
        config.set("app.ister.typesense.port", port);
    })
    .await
    else {
        return;
    };
    let pool = &api.db.pool;
    let stamp = "gen_random_uuid(), now(), now()";
    let films: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "insert into library_entity (id, date_created, date_updated, name, library_type) values ({stamp}, 'Films', 'MOVIE') returning id"
    )))
    .fetch_one(pool)
    .await
    .unwrap();
    let movie: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "insert into movie_entity (id, date_created, date_updated, library_entity_id, name, release_year) values ({stamp}, $1, 'Aurora', 2024) returning id"
    )))
    .bind(films)
    .fetch_one(pool)
    .await
    .unwrap();
    let show: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "insert into show_entity (id, date_created, date_updated, library_entity_id, name, release_year) values ({stamp}, $1, 'Aurora Nights', 2020) returning id"
    )))
    .bind(films)
    .fetch_one(pool)
    .await
    .unwrap();
    let deleted = Uuid::new_v4();
    Mock::given(method("GET"))
        .and(path_regex("/collections/.*/documents/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"hits": [
            {"document": {"id": show.to_string(), "type": "SHOW"}},
            {"document": {"id": deleted.to_string(), "type": "MOVIE"}},
            {"document": {"id": movie.to_string(), "type": "MOVIE"}},
        ]})))
        .mount(&typesense)
        .await;

    let found = api.data(QUERY, Some(&admin("boss"))).await;
    assert_eq!(
        found["search"],
        json!([
            {"__typename": "Show", "id": show.to_string(), "name": "Aurora Nights"},
            {"__typename": "Movie", "id": movie.to_string(), "name": "Aurora", "releaseYear": 2024},
        ])
    );
    // Somebody without a single library is not even asked about.
    sqlx::query("update library_entity set visible_to_all = false").execute(pool).await.unwrap();
    api.app.library_access.invalidate_cache();
    assert_eq!(api.data(QUERY, Some(&user("newcomer"))).await["search"], json!([]));
    let requests = typesense.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    api.db.close().await;
}
