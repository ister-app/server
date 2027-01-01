//! The row types against the migrated schema.

use ister_db::rows;
use ister_db::testing::TestDb;

#[tokio::test]
async fn every_row_type_names_columns_that_exist() {
    let Some(db) = TestDb::create().await else { return };
    for (table, columns) in rows::ALL {
        sqlx::query(sqlx::AssertSqlSafe(format!("select {columns} from {table} limit 0")))
            .execute(&db.pool)
            .await
            .unwrap_or_else(|e| panic!("{table}: {e}"));
    }
    db.close().await;
}

/// A table or column a migration added must show up in `rows.rs` (`rust/dev/gen-rows.sh`).
#[tokio::test]
async fn no_column_of_the_schema_is_missing() {
    let Some(db) = TestDb::create().await else { return };
    let actual: Vec<(String, String)> = sqlx::query_as(
        "select table_name::text, string_agg(column_name::text, ', ' order by ordinal_position)
         from information_schema.columns
         where table_schema = 'public' and table_name <> 'flyway_schema_history'
         group by table_name order by table_name",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    let mut expected: Vec<(String, String)> =
        rows::ALL.iter().map(|(table, columns)| (table.to_string(), columns.to_string())).collect();
    expected.sort();
    assert_eq!(actual, expected);
    db.close().await;
}

#[tokio::test]
async fn a_row_is_read_back_as_its_type() {
    let Some(db) = TestDb::create().await else { return };
    let id = uuid::Uuid::new_v4();
    sqlx::query("insert into node_entity (id, date_created, date_updated, name, url) values ($1, now(), now(), $2, $3)")
        .bind(id)
        .bind("node-a")
        .bind("http://node-a:8080")
        .execute(&db.pool)
        .await
        .unwrap();
    let node: rows::Node =
        sqlx::query_as(sqlx::AssertSqlSafe(format!("select {} from {} where id = $1", rows::Node::COLUMNS, rows::Node::TABLE)))
            .bind(id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(node.id, id);
    assert_eq!(node.name, "node-a");
    db.close().await;
}

#[test]
fn a_row_is_camel_case_json_with_decimals_as_numbers() {
    let movie = ister_db::rows::Movie {
        id: uuid::Uuid::nil(),
        date_created: chrono::DateTime::UNIX_EPOCH,
        date_updated: chrono::DateTime::UNIX_EPOCH,
        library_entity_id: uuid::Uuid::nil(),
        name: "A film".into(),
        release_year: 1999,
        tmdb_id: Some(603),
        imdb_id: None,
        vote_average: Some("8.2".parse().unwrap()),
        vote_count: None,
        runtime: None,
        content_rating: None,
        status: None,
        homepage: None,
        collection_tmdb_id: None,
        collection_name: None,
        studios: None,
        origin_country: None,
        keywords: None,
        trailer_key: None,
        trailer_site: None,
    };
    let json = serde_json::to_value(&movie).unwrap();
    assert_eq!(json["releaseYear"], 1999);
    assert_eq!(json["libraryEntityId"], "00000000-0000-0000-0000-000000000000");
    assert_eq!(json["voteAverage"], 8.2);
    assert_eq!(json["imdbId"], serde_json::Value::Null);
}
