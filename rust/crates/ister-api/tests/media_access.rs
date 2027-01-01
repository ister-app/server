mod common;

use common::{admin, api, user};
use ister_api::media_access::LibraryMediaAccess;
use ister_web::middleware::MediaAccess;
use uuid::Uuid;

#[tokio::test]
async fn media_of_a_library_somebody_may_not_see_does_not_exist_for_them() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let stamp = "gen_random_uuid(), now(), now()";
    let one = |sql: &str| sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(sql.replace("STAMP", stamp)));
    let library = one("insert into library_entity (id, date_created, date_updated, name, library_type, visible_to_all) values (STAMP, 'Private films', 'MOVIE', false) returning id")
        .fetch_one(pool).await.unwrap();
    let node = one("insert into node_entity (id, date_created, date_updated, name, url) values (STAMP, 'a', 'http://a') returning id")
        .fetch_one(pool).await.unwrap();
    let directory = one("insert into directory_entity (id, date_created, date_updated, name, path, directory_type, library_entity_id, node_entity_id) values (STAMP, 'films', '/media/films', 'LIBRARY', $1, $2) returning id")
        .bind(library).bind(node).fetch_one(pool).await.unwrap();
    let movie = one("insert into movie_entity (id, date_created, date_updated, library_entity_id, name, release_year) values (STAMP, $1, 'Aurora', 2024) returning id")
        .bind(library).fetch_one(pool).await.unwrap();
    let file = one("insert into media_file_entity (id, date_created, date_updated, directory_entity_id, path, size, movie_entity_id) values (STAMP, $1, '/media/films/Aurora (2024).mkv', 10, $2) returning id")
        .bind(directory).bind(movie).fetch_one(pool).await.unwrap();

    let judge = LibraryMediaAccess { pool: pool.clone(), library_access: api.app.library_access.clone() };
    assert!(judge.applies_to("/hls/x/master.m3u8"));
    assert!(judge.applies_to("/photo/x/thumb"));
    assert!(!judge.applies_to("/graphql"));

    let (stranger, boss) = (user("stranger"), admin("boss"));
    api.user_id(&stranger).await;
    let stream = format!("/hls/{file}/master.m3u8");
    assert!(!judge.allowed(&stream, &stranger).await.unwrap());
    assert!(judge.allowed(&stream, &boss).await.unwrap());
    // What has no library, or is no id at all, is for the handler to answer.
    assert!(judge.allowed(&format!("/images/{}/download", Uuid::new_v4()), &stranger).await.unwrap());
    assert!(judge.allowed("/hls/nothing/master.m3u8", &stranger).await.unwrap());
    // A photo is nobody's but its owner's, an admin's neither.
    assert!(!judge.allowed(&format!("/photo/{}/thumb", Uuid::new_v4()), &boss).await.unwrap());
    api.db.close().await;
}
