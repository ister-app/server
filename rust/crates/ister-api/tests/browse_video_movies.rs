mod common;
#[macro_use]
mod browse_video_fixtures;

use browse_video_fixtures::{ago, directory, grant, insert, library, media_file, movie, node, person, play, pluck, rate, V};
use common::{admin, api, principal, user};
use ister_web::Role;
use serde_json::json;

#[tokio::test]
async fn movies_are_paged_sorted_and_narrowed_to_the_libraries_of_the_caller() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let open = library(pool, "Films", "MOVIE", true).await;
    let closed = library(pool, "Private films", "MOVIE", false).await;
    let granted = library(pool, "Shared films", "MOVIE", false).await;
    let (me, boss) = (user("me"), admin("boss"));
    grant(pool, api.user_id(&me).await, granted).await;
    movie(pool, open, "Brazil", 1985, ago(30)).await;
    movie(pool, open, "Alien", 1979, ago(20)).await;
    movie(pool, granted, "Casablanca", 1942, ago(10)).await;
    movie(pool, closed, "Dune", 2021, ago(5)).await;

    // Newest first, ten to a page, unless asked otherwise.
    let data = api.data("{ movies { content { name } totalElements totalPages number size } }", Some(&me)).await;
    assert_eq!(pluck(&data["movies"]["content"], "name"), ["Casablanca", "Alien", "Brazil"]);
    assert_eq!(data["movies"]["totalElements"], 3);
    assert_eq!(data["movies"]["totalPages"], 1);
    assert_eq!(data["movies"]["number"], 0);
    assert_eq!(data["movies"]["size"], 10);

    let data = api.data("{ movies { content { name } totalElements } }", Some(&boss)).await;
    assert_eq!(pluck(&data["movies"]["content"], "name"), ["Dune", "Casablanca", "Alien", "Brazil"]);

    let by_name = "{ movies(sorting: NAME, sortingOrder: ASCENDING, size: 2, page: 1) { content { name } totalElements totalPages number size } }";
    let data = api.data(by_name, Some(&me)).await;
    assert_eq!(data["movies"], json!({"content": [{"name": "Casablanca"}], "totalElements": 3, "totalPages": 2, "number": 1, "size": 2}));

    let data = api.data("{ movies(sorting: RELEASE_YEAR, sortingOrder: DESCENDING) { content { releaseYear } } }", Some(&me)).await;
    assert_eq!(pluck(&data["movies"]["content"], "releaseYear"), [1985, 1979, 1942]);

    // The size stays between 1 and 200, a page before the first is the first.
    let data = api.data("{ movies(size: 0, page: -3) { content { name } size number totalPages } }", Some(&me)).await;
    assert_eq!(data["movies"], json!({"content": [{"name": "Casablanca"}], "size": 1, "number": 0, "totalPages": 3}));
    assert_eq!(api.data("{ movies(size: 5000) { size } }", Some(&me)).await["movies"]["size"], 200);

    let one = |id| format!("{{ movies(libraryId: \"{id}\") {{ content {{ name }} totalElements size }} }}");
    assert_eq!(pluck(&api.data(&one(granted), Some(&me)).await["movies"]["content"], "name"), ["Casablanca"]);
    assert_eq!(api.data(&one(closed), Some(&me)).await["movies"], json!({"content": [], "totalElements": 0, "size": 10}));
    assert_eq!(pluck(&api.data(&one(closed), Some(&boss)).await["movies"]["content"], "name"), ["Dune"]);
    let nowhere = uuid::Uuid::new_v4();
    assert_eq!(api.data(&one(nowhere), Some(&boss)).await["movies"]["totalElements"], 0);

    assert_eq!(api.refusal("{ movies { size } }", None).await, "UNAUTHORIZED");
    assert_eq!(api.refusal("{ movies { size } }", Some(&principal("a", &[Role::Admin]))).await, "FORBIDDEN");

    // With a filter the page comes from the filter engine, under the same rules.
    let filtered = |more: &str| {
        format!(
            "{{ movies(filter: {{match: ALL, conditions: [{{field: RELEASE_YEAR, operator: LESS_THAN, value: \"2000\"}}]}}{more}) {{
                content {{ name }} totalElements totalPages number size }} }}"
        )
    };
    let data = api.data(&filtered(""), Some(&me)).await;
    assert_eq!(pluck(&data["movies"]["content"], "name"), ["Casablanca", "Alien", "Brazil"]);
    assert_eq!((&data["movies"]["totalElements"], &data["movies"]["size"]), (&json!(3), &json!(10)));
    let data = api.data(&filtered(", sorting: NAME, sortingOrder: ASCENDING, size: 2, page: 1"), Some(&me)).await;
    assert_eq!(data["movies"], json!({"content": [{"name": "Casablanca"}], "totalElements": 3, "totalPages": 2, "number": 1, "size": 2}));
    let data = api.data(&filtered(&format!(", libraryId: \"{closed}\"")), Some(&me)).await;
    assert_eq!(data["movies"]["totalElements"], 0);
    let wrong = "{ movies(filter: {match: ALL, conditions: [{field: PLAY_COUNT, operator: EQUALS, value: \"1\"}]}) { size } }";
    assert_eq!(api.refusal(wrong, Some(&me)).await, "BAD_REQUEST");
    api.db.close().await;
}

