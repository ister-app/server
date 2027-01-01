mod common;

use std::sync::Arc;

use common::{Api, admin, api, api_built, user};
use ister_files::FilesDeps;
use ister_node::NodeTokenManager;
use ister_storage::ObjectStoreRegistry;
use serde_json::{Value, json};
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TARGETS: &str = "current { id type selected source sourceUri }
    remote { previewUrl sourceUri source width height language score }";

struct Node {
    api: Api,
    tmdb: MockServer,
    tmp: tempfile::TempDir,
    library: Uuid,
}

/// An API with the files of a node behind it (its cache directory is `<tmp>/cache`) and a
/// stand-in for TMDB and its image host.
async fn node() -> Option<Node> {
    let tmp = tempfile::tempdir().unwrap();
    let tmdb = MockServer::start().await;
    let (staging, tmdb_uri) = (tmp.path().join("tmp"), tmdb.uri());
    let api = api_built(
        |config| {
            config.set("app.ister.server.name", "test-node");
            config.set("app.ister.server.url", "http://test-node");
            config.set("app.ister.server.tmp-dir", staging.to_str().unwrap());
            config.set("app.ister.languages", "en,nl");
            config.set("app.ister.server.TMDB.apikey", "key");
            config.set("app.ister.worker.tmdb.api-base", tmdb_uri.as_str());
            config.set("app.ister.worker.tmdb.image-base", format!("{tmdb_uri}/t/p/original"));
        },
        |app| {
            let registry = Arc::new(ObjectStoreRegistry::of([]).unwrap());
            let tokens = Arc::new(NodeTokenManager::fixed(app.pool.clone(), "download-token", "upload-token"));
            let disk = ister_disk::DiskDeps::from_config(
                app.config.clone(),
                app.pool.clone(),
                app.sender.clone(),
                registry,
                tokens,
            )
            .unwrap();
            app.files = Some(FilesDeps::new(disk, app.library_access.clone()));
        },
    )
    .await?;
    let deps = api.app.files.clone().unwrap();
    let node = deps.disk.node.get_or_create(&api.db.pool).await.unwrap();
    for (name, kind) in [("cache", "CACHE"), ("movies", "LIBRARY")] {
        let path = tmp.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        sqlx::query(
            "insert into directory_entity
               (id, date_created, date_updated, node_entity_id, name, path, directory_type, storage_kind)
             values ($1, now(), now(), $2, $3, $4, $5, 'LOCAL')",
        )
        .bind(Uuid::new_v4())
        .bind(node.id)
        .bind(name)
        .bind(path.to_str().unwrap())
        .bind(kind)
        .execute(&api.db.pool)
        .await
        .unwrap();
    }
    let library = Uuid::new_v4();
    sqlx::query(
        "insert into library_entity (id, date_created, date_updated, library_type, name, visible_to_all)
         values ($1, now(), now(), 'MOVIE', 'Movies', true)",
    )
    .bind(library)
    .execute(&api.db.pool)
    .await
    .unwrap();
    Some(Node { api, tmdb, tmp, library })
}

impl Node {
    async fn movie(&self, tmdb_id: Option<i32>) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into movie_entity (id, date_created, date_updated, library_entity_id, name, release_year, tmdb_id)
             values ($1, now(), now(), $2, $4, 2024, $3)",
        )
        .bind(id)
        .bind(self.library)
        .bind(tmdb_id)
        .bind(format!("Aurora {id}"))
        .execute(&self.api.db.pool)
        .await
        .unwrap();
        id
    }

    /// A stored image of a movie.
    async fn image(&self, movie: Uuid, image_type: &str, source: Option<&str>, selected: bool) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into image_entity
               (id, date_created, date_updated, directory_entity_id, path, type, source, selected, movie_entity_id)
             values ($1, now(), now(), (select id from directory_entity where directory_type = 'CACHE'), $2, $3, $4,
                     $5, $6)",
        )
        .bind(id)
        .bind(format!("/cache/{id}.jpg"))
        .bind(image_type)
        .bind(source)
        .bind(selected)
        .bind(movie)
        .execute(&self.api.db.pool)
        .await
        .unwrap();
        id
    }

    async fn selected(&self, movie: Uuid, image_type: &str) -> Vec<Uuid> {
        sqlx::query_scalar(
            "select id from image_entity where movie_entity_id = $1 and type = $2 and selected order by id",
        )
            .bind(movie)
            .bind(image_type)
            .fetch_all(&self.api.db.pool)
            .await
            .unwrap()
    }

    async fn ask(&self, query: &str) -> Value {
        self.api.data(query, Some(&admin("boss"))).await
    }

    async fn refusal(&self, query: &str) -> String {
        self.api.refusal(query, Some(&admin("boss"))).await
    }
}

