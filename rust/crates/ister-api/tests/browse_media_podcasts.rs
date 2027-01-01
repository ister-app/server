mod browse_media_fixtures;
mod common;

use browse_media_fixtures::{count, directory, library, put, watch_status};
use common::{Api, admin, api, api_with, user};
use lapin::options::{BasicGetOptions, QueueDeclareOptions};
use lapin::types::FieldTable;
use serde_json::{Value, json};
use uuid::Uuid;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn names(list: &Value, key: &str) -> Vec<String> {
    list.as_array().unwrap().iter().map(|item| item[key].as_str().unwrap().to_string()).collect()
}

struct Podcasts {
    library: Uuid,
    hidden_library: Uuid,
    cast: Uuid,
    hidden: Uuid,
    episodes: [Uuid; 3],
}

async fn podcasts(pool: &sqlx::PgPool) -> Podcasts {
    let library = library(pool, "PODCAST", "Podcasts", true).await;
    let hidden_library = library_of(pool, false).await;
    let podcast = |library: Uuid, title: &'static str, active: bool, created: &'static str| {
        put(
            pool,
            "podcast_entity",
            json!({"library_entity_id": library, "feed_url": format!("http://feeds.test/{title}"), "title": title,
                   "author": "The Suite", "active": active, "date_created": created,
                   "last_refreshed_at": "2026-05-01T06:00:00.250Z"}),
        )
    };
    let cast = podcast(library, "Contract Cast", true, "2026-01-02T00:00:00Z").await;
    podcast(library, "Another Cast", true, "2026-01-03T00:00:00Z").await;
    podcast(library, "Left Cast", false, "2026-01-01T00:00:00Z").await;
    let hidden = podcast(hidden_library, "Hidden Cast", true, "2026-01-04T00:00:00Z").await;
    let mut episodes = [Uuid::nil(); 3];
    for (index, (number, published, hint)) in
        [(1, Some("2026-04-01T08:00:00Z"), 0), (2, Some("2026-04-08T08:00:00.500Z"), 1_800_000), (3, None, 0)].into_iter().enumerate()
    {
        episodes[index] = put(
            pool,
            "podcast_episode_entity",
            json!({"podcast_entity_id": cast, "guid": format!("guid-{number}"), "enclosure_url": "http://feeds.test/a.mp3",
                   "episode_number": number, "season_number": 1, "published_at": published,
                   "duration_hint_in_milliseconds": hint}),
        )
        .await;
        put(pool, "metadata_entity", json!({"podcast_episode_entity_id": episodes[index], "title": format!("Episode {number}")})).await;
    }
    put(pool, "podcast_episode_entity", json!({"podcast_entity_id": hidden, "guid": "h", "enclosure_url": "http://feeds.test/h.mp3"})).await;
    let directory = directory(pool).await;
    put(pool, "image_entity", json!({"directory_entity_id": directory, "path": "/c/cast.jpg", "type": "COVER", "podcast_entity_id": cast})).await;
    put(pool, "metadata_entity", json!({"podcast_entity_id": cast, "description": "About contracts."})).await;
    // The first episode is fetched; its file is measured.
    put(pool, "media_file_entity", json!({"directory_entity_id": directory, "path": "/cache/podcasts/1.mp3", "size": 9, "podcast_episode_entity_id": episodes[0], "duration_in_milliseconds": 1_234_000})).await;
    Podcasts { library, hidden_library, cast, hidden, episodes }
}

/// A later library than the first: a new podcast goes to the oldest one.
async fn library_of(pool: &sqlx::PgPool, visible: bool) -> Uuid {
    let fields = json!({"library_type": "PODCAST", "name": "Private podcasts", "visible_to_all": visible,
                        "date_created": "2026-09-01T00:00:00Z"});
    put(pool, "library_entity", fields).await
}

