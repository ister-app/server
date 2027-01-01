//! The filter engine against the real schema: the generated SQL (EXISTS subqueries over
//! metadata, ratings and watch statuses, the seeded shuffle, the limit) is what only a database
//! can judge.

mod common;

use std::collections::HashSet;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ister_db::rows::{Movie, Person, Track};
use ister_db::testing::TestDb;
use ister_playback::seams::FilterQueries;
use ister_query::Error;
use ister_query::filter::{
    ChunkPage, FilterCondition, FilterEngine, FilterField, FilterKind, FilterOperator, FilterScope, MediaFilter,
    PageRequest, SortingEnum, SortingOrder, supported_fields,
};
use sqlx::PgPool;
use uuid::Uuid;

const LISTENER: &str = "filter-listener";

fn cond(field: FilterField, operator: FilterOperator, value: &str) -> FilterCondition {
    FilterCondition {
        field: Some(field.name().to_string()),
        operator: Some(operator.name().to_string()),
        value: Some(value.to_string()),
    }
}

fn group(mode: &str, conditions: Vec<FilterCondition>, groups: Vec<MediaFilter>, limit: Option<i32>) -> MediaFilter {
    MediaFilter { match_: Some(mode.to_string()), conditions: Some(conditions), groups: Some(groups), limit }
}

fn all(conditions: Vec<FilterCondition>) -> MediaFilter {
    group("ALL", conditions, vec![], None)
}

fn everything() -> MediaFilter {
    all(vec![])
}

fn scope(library_ids: Option<&[Uuid]>, library_id: Option<Uuid>) -> FilterScope {
    FilterScope {
        allowed_library_ids: library_ids.map(|ids| ids.iter().copied().collect()),
        library_id,
        external_id: LISTENER.to_string(),
    }
}

fn chunk(shuffle_seed: Option<&str>, as_of: DateTime<Utc>, limit: i32, offset: i32) -> ChunkPage {
    ChunkPage { shuffle_seed: shuffle_seed.map(str::to_string), exclude_id: None, as_of: Some(as_of), limit, offset }
}

fn page(number: i32, size: i32) -> PageRequest {
    PageRequest::of(number, size).unwrap()
}

const BY_NAME: (Option<SortingEnum>, Option<SortingOrder>) = (Some(SortingEnum::Name), Some(SortingOrder::Ascending));

async fn track_ids(pool: &PgPool, filter: &MediaFilter, scope: &FilterScope) -> Vec<Uuid> {
    let mut conn = pool.acquire().await.unwrap();
    let found = FilterEngine
        .page::<Track>(&mut conn, filter, BY_NAME.0, BY_NAME.1, scope, page(0, 10))
        .await
        .unwrap();
    found.content.iter().map(|track| track.id).collect()
}

async fn movie_ids(pool: &PgPool, filter: &MediaFilter, scope: &FilterScope) -> Vec<Uuid> {
    let mut conn = pool.acquire().await.unwrap();
    let found = FilterEngine
        .page::<Movie>(&mut conn, filter, BY_NAME.0, BY_NAME.1, scope, page(0, 10))
        .await
        .unwrap();
    found.content.iter().map(|movie| movie.id).collect()
}

async fn track_total(pool: &PgPool, filter: &MediaFilter, scope: &FilterScope) -> i64 {
    let mut conn = pool.acquire().await.unwrap();
    FilterEngine
        .page_ids(&mut conn, FilterKind::Track, filter, BY_NAME.0, BY_NAME.1, scope, page(0, 10))
        .await
        .unwrap()
        .total
}

fn set(ids: &[Uuid]) -> HashSet<Uuid> {
    ids.iter().copied().collect()
}

/// One library with three tracks: a rated rock track, a played pop track and a bare one.
struct MusicFixture {
    library: Uuid,
    rock: Uuid,
    pop: Uuid,
    bare: Uuid,
}

