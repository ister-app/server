//! The artwork over HTTP: as it is, scaled to a width, and whether a client's copy still holds.

mod download_support;

use std::time::{Duration, SystemTime};

use axum::http::StatusCode;
use download_support::{World, dimensions, get, get_with, picture};
use ister_files::images::routes;
use uuid::Uuid;

const REVALIDATE: &str = "private, max-age=86400";

#[tokio::test]
async fn an_image_is_served_as_it_is_with_what_a_client_needs_to_keep_it() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let bytes = picture("cover.jpg", 100, 150, false);
    let path = world.write("Film (2020)/cover.jpg", &bytes);
    let id = world.image(&path).await;

    let answer = get(&app, &format!("/images/{id}/download")).await;
    assert_eq!((answer.status, &answer.body), (StatusCode::OK, &bytes));
    assert_eq!(answer.header("content-type"), Some("image/jpeg"));
    assert_eq!(answer.header("content-length"), Some(bytes.len().to_string().as_str()));
    assert_eq!(answer.header("cache-control"), Some(REVALIDATE));
    let etag = answer.header("etag").unwrap().to_string();
    assert!(etag.starts_with('"') && etag.ends_with(&format!("-{}\"", bytes.len())), "{etag}");

    let again = get_with(&app, &format!("/images/{id}/download"), &[("If-None-Match", &etag)]).await;
    assert_eq!((again.status, again.body.len()), (StatusCode::NOT_MODIFIED, 0));
    assert_eq!((again.header("etag"), again.header("cache-control")), (Some(etag.as_str()), Some(REVALIDATE)));

    // replaced in place: the id stays, the ETag does not
    std::fs::write(&path, picture("cover.jpg", 120, 180, false)).unwrap();
    let later = SystemTime::now() + Duration::from_secs(5);
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(later).unwrap();
    let replaced = get_with(&app, &format!("/images/{id}/download"), &[("If-None-Match", &etag)]).await;
    assert_eq!(replaced.status, StatusCode::OK);
    assert_ne!(replaced.header("etag"), Some(etag.as_str()));
    world.close().await;
}

#[tokio::test]
async fn an_image_that_is_not_there_is_not_found() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let gone = world.image(&format!("{}/gone.jpg", world.library.path)).await;

    let answer = get(&app, &format!("/images/{gone}/download")).await;
    assert_eq!((answer.status, answer.body.len()), (StatusCode::NOT_FOUND, 0));
    let unknown = get(&app, &format!("/images/{}/download", Uuid::new_v4())).await;
    assert_eq!((unknown.status, unknown.json()["detail"].as_str()), (StatusCode::NOT_FOUND, Some("Not found")));
    assert_eq!(get(&app, "/images/nothing/download").await.status, StatusCode::BAD_REQUEST);
    assert_eq!(get(&app, &format!("/images/{gone}/download?width=wide")).await.status, StatusCode::BAD_REQUEST);
    world.close().await;
}

#[tokio::test]
async fn a_name_that_does_not_say_what_it_is_gives_bytes() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let id = world.image(&world.write("poster.unknownext", b"whatever")).await;

    let answer = get(&app, &format!("/images/{id}/download")).await;
    assert_eq!((answer.status, answer.header("content-type")), (StatusCode::OK, Some("application/octet-stream")));
    world.close().await;
}

#[tokio::test]
async fn a_width_scales_down_to_a_step_of_the_ladder() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let bytes = picture("poster.jpg", 1000, 1500, false);
    let id = world.image(&world.write("poster.jpg", &bytes)).await;
    let original = get(&app, &format!("/images/{id}/download")).await;

    // 300 is not a step: the next one up is
    let scaled = get(&app, &format!("/images/{id}/download?width=300")).await;
    assert_eq!((scaled.status, scaled.header("content-type")), (StatusCode::OK, Some("image/jpeg")));
    assert_eq!(dimensions(&scaled.body), (320, 480));
    assert_eq!(scaled.header("content-length"), Some(scaled.body.len().to_string().as_str()));
    assert_eq!(scaled.header("cache-control"), Some(REVALIDATE));
    let etag = scaled.header("etag").unwrap().to_string();
    assert!(etag.ends_with("-w320\""), "{etag}");
    // the ETag of a width is not that of the original
    assert_ne!(Some(etag.as_str()), original.header("etag"));
    let as_original = get_with(&app, &format!("/images/{id}/download"), &[("If-None-Match", &etag)]).await;
    assert_eq!(as_original.status, StatusCode::OK);

    // the second request is served from the file the first one made
    let thumbs = world.tmp_dir().join("image-thumbs").join(&id.to_string()[..2]);
    let made: Vec<_> = std::fs::read_dir(&thumbs).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert_eq!(made.len(), 1, "{made:?}");
    let name = made[0].file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with(&format!("{id}-")) && name.ends_with("-w320.jpg"), "{name}");
    std::fs::write(&made[0], b"from the cache").unwrap();
    assert_eq!(get(&app, &format!("/images/{id}/download?width=320")).await.body, b"from the cache");

    // above the widest step the original is served, under its own ETag
    let wide = get(&app, &format!("/images/{id}/download?width=1281")).await;
    assert_eq!((&wide.body, wide.header("etag")), (&bytes, original.header("etag")));
    for none in ["0", "-5", ""] {
        assert_eq!(get(&app, &format!("/images/{id}/download?width={none}")).await.body, bytes, "{none}");
    }
    world.close().await;
}