#[tokio::test]
async fn every_field_is_for_an_admin_on_a_server_with_files() {
    let Some(bare) = api().await else { return };
    let id = Uuid::new_v4();
    let target = format!("target: {{movieId: \"{id}\"}}, type: COVER");
    let fields = [
        format!("{{ imageCandidates({target}) {{ current {{ id }} }} }}"),
        format!("mutation {{ selectImage(imageId: \"{id}\") {{ id }} }}"),
        format!("mutation {{ selectRemoteImage({target}, sourceUri: \"TMDB://x\") {{ id }} }}"),
        format!("mutation {{ selectVideoFrame({target}, mediaFileId: \"{id}\", positionMs: 1) {{ id }} }}"),
        format!("mutation {{ clearSelectedImage({target}) }}"),
        format!("mutation {{ deleteImage(imageId: \"{id}\") }}"),
    ];
    for field in &fields {
        assert_eq!(bare.refusal(field, None).await, "UNAUTHORIZED", "{field}");
        assert_eq!(bare.refusal(field, Some(&user("u"))).await, "FORBIDDEN", "{field}");
        assert_eq!(bare.refusal(field, Some(&admin("boss"))).await, "INTERNAL_ERROR", "{field}");
    }
    let mine = [
        "imageCandidates",
        "selectImage",
        "selectRemoteImage",
        "selectVideoFrame",
        "clearSelectedImage",
        "deleteImage",
    ];
    let unresolved = format!("{:?}", bare.engine.unresolved);
    assert!(mine.iter().all(|field| !unresolved.contains(field)), "{unresolved}");
    bare.db.close().await;
}

#[tokio::test]
async fn the_candidates_are_the_stored_images_of_the_type_and_what_the_provider_offers() {
    let Some(node) = node().await else { return };
    let movie = node.movie(Some(42)).await;
    let mut covers = vec![
        node.image(movie, "COVER", Some("TMDB"), true).await,
        node.image(movie, "COVER", None, false).await,
    ];
    covers.sort();
    node.image(movie, "BACKGROUND", Some("TMDB"), false).await;
    Mock::given(method("GET"))
        .and(path("/3/movie/42/images"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "posters": [
                {"file_path": "/p1.jpg", "width": 1000, "height": 1500, "iso_639_1": "en", "vote_average": 5.5},
                {"file_path": "/p2.jpg", "width": 2000, "height": 3000, "iso_639_1": null, "vote_average": 0.0},
            ],
            "backdrops": [{"file_path": "/b1.jpg", "width": 1920, "height": 1080, "iso_639_1": null}],
        })))
        .mount(&node.tmdb)
        .await;
    let base = node.tmdb.uri();

    let seen = node.ask(
        &format!("{{ imageCandidates(target: {{movieId: \"{movie}\"}}, type: COVER) {{ {TARGETS} }} }}"),
    ).await;
    let seen = &seen["imageCandidates"];
    let current: Vec<&str> = seen["current"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(current, covers.iter().map(Uuid::to_string).collect::<Vec<_>>(), "in id order, of the type only");
    assert_eq!(seen["current"].as_array().unwrap().iter().filter(|i| i["selected"] == true).count(), 1);
    assert_eq!(
        seen["remote"],
        json!([
            {"previewUrl": format!("{base}/t/p/w500/p1.jpg"), "sourceUri": format!("TMDB://{base}/t/p/original/p1.jpg"),
             "source": "TMDB", "width": 1000, "height": 1500, "language": "eng", "score": 5.5},
            {"previewUrl": format!("{base}/t/p/w500/p2.jpg"), "sourceUri": format!("TMDB://{base}/t/p/original/p2.jpg"),
             "source": "TMDB", "width": 2000, "height": 3000, "language": null, "score": 0.0},
        ])
    );
    let backgrounds = node
        .ask(&format!(
            "{{ imageCandidates(target: {{movieId: \"{movie}\"}}, type: BACKGROUND) {{ remote {{ width }} }} }}"
        ))
        .await;
    assert_eq!(backgrounds["imageCandidates"]["remote"], json!([{"width": 1920}]));

    // An item the provider does not know, and one it has nothing to say about.
    let unmatched = node.movie(None).await;
    let none = node.ask(
        &format!("{{ imageCandidates(target: {{movieId: \"{unmatched}\"}}, type: COVER) {{ {TARGETS} }} }}"),
    ).await;
    assert_eq!(none["imageCandidates"], json!({"current": [], "remote": []}));
    let album = node.ask(
        &format!("{{ imageCandidates(target: {{albumId: \"{movie}\"}}, type: COVER) {{ {TARGETS} }} }}"),
    ).await;
    assert_eq!(album["imageCandidates"], json!({"current": [], "remote": []}));

    // Exactly one item.
    let two = format!(
        "{{ imageCandidates(target: {{movieId: \"{movie}\", showId: \"{movie}\"}}, type: COVER)
           {{ current {{ id }} }} }}"
    );
    assert_eq!(node.refusal(&two).await, "BAD_REQUEST");
    assert_eq!(node.refusal("{ imageCandidates(target: {}, type: COVER) { current { id } } }").await, "BAD_REQUEST");
    node.api.db.close().await;
}