async fn music_fixture(pool: &PgPool, user: Uuid, suffix: &str) -> MusicFixture {
    let library = common::library(pool, "MUSIC", &format!("Music-f-{suffix}")).await;
    let artist = common::person(pool, &format!("Glass Artist {suffix}"), None).await;
    let album = common::album(pool, library, artist, &format!("Glass Album {suffix}"), 2005).await;
    let rock = common::track(pool, album, artist, 1).await;
    let pop = common::track(pool, album, artist, 2).await;
    let bare = common::track(pool, album, artist, 3).await;
    common::metadata(pool, "track_entity_id", rock, Some("Heart of Glass"), Some("Rock")).await;
    common::metadata(pool, "track_entity_id", pop, Some("Glass Onion"), Some("Pop")).await;
    common::rating(pool, user, "track_entity_id", rock, 9).await;
    common::watched(pool, user, "track_entity_id", pop).await;
    MusicFixture { library, rock, pop, bare }
}

#[tokio::test]
async fn track_page_filters_on_metadata_rating_and_play_stats() {
    let Some(db) = TestDb::create().await else { return };
    let pool = &db.pool;
    let user = common::user(pool, LISTENER).await;
    let f = music_fixture(pool, user, "a").await;
    let libraries = scope(Some(&[f.library]), None);

    // Metadata title contains, matched case-insensitively over the metadata rows; the name sort
    // runs over the metadata titles ("Glass Onion" before "Heart of Glass").
    let glass = all(vec![cond(FilterField::Title, FilterOperator::Contains, "glass")]);
    assert_eq!(track_ids(pool, &glass, &libraries).await, vec![f.pop, f.rock]);

    // NOT_CONTAINS means "no metadata row matches": the track without metadata qualifies too.
    let no_heart = all(vec![cond(FilterField::Title, FilterOperator::NotContains, "heart")]);
    assert_eq!(set(&track_ids(pool, &no_heart, &libraries).await), set(&[f.pop, f.bare]));

    // The calling user's rating.
    let rated = all(vec![cond(FilterField::Rating, FilterOperator::GreaterThan, "8")]);
    assert_eq!(track_ids(pool, &rated, &libraries).await, vec![f.rock]);

    // Play statistics: never played is play count 0.
    let never = all(vec![cond(FilterField::PlayCount, FilterOperator::Equals, "0")]);
    assert_eq!(set(&track_ids(pool, &never, &libraries).await), set(&[f.rock, f.bare]));
    let recent = all(vec![cond(FilterField::LastPlayedAt, FilterOperator::InLastDays, "1")]);
    assert_eq!(track_ids(pool, &recent, &libraries).await, vec![f.pop]);

    // ANY group: rated 9 or genre pop.
    let any = group(
        "ANY",
        vec![cond(FilterField::Rating, FilterOperator::Equals, "9"), cond(FilterField::Genre, FilterOperator::Contains, "pop")],
        vec![],
        None,
    );
    assert_eq!(set(&track_ids(pool, &any, &libraries).await), set(&[f.rock, f.pop]));

    // Nested group: year before 2010 and (genre rock or genre pop).
    let nested = group(
        "ALL",
        vec![cond(FilterField::ReleaseYear, FilterOperator::LessThan, "2010")],
        vec![group(
            "ANY",
            vec![
                cond(FilterField::Genre, FilterOperator::Equals, "Rock"),
                cond(FilterField::Genre, FilterOperator::Equals, "Pop"),
            ],
            vec![],
            None,
        )],
        None,
    );
    assert_eq!(set(&track_ids(pool, &nested, &libraries).await), set(&[f.rock, f.pop]));
    db.close().await;
}

#[tokio::test]
async fn limit_caps_the_total_and_the_last_page() {
    let Some(db) = TestDb::create().await else { return };
    let pool = &db.pool;
    let user = common::user(pool, LISTENER).await;
    let f = music_fixture(pool, user, "b").await;
    let limited = group("ALL", vec![], vec![], Some(2));
    let libraries = scope(Some(&[f.library]), None);

    let mut conn = pool.acquire().await.unwrap();
    let first: ister_query::filter::Page<Track> =
        FilterEngine.page(&mut conn, &limited, BY_NAME.0, BY_NAME.1, &libraries, page(0, 10)).await.unwrap();
    assert_eq!(first.total, 2, "three tracks match, the limit caps at two");
    assert_eq!(first.content.len(), 2);

    // A page that starts past the capped total is empty and still tells the total.
    let second = FilterEngine
        .page_ids(&mut conn, FilterKind::Track, &limited, BY_NAME.0, BY_NAME.1, &libraries, page(1, 2))
        .await
        .unwrap();
    assert_eq!((second.content.len(), second.total), (0, 2));
    // The last page holds what is left under the limit.
    let last = FilterEngine
        .page_ids(&mut conn, FilterKind::Track, &everything(), BY_NAME.0, BY_NAME.1, &libraries, page(1, 2))
        .await
        .unwrap();
    assert_eq!((last.content.len(), last.total), (1, 3));

    let out_of_range = group("ALL", vec![], vec![], Some(10001));
    let refused = FilterEngine
        .page_ids(&mut conn, FilterKind::Track, &out_of_range, BY_NAME.0, BY_NAME.1, &libraries, page(0, 10))
        .await;
    assert!(matches!(refused, Err(Error::InvalidArgument(message)) if message == "Filter limit must be between 1 and 10000"));
    drop(conn);
    db.close().await;
}