#[tokio::test]
async fn the_followed_podcasts_are_listed_by_title() {
    let Some(api) = api().await else { return };
    let podcasts = podcasts(&api.db.pool).await;
    let (me, boss) = (user("me"), admin("boss"));

    let data = api.data("{ podcasts { content { title } totalElements size } }", Some(&me)).await;
    assert_eq!(names(&data["podcasts"]["content"], "title"), ["Another Cast", "Contract Cast"]);
    assert_eq!((&data["podcasts"]["totalElements"], &data["podcasts"]["size"]), (&json!(2), &json!(20)));
    assert_eq!(api.data("{ podcasts { totalElements } }", Some(&boss)).await["podcasts"]["totalElements"], 3);
    // A podcast has no release year: that sorts by title too.
    let data = api.data("{ podcasts(sorting: RELEASE_YEAR, sortingOrder: DESCENDING) { content { title } } }", Some(&me)).await;
    assert_eq!(names(&data["podcasts"]["content"], "title"), ["Contract Cast", "Another Cast"]);
    let data = api.data("{ podcasts(sorting: DATE_CREATED, sortingOrder: DESCENDING, size: 1) { content { title } totalPages } }", Some(&me)).await;
    assert_eq!((names(&data["podcasts"]["content"], "title"), &data["podcasts"]["totalPages"]), (vec!["Another Cast".to_string()], &json!(2)));
    let in_library = |library: Uuid| format!("{{ podcasts(libraryId: \"{library}\") {{ totalElements }} }}");
    assert_eq!(api.data(&in_library(podcasts.library), Some(&me)).await["podcasts"]["totalElements"], 2);
    assert_eq!(api.data(&in_library(podcasts.hidden_library), Some(&me)).await["podcasts"]["totalElements"], 0);
    assert_eq!(api.data(&in_library(podcasts.hidden_library), Some(&boss)).await["podcasts"]["totalElements"], 1);
    assert_eq!(api.refusal("{ podcasts { totalElements } }", None).await, "UNAUTHORIZED");

    let query = |id: Uuid| {
        format!(
            "{{ podcastById(id: \"{id}\") {{ title author feedUrl active lastRefreshedAt images {{ type }}
               metadata {{ description }} episodeOrder }} }}"
        )
    };
    assert_eq!(
        api.data(&query(podcasts.cast), Some(&me)).await["podcastById"],
        json!({"title": "Contract Cast", "author": "The Suite", "feedUrl": "http://feeds.test/Contract Cast", "active": true,
               "lastRefreshedAt": "2026-05-01T06:00:00.250Z", "images": [{"type": "COVER"}],
               "metadata": [{"description": "About contracts."}], "episodeOrder": "DESCENDING"})
    );
    assert_eq!(api.data(&query(podcasts.hidden), Some(&me)).await["podcastById"], Value::Null);
    assert_eq!(api.data(&query(podcasts.hidden), Some(&boss)).await["podcastById"]["images"], json!([]));
    assert_eq!(api.data(&query(Uuid::new_v4()), Some(&me)).await["podcastById"], Value::Null);
    api.db.close().await;
}

