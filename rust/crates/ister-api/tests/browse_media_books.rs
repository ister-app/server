mod browse_media_fixtures;
mod common;

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use browse_media_fixtures::{count, directory, library, person, put, watch_status};
use common::{Api, admin, api, principal, user};
use ister_web::{Principal, Role};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

fn names(list: &Value, key: &str) -> Vec<String> {
    list.as_array().unwrap().iter().map(|item| item[key].as_str().unwrap().to_string()).collect()
}

struct Books {
    hidden_library: Uuid,
    comics: Uuid,
    author: Uuid,
    flight: Uuid,
    hidden: Uuid,
    epub: Uuid,
    chapters: [Uuid; 3],
    heron: Uuid,
    bare: Uuid,
}

async fn books(pool: &sqlx::PgPool) -> Books {
    let open = library(pool, "BOOK", "Books", true).await;
    let comics = library(pool, "COMIC", "Comics", true).await;
    let hidden_library = library(pool, "BOOK", "Private", false).await;
    let author = person(pool, "Ada Writer").await;
    let saga = put(pool, "series_entity", json!({"library_entity_id": open, "person_entity_id": author, "name": "Saga"})).await;
    let book = |library: Uuid, name: &'static str, more: Value| {
        let mut fields = json!({"library_entity_id": library, "name": name, "release_year": 0});
        for (key, value) in more.as_object().unwrap() {
            fields[key] = value.clone();
        }
        put(pool, "book_entity", fields)
    };
    let flight = book(open, "Saga - Night Flight", json!({"person_entity_id": author, "title": "Night Flight", "series_entity_id": saga, "series_index": 2.0})).await;
    book(open, "Dawn", json!({"person_entity_id": author, "release_year": 2010, "series_entity_id": saga, "series_index": 1.5})).await;
    book(open, "Zenith", json!({"person_entity_id": author, "release_year": 1990, "series_entity_id": saga})).await;
    let hidden = book(hidden_library, "Secret", json!({"person_entity_id": author})).await;

    for (uri, title, released, created) in [
        ("openlibrary://OL1W", "From Open Library", Some("2003-01-01"), "2026-01-01T00:00:00Z"),
        ("/books/night.epub", "From the epub", Some("2001-06-01"), "2026-01-02T00:00:00Z"),
        ("/books/night.nfo", "From the nfo", None, "2026-01-03T00:00:00Z"),
    ] {
        put(pool, "metadata_entity", json!({"book_entity_id": flight, "source_uri": uri, "title": title, "released": released, "date_created": created})).await;
    }
    let directory = directory(pool).await;
    let epub = put(pool, "media_file_entity", json!({"directory_entity_id": directory, "path": "/books/night.epub", "size": 5, "book_entity_id": flight, "media_overlays": true})).await;
    put(pool, "image_entity", json!({"directory_entity_id": directory, "path": "/c/night.jpg", "type": "COVER", "book_entity_id": flight})).await;
    let mut chapters = [Uuid::nil(); 3];
    for (index, number) in [3, 1, 2].into_iter().enumerate() {
        let chapter = put(pool, "chapter_entity", json!({"person_entity_id": author, "book_entity_id": flight, "number": number})).await;
        put(pool, "media_file_entity", json!({"directory_entity_id": directory, "path": format!("/books/night/{number}.mp3"), "size": 5, "chapter_entity_id": chapter, "duration_in_milliseconds": 60_000 * number})).await;
        put(pool, "metadata_entity", json!({"chapter_entity_id": chapter, "title": format!("Chapter {number}")})).await;
        chapters[index] = chapter;
    }
    // In the order of the book.
    let chapters = [chapters[1], chapters[2], chapters[0]];

    // Comics: a series with artwork of its own, and one that borrows the cover of its first volume.
    let heron = put(pool, "series_entity", json!({"library_entity_id": comics, "name": "Dr. Heron", "start_year": 1999, "default_reading_direction": "RTL", "date_created": "2026-02-02T00:00:00Z"})).await;
    let bare = put(pool, "series_entity", json!({"library_entity_id": comics, "name": "Bare", "date_created": "2026-02-01T00:00:00Z"})).await;
    put(pool, "image_entity", json!({"directory_entity_id": directory, "path": "/c/heron-a.jpg", "type": "COVER", "series_entity_id": heron, "id": "00000000-0000-0000-0000-000000000001"})).await;
    put(pool, "image_entity", json!({"directory_entity_id": directory, "path": "/c/heron-b.jpg", "type": "COVER", "series_entity_id": heron, "selected": true, "id": "00000000-0000-0000-0000-000000000002"})).await;
    put(pool, "image_entity", json!({"directory_entity_id": directory, "path": "/c/heron-bg.jpg", "type": "BACKGROUND", "series_entity_id": heron})).await;
    put(pool, "metadata_entity", json!({"series_entity_id": heron, "description": "A heron."})).await;
    let second = book(comics, "Bare 2", json!({"series_entity_id": bare, "series_index": 2.0})).await;
    let first = book(comics, "Bare 1", json!({"series_entity_id": bare, "series_index": 1.0})).await;
    put(pool, "image_entity", json!({"directory_entity_id": directory, "path": "/c/bare-2.jpg", "type": "COVER", "book_entity_id": second})).await;
    put(pool, "image_entity", json!({"directory_entity_id": directory, "path": "/c/bare-1.jpg", "type": "COVER", "book_entity_id": first})).await;
    Books { hidden_library, comics, author, flight, hidden, epub, chapters, heron, bare }
}