#[tokio::test]
async fn a_client_that_has_a_width_already_costs_no_scaling() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let id = world.image(&world.write("poster.jpg", &picture("poster.jpg", 1000, 1500, false))).await;
    let original = get(&app, &format!("/images/{id}/download")).await;
    let etag = original.header("etag").unwrap().replace('"', "");
    let etag = format!("\"{etag}-w640\"");

    let answer = get_with(&app, &format!("/images/{id}/download?width=640"), &[("If-None-Match", &etag)]).await;
    assert_eq!((answer.status, answer.header("etag")), (StatusCode::NOT_MODIFIED, Some(etag.as_str())));
    assert!(!world.tmp_dir().join("image-thumbs").exists());
    world.close().await;
}

#[tokio::test]
async fn transparency_is_kept_as_png() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let id = world.image(&world.write("logo.png", &picture("logo.png", 800, 400, true))).await;

    let scaled = get(&app, &format!("/images/{id}/download?width=160")).await;
    assert_eq!((scaled.status, scaled.header("content-type")), (StatusCode::OK, Some("image/png")));
    assert_eq!(dimensions(&scaled.body), (160, 80));
    assert!(ister_files::images::scaler::decode(&scaled.body).unwrap().color().has_alpha());
    // and found again as the PNG it is
    let again = get(&app, &format!("/images/{id}/download?width=160")).await;
    assert_eq!((again.header("content-type"), &again.body), (Some("image/png"), &scaled.body));
    world.close().await;
}

#[tokio::test]
async fn what_cannot_be_scaled_is_served_as_it_is() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let narrow = picture("narrow.png", 200, 300, false);
    let narrow_id = world.image(&world.write("narrow.png", &narrow)).await;
    let broken_id = world.image(&world.write("broken.jpg", b"not a picture")).await;

    let answer = get(&app, &format!("/images/{narrow_id}/download?width=320")).await;
    assert_eq!((answer.status, answer.header("content-type")), (StatusCode::OK, Some("image/png")));
    assert_eq!(answer.body, narrow);
    assert!(answer.header("etag").unwrap().ends_with("-w320\""));
    let answer = get(&app, &format!("/images/{broken_id}/download?width=320")).await;
    assert_eq!((answer.status, answer.header("content-type")), (StatusCode::OK, Some("image/jpeg")));
    assert_eq!(answer.body, b"not a picture");
    world.close().await;
}

#[tokio::test]
async fn an_image_in_a_bucket_goes_by_the_etag_of_its_object() {
    let Some(world) = World::create().await else { return };
    let app = world.app(routes);
    let bytes = picture("cover.jpg", 1000, 1500, false);
    let id = world.image(&world.put("tv/cover.jpg", &bytes)).await;
    let png_id = world.image(&world.put("tv/logo.png", &picture("logo.png", 10, 10, false))).await;

    let full = get(&app, &format!("/images/{id}/download")).await;
    assert_eq!((full.status, &full.body), (StatusCode::OK, &bytes));
    assert_eq!(full.header("content-type"), Some("image/jpeg"));
    assert_eq!(full.header("content-length"), Some(bytes.len().to_string().as_str()));
    assert_eq!(full.header("cache-control"), Some(REVALIDATE));
    let etag = full.header("etag").unwrap().to_string();
    let object_etag = world.s3.content("library/tv/cover.jpg").map(|_| format!("\"etag-{}-{}\"", 20, bytes.len()));
    assert_eq!(Some(etag.clone()), object_etag);
    assert_eq!(get(&app, &format!("/images/{png_id}/download")).await.header("content-type"), Some("image/png"));

    let again = get_with(&app, &format!("/images/{id}/download"), &[("If-None-Match", &etag)]).await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);

    let scaled = get(&app, &format!("/images/{id}/download?width=320")).await;
    assert_eq!((scaled.status, scaled.header("content-type")), (StatusCode::OK, Some("image/jpeg")));
    assert_ne!(scaled.header("etag"), Some(etag.as_str()));
    assert!(scaled.header("etag").unwrap().ends_with("-w320\""));
    assert_eq!(dimensions(&scaled.body), (320, 480));
    assert!(scaled.body.len() < bytes.len());

    let missing = world.image("s3://media/library/tv/missing.jpg").await;
    let answer = get(&app, &format!("/images/{missing}/download")).await;
    assert_eq!((answer.status, answer.body.len()), (StatusCode::NOT_FOUND, 0));
    world.close().await;
}

/// A JPEG in CMYK, as a print shop exports one: the pictures that had to go around the normal
/// decoder elsewhere are read here like any other. Needs ImageMagick to make one.
#[test]
fn a_cmyk_jpeg_is_read_like_any_other() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("cmyk.jpg");
    let made = std::process::Command::new("magick")
        .args(["-size", "400x200", "xc:red", "-colorspace", "CMYK"])
        .arg(&path)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        return;
    }
    let bytes = std::fs::read(&path).unwrap();
    let scaled = ister_files::images::scaler::scale(&bytes, 160, ister_files::images::Alpha::Flatten, "cmyk").unwrap();
    let pixel = ister_files::images::scaler::decode(&scaled.bytes).unwrap().to_rgb8().get_pixel(80, 40).0;
    assert!(pixel[0] > 200 && pixel[1] < 60 && pixel[2] < 60, "{pixel:?}");
}