#[tokio::test]
async fn artist_page_leaves_out_music_persons_without_an_album() {
    let Some(db) = TestDb::create().await else { return };
    let pool = &db.pool;
    let music = common::library(pool, "MUSIC", "Music-f-artists").await;
    let books = common::library(pool, "BOOK", "Books-f-artists").await;
    let owner = common::person(pool, "Filter Owner", Some(music)).await;
    let guest = common::person(pool, "Filter Guest", Some(music)).await;
    let author = common::person(pool, "Filter Author", Some(books)).await;
    let album = common::album(pool, music, owner, "Filter Album", 2005).await;
    common::track(pool, album, guest, 1).await;
    let named = all(vec![cond(FilterField::Title, FilterOperator::Contains, "Filter")]);

    let mut conn = pool.acquire().await.unwrap();
    let in_music: ister_query::filter::Page<Person> = FilterEngine
        .page(&mut conn, &named, BY_NAME.0, BY_NAME.1, &scope(None, Some(music)), page(0, 10))
        .await
        .unwrap();
    assert_eq!(in_music.content.iter().map(|person| person.id).collect::<Vec<_>>(), vec![owner]);
    let in_books: ister_query::filter::Page<Person> = FilterEngine
        .page(&mut conn, &named, BY_NAME.0, BY_NAME.1, &scope(None, Some(books)), page(0, 10))
        .await
        .unwrap();
    assert_eq!(in_books.content.iter().map(|person| person.id).collect::<Vec<_>>(), vec![author]);
    drop(conn);
    db.close().await;
}

#[tokio::test]
async fn library_scoping_keeps_foreign_libraries_out() {
    let Some(db) = TestDb::create().await else { return };
    let pool = &db.pool;
    let user = common::user(pool, LISTENER).await;
    let visible = music_fixture(pool, user, "c").await;
    let other = music_fixture(pool, user, "d").await;

    // Allowed set: only the first library.
    assert_eq!(track_total(pool, &everything(), &scope(Some(&[visible.library]), None)).await, 3);
    // Every library allowed, narrowed to the other one.
    assert_eq!(track_total(pool, &everything(), &scope(None, Some(other.library))).await, 3);
    // An empty allowed set sees nothing.
    assert_eq!(track_total(pool, &everything(), &scope(Some(&[]), None)).await, 0);
    db.close().await;
}

#[tokio::test]
async fn movie_filters_cover_watched_duration_and_date_added() {
    let Some(db) = TestDb::create().await else { return };
    let pool = &db.pool;
    let user = common::user(pool, LISTENER).await;
    let library = common::library(pool, "MOVIE", "Movies-f").await;
    let seen = common::movie(pool, library, "Seen", 1999).await;
    let unseen = common::movie(pool, library, "Unseen", 2015).await;
    common::watched(pool, user, "movie_entity_id", seen).await;
    let directory = common::directory(pool, "movies-f", None).await;
    common::media_file(pool, directory, "movies/seen.mkv", "movie_entity_id", seen, 90 * 60000).await;
    let libraries = scope(Some(&[library]), None);

    let watched = all(vec![cond(FilterField::Watched, FilterOperator::Equals, "true")]);
    assert_eq!(movie_ids(pool, &watched, &libraries).await, vec![seen]);
    let unwatched = all(vec![cond(FilterField::Watched, FilterOperator::Equals, "false")]);
    assert_eq!(movie_ids(pool, &unwatched, &libraries).await, vec![unseen]);
    let old = all(vec![cond(FilterField::ReleaseYear, FilterOperator::LessThan, "2010")]);
    assert_eq!(movie_ids(pool, &old, &libraries).await, vec![seen]);
    let long = all(vec![cond(FilterField::Duration, FilterOperator::GreaterThan, &(60 * 60000).to_string())]);
    assert_eq!(movie_ids(pool, &long, &libraries).await, vec![seen]);
    let added = all(vec![cond(FilterField::DateAdded, FilterOperator::InLastDays, "1")]);
    assert_eq!(movie_ids(pool, &added, &libraries).await.len(), 2);
    db.close().await;
}

