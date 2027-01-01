//! The media tree of the black-box suite (`contract/harness/media.py`), scanned into a real
//! database and read by the handlers of this crate, against what `contract/golden/scan.json`
//! says a scan yields.
//!
//! Left out of the comparison is what other parts of the server add: the `title` and `titleId`
//! of a game (read from its files by the metadata worker) and its `launcher` (worked out when it
//! is asked for).

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::world::{World, has_ffmpeg, which};
use ister_core::messaging::Handler;
use ister_disk::Sent;
use ister_disk::store::DirectoryContext;
use ister_wire::WireMessage;
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use uuid::Uuid;

fn contract_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../contract")
}

/// Has the suite's own generator fill `media`; false when it cannot run here.
fn make_media(media: &Path, feed: &Path) -> bool {
    let script = "import sys; sys.path.insert(0, sys.argv[1]); from harness import media; media.make(sys.argv[2], sys.argv[3])";
    Command::new("python3")
        .args(["-c", script])
        .arg(contract_dir())
        .arg(media)
        .arg(feed)
        .status()
        .is_ok_and(|status| status.success())
}

async fn give<H: Handler>(handler: &H, sent: &Sent)
where
    H::Message: WireMessage,
{
    let message = sent.as_message::<H::Message>().unwrap_or_else(|| panic!("unreadable message on {}", sent.queue));
    if let Err(error) = handler.handle(message).await {
        panic!("{} failed: {error:?}", sent.queue);
    }
}

/// Hands every published message to the handler of this crate that consumes its queue, until
/// nothing is published any more. Messages for other parts of the server are dropped.
async fn settle(world: &World) {
    let deps = &world.deps;
    let file_scan = ister_disk::scan::FileScanRequestedHandler::new(deps.clone());
    let media_file = ister_disk::media::MediaFileFoundHandler::new(deps.clone());
    let subtitle = ister_disk::media::SubtitleFileFoundHandler::new(deps.clone());
    let audio = ister_disk::audio::AudioFileFoundHandler::new(deps.clone());
    let image = ister_disk::found::ImageFoundHandler::new(deps.clone());
    let nfo = ister_disk::found::NfoFileFoundHandler::new(deps.clone());
    let epub = ister_disk::found::EpubFileFoundHandler::new(deps.clone());
    let comic = ister_disk::found::ComicFileFoundHandler::new(deps.clone());
    let segments = ister_disk::segments::DetectSegmentsHandler::new(deps.clone());
    let extract = ister_disk::subtitle_extract::SubtitleExtractRequestedHandler::new(deps.clone());
    loop {
        let sent = world.sent();
        if sent.is_empty() {
            break;
        }
        for message in &sent {
            let event = message.queue.strip_prefix("app.ister.server.").unwrap_or(&message.queue);
            match event.split('.').next().unwrap_or_default() {
                "FileScanRequested" => give(&file_scan, message).await,
                "MediaFileFound" => give(&media_file, message).await,
                "SubtitleFileFound" => give(&subtitle, message).await,
                "AudioFileFound" => give(&audio, message).await,
                "ImageFound" => give(&image, message).await,
                "NfoFileFound" => give(&nfo, message).await,
                "EpubFileFound" => give(&epub, message).await,
                "ComicFileFound" => give(&comic, message).await,
                "DetectSegments" => give(&segments, message).await,
                "SubtitleExtractRequested" => give(&extract, message).await,
                _ => {}
            }
        }
    }
}

/// The paths as the suite's servers see them: the tree mounted at `/media`.
struct Paths {
    root: String,
}

impl Paths {
    fn mounted(&self, path: &str) -> String {
        path.replacen(&self.root, "/media", 1)
    }
}

