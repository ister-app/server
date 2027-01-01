//! An admin's own picture for an item: `POST /artwork/upload`.

#[path = "upload_support/mod.rs"]
mod support;

use axum::http::StatusCode;
use ister_files::artwork::{self, ImageTarget, TargetKind};
use ister_wire::enums::ImageType;
use serde_json::json;
use support::{World, admin, user};
use uuid::Uuid;

fn png() -> Vec<u8> {
    let picture = image::RgbImage::from_fn(8, 6, |x, y| image::Rgb([x as u8 * 30, y as u8 * 40, 90]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

async fn upload(world: &World, query: &str, content_type: &str, body: &[u8]) -> support::Answer {
    world.post(&format!("/artwork/upload?{query}"), Some(&admin()), &[("Content-Type", content_type)], body).await
}

#[tokio::test]
async fn an_uploaded_picture_lands_in_the_cache_and_is_the_one_to_show() {
    let Some(world) = World::create().await else { return };
    let movie = world.movie("Aurora", 2024).await;
    let scanned = world.image("COVER", &format!("movie_entity_id = '{movie}', selected = true")).await;
    let background = world.image("BACKGROUND", &format!("movie_entity_id = '{movie}', selected = true")).await;

    let picture = png();
    let answer = upload(&world, &format!("type=COVER&movieId={movie}"), "image/png; charset=binary", &picture).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let answer = answer.json();
    assert_eq!(answer["type"], "COVER");
    let image: Uuid = answer["imageId"].as_str().unwrap().parse().unwrap();

    let row: ister_db::rows::Image = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select {} from image_entity where id = $1",
        ister_db::rows::Image::COLUMNS
    )))
    .bind(image)
    .fetch_one(world.pool())
    .await
    .unwrap();
    assert!(row.selected);
    assert_eq!((row.r#type.as_str(), row.source.as_deref()), ("COVER", Some("USER")));
    assert_eq!(row.movie_entity_id, Some(movie));
    assert!(row.blur_hash.is_some(), "hashed at once: the sweep only runs on a metadata refresh");
    assert!(row.file_creation_time.is_some() && row.file_last_modified_time.is_some());
    let boss: Uuid = world.value("select id from user_entity where external_id = 'boss'").await;
    assert!(row.source_uri.as_deref().unwrap().starts_with(&format!("upload://{boss}/")));
    assert!(row.path.starts_with(&format!("{}/artwork/", world.cache_dir().display())) && row.path.ends_with(".png"));
    assert_eq!(std::fs::read(&row.path).unwrap(), picture);
    assert!(std::fs::read_dir(world.tmp.path().join("tmp")).unwrap().next().is_none());
    // The previous choice of the type is dropped, another type keeps its own.
    assert!(!world.value::<bool>(&format!("select selected from image_entity where id = '{scanned}'")).await);
    assert!(world.value::<bool>(&format!("select selected from image_entity where id = '{background}'")).await);

    // What the functions behind the GraphQL fields make of it.
    let target = ImageTarget::new(TargetKind::Movie, movie);
    let found = artwork::candidates(&world.deps, target, ImageType::Cover).await.unwrap();
    assert_eq!(found.current.len(), 2);
    assert!(found.remote.is_empty(), "a film the provider was never matched to");
    assert_eq!(artwork::select(&world.deps, scanned).await.unwrap().id, scanned);
    assert!(!world.value::<bool>(&format!("select selected from image_entity where id = '{image}'")).await);
    assert!(artwork::clear_selected(&world.deps, target, ImageType::Cover).await.unwrap());
    assert!(!artwork::clear_selected(&world.deps, target, ImageType::Cover).await.unwrap());
    let refused = artwork::delete_user_image(&world.deps, scanned).await.unwrap_err();
    assert_eq!(refused.to_string(), "Only uploaded or frame images can be deleted; this one came from a scan");
    world.execute(&format!("update image_entity set source = 'MUSICBRAINZ' where id = '{scanned}'")).await;
    let refused = artwork::delete_user_image(&world.deps, scanned).await.unwrap_err();
    assert_eq!(refused.to_string(), "Only uploaded or frame images can be deleted; this one came from MusicBrainz");
    assert!(artwork::delete_user_image(&world.deps, image).await.unwrap());
    assert!(std::path::Path::new(&row.path).exists(), "the row only: the cache cleanup sweeps the file");
    world.close().await;
}

#[tokio::test]
async fn an_upload_that_is_not_a_picture_for_one_item_is_refused() {
    let Some(world) = World::create().await else { return };
    let movie = world.movie("Aurora", 2024).await;
    let picture = png();
    let target = format!("movieId={movie}");
    let detail = |answer: &support::Answer| answer.json()["detail"].clone();

    let icon = upload(&world, &format!("type=ICON&{target}"), "image/png", &picture).await;
    assert_eq!((icon.status, detail(&icon)), (StatusCode::BAD_REQUEST, json!("type must be COVER or BACKGROUND")));
    assert_eq!(
        upload(&world, &format!("type=POSTER&{target}"), "image/png", &picture).await.status,
        StatusCode::BAD_REQUEST,
    );
    assert_eq!(upload(&world, &target, "image/png", &picture).await.status, StatusCode::BAD_REQUEST);
    let empty = upload(&world, &format!("type=COVER&{target}"), "image/png", b"").await;
    assert_eq!((empty.status, detail(&empty)), (StatusCode::BAD_REQUEST, json!("Empty image")));
    let large = upload(&world, &format!("type=COVER&{target}"), "image/jpeg", &vec![0u8; artwork::MAX_BYTES + 1]).await;
    assert_eq!((large.status, detail(&large)), (StatusCode::BAD_REQUEST, json!("Image larger than 20971520 bytes")));
    let nobody = upload(&world, "type=COVER", "image/png", &picture).await;
    assert_eq!(
        (nobody.status, detail(&nobody)),
        (StatusCode::BAD_REQUEST, json!("An image target must name exactly one item")),
    );
    let two = upload(&world, &format!("type=COVER&{target}&showId={movie}"), "image/png", &picture).await;
    assert_eq!(two.status, StatusCode::BAD_REQUEST);
    assert_eq!(upload(&world, "type=COVER&movieId=what", "image/png", &picture).await.status, StatusCode::BAD_REQUEST);
    let gif = upload(&world, &format!("type=COVER&{target}"), "image/gif", &picture).await;
    assert_eq!(gif.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let untyped = world.post(&format!("/artwork/upload?type=COVER&{target}"), Some(&admin()), &[], &picture).await;
    assert_eq!(untyped.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

    // The login of an admin, never a token in a URL.
    let path = format!("/artwork/upload?type=COVER&{target}");
    let headers = [("Content-Type", "image/png")];
    assert_eq!(world.post(&path, None, &headers, &picture).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(world.post(&path, Some(&user("u")), &headers, &picture).await.status, StatusCode::FORBIDDEN);
    let mut token = admin();
    token.bearer = false;
    assert_eq!(world.post(&path, Some(&token), &headers, &picture).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(world.value::<i64>("select count(*) from image_entity").await, 0);

    // A picture that cannot be decoded is stored all the same, without a blur-hash.
    let webp = upload(&world, &format!("type=BACKGROUND&{target}"), "image/webp", b"not really").await;
    assert_eq!(webp.status, StatusCode::OK, "{}", webp.text());
    let (path, hash): (String, Option<String>) =
        sqlx::query_as("select path, blur_hash from image_entity").fetch_one(world.pool()).await.unwrap();
    assert!(path.ends_with(".webp") && hash.is_none());
    world.close().await;
}