#[tokio::test]
async fn books_are_paged_and_narrowed_to_what_the_caller_may_see() {
    let Some(api) = api().await else { return };
    let books = books(&api.db.pool).await;
    let (me, boss) = (user("me"), admin("boss"));

    let data = api.data("{ books { content { name title releaseYear seriesIndex } totalElements size } }", Some(&me)).await;
    assert_eq!(names(&data["books"]["content"], "name"), ["Bare 1", "Bare 2", "Dawn", "Saga - Night Flight", "Zenith"]);
    assert_eq!(names(&data["books"]["content"], "title"), ["Bare 1", "Bare 2", "Dawn", "Night Flight", "Zenith"]);
    // The year of the book itself, else the earliest of its metadata, else none.
    let years: Vec<i64> = data["books"]["content"].as_array().unwrap().iter().map(|b| b["releaseYear"].as_i64().unwrap()).collect();
    assert_eq!(years, [0, 0, 2010, 2001, 1990]);
    assert_eq!(data["books"]["content"][2]["seriesIndex"], 1.5);
    assert_eq!((&data["books"]["totalElements"], &data["books"]["size"]), (&json!(5), &json!(20)));
    assert_eq!(api.data("{ books { totalElements } }", Some(&boss)).await["books"]["totalElements"], 6);

    let of_author = format!("{{ books(authorId: \"{}\", sorting: RELEASE_YEAR, sortingOrder: DESCENDING) {{ content {{ name }} }} }}", books.author);
    assert_eq!(names(&api.data(&of_author, Some(&me)).await["books"]["content"], "name"), ["Dawn", "Zenith", "Saga - Night Flight"]);
    assert_eq!(api.data(&of_author, Some(&boss)).await["books"]["content"].as_array().unwrap().len(), 4);
    let nobody = format!("{{ books(authorId: \"{}\") {{ totalElements }} }}", Uuid::new_v4());
    assert_eq!(api.data(&nobody, Some(&me)).await["books"]["totalElements"], 0);
    let in_library = |library: Uuid| format!("{{ books(libraryId: \"{library}\") {{ totalElements }} }}");
    assert_eq!(api.data(&in_library(books.comics), Some(&me)).await["books"]["totalElements"], 2);
    assert_eq!(api.data(&in_library(books.hidden_library), Some(&me)).await["books"]["totalElements"], 0);
    assert_eq!(api.data(&in_library(books.hidden_library), Some(&boss)).await["books"]["totalElements"], 1);
    assert_eq!(api.refusal("{ books { totalElements } }", Some(&principal("n", &[Role::Node]))).await, "FORBIDDEN");
    api.db.close().await;
}

