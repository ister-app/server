//! `/photo/{id}/...` against the real schema and real files: who gets a photo, and what of it.

mod photos_support;

use axum::http::{Method, StatusCode};
use ister_web::Role;
use photos_support::{Fixture, jpeg, principal};
use uuid::Uuid;

const IMMUTABLE: &str = "private, max-age=31536000, immutable";

#[tokio::test]
async fn a_photo_is_for_the_owner_of_its_folder_and_nobody_else_not_even_an_admin() {
    let Some(f) = Fixture::new().await else { return };
    let photo = f.photo("anna/2024/IMG_1.jpg", b"the picture").await;
    f.own("anna", &f.anna).await;
    let admin = f.person("Admin").await;
    let mut admin_principal = admin.principal.clone();
    admin_principal.roles.insert(Role::Admin);
    f.world.execute(&format!("update user_entity set admin = true where id = '{}'", admin.id)).await;

    for way in ["original", "full", "motion", "thumb"] {
        let uri = format!("/photo/{}/{way}", photo.id);
        assert_eq!(f.get(&f.bob, &uri).await.status, StatusCode::NOT_FOUND, "{way}");
        let by_admin = f.request(Some(&admin_principal), Method::GET, &uri, &[], Vec::new()).await;
        assert_eq!(by_admin.status, StatusCode::NOT_FOUND, "{way}");
        assert!(by_admin.body.is_empty());
        let by_nobody = f.request(None, Method::GET, &uri, &[], Vec::new()).await;
        assert_eq!(by_nobody.status, StatusCode::UNAUTHORIZED, "{way}");
    }
    assert_eq!(f.get(&f.anna, &format!("/photo/{}/original", photo.id)).await.body, b"the picture");
    assert_eq!(f.get(&f.anna, &format!("/photo/{}/original", Uuid::new_v4())).await.status, StatusCode::NOT_FOUND);
    assert_eq!(f.get(&f.anna, "/photo/no-id/original").await.status, StatusCode::BAD_REQUEST);
    f.close().await;
}

#[tokio::test]
async fn a_folder_shared_with_all_and_an_album_open_a_photo_to_others() {
    let Some(f) = Fixture::new().await else { return };
    let family = f.photo("family/IMG_1.jpg", b"family").await;
    let annas = f.photo("anna/IMG_2.jpg", b"annas").await;
    f.own("anna", &f.anna).await;
    let family_uri = format!("/photo/{}/original", family.id);
    let annas_uri = format!("/photo/{}/original", annas.id);
    assert_eq!(f.get(&f.bob, &family_uri).await.status, StatusCode::NOT_FOUND);

    f.world.execute("update photo_root_entity set visible_to_all = true where name = 'family'").await;
    assert_eq!(f.get(&f.bob, &family_uri).await.body, b"family");

    let album = Uuid::new_v4();
    f.world
        .execute(&format!(
            "insert into photo_album_entity (id, date_created, date_updated, owner_user_entity_id, name)
             values ('{album}', now(), now(), '{}', 'Trip')",
            f.anna.id
        ))
        .await;
    f.world
        .execute(&format!(
            "insert into photo_album_asset_entity
               (id, date_created, date_updated, photo_album_entity_id, photo_asset_entity_id, added_by_user_entity_id)
             values (gen_random_uuid(), now(), now(), '{album}', '{}', '{}')",
            annas.id, f.anna.id
        ))
        .await;
    assert_eq!(f.get(&f.bob, &annas_uri).await.status, StatusCode::NOT_FOUND);
    f.world
        .execute(&format!(
            "insert into photo_album_member_entity
               (id, date_created, date_updated, photo_album_entity_id, user_entity_id, role)
             values (gen_random_uuid(), now(), now(), '{album}', '{}', 'VIEWER')",
            f.bob.id
        ))
        .await;
    assert_eq!(f.get(&f.bob, &annas_uri).await.body, b"annas");
    f.close().await;
}

#[tokio::test]
async fn a_stream_token_of_the_owner_reads_the_photo() {
    let Some(f) = Fixture::new().await else { return };
    let photo = f.photo("anna/IMG_1.jpg", b"the picture").await;
    f.own("anna", &f.anna).await;
    let by_token = principal(&f.anna.principal.subject, &[Role::User], false);
    let uri = format!("/photo/{}/original", photo.id);
    let answer = f.request(Some(&by_token), Method::GET, &uri, &[], Vec::new()).await;
    assert_eq!((answer.status, answer.body.as_slice()), (StatusCode::OK, b"the picture".as_slice()));
    f.close().await;
}