#[tokio::test]
async fn episodes_come_in_the_order_the_caller_chose() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let podcasts = podcasts(pool).await;
    let (me, other) = (user("me"), user("other"));
    let my_id = api.user_id(&me).await;
    let episodes = |more: &str| {
        format!(
            "{{ podcastEpisodes(podcastId: \"{}\"{more}) {{ content {{ episodeNumber }} totalElements totalPages number size }} }}",
            podcasts.cast
        )
    };
    let numbers = |data: &Value| -> Vec<i64> {
        data["podcastEpisodes"]["content"].as_array().unwrap().iter().map(|e| e["episodeNumber"].as_i64().unwrap()).collect()
    };
    // The newest first, unless the caller stored or asks otherwise. An episode without a date
    // goes before the newest then, and after it the other way round.
    let data = api.data(&episodes(""), Some(&me)).await;
    assert_eq!(numbers(&data), [3, 2, 1]);
    assert_eq!(data["podcastEpisodes"]["totalElements"], 3);
    assert_eq!((&data["podcastEpisodes"]["number"], &data["podcastEpisodes"]["size"]), (&json!(0), &json!(25)));
    assert_eq!(numbers(&api.data(&episodes(", sortingOrder: ASCENDING"), Some(&me)).await), [1, 2, 3]);
    let data = api.data(&episodes(", size: 2, page: 1"), Some(&me)).await;
    assert_eq!((numbers(&data), &data["podcastEpisodes"]["totalPages"]), (vec![1], &json!(2)));

    let set = |order: &str| format!("mutation {{ setPodcastEpisodeOrder(podcastId: \"{}\", order: {order}) }}", podcasts.cast);
    assert_eq!(api.data(&set("ASCENDING"), Some(&me)).await["setPodcastEpisodeOrder"], true);
    assert_eq!(numbers(&api.data(&episodes(""), Some(&me)).await), [1, 2, 3]);
    assert_eq!(numbers(&api.data(&episodes(", sortingOrder: DESCENDING"), Some(&me)).await), [3, 2, 1]);
    assert_eq!(numbers(&api.data(&episodes(""), Some(&other)).await), [3, 2, 1]);
    let order = "{ podcasts { content { title episodeOrder } } }";
    assert_eq!(
        api.data(order, Some(&me)).await["podcasts"]["content"],
        json!([{"title": "Another Cast", "episodeOrder": "DESCENDING"}, {"title": "Contract Cast", "episodeOrder": "ASCENDING"}])
    );
    assert_eq!(api.data(order, Some(&other)).await["podcasts"]["content"][1]["episodeOrder"], "DESCENDING");
    assert_eq!(api.data(&set("DESCENDING"), Some(&me)).await["setPodcastEpisodeOrder"], true);
    assert_eq!(count(pool, "select count(*) from user_podcast_preference where episode_order = 'DESCENDING'").await, 1);
    assert_eq!(api.refusal(&set("ASCENDING"), None).await, "UNAUTHORIZED");

    // The episodes of a podcast the caller may not see are nobody's to list.
    let hidden = format!("{{ podcastEpisodes(podcastId: \"{}\") {{ totalElements }} }}", podcasts.hidden);
    assert_eq!(api.data(&hidden, Some(&me)).await["podcastEpisodes"]["totalElements"], 0);
    assert_eq!(api.data(&hidden, Some(&admin("boss"))).await["podcastEpisodes"]["totalElements"], 1);
    assert_eq!(api.refusal(&episodes(""), None).await, "UNAUTHORIZED");

    watch_status(pool, my_id, "podcast_episode_entity_id", podcasts.episodes[0], json!({"progress_in_milliseconds": 5000})).await;
    let query = |id: Uuid| {
        format!(
            "{{ podcastEpisodeById(id: \"{id}\") {{ episodeNumber seasonNumber publishedAt downloaded durationInMilliseconds
               podcast {{ title }} metadata {{ title }} mediaFile {{ path }} watchStatus {{ progressInMilliseconds }} }} }}"
        )
    };
    assert_eq!(
        api.data(&query(podcasts.episodes[0]), Some(&me)).await["podcastEpisodeById"],
        json!({"episodeNumber": 1, "seasonNumber": 1, "publishedAt": "2026-04-01T08:00:00Z", "downloaded": true,
               "durationInMilliseconds": 1_234_000, "podcast": {"title": "Contract Cast"}, "metadata": [{"title": "Episode 1"}],
               "mediaFile": [{"path": "/cache/podcasts/1.mp3"}], "watchStatus": [{"progressInMilliseconds": 5000}]})
    );
    // Not fetched: what the feed says of its length, if it says anything.
    let second = api.data(&query(podcasts.episodes[1]), Some(&me)).await["podcastEpisodeById"].clone();
    assert_eq!((&second["downloaded"], &second["durationInMilliseconds"]), (&json!(false), &json!(1_800_000)));
    assert_eq!((&second["publishedAt"], &second["mediaFile"], &second["watchStatus"]), (&json!("2026-04-08T08:00:00.500Z"), &json!([]), &json!([])));
    let third = api.data(&query(podcasts.episodes[2]), Some(&me)).await["podcastEpisodeById"].clone();
    assert_eq!((&third["durationInMilliseconds"], &third["publishedAt"]), (&Value::Null, &Value::Null));
    assert_eq!(api.data(&query(podcasts.episodes[0]), Some(&other)).await["podcastEpisodeById"]["watchStatus"], json!([]));
    let hidden_episode: Uuid = sqlx::query_scalar("select id from podcast_episode_entity where guid = 'h'").fetch_one(pool).await.unwrap();
    assert_eq!(api.data(&query(hidden_episode), Some(&me)).await["podcastEpisodeById"], Value::Null);
    assert_eq!(api.data(&query(Uuid::new_v4()), Some(&me)).await["podcastEpisodeById"], Value::Null);
    api.db.close().await;
}