#[tokio::test]
async fn an_alternative_is_downloaded_once_and_the_choice_can_be_moved_and_dropped() {
    let Some(node) = node().await else { return };
    let movie = node.movie(Some(42)).await;
    let scanned = node.image(movie, "COVER", Some("LOCAL_FILE"), true).await;
    let background = node.image(movie, "BACKGROUND", Some("TMDB"), true).await;
    Mock::given(method("GET"))
        .and(path("/t/p/original/p1.jpg"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"jpeg bytes".to_vec()))
        .expect(1)
        .mount(&node.tmdb)
        .await;
    let source_uri = format!("TMDB://{}/t/p/original/p1.jpg", node.tmdb.uri());
    let pick = format!(
        "mutation {{ selectRemoteImage(target: {{movieId: \"{movie}\"}}, type: COVER, sourceUri: \"{source_uri}\")
           {{ id path type selected source sourceUri directory {{ name }} }} }}"
    );
    let picked = node.ask(&pick).await["selectRemoteImage"].clone();
    assert_eq!(
        (picked["type"].clone(), picked["selected"].clone(), picked["source"].clone()),
        (json!("COVER"), json!(true), json!("TMDB")),
    );
    assert_eq!(picked["sourceUri"], json!(source_uri));
    assert_eq!(picked["directory"]["name"], "cache");
    let stored = picked["path"].as_str().unwrap();
    assert!(stored.starts_with(
        &format!("{}/artwork/", node.tmp.path().join("cache").display()),
    ) && stored.ends_with(".jpg"));
    assert_eq!(std::fs::read(stored).unwrap(), b"jpeg bytes");
    let remote: Uuid = picked["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(node.selected(movie, "COVER").await, [remote]);
    assert_eq!(node.selected(movie, "BACKGROUND").await, [background], "another type keeps its choice");
    assert!(std::fs::read_dir(node.tmp.path().join("tmp")).unwrap().next().is_none(), "the download is cleaned up");

    // The choice moves to a stored image and back: the candidate the server has is not fetched again.
    let back = node.ask(&format!("mutation {{ selectImage(imageId: \"{scanned}\") {{ id selected }} }}")).await;
    assert_eq!(back["selectImage"], json!({"id": scanned, "selected": true}));
    assert_eq!(node.selected(movie, "COVER").await, [scanned]);
    assert_eq!(node.ask(&pick).await["selectRemoteImage"]["id"], json!(remote));
    assert_eq!(node.selected(movie, "COVER").await, [remote]);

    // Only what a provider offers is fetched.
    let foreign = format!(
        "mutation {{ selectRemoteImage(target: {{movieId: \"{movie}\"}}, type: COVER,
           sourceUri: \"TMDB://http://evil.test/x.jpg\") {{ id }} }}"
    );
    assert_eq!(node.refusal(&foreign).await, "BAD_REQUEST");
    // A candidate the host does not have is a failure of the server, and leaves nothing behind.
    let missing = format!(
        "mutation {{ selectRemoteImage(target: {{movieId: \"{movie}\"}}, type: COVER,
           sourceUri: \"TMDB://{}/t/p/original/none.jpg\") {{ id }} }}",
        node.tmdb.uri()
    );
    assert_eq!(node.refusal(&missing).await, "INTERNAL_ERROR");
    assert_eq!(node.selected(movie, "COVER").await, [remote]);

    // Dropping the choice is for one type; deleting is for what the admin added.
    let clear = format!("mutation {{ clearSelectedImage(target: {{movieId: \"{movie}\"}}, type: COVER) }}");
    assert_eq!(node.ask(&clear).await, json!({"clearSelectedImage": true}));
    assert_eq!(node.ask(&clear).await, json!({"clearSelectedImage": false}));
    assert!(node.selected(movie, "COVER").await.is_empty());
    assert_eq!(node.selected(movie, "BACKGROUND").await, [background]);
    assert_eq!(node.refusal(&format!("mutation {{ deleteImage(imageId: \"{remote}\") }}")).await, "BAD_REQUEST");
    assert_eq!(node.refusal(&format!("mutation {{ deleteImage(imageId: \"{scanned}\") }}")).await, "BAD_REQUEST");
    let own = node.image(movie, "COVER", Some("USER"), false).await;
    assert_eq!(
        node.ask(&format!("mutation {{ deleteImage(imageId: \"{own}\") }}")).await,
        json!({"deleteImage": true}),
    );
    let unknown = Uuid::new_v4();
    assert_eq!(node.refusal(&format!("mutation {{ deleteImage(imageId: \"{unknown}\") }}")).await, "NOT_FOUND");
    assert_eq!(
        node.refusal(&format!("mutation {{ selectImage(imageId: \"{unknown}\") {{ id }} }}")).await,
        "NOT_FOUND",
    );
    // An image of something that is not a target: a season.
    let orphan = node.image(movie, "COVER", None, false).await;
    sqlx::query("update image_entity set movie_entity_id = null where id = $1").bind(
        orphan,
    ).execute(&node.api.db.pool).await.unwrap();
    assert_eq!(
        node.refusal(&format!("mutation {{ selectImage(imageId: \"{orphan}\") {{ id }} }}")).await,
        "BAD_REQUEST",
    );
    node.api.db.close().await;
}