#[tokio::test]
async fn a_book_shows_its_parts_and_how_far_the_caller_is() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let books = books(pool).await;
    let (me, other) = (user("me"), user("other"));
    let my_id = api.user_id(&me).await;
    let query = |id: Uuid| {
        format!(
            "{{ bookById(id: \"{id}\") {{ name title author {{ name }} series {{ name }} seriesIndex
               chapters {{ number author {{ name }} book {{ name }} metadata {{ title }} mediaFile {{ path }} watchStatus {{ watched progressInMilliseconds }} }}
               resumeChapter {{ number }} epubFiles {{ path mediaOverlays }} metadata {{ title }} images {{ path }}
               progress {{ mode progress finished durationInMilliseconds positionInMilliseconds updatedAt }}
               watchStatus {{ readingLocation readingProgress watched }} }} }}"
        )
    };
    let book = api.data(&query(books.flight), Some(&me)).await["bookById"].clone();
    assert_eq!((&book["title"], &book["author"]["name"], &book["series"]["name"]), (&json!("Night Flight"), &json!("Ada Writer"), &json!("Saga")));
    assert_eq!(book["seriesIndex"], 2.0);
    assert_eq!(book["chapters"].as_array().unwrap().iter().map(|c| c["number"].as_i64().unwrap()).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(
        book["chapters"][0],
        json!({"number": 1, "author": {"name": "Ada Writer"}, "book": {"name": "Saga - Night Flight"},
               "metadata": [{"title": "Chapter 1"}], "mediaFile": [{"path": "/books/night/1.mp3"}], "watchStatus": []})
    );
    assert_eq!(book["epubFiles"], json!([{"path": "/books/night.epub", "mediaOverlays": true}]));
    assert_eq!(names(&book["metadata"], "title"), ["From the nfo", "From the epub", "From Open Library"]);
    assert_eq!(book["images"], json!([{"path": "/c/night.jpg"}]));
    // Never started.
    assert_eq!((&book["resumeChapter"], &book["progress"], &book["watchStatus"]), (&Value::Null, &Value::Null, &json!([])));

    // Listened: the first chapter to the end, the second halfway.
    watch_status(pool, my_id, "chapter_entity_id", books.chapters[0], json!({"watched": true, "progress_in_milliseconds": 60_000, "date_updated": "2026-03-01T10:00:00Z"})).await;
    watch_status(pool, my_id, "chapter_entity_id", books.chapters[1], json!({"progress_in_milliseconds": 30_000, "date_updated": "2026-03-01T11:00:00Z"})).await;
    let book = api.data(&query(books.flight), Some(&me)).await["bookById"].clone();
    assert_eq!(book["resumeChapter"], json!({"number": 2}));
    assert_eq!(book["chapters"][1]["watchStatus"], json!([{"watched": false, "progressInMilliseconds": 30000}]));
    assert_eq!(book["progress"]["mode"], "LISTENING");
    assert_eq!((&book["progress"]["durationInMilliseconds"], &book["progress"]["positionInMilliseconds"]), (&json!(360_000), &json!(90_000)));
    assert_eq!((&book["progress"]["progress"], &book["progress"]["finished"]), (&json!(0.25), &json!(false)));
    assert_eq!(book["progress"]["updatedAt"], "2026-03-01T11:00:00Z");
    // The chapter played last was played to its end: the next one.
    sqlx::query("update watch_status_entity set watched = true where chapter_entity_id = $1").bind(books.chapters[1]).execute(pool).await.unwrap();
    assert_eq!(api.data(&query(books.flight), Some(&me)).await["bookById"]["resumeChapter"], json!({"number": 3}));
    // Nobody else listened.
    let theirs = api.data(&query(books.flight), Some(&other)).await["bookById"].clone();
    assert_eq!((&theirs["resumeChapter"], &theirs["progress"]), (&Value::Null, &Value::Null));
    // In a list, each of these is one query for all books.
    let list = api.data("{ books { content { name resumeChapter { number } progress { mode } } } }", Some(&me)).await;
    assert_eq!(list["books"]["content"][3], json!({"name": "Saga - Night Flight", "resumeChapter": {"number": 3}, "progress": {"mode": "LISTENING"}}));
    assert_eq!(list["books"]["content"][0]["progress"], Value::Null);

    assert_eq!(api.data(&query(books.hidden), Some(&me)).await["bookById"], Value::Null);
    assert_eq!(api.data(&query(books.hidden), Some(&admin("boss"))).await["bookById"]["name"], "Secret");
    assert_eq!(api.data(&query(Uuid::new_v4()), Some(&me)).await["bookById"], Value::Null);

    let chapter = |id: Uuid| format!("{{ chapterById(id: \"{id}\") {{ number book {{ title }} }} }}");
    assert_eq!(api.data(&chapter(books.chapters[2]), Some(&me)).await["chapterById"], json!({"number": 3, "book": {"title": "Night Flight"}}));
    assert_eq!(api.data(&chapter(Uuid::new_v4()), Some(&me)).await["chapterById"], Value::Null);
    assert_eq!(api.refusal(&chapter(books.chapters[2]), None).await, "UNAUTHORIZED");
    let secret = put(pool, "chapter_entity", json!({"person_entity_id": books.author, "book_entity_id": books.hidden, "number": 1})).await;
    assert_eq!(api.data(&chapter(secret), Some(&me)).await["chapterById"], Value::Null);
    assert_eq!(api.data(&chapter(secret), Some(&admin("boss"))).await["chapterById"]["number"], 1);
    api.db.close().await;
}