#[tokio::test]
async fn a_movie_carries_what_hangs_under_it() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let films = library(pool, "Films", "MOVIE", true).await;
    let closed = library(pool, "Private films", "MOVIE", false).await;
    let (me, other) = (user("me"), user("other"));
    let (my_id, other_id) = (api.user_id(&me).await, api.user_id(&other).await);
    let this_node = node(pool, "test-node").await;
    let disk = directory(pool, "disk", this_node, films).await;
    let brazil = insert(
        pool,
        "movie_entity",
        fields!["library_entity_id" => films, "name" => "Brazil", "release_year" => 1985i64, "vote_average" => 7.7, "tmdb_id" => 68i64, "runtime" => 132i64],
    )
    .await;
    let alien = movie(pool, films, "Alien", 1979, ago(1)).await;
    let hidden = movie(pool, closed, "Dune", 2021, ago(1)).await;
    insert(pool, "metadata_entity", fields!["movie_entity_id" => brazil, "language" => "eng", "title" => "Brazil", "released" => chrono_date(1985, 2, 20), "source" => "TMDB"]).await;
    insert(pool, "image_entity", fields!["movie_entity_id" => brazil, "directory_entity_id" => disk, "path" => "/disk/cover.jpg", "type" => "COVER", "selected" => true]).await;
    let file = media_file(pool, disk, "/disk/Brazil (1985)/Brazil.mkv", ("movie_entity_id", brazil)).await;
    insert(pool, "media_file_stream_entity", fields!["media_file_entity_id" => file, "stream_index" => 1i64, "codec_name" => "aac", "codec_type" => "audio", "width" => 0i64, "height" => 0i64, "path" => "a"]).await;
    insert(pool, "media_file_stream_entity", fields!["media_file_entity_id" => file, "stream_index" => 0i64, "codec_name" => "h264", "codec_type" => "video", "width" => 1920i64, "height" => 1080i64, "path" => "v"]).await;
    insert(pool, "media_file_segment_entity", fields!["media_file_entity_id" => file, "type" => "OUTRO", "start_in_milliseconds" => 50_000i64, "end_in_milliseconds" => 60_000i64]).await;
    insert(pool, "media_file_segment_entity", fields!["media_file_entity_id" => file, "type" => "INTRO", "start_in_milliseconds" => 1_000i64, "end_in_milliseconds" => 9_000i64]).await;
    let actor = person(pool, None, "Jonathan Pryce").await;
    let extra = person(pool, None, "An extra").await;
    insert(pool, "credit_entity", fields!["person_entity_id" => extra, "movie_entity_id" => brazil, "credit_type" => "CAST"]).await;
    insert(pool, "credit_entity", fields!["person_entity_id" => actor, "movie_entity_id" => brazil, "credit_type" => "CAST", "cast_order" => 0i64, "character_name" => "Sam Lowry"]).await;
    let first = play(pool, my_id, ("movie_entity_id", brazil), false, 90_000, 60).await;
    let second = play(pool, my_id, ("movie_entity_id", brazil), true, 0, 5).await;
    play(pool, other_id, ("movie_entity_id", brazil), true, 0, 1).await;
    rate(pool, my_id, ("movie_entity_id", brazil), 9, 1).await;
    rate(pool, other_id, ("movie_entity_id", alien), 2, 1).await;

    let query = format!(
        "{{ movieById(id: \"{brazil}\") {{
            id name releaseYear tmdbId voteAverage runtime rating
            metadata {{ language title released source }}
            images {{ path type selected directory {{ name }} show {{ id }} }}
            watchStatus {{ id watched progressInMilliseconds playQueueItemId createdAt updatedAt movie {{ name }} episode {{ id }} }}
            cast {{ characterName creditType castOrder person {{ name }} movie {{ name }} show {{ id }} episode {{ id }} }}
            mediaFile {{
                path size durationInMilliseconds format
                mediaFileStreams {{ streamIndex codecName width }}
                segments {{ type startInMilliseconds endInMilliseconds episodeId }}
                episodes {{ id }}
                directory {{
                    name path type storageKind s3Bucket
                    node {{ name }} servingNode {{ name url }} attachedNodes {{ name }} library {{ name type visibleToAll }}
                }}
            }}
        }} }}"
    );
    let found = api.data(&query, Some(&me)).await["movieById"].clone();
    assert_eq!(found["id"], brazil.to_string());
    assert_eq!((&found["name"], &found["releaseYear"], &found["tmdbId"]), (&json!("Brazil"), &json!(1985), &json!(68)));
    assert_eq!((&found["voteAverage"], &found["runtime"], &found["rating"]), (&json!(7.7), &json!(132), &json!(9)));
    assert_eq!(found["metadata"], json!([{"language": "eng", "title": "Brazil", "released": "1985-02-20", "source": "TMDB"}]));
    assert_eq!(
        found["images"],
        json!([{"path": "/disk/cover.jpg", "type": "COVER", "selected": true, "directory": {"name": "disk"}, "show": null}])
    );
    // The caller's own plays, the last one first.
    assert_eq!(pluck(&found["watchStatus"], "id"), [second.to_string(), first.to_string()]);
    let earlier = &found["watchStatus"][1];
    assert_eq!((&earlier["watched"], &earlier["progressInMilliseconds"]), (&json!(false), &json!(90_000)));
    assert_eq!(earlier["createdAt"], ister_api::time::instant(ago(60)));
    assert_eq!(earlier["updatedAt"], ister_api::time::instant(ago(60)));
    assert_eq!((&earlier["movie"]["name"], &earlier["episode"]), (&json!("Brazil"), &json!(null)));
    // As billed; who has no place in the billing comes last.
    assert_eq!(
        found["cast"],
        json!([
            {"characterName": "Sam Lowry", "creditType": "CAST", "castOrder": 0, "person": {"name": "Jonathan Pryce"},
             "movie": {"name": "Brazil"}, "show": null, "episode": null},
            {"characterName": null, "creditType": "CAST", "castOrder": null, "person": {"name": "An extra"},
             "movie": {"name": "Brazil"}, "show": null, "episode": null}
        ])
    );
    let file = &found["mediaFile"][0];
    assert_eq!(file["path"], "/disk/Brazil (1985)/Brazil.mkv");
    assert_eq!(serde_json::to_string(&file["size"]).unwrap(), "5000000000.0");
    assert_eq!((&file["durationInMilliseconds"], &file["format"]), (&json!(60_000), &json!("MKV")));
    assert_eq!(
        file["mediaFileStreams"],
        json!([{"streamIndex": 0, "codecName": "h264", "width": 1920}, {"streamIndex": 1, "codecName": "aac", "width": 0}])
    );
    assert_eq!(
        file["segments"],
        json!([
            {"type": "INTRO", "startInMilliseconds": 1000.0, "endInMilliseconds": 9000.0, "episodeId": null},
            {"type": "OUTRO", "startInMilliseconds": 50000.0, "endInMilliseconds": 60000.0, "episodeId": null}
        ])
    );
    assert_eq!(file["episodes"], json!([]));
    assert_eq!(
        file["directory"],
        json!({
            "name": "disk", "path": "/disk", "type": "LIBRARY", "storageKind": "LOCAL", "s3Bucket": null,
            "node": {"name": "test-node"}, "servingNode": {"name": "test-node", "url": "http://test-node"},
            "attachedNodes": [], "library": {"name": "Films", "type": "MOVIE", "visibleToAll": true}
        })
    );

    // Somebody else sees their own plays and rating, a movie without any has empty lists.
    let theirs = api.data(&format!("{{ movieById(id: \"{brazil}\") {{ rating watchStatus {{ watched }} }} }}"), Some(&other)).await;
    assert_eq!(theirs["movieById"], json!({"rating": null, "watchStatus": [{"watched": true}]}));
    let bare = format!("{{ movieById(id: \"{alien}\") {{ rating metadata {{ id }} images {{ id }} watchStatus {{ id }} mediaFile {{ id }} cast {{ id }} }} }}");
    assert_eq!(
        api.data(&bare, Some(&me)).await["movieById"],
        json!({"rating": null, "metadata": [], "images": [], "watchStatus": [], "mediaFile": [], "cast": []})
    );

    // A movie of a library the caller may not see is not there; for an admin it is.
    let query = format!("{{ movieById(id: \"{hidden}\") {{ name }} }}");
    assert_eq!(api.data(&query, Some(&me)).await["movieById"], json!(null));
    assert_eq!(api.data(&query, Some(&admin("boss"))).await["movieById"]["name"], "Dune");
    let query = format!("{{ movieById(id: \"{}\") {{ name }} }}", uuid::Uuid::new_v4());
    assert_eq!(api.data(&query, Some(&me)).await["movieById"], json!(null));
    assert_eq!(api.refusal(&query, None).await, "UNAUTHORIZED");
    api.db.close().await;
}