async fn files(pool: &PgPool, paths: &Paths, owner: &str, id: Uuid, more: &[&str]) -> Value {
    let query = match owner {
        "episode" => "select id, path, duration_in_milliseconds, media_overlays, page_count from media_file_entity m
                      where m.episode_entity_id = $1 or exists (select 1 from media_file_episode_entity l
                            where l.media_file_entity_id = m.id and l.episode_entity_id = $1) order by path"
            .to_string(),
        _ => format!(
            "select id, path, duration_in_milliseconds, media_overlays, page_count from media_file_entity
             where {owner}_entity_id = $1 order by path"
        ),
    };
    let rows: Vec<(Uuid, String, Option<i64>, Option<bool>, Option<i32>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).fetch_all(pool).await.unwrap();
    let mut found = Vec::new();
    for (file, path, duration, overlays, pages) in rows {
        let streams: Vec<(String, String, Option<String>, i32, i32)> = sqlx::query_as(
            "select codec_type, codec_name, language, width, height from media_file_stream_entity
             where media_file_entity_id = $1",
        )
        .bind(file)
        .fetch_all(pool)
        .await
        .unwrap();
        let mut streams: Vec<String> = streams
            .into_iter()
            .map(|(codec_type, codec_name, language, width, height)| {
                let size = if width != 0 { format!("{width}x{height}") } else { String::new() };
                let parts = [codec_type, codec_name, language.unwrap_or_default(), size];
                parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
            })
            .collect();
        streams.sort();
        let mut entry = Map::new();
        entry.insert("path".into(), json!(paths.mounted(&path)));
        let seconds = (duration.unwrap_or(0) as f64 / 1000.0).round() as i64;
        if seconds != 0 {
            entry.insert("seconds".into(), json!(seconds));
        }
        if !streams.is_empty() {
            entry.insert("streams".into(), json!(streams));
        }
        if more.contains(&"mediaOverlays") && overlays == Some(true) {
            entry.insert("mediaOverlays".into(), json!(true));
        }
        if more.contains(&"pageCount") && let Some(pages) = pages.filter(|pages| *pages != 0) {
            entry.insert("pageCount".into(), json!(pages));
        }
        if more.contains(&"format") && let Some((_, extension)) = path.rsplit_once('.') {
            entry.insert("format".into(), json!(extension.to_uppercase()));
        }
        found.push(Value::Object(entry));
    }
    Value::Array(found)
}

/// Only the pictures that lie next to the media.
async fn pictures(pool: &PgPool, paths: &Paths, owner: &str, id: Uuid) -> Value {
    let rows: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select type, path from image_entity where {owner}_entity_id = $1"
    )))
    .bind(id)
    .fetch_all(pool)
    .await
    .unwrap();
    let mut found: Vec<String> = rows
        .into_iter()
        .filter(|(_, path)| path.starts_with(&paths.root))
        .map(|(image_type, path)| format!("{image_type} {}", paths.mounted(&path)))
        .collect();
    found.sort();
    json!(found)
}

async fn titles(pool: &PgPool, owner: &str, id: Uuid) -> Value {
    let titles: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "select distinct title from metadata_entity where {owner}_entity_id = $1 and title is not null order by title"
    )))
    .bind(id)
    .fetch_all(pool)
    .await
    .unwrap();
    json!(titles)
}