#[tokio::test]
async fn reading_progress_is_stored_per_user_and_feeds_continue_watching() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let books = books(pool).await;
    let (me, other) = (user("me"), user("other"));
    let update = |book: Uuid, progress: f64| {
        format!(
            "mutation {{ updateReadingProgress(bookId: \"{book}\", location: \"epubcfi(/6/2!/4/2)\", progress: {progress})
               {{ readingLocation readingProgress watched playQueueItemId }} }}"
        )
    };
    let saved = api.data(&update(books.flight, 0.3), Some(&me)).await["updateReadingProgress"].clone();
    assert_eq!(saved, json!({"readingLocation": "epubcfi(/6/2!/4/2)", "readingProgress": 0.3, "watched": false, "playQueueItemId": books.flight.to_string()}));
    assert_eq!(count(pool, "select count(*) from continue_watching where book_entity_id is not null").await, 1);
    let shown = format!("{{ bookById(id: \"{}\") {{ watchStatus {{ readingLocation readingProgress }} progress {{ mode progress }} }} }}", books.flight);
    let book = api.data(&shown, Some(&me)).await["bookById"].clone();
    assert_eq!(book["watchStatus"], json!([{"readingLocation": "epubcfi(/6/2!/4/2)", "readingProgress": 0.3}]));
    assert_eq!(book["progress"], json!({"mode": "READING", "progress": 0.3}));
    assert_eq!(api.data(&shown, Some(&other)).await["bookById"]["watchStatus"], json!([]));

    // Saving the same place again is no new moment of reading.
    let moment = "select extract(epoch from date_updated)::int8 from watch_status_entity where book_entity_id is not null";
    let before = count(pool, moment).await;
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    api.data(&update(books.flight, 0.3), Some(&me)).await;
    assert_eq!(count(pool, moment).await, before);
    assert_eq!(count(pool, "select count(*) from watch_status_entity where book_entity_id is not null").await, 1);

    // The last pages are not read by anybody; more than everything is everything.
    let done = api.data(&update(books.flight, 1.7), Some(&me)).await["updateReadingProgress"].clone();
    assert_eq!((&done["readingProgress"], &done["watched"]), (&json!(1.0), &json!(true)));
    assert_eq!(api.data(&update(books.flight, 0.97), Some(&me)).await["updateReadingProgress"]["watched"], true);

    assert_eq!(api.refusal(&update(books.hidden, 0.5), Some(&me)).await, "NOT_FOUND");
    assert_eq!(api.refusal(&update(Uuid::new_v4(), 0.5), Some(&me)).await, "NOT_FOUND");
    assert_eq!(api.refusal(&update(books.flight, 0.5), None).await, "UNAUTHORIZED");
    api.db.close().await;
}