#[tokio::test]
async fn the_original_is_a_download_of_the_untouched_file_with_ranges() {
    let Some(f) = Fixture::new().await else { return };
    let photo = f.photo("anna/2024/IMG 1 (é).jpg", b"0123456789").await;
    f.own("anna", &f.anna).await;
    let uri = format!("/photo/{}/original", photo.id);

    let whole = f.get(&f.anna, &uri).await;
    assert_eq!(whole.status, StatusCode::OK);
    assert_eq!(whole.body, b"0123456789");
    assert_eq!(whole.header("content-type"), Some("image/jpeg"));
    assert_eq!(whole.header("content-length"), Some("10"));
    assert_eq!(whole.header("accept-ranges"), Some("bytes"));
    assert_eq!(whole.header("cache-control"), Some(IMMUTABLE));
    assert_eq!(
        whole.header("content-disposition"),
        Some("attachment; filename=\"=?UTF-8?Q?IMG_1_(=C3=A9).jpg?=\"; filename*=UTF-8''IMG%201%20%28%C3%A9%29.jpg")
    );

    let part = f.get_with(&f.anna, &uri, &[("range", "bytes=2-5")]).await;
    assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"2345".as_slice()));
    assert_eq!(part.header("content-range"), Some("bytes 2-5/10"));
    assert_eq!(part.header("content-length"), Some("4"));
    let tail = f.get_with(&f.anna, &uri, &[("range", "bytes=-3")]).await;
    assert_eq!((tail.status, tail.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"789".as_slice()));
    let open = f.get_with(&f.anna, &uri, &[("range", "bytes=8-")]).await;
    assert_eq!((open.status, open.header("content-range")), (StatusCode::PARTIAL_CONTENT, Some("bytes 8-9/10")));

    // A range that cannot be served is answered with the whole file.
    for wrong in ["bytes=20-30", "bytes=5-2", "bytes=0-1,4-5", "chars=0-1"] {
        let answer = f.get_with(&f.anna, &uri, &[("range", wrong)]).await;
        assert_eq!((answer.status, answer.body.as_slice()), (StatusCode::OK, b"0123456789".as_slice()), "{wrong}");
        assert_eq!(answer.header("content-range"), None);
    }

    std::fs::remove_file(&photo.path).unwrap();
    assert_eq!(f.get(&f.anna, &uri).await.status, StatusCode::NOT_FOUND);
    f.close().await;
}

#[tokio::test]
async fn an_object_in_a_bucket_is_served_with_ranges_too() {
    let Some(f) = Fixture::new().await else { return };
    let library = f.world.library("PHOTO").await;
    let ctx = f.world.s3_directory("photos-s3", &library, "photos").await;
    let path = f.world.put(&ctx, "anna/IMG_1.jpg", b"0123456789");
    let photo = ister_disk::scan::register_photo(&f.world.deps, &ctx, &path, 10, None).await.unwrap().unwrap();
    f.own("anna", &f.anna).await;
    let uri = format!("/photo/{}/original", photo.id);

    assert_eq!(f.get(&f.anna, &uri).await.body, b"0123456789");
    let part = f.get_with(&f.anna, &uri, &[("range", "bytes=4-6")]).await;
    assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"456".as_slice()));
    assert_eq!(part.header("content-range"), Some("bytes 4-6/10"));
    f.close().await;
}

#[tokio::test]
async fn the_clip_of_a_motion_photo_is_the_part_of_the_file_it_is_embedded_in() {
    let Some(f) = Fixture::new().await else { return };
    let photo = f.photo("anna/MVIMG_1.jpg", b"stillSTILLclip-of-12").await;
    f.own("anna", &f.anna).await;
    let uri = format!("/photo/{}/motion", photo.id);
    assert_eq!(f.get(&f.anna, &uri).await.status, StatusCode::NOT_FOUND);

    f.world
        .execute(&format!(
            "update photo_asset_entity set motion_offset = 10, motion_length = 10 where id = '{}'",
            photo.id
        ))
        .await;
    let clip = f.get(&f.anna, &uri).await;
    assert_eq!((clip.status, clip.body.as_slice()), (StatusCode::OK, b"clip-of-12".as_slice()));
    assert_eq!(clip.header("content-type"), Some("video/mp4"));
    assert_eq!(clip.header("content-length"), Some("10"));
    assert_eq!(clip.header("content-disposition"), None);
    assert_eq!(clip.header("cache-control"), Some(IMMUTABLE));
    let part = f.get_with(&f.anna, &uri, &[("range", "bytes=5-6")]).await;
    assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"of".as_slice()));
    assert_eq!(part.header("content-range"), Some("bytes 5-6/10"));

    // The picture at full size is the file without the clip.
    let full = f.get(&f.anna, &format!("/photo/{}/full", photo.id)).await;
    assert_eq!((full.status, full.body.as_slice()), (StatusCode::OK, b"stillSTILL".as_slice()));
    assert_eq!(full.header("content-length"), Some("10"));
    f.close().await;
}