async fn as_scanned(world: &World, paths: &Paths, books: &DirectoryContext, comics: &DirectoryContext) -> Value {
    let pool = world.pool();
    let mut movies = BTreeMap::new();
    let rows: Vec<(Uuid, String, i32)> =
        sqlx::query_as("select id, name, release_year from movie_entity").fetch_all(pool).await.unwrap();
    for (id, name, year) in rows {
        movies.insert(format!("{name} ({year})"), files(pool, paths, "movie", id, &[]).await);
    }

    let mut shows = BTreeMap::new();
    let rows: Vec<(Uuid, String, i32)> =
        sqlx::query_as("select id, name, release_year from show_entity").fetch_all(pool).await.unwrap();
    for (id, name, year) in rows {
        let mut episodes = BTreeMap::new();
        let rows: Vec<(Uuid, i32, i32)> = sqlx::query_as(
            "select e.id, s.number, e.number from episode_entity e join season_entity s on s.id = e.season_entity_id
             where e.show_entity_id = $1",
        )
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap();
        for (episode, season, number) in rows {
            episodes.insert(format!("s{season:02}e{number:02}"), files(pool, paths, "episode", episode, &[]).await);
        }
        shows.insert(
            format!("{name} ({year})"),
            json!({"pictures": pictures(pool, paths, "show", id).await, "episodes": episodes}),
        );
    }

    let mut music = BTreeMap::new();
    let rows: Vec<(Uuid, String, i32, String)> = sqlx::query_as(
        "select a.id, a.name, a.release_year, p.name from album_entity a join person_entity p on p.id = a.person_entity_id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    for (id, name, year, artist) in rows {
        let mut tracks = BTreeMap::new();
        let rows: Vec<(Uuid, i32, i32)> =
            sqlx::query_as("select id, number, disc_number from track_entity where album_entity_id = $1")
                .bind(id)
                .fetch_all(pool)
                .await
                .unwrap();
        for (track, number, disc) in rows {
            let artists: Vec<String> = sqlx::query_scalar(
                "select c.credit_type || ' ' || p.name from track_credit_entity c
                 join person_entity p on p.id = c.person_entity_id where c.track_entity_id = $1 order by c.position",
            )
            .bind(track)
            .fetch_all(pool)
            .await
            .unwrap();
            tracks.insert(
                format!("{disc}-{number:02}"),
                json!({
                    "title": titles(pool, "track", track).await,
                    "artists": artists,
                    "files": files(pool, paths, "track", track, &[]).await,
                }),
            );
        }
        music.insert(
            format!("{artist}: {name} ({year})"),
            json!({"pictures": pictures(pool, paths, "album", id).await, "tracks": tracks}),
        );
    }

    let mut book_shelf = BTreeMap::new();
    let rows: Vec<(Uuid, String, i32, Option<String>)> = sqlx::query_as(
        "select b.id, b.name, b.release_year, p.name from book_entity b
         left join person_entity p on p.id = b.person_entity_id where b.library_entity_id = $1",
    )
    .bind(books.library_id().unwrap())
    .fetch_all(pool)
    .await
    .unwrap();
    for (id, name, year, author) in rows {
        let mut chapters = BTreeMap::new();
        let rows: Vec<(Uuid, i32)> = sqlx::query_as("select id, number from chapter_entity where book_entity_id = $1")
            .bind(id)
            .fetch_all(pool)
            .await
            .unwrap();
        for (chapter, number) in rows {
            chapters.insert(
                number.to_string(),
                json!({
                    "title": titles(pool, "chapter", chapter).await,
                    "files": files(pool, paths, "chapter", chapter, &[]).await,
                }),
            );
        }
        book_shelf.insert(
            format!("{}: {name} ({year})", author.unwrap_or_else(|| "None".to_string())),
            json!({"epubs": files(pool, paths, "book", id, &["mediaOverlays"]).await, "chapters": chapters}),
        );
    }

    let mut comic_shelf = BTreeMap::new();
    let rows: Vec<(Uuid, String, i32)> =
        sqlx::query_as("select id, name, start_year from series_entity where library_entity_id = $1")
            .bind(comics.library_id().unwrap())
            .fetch_all(pool)
            .await
            .unwrap();
    for (id, name, year) in rows {
        let rows: Vec<(Uuid, String, Option<f64>)> = sqlx::query_as(
            "select id, name, series_index::float8 from book_entity where series_entity_id = $1
             order by coalesce(series_index, 0), name",
        )
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap();
        let mut volumes = Vec::new();
        for (volume, name, number) in rows {
            volumes.push(json!({
                "number": number,
                "name": name,
                "files": files(pool, paths, "book", volume, &["pageCount", "format"]).await,
            }));
        }
        comic_shelf.insert(
            format!("{name} ({year})"),
            json!({"pictures": pictures(pool, paths, "series", id).await, "volumes": volumes}),
        );
    }

    let mut games = BTreeMap::new();
    #[allow(clippy::type_complexity)]
    let rows: Vec<(Uuid, String, String, i32, String, Option<String>, Option<i64>, Option<String>, Option<i64>, i32, i64)> =
        sqlx::query_as(
            "select id, platform, name, release_year, form, entry_path, steam_app_id, steam_install_dir, steam_build_id,
                    file_count, size_bytes from game_entity",
        )
        .fetch_all(pool)
        .await
        .unwrap();
    for (id, platform, name, year, form, entry_path, app_id, install_dir, build_id, file_count, size) in rows {
        let mut game = Map::new();
        game.insert("pictures".into(), pictures(pool, paths, "game", id).await);
        game.insert("form".into(), json!(form));
        if let Some(entry_path) = entry_path {
            game.insert("entryPath".into(), json!(entry_path));
        }
        if let Some(app_id) = app_id {
            game.insert("steamAppId".into(), json!(app_id.to_string()));
        }
        if let Some(install_dir) = install_dir {
            game.insert("steamInstallDir".into(), json!(install_dir));
        }
        if let Some(build_id) = build_id {
            game.insert("steamBuildId".into(), json!(build_id.to_string()));
        }
        game.insert("fileCount".into(), json!(file_count));
        game.insert("sizeBytes".into(), json!(size as f64));
        games.insert(format!("{platform}: {name} ({year})"), Value::Object(game));
    }

    let mut folders = BTreeMap::new();
    let rows: Vec<(String, i64, Option<String>, bool)> = sqlx::query_as(
        "select r.name, (select count(*) from photo_asset_entity p where p.photo_root_entity_id = r.id and p.trashed_at is null),
                (select a.name from photo_album_entity a where a.id = r.photo_album_entity_id), r.visible_to_all
         from photo_root_entity r",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    for (name, photos, album, for_all) in rows {
        folders.insert(name, json!({"photos": photos, "album": album, "for all": for_all}));
    }

    json!({
        "movies": movies, "shows": shows, "music": music, "books": book_shelf, "comics": comic_shelf,
        "games": games, "photo folders": folders,
    })
}