#[tokio::test]
async fn series_show_their_books_cover_and_the_direction_the_caller_reads_in() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let books = books(pool).await;
    let (me, other) = (user("me"), user("other"));

    let data = api.data("{ series { content { name startYear } totalElements } }", Some(&me)).await;
    assert_eq!(names(&data["series"]["content"], "name"), ["Bare", "Dr. Heron", "Saga"]);
    assert_eq!(data["series"]["content"][1]["startYear"], 1999);
    let comics = format!("{{ series(libraryId: \"{}\", sorting: DATE_CREATED, sortingOrder: DESCENDING) {{ content {{ name }} }} }}", books.comics);
    assert_eq!(names(&api.data(&comics, Some(&me)).await["series"]["content"], "name"), ["Dr. Heron", "Bare"]);
    let closed = format!("{{ series(libraryId: \"{}\") {{ totalElements }} }}", books.hidden_library);
    assert_eq!(api.data(&closed, Some(&me)).await["series"]["totalElements"], 0);
    // A series has no release year to sort on.
    assert_eq!(api.refusal("{ series(sorting: RELEASE_YEAR) { totalElements } }", Some(&me)).await, "INTERNAL_ERROR");
    assert_eq!(api.refusal("{ series { totalElements } }", None).await, "UNAUTHORIZED");

    let query = |id: Uuid| {
        format!(
            "{{ seriesById(id: \"{id}\") {{ name author {{ name }} books {{ name }} metadata {{ description }}
               images {{ path }} cover {{ path }} readingDirection userReadingDirection }} }}"
        )
    };
    let heron = api.data(&query(books.heron), Some(&me)).await["seriesById"].clone();
    assert_eq!(heron["author"], Value::Null);
    assert_eq!(heron["metadata"], json!([{"description": "A heron."}]));
    assert_eq!(heron["images"].as_array().unwrap().len(), 3);
    // The cover an admin selected goes before the first one.
    assert_eq!(heron["cover"], json!({"path": "/c/heron-b.jpg"}));
    assert_eq!((&heron["readingDirection"], &heron["userReadingDirection"]), (&json!("RTL"), &Value::Null));
    sqlx::query("update image_entity set selected = false").execute(pool).await.unwrap();
    assert_eq!(api.data(&query(books.heron), Some(&me)).await["seriesById"]["cover"], json!({"path": "/c/heron-a.jpg"}));

    // No artwork of its own: the cover of its first volume.
    let bare = api.data(&query(books.bare), Some(&me)).await["seriesById"].clone();
    assert_eq!(names(&bare["books"], "name"), ["Bare 1", "Bare 2"]);
    assert_eq!(bare["cover"], json!({"path": "/c/bare-1.jpg"}));
    assert_eq!(bare["readingDirection"], "LTR");
    // A book whose place in the series is unknown comes last; no book with a cover, no cover.
    let list = api.data("{ series { content { name books { name } cover { path } author { name } } } }", Some(&me)).await;
    let saga = &list["series"]["content"][2];
    assert_eq!(names(&saga["books"], "name"), ["Dawn", "Saga - Night Flight", "Zenith"]);
    assert_eq!((&saga["cover"], &saga["author"]["name"]), (&json!({"path": "/c/night.jpg"}), &json!("Ada Writer")));
    assert_eq!(list["series"]["content"][0]["cover"], json!({"path": "/c/bare-1.jpg"}));

    let set = |direction: &str| format!("mutation {{ setSeriesReadingDirection(seriesId: \"{}\", direction: {direction}) }}", books.bare);
    assert_eq!(api.data(&set("RTL"), Some(&me)).await["setSeriesReadingDirection"], true);
    let mine = api.data(&query(books.bare), Some(&me)).await["seriesById"].clone();
    assert_eq!((&mine["readingDirection"], &mine["userReadingDirection"]), (&json!("RTL"), &json!("RTL")));
    let theirs = api.data(&query(books.bare), Some(&other)).await["seriesById"].clone();
    assert_eq!((&theirs["readingDirection"], &theirs["userReadingDirection"]), (&json!("LTR"), &Value::Null));
    assert_eq!(api.data(&set("null"), Some(&me)).await["setSeriesReadingDirection"], true);
    assert_eq!(api.data(&query(books.bare), Some(&me)).await["seriesById"]["userReadingDirection"], Value::Null);
    let unknown = format!("mutation {{ setSeriesReadingDirection(seriesId: \"{}\", direction: RTL) }}", Uuid::new_v4());
    assert_eq!(api.refusal(&unknown, Some(&me)).await, "NOT_FOUND");
    assert_eq!(api.refusal(&set("RTL"), None).await, "UNAUTHORIZED");

    let hidden_series = put(pool, "series_entity", json!({"library_entity_id": books.hidden_library, "name": "Hidden"})).await;
    assert_eq!(api.data(&query(hidden_series), Some(&me)).await["seriesById"], Value::Null);
    assert_eq!(api.data(&query(hidden_series), Some(&admin("boss"))).await["seriesById"]["cover"], Value::Null);
    assert_eq!(api.data(&query(Uuid::new_v4()), Some(&me)).await["seriesById"], Value::Null);
    api.db.close().await;
}