#[tokio::test]
async fn the_directory_is_searched_at_itunes() {
    let itunes = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("media", "podcast"))
        .and(query_param("limit", "20"))
        .and(query_param("term", "contract cast & co"))
        .and(header("User-Agent", "IsterServer/1.0 (info@ister.app)"))
        .respond_with(ResponseTemplate::new(200).insert_header("Content-Type", "text/javascript; charset=utf-8").set_body_string(
            json!({"resultCount": 3, "results": [
                {"collectionName": "Contract Cast", "artistName": "The Suite", "feedUrl": "http://feeds.test/feed.xml",
                 "artworkUrl600": "http://img.test/600.jpg"},
                {"collectionName": "Without a feed"},
                "nonsense",
                {"feedUrl": "http://feeds.test/bare.xml", "collectionName": 7}
            ]})
            .to_string(),
        ))
        .mount(&itunes)
        .await;
    Mock::given(method("GET")).and(query_param("term", "broken")).respond_with(ResponseTemplate::new(503)).mount(&itunes).await;
    Mock::given(method("GET")).and(query_param("term", "empty")).respond_with(ResponseTemplate::new(200)).mount(&itunes).await;
    Mock::given(method("GET")).and(query_param("term", "other")).respond_with(ResponseTemplate::new(200).set_body_string("{\"results\": 3}")).mount(&itunes).await;
    let base = itunes.uri();
    let Some(api) = api_with(|config| config.set("app.ister.api.podcast.itunes-base", base)).await else { return };
    let me = user("me");
    let search = |term: &str| format!("{{ searchPodcastDirectory(term: \"{term}\") {{ name author feedUrl artworkUrl }} }}");

    assert_eq!(
        api.data(&search("contract cast & co"), Some(&me)).await["searchPodcastDirectory"],
        json!([
            {"name": "Contract Cast", "author": "The Suite", "feedUrl": "http://feeds.test/feed.xml", "artworkUrl": "http://img.test/600.jpg"},
            {"name": null, "author": null, "feedUrl": "http://feeds.test/bare.xml", "artworkUrl": null}
        ])
    );
    // A directory that fails, says nothing or says something else has no answers.
    for term in ["broken", "empty", "other", "unmatched"] {
        assert_eq!(api.data(&search(term), Some(&me)).await["searchPodcastDirectory"], json!([]), "{term}");
    }
    assert_eq!(api.refusal(&search("contract"), None).await, "UNAUTHORIZED");
    api.db.close().await;
}

async fn declare(api: &Api, queue: &str) {
    let channel = api.broker.channel().await.unwrap();
    let options = QueueDeclareOptions { durable: true, ..Default::default() };
    channel.queue_declare(queue.into(), options, FieldTable::default()).await.unwrap();
}

/// The messages waiting in a queue that mention `needle`, with their type; others are left out.
async fn messages_about(api: &Api, queue: &str, needle: &str) -> Vec<Value> {
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let channel = api.broker.channel().await.unwrap();
    let mut found = Vec::new();
    while let Some(message) = channel.basic_get(queue.into(), BasicGetOptions { no_ack: true }).await.unwrap() {
        let body = String::from_utf8_lossy(&message.delivery.data).into_owned();
        if body.contains(needle) {
            found.push(serde_json::from_str(&body).unwrap());
        }
    }
    found
}