#[tokio::test]
async fn a_frame_of_the_video_becomes_the_picture() {
    let Some(node) = node().await else { return };
    let movie = node.movie(None).await;
    let clip = node.tmp.path().join("movies").join("Aurora (2024).mkv");
    let made = std::process::Command::new("ffmpeg")
        .args(["-loglevel", "error", "-f", "lavfi", "-i", "testsrc=duration=2:size=160x90:rate=10", "-y"])
        .arg(&clip)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        // Without ffmpeg there is no clip to take a frame from.
        node.api.db.close().await;
        return;
    }
    let media_file = Uuid::new_v4();
    sqlx::query(
        "insert into media_file_entity
           (id, date_created, date_updated, directory_entity_id, path, size, movie_entity_id, game_entry_file,
            duration_in_milliseconds)
         values ($1, now(), now(), (select id from directory_entity where name = 'movies'), $2, 1, $3, false, 2000)",
    )
    .bind(media_file)
    .bind(clip.to_str().unwrap())
    .bind(movie)
    .execute(&node.api.db.pool)
    .await
    .unwrap();
    let frame = |target: String, file: Uuid, position: i64| {
        format!(
            "mutation {{ selectVideoFrame(target: {target}, type: BACKGROUND, mediaFileId: \"{file}\",
                                         positionMs: {position})
               {{ id path type selected source sourceUri blurHash }} }}"
        )
    };
    let movie_target = format!("{{movieId: \"{movie}\"}}");

    let taken = node.ask(&frame(movie_target.clone(), media_file, 500)).await["selectVideoFrame"].clone();
    assert_eq!(
        (taken["type"].clone(), taken["selected"].clone(), taken["source"].clone()),
        (json!("BACKGROUND"), json!(true), json!("USER")),
    );
    assert_eq!(taken["sourceUri"], json!(format!("frame://{media_file}@500")));
    assert!(taken["blurHash"].is_string());
    assert!(std::fs::metadata(taken["path"].as_str().unwrap()).unwrap().len() > 0);
    // A second frame takes the choice over; the first is the admin's own to delete.
    let second = node.ask(&frame(movie_target.clone(), media_file, 1500)).await["selectVideoFrame"].clone();
    assert_eq!(node.selected(movie, "BACKGROUND").await, [second["id"].as_str().unwrap().parse::<Uuid>().unwrap()]);
    let delete = format!("mutation {{ deleteImage(imageId: {}) }}", taken["id"]);
    assert_eq!(node.ask(&delete).await, json!({"deleteImage": true}));

    assert_eq!(node.refusal(&frame(movie_target.clone(), media_file, 2000)).await, "BAD_REQUEST", "past the end");
    assert_eq!(node.refusal(&frame(movie_target.clone(), media_file, -1)).await, "BAD_REQUEST");
    assert_eq!(node.refusal(&frame(movie_target, Uuid::new_v4(), 0)).await, "NOT_FOUND");
    let show_target = format!("{{showId: \"{movie}\"}}");
    assert_eq!(node.refusal(&frame(show_target, media_file, 0)).await, "BAD_REQUEST", "only what has a video");
    node.api.db.close().await;
}