#[tokio::test]
async fn chunk_ids_page_the_seeded_shuffle_deterministically_and_honour_the_limit() {
    let Some(db) = TestDb::create().await else { return };
    let pool = &db.pool;
    let user = common::user(pool, LISTENER).await;
    let library = common::library(pool, "MUSIC", "Music-chunks").await;
    let artist = common::person(pool, "Chunk Artist", None).await;
    let album = common::album(pool, library, artist, "Chunks", 2010).await;
    let mut tracks = Vec::new();
    for number in 1..=12 {
        tracks.push(common::track(pool, album, artist, number).await);
    }
    let libraries = scope(Some(&[library]), None);
    let seed = Some("filter-seed");
    let engine = FilterEngine::new();
    let mut conn = pool.acquire().await.unwrap();

    let mut paged = Vec::new();
    for offset in [0, 5, 10] {
        let part = engine
            .chunk_ids(&mut conn, FilterKind::Track, &everything(), None, None, &libraries, &chunk(seed, Utc::now(), 5, offset))
            .await
            .unwrap();
        paged.extend(part);
    }
    let whole = engine
        .chunk_ids(&mut conn, FilterKind::Track, &everything(), None, None, &libraries, &chunk(seed, Utc::now(), 12, 0))
        .await
        .unwrap();
    assert_eq!(whole, paged, "chunked pages must continue the same permutation");
    assert_eq!(set(&tracks), set(&paged), "every track exactly once");
    assert_eq!(paged.len(), 12);

    // Another seed is another permutation of the same tracks.
    let other = engine
        .chunk_ids(&mut conn, FilterKind::Track, &everything(), None, None, &libraries, &chunk(Some("other"), Utc::now(), 12, 0))
        .await
        .unwrap();
    assert_eq!(set(&other), set(&tracks));
    assert_ne!(other, whole);

    // The excluded id is left out of the source.
    let without_first = ChunkPage { exclude_id: Some(whole[0]), ..chunk(seed, Utc::now(), 12, 0) };
    let rest = engine
        .chunk_ids(&mut conn, FilterKind::Track, &everything(), None, None, &libraries, &without_first)
        .await
        .unwrap();
    assert_eq!(rest, whole[1..].to_vec());

    // Ordered chunking follows the given sort; the limit truncates the source.
    let limited = group("ALL", vec![], vec![], Some(7));
    let by_date = (Some(SortingEnum::DateCreated), Some(SortingOrder::Ascending));
    let mut sizes = Vec::new();
    let mut ordered = Vec::new();
    for offset in [0, 5, 7] {
        let part = engine
            .chunk_ids(&mut conn, FilterKind::Track, &limited, by_date.0, by_date.1, &libraries, &chunk(None, Utc::now(), 5, offset))
            .await
            .unwrap();
        sizes.push(part.len());
        ordered.extend(part);
    }
    assert_eq!(sizes, vec![5, 2, 0], "the second chunk is truncated at the limit, marking the source exhausted");
    assert_eq!(ordered, tracks[..7].to_vec(), "the tracks in the order they were added");

    // The freeze: plays after the freeze point do not change a play-derived filter.
    let as_of = Utc::now();
    tokio::time::sleep(Duration::from_millis(5)).await;
    common::watched(pool, user, "track_entity_id", tracks[0]).await;
    let never_played = all(vec![cond(FilterField::PlayCount, FilterOperator::Equals, "0")]);
    let frozen = engine
        .chunk_ids(&mut conn, FilterKind::Track, &never_played, BY_NAME.0, BY_NAME.1, &libraries, &chunk(None, as_of, 50, 0))
        .await
        .unwrap();
    assert_eq!(frozen.len(), 12, "the frozen evaluation does not see the later play");
    let live = engine
        .chunk_ids(&mut conn, FilterKind::Track, &never_played, BY_NAME.0, BY_NAME.1, &libraries, &chunk(None, Utc::now(), 50, 0))
        .await
        .unwrap();
    assert_eq!(live.len(), 11);
    // Without a freeze point the plays count as they are now.
    let unfrozen = ChunkPage { as_of: None, ..chunk(None, as_of, 50, 0) };
    let now = engine
        .chunk_ids(&mut conn, FilterKind::Track, &never_played, BY_NAME.0, BY_NAME.1, &libraries, &unfrozen)
        .await
        .unwrap();
    assert_eq!(now.len(), 11);

    // An empty allowed set yields nothing, whatever the filter.
    let nothing = engine
        .chunk_ids(&mut conn, FilterKind::Track, &everything(), None, None, &scope(Some(&[]), None), &chunk(seed, as_of, 5, 0))
        .await
        .unwrap();
    assert!(nothing.is_empty());
    drop(conn);
    db.close().await;
}