#[tokio::test]
async fn an_s3_directory_is_served_by_a_node_attached_to_it() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let films = library(pool, "Films", "MOVIE", true).await;
    let me = user("me");
    let this_node = node(pool, "test-node").await;
    let node_a = node(pool, "a-node").await;
    let bucket = |name: &'static str| async move {
        insert(
            pool,
            "directory_entity",
            fields![
                "name" => name, "path" => "s3://bucket/films", "directory_type" => "LIBRARY", "storage_kind" => "S3",
                "s3_connection" => "main", "s3_bucket" => "bucket", "s3_prefix" => "films", "library_entity_id" => films
            ],
        )
        .await
    };
    let attach = |directory, node| async move {
        sqlx::query("insert into directory_node (directory_entity_id, node_entity_id) values ($1, $2)")
            .bind(directory)
            .bind(node)
            .execute(pool)
            .await
            .unwrap();
    };
    let (both, elsewhere, nobody) = (bucket("both").await, bucket("elsewhere").await, bucket("nobody").await);
    attach(both, node_a).await;
    attach(both, this_node).await;
    attach(elsewhere, node_a).await;
    for (name, directory) in [("Both", both), ("Elsewhere", elsewhere), ("Nobody", nobody)] {
        let film = movie(pool, films, name, 2000, ago(1)).await;
        media_file(pool, directory, &format!("s3://bucket/films/{name}.mp4"), ("movie_entity_id", film)).await;
    }

    let query = "{ movies(sorting: NAME, sortingOrder: ASCENDING) { content { name mediaFile { format directory {
        storageKind s3Bucket s3Prefix s3Connection node { name } servingNode { name } attachedNodes { name } } } } } }";
    let movies = api.data(query, Some(&me)).await["movies"]["content"].clone();
    let directories: Vec<_> = movies.as_array().unwrap().iter().map(|movie| movie["mediaFile"][0]["directory"].clone()).collect();
    assert_eq!(
        directories[0],
        json!({
            "storageKind": "S3", "s3Bucket": "bucket", "s3Prefix": "films", "s3Connection": "main", "node": null,
            "servingNode": {"name": "test-node"}, "attachedNodes": [{"name": "a-node"}, {"name": "test-node"}]
        })
    );
    assert_eq!(directories[1]["servingNode"], json!({"name": "a-node"}));
    assert_eq!(directories[1]["attachedNodes"], json!([{"name": "a-node"}]));
    // With nobody attached the node that answers stands in.
    assert_eq!(directories[2]["servingNode"], json!({"name": "test-node"}));
    assert_eq!(directories[2]["attachedNodes"], json!([]));
    assert_eq!(movies[0]["mediaFile"][0]["format"], "MP4");
    api.db.close().await;
}

fn chrono_date(year: i32, month: u32, day: u32) -> V {
    // A date column takes a timestamp by assignment.
    V::At(chrono::NaiveDate::from_ymd_opt(year, month, day).unwrap().and_hms_opt(12, 0, 0).unwrap().and_utc())
}