#[tokio::test]
async fn the_clip_of_a_live_photo_is_the_file_next_to_the_still() {
    let Some(f) = Fixture::new().await else { return };
    let still = f.photo("family/IMG_1.heic", b"still").await;
    let clip = f.photo("family/IMG_1.mov", b"the moving part").await;
    f.world.execute("update photo_root_entity set visible_to_all = true").await;
    f.world
        .execute(&format!("update photo_asset_entity set live_parent_id = '{}' where id = '{}'", still.id, clip.id))
        .await;
    let uri = format!("/photo/{}/motion", still.id);

    let whole = f.get(&f.bob, &uri).await;
    assert_eq!((whole.status, whole.body.as_slice()), (StatusCode::OK, b"the moving part".as_slice()));
    assert_eq!(whole.header("content-type"), Some("video/quicktime"));
    let part = f.get_with(&f.bob, &uri, &[("range", "bytes=4-9")]).await;
    assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"moving".as_slice()));

    std::fs::remove_file(&clip.path).unwrap();
    assert_eq!(f.get(&f.bob, &uri).await.status, StatusCode::NOT_FOUND);
    f.close().await;
}

#[tokio::test]
async fn the_full_picture_is_the_file_itself_when_every_client_can_show_it() {
    let Some(f) = Fixture::new().await else { return };
    let picture = jpeg(40, 30);
    let photo = f.photo("anna/IMG_1.jpg", &picture).await;
    let video = f.photo("anna/VID_1.mp4", b"a video").await;
    let raw = f.photo("anna/IMG_2.heic", b"no client reads this").await;
    f.own("anna", &f.anna).await;
    let uri = format!("/photo/{}/full", photo.id);

    let full = f.get(&f.anna, &uri).await;
    assert_eq!((full.status, &full.body), (StatusCode::OK, &picture));
    assert_eq!(full.header("content-type"), Some("image/jpeg"));
    assert_eq!(full.header("cache-control"), Some(IMMUTABLE));
    // No hash yet: the size stands in for it.
    let etag = format!("\"{:x}-full\"", picture.len());
    assert_eq!(full.header("etag"), Some(etag.as_str()));

    let again = f.get_with(&f.anna, &uri, &[("if-none-match", &etag)]).await;
    assert_eq!((again.status, again.body.len()), (StatusCode::NOT_MODIFIED, 0));
    assert_eq!((again.header("etag"), again.header("cache-control")), (Some(etag.as_str()), Some(IMMUTABLE)));

    f.world
        .execute(&format!("update photo_asset_entity set sha256 = '{}' where id = '{}'", "ab".repeat(32), photo.id))
        .await;
    assert_eq!(f.get(&f.anna, &uri).await.header("etag"), Some("\"abababababababab-full\""));

    // A video has no full picture, and one that cannot be rendered has none either.
    assert_eq!(f.get(&f.anna, &format!("/photo/{}/full", video.id)).await.status, StatusCode::NOT_FOUND);
    assert_eq!(f.get(&f.anna, &format!("/photo/{}/full", raw.id)).await.status, StatusCode::NOT_FOUND);
    f.close().await;
}