#[tokio::test]
async fn index_of_ranks_an_item_in_the_filter_order_without_returning_the_ones_before_it() {
    let Some(db) = TestDb::create().await else { return };
    let pool = &db.pool;
    common::user(pool, LISTENER).await;
    let library = common::library(pool, "MUSIC", "Music-index").await;
    let artist = common::person(pool, "Index Artist", None).await;
    let album = common::album(pool, library, artist, "Indexes", 2010).await;
    // Titles sort as "Track 00" … "Track 19", so position N is track N.
    let mut tracks = Vec::new();
    for index in 0..20 {
        let track = common::track(pool, album, artist, index + 1).await;
        common::metadata(pool, "track_entity_id", track, Some(&format!("Track {index:02}")), None).await;
        tracks.push(track);
    }
    let libraries = scope(Some(&[library]), None);
    let as_of = Some(Utc::now());
    let engine = FilterEngine::new();
    let mut conn = pool.acquire().await.unwrap();
    let ascending = BY_NAME;
    let descending = (Some(SortingEnum::Name), Some(SortingOrder::Descending));

    let first = engine
        .index_of(&mut conn, FilterKind::Track, &everything(), ascending.0, ascending.1, &libraries, as_of, tracks[0])
        .await
        .unwrap();
    assert_eq!(first, Some(0));
    let seventeenth = engine
        .index_of(&mut conn, FilterKind::Track, &everything(), ascending.0, ascending.1, &libraries, as_of, tracks[17])
        .await
        .unwrap();
    assert_eq!(seventeenth, Some(17));
    let from_the_end = engine
        .index_of(&mut conn, FilterKind::Track, &everything(), descending.0, descending.1, &libraries, as_of, tracks[17])
        .await
        .unwrap();
    assert_eq!(from_the_end, Some(2), "the position follows the sort direction");

    // A per-user field binds the caller inside the wrapped ranking query too.
    let never_played = all(vec![cond(FilterField::PlayCount, FilterOperator::Equals, "0")]);
    let ninth = engine
        .index_of(&mut conn, FilterKind::Track, &never_played, ascending.0, ascending.1, &libraries, as_of, tracks[9])
        .await
        .unwrap();
    assert_eq!(ninth, Some(9));

    // Not matching, out of the library scope, and past the filter's own limit all read as absent.
    let only_track_00 = all(vec![cond(FilterField::Title, FilterOperator::Contains, "Track 00")]);
    let no_match = engine
        .index_of(&mut conn, FilterKind::Track, &only_track_00, ascending.0, ascending.1, &libraries, as_of, tracks[5])
        .await
        .unwrap();
    assert_eq!(no_match, None);
    let no_library = scope(Some(&[]), None);
    let out_of_scope = engine
        .index_of(&mut conn, FilterKind::Track, &everything(), ascending.0, ascending.1, &no_library, as_of, tracks[0])
        .await
        .unwrap();
    assert_eq!(out_of_scope, None);
    let first_five = group("ALL", vec![], vec![], Some(5));
    let fourth = engine
        .index_of(&mut conn, FilterKind::Track, &first_five, ascending.0, ascending.1, &libraries, as_of, tracks[4])
        .await
        .unwrap();
    assert_eq!(fourth, Some(4));
    let fifth = engine
        .index_of(&mut conn, FilterKind::Track, &first_five, ascending.0, ascending.1, &libraries, as_of, tracks[5])
        .await
        .unwrap();
    assert_eq!(fifth, None, "the limit cuts the source short, so item 5 is not part of it");
    drop(conn);
    db.close().await;
}