#[tokio::test]
async fn following_leaving_refreshing_and_fetching_tell_the_workers() {
    if std::env::var("ISTER_TEST_AMQP").is_err() {
        return;
    }
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let (me, boss) = (user("me"), admin("boss"));
    const REFRESH: &str = "app.ister.server.PodcastRefreshRequested";
    const SEARCH: &str = "app.ister.server.SearchIndexRequested";
    const DOWNLOAD: &str = "app.ister.server.PodcastEpisodeDownloadRequested.test-node-cache-directory";
    for queue in [REFRESH, SEARCH, DOWNLOAD] {
        declare(&api, queue).await;
    }
    let subscribe = "mutation { subscribePodcast(feedUrl: \"  http://feeds.test/new.xml \") { id title feedUrl active } }";
    assert_eq!(api.refusal(subscribe, Some(&me)).await, "FORBIDDEN");
    assert_eq!(api.refusal(subscribe, None).await, "UNAUTHORIZED");
    // Without a podcast library there is nowhere to put one.
    assert_eq!(api.refusal(subscribe, Some(&boss)).await, "INTERNAL_ERROR");
    assert_eq!(count(pool, "select count(*) from podcast_entity").await, 0);

    let podcasts = podcasts(pool).await;
    let followed = api.data(subscribe, Some(&boss)).await["subscribePodcast"].clone();
    let id = followed["id"].as_str().unwrap().to_string();
    // The url stands in for the title until the feed has been read.
    assert_eq!(followed, json!({"id": id, "title": "http://feeds.test/new.xml", "feedUrl": "http://feeds.test/new.xml", "active": true}));
    let library: Uuid = sqlx::query_scalar("select library_entity_id from podcast_entity where feed_url = 'http://feeds.test/new.xml'").fetch_one(pool).await.unwrap();
    assert_eq!(library, podcasts.library);
    let refreshes = messages_about(&api, REFRESH, &id).await;
    assert_eq!(refreshes, [json!({"version": 0, "eventType": "PODCAST_REFRESH_REQUESTED", "podcastId": id})]);
    let indexed = messages_about(&api, SEARCH, &id).await;
    assert_eq!(indexed.len(), 1);
    assert_eq!((&indexed[0]["entityType"], &indexed[0]["action"], &indexed[0]["eventType"]), (&json!("PODCAST"), &json!("UPSERT"), &json!("SEARCH_INDEX_REQUESTED")));

    let unsubscribe = format!("mutation {{ unsubscribePodcast(id: \"{id}\") }}");
    assert_eq!(api.refusal(&unsubscribe, Some(&me)).await, "FORBIDDEN");
    assert_eq!(api.data(&unsubscribe, Some(&boss)).await["unsubscribePodcast"], true);
    assert_eq!(count(pool, "select count(*) from podcast_entity where not active and feed_url = 'http://feeds.test/new.xml'").await, 1);
    assert_eq!(messages_about(&api, SEARCH, &id).await[0]["action"], "DELETE");
    let unknown = format!("mutation {{ unsubscribePodcast(id: \"{}\") }}", Uuid::new_v4());
    assert_eq!(api.refusal(&unknown, Some(&boss)).await, "NOT_FOUND");

    // Following again is the same podcast, read again; nothing new to index.
    assert_eq!(api.data(subscribe, Some(&boss)).await["subscribePodcast"], followed);
    assert_eq!(messages_about(&api, REFRESH, &id).await.len(), 1);
    assert!(messages_about(&api, SEARCH, &id).await.is_empty());
    assert_eq!(count(pool, "select count(*) from podcast_entity where feed_url = 'http://feeds.test/new.xml'").await, 1);

    // Every followed feed, and none that was left.
    assert_eq!(api.data("mutation { refreshPodcasts }", Some(&me)).await["refreshPodcasts"], true);
    let asked = messages_about(&api, REFRESH, "podcastId").await;
    let left: Uuid = sqlx::query_scalar("select id from podcast_entity where not active").fetch_one(pool).await.unwrap();
    let mine: Vec<&Value> = asked.iter().filter(|message| message["podcastId"] != json!(left)).collect();
    assert!(asked.iter().all(|message| message["podcastId"] != json!(left)));
    for podcast in [json!(id), json!(podcasts.cast), json!(podcasts.hidden)] {
        assert!(mine.iter().any(|message| message["podcastId"] == podcast), "{podcast}");
    }
    assert_eq!(api.refusal("mutation { refreshPodcasts }", None).await, "UNAUTHORIZED");

    let download = |episode: Uuid| format!("mutation {{ downloadPodcastEpisode(episodeId: \"{episode}\") }}");
    assert_eq!(api.data(&download(podcasts.episodes[1]), Some(&me)).await["downloadPodcastEpisode"], true);
    let episode = podcasts.episodes[1].to_string();
    assert_eq!(
        messages_about(&api, DOWNLOAD, &episode).await,
        [json!({"version": 0, "eventType": "PODCAST_EPISODE_DOWNLOAD_REQUESTED", "podcastEpisodeId": episode})]
    );
    let hidden_episode: Uuid = sqlx::query_scalar("select id from podcast_episode_entity where guid = 'h'").fetch_one(pool).await.unwrap();
    assert_eq!(api.refusal(&download(hidden_episode), Some(&me)).await, "NOT_FOUND");
    assert_eq!(api.refusal(&download(Uuid::new_v4()), Some(&me)).await, "NOT_FOUND");
    assert_eq!(api.refusal(&download(podcasts.episodes[1]), None).await, "UNAUTHORIZED");
    api.db.close().await;
}