#[tokio::test]
async fn a_thumbnail_is_cut_from_the_preview_at_the_bucket_of_the_width_asked_for() {
    let Some(f) = Fixture::new().await else { return };
    let photo = f.photo("anna/IMG_1.jpg", b"the original").await;
    f.own("anna", &f.anna).await;
    let uri = format!("/photo/{}/thumb", photo.id);
    // Not read yet: there is nothing to cut from.
    assert_eq!(f.get(&f.anna, &uri).await.status, StatusCode::NOT_FOUND);

    let preview = jpeg(400, 300);
    f.preview(&photo, &preview).await;
    let signature = format!("{:x}", photo.size);

    let small = f.get(&f.anna, &format!("{uri}?width=150")).await;
    assert_eq!(small.status, StatusCode::OK);
    assert_eq!(small.header("content-type"), Some("image/jpeg"));
    assert_eq!(small.header("cache-control"), Some(IMMUTABLE));
    assert_eq!(small.header("etag"), Some(format!("\"{signature}-w160\"").as_str()));
    assert_eq!(small.header("content-length"), Some(small.body.len().to_string().as_str()));
    let decoded = image::load_from_memory(&small.body).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (160, 120));
    let id = photo.id.to_string();
    let cached = f.world.tmp.path().join("tmp/image-thumbs").join(&id[..2]).join(format!("{id}-{signature}-w160.jpg"));
    assert_eq!(std::fs::read(&cached).unwrap(), small.body);

    // The same bucket again is the file that was made.
    assert_eq!(f.get(&f.anna, &format!("{uri}?width=160")).await.body, small.body);

    let etag = format!("\"{signature}-w160\"");
    let unchanged = f.get_with(&f.anna, &format!("{uri}?width=160"), &[("if-none-match", &etag)]).await;
    assert_eq!((unchanged.status, unchanged.body.len()), (StatusCode::NOT_MODIFIED, 0));

    // Without a width, and at a width the preview does not reach, the preview itself.
    let whole = f.get(&f.anna, &uri).await;
    assert_eq!((whole.status, &whole.body), (StatusCode::OK, &preview));
    assert_eq!(whole.header("etag"), Some(format!("\"{signature}-wp\"").as_str()));
    let wide = f.get(&f.anna, &format!("{uri}?width=1000")).await;
    assert_eq!((wide.status, &wide.body), (StatusCode::OK, &preview));
    assert_eq!(wide.header("etag"), Some(format!("\"{signature}-w1280\"").as_str()));
    let beyond = f.get(&f.anna, &format!("{uri}?width=4000")).await;
    assert_eq!(beyond.header("etag"), Some(format!("\"{signature}-wp\"").as_str()));

    assert_eq!(f.get(&f.anna, &format!("{uri}?width=wide")).await.status, StatusCode::BAD_REQUEST);
    f.close().await;
}

#[tokio::test]
async fn a_thumbnail_of_a_preview_that_is_gone_is_not_found() {
    let Some(f) = Fixture::new().await else { return };
    let photo = f.photo("anna/IMG_1.jpg", b"the original").await;
    f.own("anna", &f.anna).await;
    f.preview(&photo, &jpeg(400, 300)).await;
    let preview_path = f.asset(photo.id).await.preview_path.unwrap();
    std::fs::remove_file(preview_path).unwrap();
    assert_eq!(f.get(&f.anna, &format!("/photo/{}/thumb", photo.id)).await.status, StatusCode::NOT_FOUND);
    f.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_picture_no_client_can_show_is_rendered_once_and_kept() {
    use std::os::unix::fs::PermissionsExt;
    // Stands in for the renderer: writes what it was asked to render and counts its runs.
    let tools = tempfile::tempdir().unwrap();
    let renderer = tools.path().join("render");
    let runs = tools.path().join("runs");
    let render = "printf 'rendered %s' \"$(cat \"$1\")\" > \"${7%%[*}\"";
    let script = format!("#!/bin/sh\n{render}\necho run >> {}\n", runs.display());
    std::fs::write(&renderer, script).unwrap();
    std::fs::set_permissions(&renderer, std::fs::Permissions::from_mode(0o755)).unwrap();
    let settings = [("app.ister.photos.vipsthumbnail", renderer.to_str().unwrap())];
    let Some(f) = Fixture::with(&settings).await else { return };
    let photo = f.photo("anna/IMG_1.heic", b"heic").await;
    f.own("anna", &f.anna).await;
    let uri = format!("/photo/{}/full", photo.id);

    let first = f.get(&f.anna, &uri).await;
    assert_eq!((first.status, first.body.as_slice()), (StatusCode::OK, b"rendered heic".as_slice()));
    assert_eq!(first.header("content-type"), Some("image/jpeg"));
    assert_eq!(first.header("content-length"), Some("13"));
    assert_eq!(first.header("etag"), Some("\"4-full\""));
    assert_eq!(f.get(&f.anna, &uri).await.body, b"rendered heic");
    assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 1);
    // It lies with the thumbnails, where the idle sweep finds it.
    let id = photo.id.to_string();
    let kept = f.world.tmp.path().join("tmp/image-thumbs").join(&id[..2]).join(format!("{id}-4-full.jpg"));
    assert!(kept.is_file());
    // The original stays what it is.
    let original = f.get(&f.anna, &format!("/photo/{}/original", photo.id)).await;
    assert_eq!((original.header("content-type"), original.body.as_slice()), (Some("image/heic"), b"heic".as_slice()));
    f.close().await;
}