fn refusal(kind: FilterKind, filter: &MediaFilter) -> String {
    match FilterEngine.validate(kind, filter) {
        Err(Error::InvalidArgument(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn validate_rejects_mismatched_fields_operators_and_values() {
    let play_count_on_movie = all(vec![cond(FilterField::PlayCount, FilterOperator::Equals, "1")]);
    assert_eq!(refusal(FilterKind::Movie, &play_count_on_movie), "Field PLAY_COUNT does not apply to MOVIE");
    let less_than_on_title = all(vec![cond(FilterField::Title, FilterOperator::LessThan, "abc")]);
    assert_eq!(refusal(FilterKind::Track, &less_than_on_title), "Operator LESS_THAN does not apply to TITLE");
    let non_numeric_rating = all(vec![cond(FilterField::Rating, FilterOperator::Equals, "high")]);
    assert_eq!(refusal(FilterKind::Track, &non_numeric_rating), "Value for RATING is not a number: high");
    let blank_value = all(vec![cond(FilterField::Title, FilterOperator::Contains, " ")]);
    assert_eq!(refusal(FilterKind::Track, &blank_value), "Operator CONTAINS on TITLE needs a value");
    let nested_limit = group("ALL", vec![], vec![group("ALL", vec![], vec![], Some(5))], None);
    assert_eq!(refusal(FilterKind::Track, &nested_limit), "A limit is only allowed on the top-level filter group");
    // A valid definition passes.
    let valid = all(vec![cond(FilterField::LastPlayedAt, FilterOperator::Before, "2024-01-01")]);
    FilterEngine.validate(FilterKind::Track, &valid).unwrap();
}

#[test]
fn validate_keeps_a_definition_within_bounds() {
    assert_eq!(
        refusal(FilterKind::Track, &group("ALL", vec![], vec![], Some(0))),
        "Filter limit must be between 1 and 10000"
    );
    FilterEngine.validate(FilterKind::Track, &group("ALL", vec![], vec![], Some(10000))).unwrap();

    let mut nested = everything();
    for _ in 0..3 {
        nested = group("ALL", vec![], vec![nested], None);
    }
    FilterEngine.validate(FilterKind::Track, &nested).unwrap();
    let too_deep = group("ALL", vec![], vec![nested], None);
    assert_eq!(refusal(FilterKind::Track, &too_deep), "Filter groups nest deeper than 4 levels");

    let title = cond(FilterField::Title, FilterOperator::Contains, "a");
    FilterEngine.validate(FilterKind::Track, &all(vec![title.clone(); 64])).unwrap();
    // The conditions of nested groups count along.
    let many = group("ALL", vec![title.clone(); 40], vec![all(vec![title.clone(); 25])], None);
    assert_eq!(refusal(FilterKind::Track, &many), "Filter has more than 64 conditions");

    let no_mode = MediaFilter { match_: None, conditions: None, groups: None, limit: None };
    assert_eq!(refusal(FilterKind::Track, &no_mode), "A filter group needs a match mode (ALL or ANY)");
    let odd_mode = MediaFilter { match_: Some("SOME".into()), ..no_mode.clone() };
    assert_eq!(refusal(FilterKind::Track, &odd_mode), "A filter group needs a match mode (ALL or ANY)");
    // Absent lists are empty lists.
    FilterEngine.validate(FilterKind::Track, &MediaFilter { match_: Some("ANY".into()), ..no_mode }).unwrap();

    let half = FilterCondition { field: Some("TITLE".into()), operator: None, value: None };
    assert_eq!(refusal(FilterKind::Track, &all(vec![half])), "A filter condition needs a field and an operator");
    let unknown_field = FilterCondition { field: Some("YEAR".into()), operator: Some("EQUALS".into()), value: None };
    assert_eq!(refusal(FilterKind::Track, &all(vec![unknown_field])), "Unknown filter field YEAR");
    let unknown_operator = FilterCondition { field: Some("TITLE".into()), operator: Some("LIKE".into()), value: None };
    assert_eq!(refusal(FilterKind::Track, &all(vec![unknown_operator])), "Unknown filter operator LIKE");
    let no_value = FilterCondition { field: Some("TITLE".into()), operator: Some("EQUALS".into()), value: None };
    assert_eq!(refusal(FilterKind::Track, &all(vec![no_value])), "Operator EQUALS on TITLE needs a value");

    let not_a_flag = all(vec![cond(FilterField::Watched, FilterOperator::Equals, "seen")]);
    assert_eq!(refusal(FilterKind::Movie, &not_a_flag), "Value for WATCHED is not true/false: seen");
    let not_a_date = all(vec![cond(FilterField::DateAdded, FilterOperator::After, "last week")]);
    assert_eq!(refusal(FilterKind::Movie, &not_a_date), "Value for DATE_ADDED is not a date: last week");
    let negative_days = all(vec![cond(FilterField::DateAdded, FilterOperator::InLastDays, "-2")]);
    assert_eq!(refusal(FilterKind::Movie, &negative_days), "Days for DATE_ADDED cannot be negative");
}

/// A value an operator on a field of this shape accepts.
fn sample_value(field: FilterField, operator: FilterOperator) -> &'static str {
    use ister_query::filter::FilterValueType;
    match (field.value_type(), operator) {
        (_, FilterOperator::InLastDays) => "30",
        (FilterValueType::String, _) => "a_%\\",
        (FilterValueType::Number, _) => "5",
        (FilterValueType::Date, _) => "2024-01-01T00:00:00Z",
        (FilterValueType::Boolean, _) => "true",
    }
}

/// Every field a kind supports, with every operator its value shape allows, in every sort
/// order, is a statement PostgreSQL accepts — as a page, as a chunk and as a ranking.
#[tokio::test]
async fn every_field_operator_and_sort_of_every_kind_runs() {
    let Some(db) = TestDb::create().await else { return };
    let pool = &db.pool;
    let user = common::user(pool, LISTENER).await;
    let music = common::library(pool, "MUSIC", "Music-all").await;
    let artist = common::person(pool, "All Artist", Some(music)).await;
    let album = common::album(pool, music, artist, "All Album", 2001).await;
    let track = common::track(pool, album, artist, 1).await;
    let movies = common::library(pool, "MOVIE", "Movies-all").await;
    let movie = common::movie(pool, movies, "All Movie", 2002).await;
    let shows = common::library(pool, "SHOW", "Shows-all").await;
    let show = common::show(pool, shows, "All Show", 2003).await;
    let episode = common::episode(pool, show, 1).await;
    common::metadata(pool, "episode_entity_id", episode, Some("All Episode"), None).await;
    common::metadata(pool, "show_entity_id", show, None, Some("Drama")).await;
    common::watched(pool, user, "episode_entity_id", episode).await;
    common::rating(pool, user, "show_entity_id", show, 7).await;
    let libraries = scope(Some(&[music, movies, shows]), None);
    let engine = FilterEngine::new();
    let mut conn = pool.acquire().await.unwrap();

    let kinds = [
        (FilterKind::Artist, artist),
        (FilterKind::Album, album),
        (FilterKind::Track, track),
        (FilterKind::Movie, movie),
        (FilterKind::Show, show),
        (FilterKind::Episode, episode),
    ];
    let mut statements = 0;
    for (kind, item) in kinds {
        // Without conditions the one item of the kind is the whole result, in every order.
        for sorting in [SortingEnum::Name, SortingEnum::ReleaseYear, SortingEnum::DateCreated] {
            for order in [SortingOrder::Ascending, SortingOrder::Descending] {
                let ids = FilterQueries::chunk_ids(
                    &engine,
                    &mut conn,
                    kind,
                    &everything(),
                    sorting,
                    order,
                    &libraries,
                    &chunk(None, Utc::now(), 10, 0),
                )
                .await
                .unwrap();
                assert_eq!(ids, vec![item], "{kind} by {sorting} {order}");
                let place =
                    FilterQueries::index_of(&engine, &mut conn, kind, &everything(), sorting, order, &libraries, Utc::now(), item)
                        .await
                        .unwrap();
                assert_eq!(place, Some(0), "{kind} by {sorting} {order}");
            }
        }
        for field in supported_fields(kind) {
            for operator in FilterOperator::ALL.iter().filter(|operator| operator.applies_to(field.value_type())) {
                let filter = all(vec![cond(*field, *operator, sample_value(*field, *operator))]);
                // An artist always has a name: asking whether it is set is refused.
                if *field == FilterField::ArtistName && !operator.needs_value() {
                    assert_eq!(refusal(kind, &filter), format!("Operator {operator} does not apply here"));
                    continue;
                }
                FilterQueries::validate(&engine, kind, &filter).unwrap();
                for as_of in [None, Some(Utc::now())] {
                    let window = ChunkPage { shuffle_seed: None, exclude_id: None, as_of, limit: 10, offset: 0 };
                    engine
                        .chunk_ids(&mut conn, kind, &filter, None, None, &libraries, &window)
                        .await
                        .unwrap_or_else(|error| panic!("{kind} {field} {operator}: {error}"));
                    statements += 1;
                }
                engine
                    .page_ids(&mut conn, kind, &filter, None, None, &scope(None, Some(music)), page(0, 10))
                    .await
                    .unwrap_or_else(|error| panic!("{kind} {field} {operator}: {error}"));
            }
        }
    }
    assert!(statements > 300, "{statements} statements ran");

    // What the fields mean for an episode: its own title, its show's genre and release year,
    // the caller's watched flag; the rating of the show is not the episode's.
    for (field, operator, value, matches) in [
        (FilterField::Title, FilterOperator::Equals, "all episode", true),
        (FilterField::Genre, FilterOperator::Contains, "dram", true),
        (FilterField::Genre, FilterOperator::IsNotSet, "", false),
        (FilterField::ReleaseYear, FilterOperator::Equals, "2003", true),
        (FilterField::Watched, FilterOperator::Equals, "FALSE", false),
        (FilterField::Rating, FilterOperator::IsSet, "", false),
        (FilterField::Duration, FilterOperator::IsNotSet, "", true),
    ] {
        let filter = all(vec![cond(field, operator, value)]);
        let ids = engine
            .chunk_ids(&mut conn, FilterKind::Episode, &filter, None, None, &libraries, &chunk(None, Utc::now(), 10, 0))
            .await
            .unwrap();
        assert_eq!(!ids.is_empty(), matches, "{field} {operator} {value}");
    }
    // A track is found by the name of its own artist and by the album's.
    let by_artist = all(vec![
        cond(FilterField::ArtistName, FilterOperator::Equals, "all artist"),
        cond(FilterField::AlbumName, FilterOperator::Contains, "ALBUM"),
        cond(FilterField::ArtistName, FilterOperator::NotContains, "nobody"),
    ]);
    let found = engine
        .chunk_ids(&mut conn, FilterKind::Track, &by_artist, None, None, &libraries, &chunk(None, Utc::now(), 10, 0))
        .await
        .unwrap();
    assert_eq!(found, vec![track]);
    // The wildcards of LIKE are text in a value.
    let literal = all(vec![cond(FilterField::Title, FilterOperator::Contains, "%")]);
    let found = engine
        .chunk_ids(&mut conn, FilterKind::Movie, &literal, None, None, &libraries, &chunk(None, Utc::now(), 10, 0))
        .await
        .unwrap();
    assert!(found.is_empty());
    // A filter that cannot be run is refused before anything is asked of the database.
    let wrong = all(vec![cond(FilterField::PlayCount, FilterOperator::Equals, "1")]);
    let refused = FilterQueries::chunk_ids(
        &engine,
        &mut conn,
        FilterKind::Movie,
        &wrong,
        SortingEnum::Name,
        SortingOrder::Ascending,
        &libraries,
        &chunk(None, Utc::now(), 10, 0),
    )
    .await;
    assert!(matches!(refused, Err(ister_playback::Error::InvalidArgument(_))));
    drop(conn);
    db.close().await;
}