/// The golden file without what this crate does not write.
fn golden() -> Value {
    let text = std::fs::read_to_string(contract_dir().join("golden/scan.json")).unwrap();
    let mut golden: Value = serde_json::from_str(&text).unwrap();
    for game in golden["games"].as_object_mut().unwrap().values_mut() {
        let game = game.as_object_mut().unwrap();
        game.remove("title");
        game.remove("titleId");
        game.remove("launcher");
    }
    golden
}

#[tokio::test]
async fn the_tree_of_the_black_box_suite_is_scanned_as_the_golden_file_says() {
    if !has_ffmpeg() || which("python3").is_none() {
        return;
    }
    let Some(world) = World::create().await else { return };
    let media = world.tmp.path().join("media");
    if !make_media(&media, &world.tmp.path().join("feed")) {
        eprintln!("the media of the suite could not be made here; nothing compared");
        world.close().await;
        return;
    }
    let mut directories = Vec::new();
    let movies = world.library("MOVIE").await;
    directories.push(world.local_directory_at("movies", "media/movies", &movies).await);
    directories.push(world.local_directory_at("remote", "media/remote", &movies).await);
    for (name, library_type) in [
        ("secret", "MOVIE"),
        ("shows", "SHOW"),
        ("music", "MUSIC"),
        ("books", "BOOK"),
        ("comics", "COMIC"),
        ("games", "GAME"),
        ("photos", "PHOTO"),
    ] {
        let library = world.library(library_type).await;
        directories.push(world.local_directory_at(name, &format!("media/{name}"), &library).await);
    }
    for directory in &directories {
        world.scan(directory).await.unwrap();
        settle(&world).await;
    }

    let paths = Paths { root: media.to_str().unwrap().to_string() };
    let found = as_scanned(&world, &paths, &directories[5], &directories[6]).await;
    let wanted = golden();
    for (part, items) in wanted.as_object().unwrap() {
        let found_items = found[part].as_object().unwrap();
        let names: Vec<&String> = items.as_object().unwrap().keys().collect();
        assert_eq!(names, found_items.keys().collect::<Vec<_>>(), "{part}");
        for (name, item) in items.as_object().unwrap() {
            assert_eq!(item, &found_items[name], "{part}: {name}");
        }
    }

    // A second scan changes nothing: no row is made, none is lost.
    let count = |table: &'static str| world.count(table);
    let before = (count("media_file_entity").await, count("media_file_stream_entity").await, count("image_entity").await);
    for directory in &directories {
        world.scan(directory).await.unwrap();
        settle(&world).await;
    }
    let after = (count("media_file_entity").await, count("media_file_stream_entity").await, count("image_entity").await);
    assert_eq!(before, after);
    world.close().await;
}