/// A REST call as the signed-in principal; the status and the body as JSON (null when empty).
async fn rest(api: &Api, principal: Option<&Principal>, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut router = ister_api::rest::routes().with_state(Arc::clone(&api.app));
    if let Some(principal) = principal {
        router = router.layer(axum::Extension(principal.clone()));
    }
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
    let request = Request::builder().method(method).uri(uri).header("content-type", "application/json").body(body).unwrap();
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn the_reader_stores_and_finds_a_place_in_the_epub_and_in_the_audiobook() {
    let Some(api) = api().await else { return };
    let pool = &api.db.pool;
    let books = books(pool).await;
    let (me, other) = (user("me"), user("other"));
    let (book, [first, second, third]) = (books.flight, books.chapters);
    let progress_of = format!("/reading-progress?bookId={book}");

    // Nothing yet.
    let (status, body) = rest(&api, Some(&me), "GET", &progress_of, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"bookId": book, "location": null, "progress": null, "finished": false}));

    let (status, body) = rest(&api, Some(&me), "POST", "/reading-progress", Some(json!({"bookId": book, "location": "epubcfi(/6/2!/4/2)", "progress": 0.3}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"bookId": book, "location": "epubcfi(/6/2!/4/2)", "progress": 0.3, "finished": false}));
    assert_eq!(rest(&api, Some(&me), "GET", &progress_of, None).await.1["location"], "epubcfi(/6/2!/4/2)");
    assert_eq!(rest(&api, Some(&other), "GET", &progress_of, None).await.1["location"], Value::Null);
    assert_eq!(count(pool, "select count(*) from watch_status_entity where chapter_entity_id is not null").await, 0);

    // With the moment in the audiobook that belongs to it.
    let request = json!({"bookId": book, "location": "epubcfi(/6/2!/4/4)", "progress": 0.6, "chapterId": second,
                         "positionInMilliseconds": 1500, "readingLocationMediaFileId": books.epub, "unknown": 1});
    let (status, body) = rest(&api, Some(&me), "POST", "/reading-progress", Some(request.clone())).await;
    assert_eq!((status, &body["progress"]), (StatusCode::OK, &json!(0.6)));
    let (status, whole) = rest(&api, Some(&me), "GET", &format!("/book-progress?bookId={book}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(whole["bookId"], json!(book));
    assert_eq!((&whole["reading"]["location"], &whole["reading"]["mediaFileId"], &whole["reading"]["progress"]), (&json!("epubcfi(/6/2!/4/4)"), &json!(books.epub), &json!(0.6)));
    assert!(whole["reading"]["updatedAt"].as_str().unwrap().ends_with('Z'));
    let chapters: Vec<Value> = whole["chapters"].as_array().unwrap().iter().map(|c| json!([c["id"], c["number"], c["durationInMilliseconds"], c["progressInMilliseconds"], c["watched"]])).collect();
    assert_eq!(chapters, [json!([first, 1, 60_000, 0, true]), json!([second, 2, 120_000, 1500, false]), json!([third, 3, 180_000, 0, false])]);
    assert!(whole["chapters"].as_array().unwrap().iter().all(|chapter| chapter["updatedAt"].is_string()));
    assert_eq!(whole["epubFiles"], json!([{"id": books.epub, "mediaOverlays": true}]));
    let resume = format!("{{ bookById(id: \"{book}\") {{ resumeChapter {{ id }} }} }}");
    assert_eq!(api.data(&resume, Some(&me)).await["bookById"]["resumeChapter"]["id"], json!(second));
    assert_eq!(count(pool, "select count(*) from continue_watching where chapter_entity_id is not null or book_entity_id is not null").await, 1);

    // Back to an earlier chapter: what comes after it is untouched again.
    let mut back = request.clone();
    back["chapterId"] = json!(first);
    back["positionInMilliseconds"] = json!(-5);
    assert_eq!(rest(&api, Some(&me), "POST", "/reading-progress", Some(back)).await.0, StatusCode::OK);
    let whole = rest(&api, Some(&me), "GET", &format!("/book-progress?bookId={book}"), None).await.1;
    let chapters: Vec<Value> = whole["chapters"].as_array().unwrap().iter().map(|c| json!([c["progressInMilliseconds"], c["watched"]])).collect();
    assert_eq!(chapters, [json!([0, false]), json!([0, false]), json!([0, false])]);
    assert_eq!(api.data(&resume, Some(&me)).await["bookById"]["resumeChapter"]["id"], json!(first));
    // A chapter of another book says nothing.
    let mut elsewhere = request.clone();
    elsewhere["chapterId"] = json!(Uuid::new_v4());
    assert_eq!(rest(&api, Some(&me), "POST", "/reading-progress", Some(elsewhere)).await.0, StatusCode::OK);
    assert_eq!(api.data(&resume, Some(&me)).await["bookById"]["resumeChapter"]["id"], json!(first));

    // Somebody who read nothing gets the book without a place in it.
    let whole = rest(&api, Some(&other), "GET", &format!("/book-progress?bookId={book}"), None).await.1;
    assert_eq!(whole["reading"], json!({"location": null, "mediaFileId": null, "progress": null, "updatedAt": null}));
    assert_eq!(whole["chapters"][0], json!({"id": first, "number": 1, "durationInMilliseconds": 60_000, "progressInMilliseconds": 0, "watched": false, "updatedAt": null}));

    let (status, body) = rest(&api, Some(&me), "POST", "/reading-progress", Some(json!({"bookId": book, "location": "end", "progress": 0.98}))).await;
    assert_eq!((status, &body["finished"]), (StatusCode::OK, &json!(true)));

    // What is not there, or not for this caller.
    for hidden in [Uuid::new_v4(), books.hidden] {
        let (status, body) = rest(&api, Some(&me), "GET", &format!("/reading-progress?bookId={hidden}"), None).await;
        assert_eq!((status, body), (StatusCode::NOT_FOUND, Value::Null));
        assert_eq!(rest(&api, Some(&me), "GET", &format!("/book-progress?bookId={hidden}"), None).await.0, StatusCode::NOT_FOUND);
        let (status, body) = rest(&api, Some(&me), "POST", "/reading-progress", Some(json!({"bookId": hidden, "progress": 0.1}))).await;
        assert_eq!((status, &body["detail"]), (StatusCode::NOT_FOUND, &json!("Not found")));
    }
    assert_eq!(rest(&api, Some(&admin("boss")), "GET", &format!("/reading-progress?bookId={}", books.hidden), None).await.0, StatusCode::OK);
    assert_eq!(rest(&api, Some(&me), "GET", "/reading-progress", None).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(rest(&api, Some(&me), "GET", "/book-progress?bookId=nonsense", None).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(rest(&api, Some(&me), "POST", "/reading-progress", Some(json!("nonsense"))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(rest(&api, None, "GET", &progress_of, None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(rest(&api, Some(&principal("n", &[Role::Node])), "GET", &progress_of, None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(rest(&api, None, "POST", "/reading-progress", Some(request)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(rest(&api, None, "GET", &format!("/book-progress?bookId={book}"), None).await.0, StatusCode::UNAUTHORIZED);
    api.db.close().await;
}
