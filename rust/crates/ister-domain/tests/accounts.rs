//! Users, what they may see, and what they keep for themselves: settings, preferences,
//! ratings, devices, saved views and watch statuses.

mod common;

use std::collections::HashSet;

use chrono::{Duration, Utc};
use common::{World, admin_jwt, jwt};
use ister_db::rows::{Device, Rating};
use ister_domain::enums::{DevicePlatform, FilterKind, RatingMediaType, ReadingDirection, SortingEnum, SortingOrder};
use ister_domain::library_access::LibraryAccess;
use ister_domain::saved_views::{self, SavedViewSpec};
use ister_domain::settings::{self, UserSettings};
use ister_domain::users::{self, Caller, JwtClaims};
use ister_domain::watch_status::{self, Subject};
use ister_domain::{DomainError, devices, preferences, ratings};
use uuid::Uuid;

fn languages() -> Vec<String> {
    vec!["en".to_string(), "nl".to_string()]
}

// ===== Users =====

#[tokio::test]
async fn get_or_create_user_returns_the_existing_one() {
    let Some(world) = World::create().await else { return };
    let existing = world.user("user-123").await;
    let user = users::get_or_create(&mut *world.conn().await, &jwt("user-123")).await.unwrap();
    assert_eq!(user.id, existing);
    assert_eq!(user.name.as_deref(), Some("User"), "the claims do not overwrite a known user");
    assert_eq!(world.count("user_entity", "true").await, 1);
    world.close().await;
}

#[tokio::test]
async fn get_or_create_user_creates_a_new_one_from_the_claims() {
    let Some(world) = World::create().await else { return };
    let caller = Caller::jwt(
        "user-456",
        JwtClaims { name: Some("Test User".into()), email: Some("test@example.com".into()) },
        false,
    );
    let user = users::get_or_create(&mut *world.conn().await, &caller).await.unwrap();
    assert_eq!(user.external_id, "user-456");
    assert_eq!(user.name.as_deref(), Some("Test User"));
    assert_eq!(user.email.as_deref(), Some("test@example.com"));
    assert!(!user.admin);
    assert_eq!(user.date_created, user.date_updated);
    let mut conn = world.conn().await;
    assert_eq!(users::find(&mut conn, user.id).await.unwrap(), Some(user.clone()));
    assert_eq!(users::all(&mut conn).await.unwrap(), vec![user]);
    drop(conn);
    world.close().await;
}

/// The row keeps a snapshot of the admin role for requests that carry no role (stream tokens).
#[tokio::test]
async fn a_login_keeps_the_admin_snapshot_in_step_and_a_stream_token_does_not() {
    let Some(world) = World::create().await else { return };
    let id = world.user("user-1").await;
    let mut conn = world.conn().await;

    let promoted = users::get_or_create(&mut conn, &admin_jwt("user-1")).await.unwrap();
    assert_eq!((promoted.id, promoted.admin), (id, true));
    assert!(promoted.date_updated > promoted.date_created);

    let by_token = users::get_or_create(&mut conn, &Caller::stream_token("user-1")).await.unwrap();
    assert!(by_token.admin, "a stream token has no role to compare with");
    assert_eq!(by_token.date_updated, promoted.date_updated);

    let demoted = users::get_or_create(&mut conn, &jwt("user-1")).await.unwrap();
    assert!(!demoted.admin);

    let unknown = users::get_or_create(&mut conn, &Caller::stream_token("nobody")).await;
    assert!(matches!(unknown, Err(DomainError::State(_))));
    drop(conn);
    world.close().await;
}

// ===== Library access =====

#[tokio::test]
async fn admin_authority_means_all_libraries() {
    let Some(world) = World::create().await else { return };
    world.library("MOVIE").await;
    let access = LibraryAccess::new();
    let mut conn = world.conn().await;
    assert!(access.is_admin(&mut conn, &admin_jwt("admin-1")).await.unwrap());
    assert_eq!(access.allowed_library_ids(&mut conn, &admin_jwt("admin-1")).await.unwrap(), None);
    assert!(access.can_access(&mut conn, Some(Uuid::new_v4()), &admin_jwt("admin-1")).await.unwrap());
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn non_admin_sees_visible_to_all_plus_granted_libraries() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let other = world.user("user-9").await;
    let visible = world.library_visible("MOVIE", true).await;
    let granted = world.library_visible("SHOW", false).await;
    let hidden = world.library_visible("MUSIC", false).await;
    world.grant(user, granted).await;
    world.grant(other, hidden).await;

    let access = LibraryAccess::new();
    let mut conn = world.conn().await;
    assert!(!access.is_admin(&mut conn, &jwt("user-1")).await.unwrap());
    let allowed = access.allowed_library_ids(&mut conn, &jwt("user-1")).await.unwrap();
    assert_eq!(allowed, Some(HashSet::from([visible, granted])));

    let row = users::find(&mut conn, user).await.unwrap().unwrap();
    let for_user = LibraryAccess::new().allowed_library_ids_for_user(&mut conn, &row).await.unwrap();
    assert_eq!(for_user, Some(HashSet::from([visible, granted])));
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn can_access_checks_allowed_ids_for_non_admin() {
    let Some(world) = World::create().await else { return };
    world.user("user-2").await;
    let allowed = world.library_visible("MOVIE", true).await;
    let hidden = world.library_visible("MOVIE", false).await;
    let access = LibraryAccess::new();
    let mut conn = world.conn().await;
    assert!(access.can_access(&mut conn, Some(allowed), &jwt("user-2")).await.unwrap());
    assert!(!access.can_access(&mut conn, Some(hidden), &jwt("user-2")).await.unwrap());
    assert!(!access.can_access(&mut conn, Some(Uuid::new_v4()), &jwt("user-2")).await.unwrap());
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn can_access_without_a_library_is_false() {
    let Some(world) = World::create().await else { return };
    let access = LibraryAccess::new();
    let mut conn = world.conn().await;
    assert!(!access.can_access(&mut conn, None, &jwt("user-2")).await.unwrap());
    assert!(!access.can_access(&mut conn, None, &admin_jwt("admin")).await.unwrap());
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn allowed_library_ids_are_cached_until_invalidated() {
    let Some(world) = World::create().await else { return };
    world.user("user-4").await;
    let first = world.library_visible("MOVIE", true).await;
    let access = LibraryAccess::new();
    let mut conn = world.conn().await;
    assert_eq!(access.allowed_library_ids(&mut conn, &jwt("user-4")).await.unwrap(), Some(HashSet::from([first])));

    // Grants changed on the server, but the cache still serves the old snapshot.
    let second = world.library_visible("SHOW", true).await;
    assert_eq!(access.allowed_library_ids(&mut conn, &jwt("user-4")).await.unwrap(), Some(HashSet::from([first])));

    access.invalidate_cache();

    assert_eq!(
        access.allowed_library_ids(&mut conn, &jwt("user-4")).await.unwrap(),
        Some(HashSet::from([first, second]))
    );
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn a_stream_token_falls_back_to_the_admin_snapshot_on_the_user_row() {
    let Some(world) = World::create().await else { return };
    world.admin("stream-user").await;
    world.user("plain-user").await;
    world.library_visible("MOVIE", false).await;
    let access = LibraryAccess::new();
    let mut conn = world.conn().await;
    let caller = Caller::stream_token("stream-user");
    assert!(access.is_admin(&mut conn, &caller).await.unwrap());
    assert_eq!(access.allowed_library_ids(&mut conn, &caller).await.unwrap(), None);

    let plain = Caller::stream_token("plain-user");
    assert!(!access.is_admin(&mut conn, &plain).await.unwrap());
    assert_eq!(access.allowed_library_ids(&mut conn, &plain).await.unwrap(), Some(HashSet::new()));
    drop(conn);
    world.close().await;
}

// ===== User settings =====

#[tokio::test]
async fn a_user_without_settings_falls_back_to_the_app_languages() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let mut conn = world.conn().await;
    let found = settings::for_user(&mut conn, user, &languages()).await.unwrap();
    assert_eq!(found.preferred_audio_languages, vec!["en", "nl"]);
    assert_eq!(found.preferred_subtitle_languages, vec!["en", "nl"]);
    assert!(found.direct_play);
    assert!(!found.transcode, "transcoded variants are opt-in");
    assert_eq!(found.max_video_height, None, "no quality cap without saved settings");
    assert!(!found.auto_skip_intro, "intros are not auto-skipped by default");
    assert!(!found.hide_subtitles_matching_audio);
    assert_eq!(settings::get(&mut conn, &jwt("user-1"), &languages()).await.unwrap(), found);
    assert_eq!(found, UserSettings::defaults(&languages()));
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn saved_settings_are_returned() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    sqlx::query(
        "insert into user_settings
           (id, date_created, date_updated, user_entity_id, preferred_audio_languages, preferred_subtitle_languages,
            direct_play, transcode, max_video_height)
         values (gen_random_uuid(), now(), now(), $1, 'nl', 'en,nl', true, false, 480)",
    )
    .bind(user)
    .execute(world.pool())
    .await
    .unwrap();
    let found = settings::for_user(&mut *world.conn().await, user, &languages()).await.unwrap();
    assert_eq!(found.preferred_audio_languages, vec!["nl"]);
    assert_eq!(found.preferred_subtitle_languages, vec!["en", "nl"]);
    assert_eq!(found.max_video_height, Some(480));
    world.close().await;
}

#[tokio::test]
async fn update_creates_the_row_on_first_save_and_keeps_language_order() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let wanted = UserSettings {
        preferred_audio_languages: vec!["nl".into(), "en".into()],
        preferred_subtitle_languages: vec!["nl".into()],
        direct_play: true,
        transcode: true,
        max_video_height: Some(720),
        auto_skip_intro: true,
        hide_subtitles_matching_audio: true,
    };
    let mut conn = world.conn().await;
    let saved = settings::update(&mut conn, &jwt("user-1"), &wanted).await.unwrap();
    assert_eq!(saved, wanted);

    // Order is meaningful: the player plays the first language it finds a track for.
    let stored: (Uuid, String, bool) = sqlx::query_as(
        "select user_entity_id, preferred_audio_languages, hide_subtitles_matching_audio from user_settings",
    )
    .fetch_one(world.pool())
    .await
    .unwrap();
    assert_eq!(stored, (user, "nl,en".to_string(), true));
    assert_eq!(settings::for_user(&mut conn, user, &languages()).await.unwrap(), wanted);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn update_overwrites_an_existing_row() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let mut conn = world.conn().await;
    let first = UserSettings {
        preferred_audio_languages: vec!["en".into(), "nl".into()],
        preferred_subtitle_languages: vec!["en".into()],
        direct_play: true,
        transcode: false,
        max_video_height: Some(1080),
        auto_skip_intro: true,
        hide_subtitles_matching_audio: true,
    };
    settings::update(&mut conn, &jwt("user-1"), &first).await.unwrap();
    let second = UserSettings {
        preferred_audio_languages: vec!["nl".into()],
        preferred_subtitle_languages: vec!["nl".into()],
        direct_play: false,
        transcode: true,
        max_video_height: None,
        auto_skip_intro: false,
        hide_subtitles_matching_audio: false,
    };
    settings::update(&mut conn, &jwt("user-1"), &second).await.unwrap();

    assert_eq!(world.count("user_settings", "true").await, 1);
    assert_eq!(settings::for_user(&mut conn, user, &languages()).await.unwrap(), second);
    drop(conn);
    world.close().await;
}

// ===== Library preference =====

#[tokio::test]
async fn sorting_defaults_to_name_ascending_when_the_user_never_set_one() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let library = world.library("MOVIE").await;
    let mut conn = world.conn().await;
    assert_eq!(preferences::sorting(&mut conn, &jwt("user-1"), library).await.unwrap(), SortingEnum::Name);
    assert_eq!(preferences::sorting_order(&mut conn, &jwt("user-1"), library).await.unwrap(), SortingOrder::Ascending);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn set_sorting_inserts_a_row_and_then_updates_it() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let library = world.library("MOVIE").await;
    let caller = jwt("user-1");
    let mut conn = world.conn().await;

    preferences::set_sorting(&mut conn, &caller, library, SortingEnum::ReleaseYear, SortingOrder::Descending)
        .await
        .unwrap();
    let stored: (Uuid, Uuid, String, String) = sqlx::query_as(
        "select user_entity_id, library_entity_id, sorting, sorting_order from user_library_preference",
    )
    .fetch_one(world.pool())
    .await
    .unwrap();
    assert_eq!(stored, (user, library, "RELEASE_YEAR".to_string(), "DESCENDING".to_string()));
    assert_eq!(preferences::sorting(&mut conn, &caller, library).await.unwrap(), SortingEnum::ReleaseYear);
    assert_eq!(preferences::sorting_order(&mut conn, &caller, library).await.unwrap(), SortingOrder::Descending);

    preferences::set_sorting(&mut conn, &caller, library, SortingEnum::DateCreated, SortingOrder::Descending)
        .await
        .unwrap();
    assert_eq!(world.count("user_library_preference", "true").await, 1);
    assert_eq!(preferences::sorting(&mut conn, &caller, library).await.unwrap(), SortingEnum::DateCreated);
    assert_eq!(preferences::sorting_order(&mut conn, &caller, library).await.unwrap(), SortingOrder::Descending);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn set_sorting_rejects_an_unknown_library() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let result = preferences::set_sorting(
        &mut *world.conn().await,
        &jwt("user-1"),
        Uuid::new_v4(),
        SortingEnum::Name,
        SortingOrder::Ascending,
    )
    .await;
    assert!(matches!(result, Err(DomainError::NotFound(_))), "{result:?}");
    assert_eq!(world.count("user_library_preference", "true").await, 0);
    world.close().await;
}

// ===== Series preference =====

#[tokio::test]
async fn direction_defaults_to_ltr_without_preference_or_detected_default() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let series = world.series(world.library("COMIC").await, None, "Series").await;
    let direction = preferences::reading_direction(&mut *world.conn().await, &jwt("user-1"), series).await.unwrap();
    assert_eq!(direction, ReadingDirection::Ltr);
    world.close().await;
}

/// A manga's detected default applies when the user never chose; a stored choice wins over it.
#[tokio::test]
async fn direction_falls_back_to_the_series_default_and_a_stored_preference_wins() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let caller = jwt("user-1");
    let series = world.series(world.library("COMIC").await, None, "Manga").await;
    sqlx::query("update series_entity set default_reading_direction = 'RTL' where id = $1")
        .bind(series)
        .execute(world.pool())
        .await
        .unwrap();
    let mut conn = world.conn().await;
    assert_eq!(preferences::reading_direction(&mut conn, &caller, series).await.unwrap(), ReadingDirection::Rtl);

    preferences::set_reading_direction(&mut conn, &caller, series, Some(ReadingDirection::Ltr)).await.unwrap();
    assert_eq!(preferences::reading_direction(&mut conn, &caller, series).await.unwrap(), ReadingDirection::Ltr);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn set_direction_inserts_updates_and_with_none_deletes_the_row() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let caller = jwt("user-1");
    let series = world.series(world.library("COMIC").await, None, "Series").await;
    let mut conn = world.conn().await;

    // Clearing what was never set is a no-op.
    preferences::set_reading_direction(&mut conn, &caller, series, None).await.unwrap();
    assert_eq!(world.count("user_series_preference", "true").await, 0);

    preferences::set_reading_direction(&mut conn, &caller, series, Some(ReadingDirection::Rtl)).await.unwrap();
    let stored: (Uuid, Uuid, String) =
        sqlx::query_as("select user_entity_id, series_entity_id, reading_direction from user_series_preference")
            .fetch_one(world.pool())
            .await
            .unwrap();
    assert_eq!(stored, (user, series, "RTL".to_string()));

    preferences::set_reading_direction(&mut conn, &caller, series, Some(ReadingDirection::Ltr)).await.unwrap();
    assert_eq!(world.count("user_series_preference", "reading_direction = 'LTR'").await, 1);
    assert_eq!(world.count("user_series_preference", "true").await, 1);

    // None clears the override: the row is deleted so the series default applies again.
    preferences::set_reading_direction(&mut conn, &caller, series, None).await.unwrap();
    assert_eq!(world.count("user_series_preference", "true").await, 0);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn set_direction_rejects_an_unknown_series() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let mut conn = world.conn().await;
    let result =
        preferences::set_reading_direction(&mut conn, &jwt("user-1"), Uuid::new_v4(), Some(ReadingDirection::Rtl)).await;
    assert!(matches!(result, Err(DomainError::NotFound(_))), "{result:?}");
    let read = preferences::reading_direction(&mut conn, &jwt("user-1"), Uuid::new_v4()).await;
    assert!(matches!(read, Err(DomainError::NotFound(_))), "{read:?}");
    assert_eq!(world.count("user_series_preference", "true").await, 0);
    drop(conn);
    world.close().await;
}

// ===== Podcast preference =====

#[tokio::test]
async fn episode_order_defaults_to_newest_first_and_returns_the_stored_preference() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let caller = jwt("user-1");
    let podcast = world.podcast(world.library("PODCAST").await).await;
    let mut conn = world.conn().await;
    assert_eq!(preferences::episode_order(&mut conn, &caller, podcast).await.unwrap(), SortingOrder::Descending);

    preferences::set_episode_order(&mut conn, &caller, podcast, SortingOrder::Ascending).await.unwrap();
    let stored: (Uuid, Uuid, String) =
        sqlx::query_as("select user_entity_id, podcast_entity_id, episode_order from user_podcast_preference")
            .fetch_one(world.pool())
            .await
            .unwrap();
    assert_eq!(stored, (user, podcast, "ASCENDING".to_string()));
    assert_eq!(preferences::episode_order(&mut conn, &caller, podcast).await.unwrap(), SortingOrder::Ascending);

    preferences::set_episode_order(&mut conn, &caller, podcast, SortingOrder::Descending).await.unwrap();
    assert_eq!(world.count("user_podcast_preference", "true").await, 1);
    assert_eq!(preferences::episode_order(&mut conn, &caller, podcast).await.unwrap(), SortingOrder::Descending);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn set_episode_order_rejects_an_unknown_podcast() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let result =
        preferences::set_episode_order(&mut *world.conn().await, &jwt("user-1"), Uuid::new_v4(), SortingOrder::Ascending)
            .await;
    assert!(matches!(result, Err(DomainError::NotFound(_))), "{result:?}");
    assert_eq!(world.count("user_podcast_preference", "true").await, 0);
    world.close().await;
}

// ===== Ratings =====

async fn the_rating(world: &World) -> Rating {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("select {} from rating_entity", Rating::COLUMNS)))
        .fetch_one(world.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_rating_outside_one_to_ten_is_rejected() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let movie = world.movie(world.library("MOVIE").await, "Movie", 2020).await;
    let mut conn = world.conn().await;
    for value in [0, 11] {
        let result = ratings::set_rating(&mut conn, &jwt("user-1"), RatingMediaType::Movie, movie, Some(value)).await;
        assert!(matches!(result, Err(DomainError::Invalid(_))), "{result:?}");
    }
    assert_eq!(world.count("rating_entity", "true").await, 0);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn a_movie_rating_is_created_updated_in_place_and_cleared() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let movie = world.movie(world.library("MOVIE").await, "Movie", 2020).await;
    let caller = jwt("user-1");
    let mut conn = world.conn().await;

    // Clearing what was never rated is a no-op.
    ratings::set_rating(&mut conn, &caller, RatingMediaType::Movie, movie, None).await.unwrap();
    assert_eq!(world.count("rating_entity", "true").await, 0);

    ratings::set_rating(&mut conn, &caller, RatingMediaType::Movie, movie, Some(8)).await.unwrap();
    let created = the_rating(&world).await;
    assert_eq!((created.value, created.movie_entity_id, created.user_entity_id), (8, Some(movie), user));

    ratings::set_rating(&mut conn, &caller, RatingMediaType::Movie, movie, Some(9)).await.unwrap();
    let updated = the_rating(&world).await;
    assert_eq!((updated.id, updated.value), (created.id, 9));
    assert!(updated.date_updated > created.date_updated);

    ratings::set_rating(&mut conn, &caller, RatingMediaType::Movie, movie, None).await.unwrap();
    assert_eq!(world.count("rating_entity", "true").await, 0);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn every_media_type_is_rated_in_its_own_column() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let caller = jwt("user-1");
    let shows = world.library("SHOW").await;
    let show = world.show(shows, "Show", 2020).await;
    let season = world.season(show, 1).await;
    let episode = world.episode(show, season, 1).await;
    let music = world.library("MUSIC").await;
    let artist = world.person(Some(music), "Artist").await;
    let album = world.album(music, artist, "Album", 2020).await;
    let track = world.track(artist, album, 1, 1).await;
    let book = world.book(world.library("BOOK").await, None, "Book", 0).await;
    let podcast = world.podcast(world.library("PODCAST").await).await;
    let game = world.game(world.library("GAME").await, "Game").await;

    let mut conn = world.conn().await;
    for (media_type, id, column, value) in [
        (RatingMediaType::Show, show, "show_entity_id", 7),
        (RatingMediaType::Episode, episode, "episode_entity_id", 7),
        (RatingMediaType::Album, album, "album_entity_id", 7),
        (RatingMediaType::Track, track, "track_entity_id", 7),
        (RatingMediaType::Book, book, "book_entity_id", 10),
        (RatingMediaType::Podcast, podcast, "podcast_entity_id", 1),
        (RatingMediaType::Game, game, "game_entity_id", 5),
    ] {
        ratings::set_rating(&mut conn, &caller, media_type, id, Some(value)).await.unwrap();
        let found = world.count("rating_entity", &format!("{column} = '{id}' and value = {value}")).await;
        assert_eq!(found, 1, "{column}");
    }
    assert_eq!(world.count("rating_entity", "true").await, 7);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn unknown_media_cannot_be_rated() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let mut conn = world.conn().await;
    let id = Uuid::new_v4();
    let movie = ratings::set_rating(&mut conn, &jwt("user-1"), RatingMediaType::Movie, id, Some(5)).await;
    assert_eq!(movie.unwrap_err().to_string(), format!("Movie not found: {id}"));
    let track = ratings::set_rating(&mut conn, &jwt("user-1"), RatingMediaType::Track, id, Some(5)).await;
    assert!(matches!(track, Err(DomainError::NotFound(_))), "{track:?}");
    drop(conn);
    world.close().await;
}

// ===== Devices =====

async fn make_stale(world: &World, device: &Device) -> chrono::DateTime<Utc> {
    sqlx::query_scalar("update device_entity set last_seen_at = $2 where id = $1 returning last_seen_at")
        .bind(device.id)
        .bind(Utc::now() - Duration::hours(2))
        .fetch_one(world.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn register_creates_a_new_device_with_the_supplied_name() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let device_id = Uuid::new_v4();
    let mut conn = world.conn().await;
    let device =
        devices::register(&mut conn, &jwt("user-1"), device_id, "Woonkamer", DevicePlatform::AndroidTv).await.unwrap();
    assert_eq!(device.name, "Woonkamer");
    assert_eq!(device.platform, "ANDROID_TV");
    assert_eq!((device.user_entity_id, device.device_id), (user, device_id));
    assert_eq!(devices::find_owned(&mut conn, user, device_id).await.unwrap(), Some(device.clone()));
    assert_eq!(devices::list_for_user(&mut conn, &jwt("user-1")).await.unwrap(), vec![device]);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn register_again_keeps_the_user_chosen_name_but_refreshes_platform_and_last_seen() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let caller = jwt("user-1");
    let device_id = Uuid::new_v4();
    let mut conn = world.conn().await;
    let first = devices::register(&mut conn, &caller, device_id, "Mijn telefoon", DevicePlatform::Ios).await.unwrap();
    let stale = make_stale(&world, &first).await;

    let device = devices::register(&mut conn, &caller, device_id, "Pixel 9", DevicePlatform::Android).await.unwrap();

    assert_eq!(device.id, first.id);
    assert_eq!(device.name, "Mijn telefoon");
    assert_eq!(device.platform, "ANDROID");
    assert!(device.last_seen_at > stale);
    assert_eq!(world.count("device_entity", "true").await, 1);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn ping_bumps_last_seen_only_when_it_is_stale() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let caller = jwt("user-1");
    let device_id = Uuid::new_v4();
    let mut conn = world.conn().await;
    let registered = devices::register(&mut conn, &caller, device_id, "Phone", DevicePlatform::Android).await.unwrap();

    // Seen a moment ago: no write.
    assert!(devices::ping(&mut conn, &caller, device_id).await.unwrap());
    assert_eq!(devices::find_owned(&mut conn, user, device_id).await.unwrap(), Some(registered.clone()));

    let stale = make_stale(&world, &registered).await;
    assert!(devices::ping(&mut conn, &caller, device_id).await.unwrap());
    let pinged = devices::find_owned(&mut conn, user, device_id).await.unwrap().unwrap();
    assert!(pinged.last_seen_at > stale);

    assert!(!devices::ping(&mut conn, &caller, Uuid::new_v4()).await.unwrap(), "an unknown device");
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn rename_only_touches_the_callers_own_device() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    world.user("user-2").await;
    let device_id = Uuid::new_v4();
    let mut conn = world.conn().await;
    devices::register(&mut conn, &jwt("user-1"), device_id, "Oud", DevicePlatform::Linux).await.unwrap();

    let renamed = devices::rename(&mut conn, &jwt("user-1"), device_id, "Nieuw").await.unwrap();
    assert_eq!(renamed.map(|device| device.name).as_deref(), Some("Nieuw"));

    // The lookup is scoped by the caller's user id, so another user's device simply isn't found.
    assert_eq!(devices::rename(&mut conn, &jwt("user-2"), device_id, "Gekaapt").await.unwrap(), None);
    assert_eq!(world.count("device_entity", "name = 'Nieuw'").await, 1);
    drop(conn);
    world.close().await;
}

/// Removing a device also revokes the photo backup token it was given.
#[tokio::test]
async fn remove_deletes_the_own_device_and_its_backup_tokens() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    world.user("user-2").await;
    let caller = jwt("user-1");
    let device_id = Uuid::new_v4();
    let other_device = Uuid::new_v4();
    let mut conn = world.conn().await;
    devices::register(&mut conn, &caller, device_id, "Phone", DevicePlatform::Android).await.unwrap();
    for (device, backup) in [(device_id, true), (device_id, false), (other_device, true)] {
        sqlx::query(
            "insert into stream_token_entity
               (id, date_created, date_updated, user_entity_id, token, expires_at, download, upload, backup, device_id)
             values (gen_random_uuid(), now(), now(), $1, gen_random_uuid(), now() + interval '1 day', false, false, $2, $3)",
        )
        .bind(user)
        .bind(backup)
        .bind(device.to_string())
        .execute(world.pool())
        .await
        .unwrap();
    }

    assert!(!devices::remove(&mut conn, &jwt("user-2"), device_id).await.unwrap(), "someone else's device");
    assert_eq!(world.count("stream_token_entity", "true").await, 3);

    assert!(devices::remove(&mut conn, &caller, device_id).await.unwrap());
    assert_eq!(world.count("device_entity", "true").await, 0);
    assert_eq!(world.count("stream_token_entity", "true").await, 2, "only this device's backup token goes");
    assert_eq!(world.count("stream_token_entity", &format!("backup and device_id = '{device_id}'")).await, 0);

    assert!(!devices::remove(&mut conn, &caller, device_id).await.unwrap(), "an unknown device");
    drop(conn);
    world.close().await;
}

// ===== Saved views =====

const FILTER: &str = r#"{"all":[{"field":"releaseYear","op":"GTE","value":"2020"}]}"#;

fn spec(name: &str, kind: FilterKind, library_id: Option<Uuid>) -> SavedViewSpec {
    SavedViewSpec {
        name: Some(name.to_string()),
        kind,
        library_id,
        filter: FILTER.to_string(),
        sorting: Some(SortingEnum::ReleaseYear),
        sorting_order: Some(SortingOrder::Descending),
    }
}

fn valid(_: FilterKind, _: &str) -> ister_domain::Result<()> {
    Ok(())
}

fn never_asked(_: FilterKind, _: &str) -> ister_domain::Result<()> {
    panic!("the filter is not looked at when the rest is already refused")
}

#[tokio::test]
async fn saved_views_can_be_narrowed_to_a_library_and_a_kind() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    world.user("user-2").await;
    let caller = jwt("user-1");
    let movies = world.library("MOVIE").await;
    let music = world.library("MUSIC").await;
    let access = LibraryAccess::new();
    let mut conn = world.conn().await;
    let everywhere = saved_views::create(&mut conn, &access, &caller, &spec("A everywhere", FilterKind::Movie, None), valid)
        .await
        .unwrap();
    let movie_view =
        saved_views::create(&mut conn, &access, &caller, &spec("B movies", FilterKind::Movie, Some(movies)), valid)
            .await
            .unwrap();
    let track_view =
        saved_views::create(&mut conn, &access, &caller, &spec("C tracks", FilterKind::Track, Some(music)), valid)
            .await
            .unwrap();
    saved_views::create(&mut conn, &access, &jwt("user-2"), &spec("Theirs", FilterKind::Movie, Some(movies)), valid)
        .await
        .unwrap();

    let all = saved_views::saved_views(&mut conn, &caller, None, None).await.unwrap();
    assert_eq!(all, vec![everywhere.clone(), movie_view.clone(), track_view.clone()]);
    // A view over every library is not a view of one particular library.
    assert_eq!(saved_views::saved_views(&mut conn, &caller, Some(movies), None).await.unwrap(), vec![movie_view.clone()]);
    assert_eq!(
        saved_views::saved_views(&mut conn, &caller, None, Some(FilterKind::Movie)).await.unwrap(),
        vec![everywhere, movie_view]
    );
    assert_eq!(saved_views::saved_views(&mut conn, &caller, Some(music), Some(FilterKind::Movie)).await.unwrap(), vec![]);
    assert_eq!(
        saved_views::saved_views(&mut conn, &caller, Some(music), Some(FilterKind::Track)).await.unwrap(),
        vec![track_view]
    );
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn someone_elses_view_behaves_like_a_missing_one() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    world.user("user-2").await;
    let access = LibraryAccess::new();
    let mut conn = world.conn().await;
    let mine = saved_views::create(&mut conn, &access, &jwt("user-1"), &spec("Mine", FilterKind::Movie, None), valid)
        .await
        .unwrap();
    let theirs = saved_views::create(&mut conn, &access, &jwt("user-2"), &spec("Theirs", FilterKind::Movie, None), valid)
        .await
        .unwrap();

    assert_eq!(saved_views::owned_view(&mut conn, &jwt("user-1"), mine.id).await.unwrap(), Some(mine));
    assert_eq!(saved_views::owned_view(&mut conn, &jwt("user-1"), theirs.id).await.unwrap(), None);
    assert_eq!(saved_views::owned_view(&mut conn, &jwt("user-1"), Uuid::new_v4()).await.unwrap(), None);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn create_stores_a_trimmed_name_the_filter_json_and_the_sorting() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let access = LibraryAccess::new();
    let mut validated = None;
    let created = saved_views::create(
        &mut *world.conn().await,
        &access,
        &jwt("user-1"),
        &spec("  Recent  ", FilterKind::Movie, None),
        |kind, filter| {
            validated = Some((kind, filter.to_string()));
            Ok(())
        },
    )
    .await
    .unwrap();

    assert_eq!(created.user_entity_id, user);
    assert_eq!(created.name, "Recent");
    assert_eq!(created.kind, "MOVIE");
    assert_eq!(created.library_entity_id, None);
    assert_eq!(created.filter, FILTER);
    assert_eq!(created.sorting.as_deref(), Some("RELEASE_YEAR"));
    assert_eq!(created.sorting_order.as_deref(), Some("DESCENDING"));
    assert_eq!(validated, Some((FilterKind::Movie, FILTER.to_string())));
    world.close().await;
}

#[tokio::test]
async fn create_scopes_the_view_to_an_accessible_library() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let movies = world.library_visible("MOVIE", true).await;
    let created = saved_views::create(
        &mut *world.conn().await,
        &LibraryAccess::new(),
        &jwt("user-1"),
        &spec("Recent", FilterKind::Movie, Some(movies)),
        valid,
    )
    .await
    .unwrap();
    assert_eq!(created.library_entity_id, Some(movies));
    world.close().await;
}

#[tokio::test]
async fn create_rejects_an_inaccessible_or_unknown_library_as_not_found() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let hidden = world.library_visible("MOVIE", false).await;
    let access = LibraryAccess::new();
    let mut conn = world.conn().await;
    let denied =
        saved_views::create(&mut conn, &access, &jwt("user-1"), &spec("Recent", FilterKind::Movie, Some(hidden)), valid)
            .await
            .unwrap_err();
    let missing = saved_views::create(
        &mut conn,
        &access,
        &jwt("user-1"),
        &spec("Recent", FilterKind::Movie, Some(Uuid::new_v4())),
        valid,
    )
    .await
    .unwrap_err();

    assert!(matches!(denied, DomainError::Invalid(_)), "{denied:?}");
    // Indistinguishable: the caller learns nothing about libraries they cannot see.
    assert_eq!(missing.to_string(), denied.to_string());
    assert_eq!(world.count("saved_view_entity", "true").await, 0);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn create_rejects_a_missing_or_blank_name() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let access = LibraryAccess::new();
    let mut conn = world.conn().await;
    let no_name = SavedViewSpec { name: None, ..spec("x", FilterKind::Movie, None) };
    let blank = spec("   ", FilterKind::Movie, None);
    for refused in [no_name, blank] {
        let result = saved_views::create(&mut conn, &access, &jwt("user-1"), &refused, never_asked).await;
        assert!(matches!(result, Err(DomainError::Invalid(_))), "{result:?}");
    }
    assert_eq!(world.count("saved_view_entity", "true").await, 0);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn create_does_not_save_a_view_whose_filter_is_invalid() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let result = saved_views::create(
        &mut *world.conn().await,
        &LibraryAccess::new(),
        &jwt("user-1"),
        &spec("Recent", FilterKind::Movie, None),
        |_, _| Err(DomainError::Invalid("Unknown field".into())),
    )
    .await;
    assert!(matches!(result, Err(DomainError::Invalid(_))), "{result:?}");
    assert_eq!(world.count("saved_view_entity", "true").await, 0);
    world.close().await;
}

#[tokio::test]
async fn update_replaces_everything_on_the_callers_own_view() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    let caller = jwt("user-1");
    let movies = world.library("MOVIE").await;
    let access = LibraryAccess::new();
    let mut conn = world.conn().await;
    let mine = saved_views::create(&mut conn, &access, &caller, &spec("Old", FilterKind::Movie, Some(movies)), valid)
        .await
        .unwrap();

    let updated =
        saved_views::update(&mut conn, &access, &caller, mine.id, &spec("New", FilterKind::Track, None), valid)
            .await
            .unwrap();

    assert_eq!(updated.id, mine.id);
    assert_eq!(updated.name, "New");
    assert_eq!(updated.kind, "TRACK");
    // A spec without a library widens the view to every library again.
    assert_eq!(updated.library_entity_id, None);
    assert_eq!(updated.filter, FILTER);
    assert_eq!(saved_views::owned_view(&mut conn, &caller, mine.id).await.unwrap(), Some(updated));
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn update_refuses_someone_elses_view_and_an_invalid_update_changes_nothing() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    world.user("user-2").await;
    let access = LibraryAccess::new();
    let mut conn = world.conn().await;
    let theirs = saved_views::create(&mut conn, &access, &jwt("user-2"), &spec("Theirs", FilterKind::Movie, None), valid)
        .await
        .unwrap();
    let mine = saved_views::create(&mut conn, &access, &jwt("user-1"), &spec("Old", FilterKind::Movie, None), valid)
        .await
        .unwrap();

    let hijack =
        saved_views::update(&mut conn, &access, &jwt("user-1"), theirs.id, &spec("Mine now", FilterKind::Movie, None), valid)
            .await;
    assert!(matches!(hijack, Err(DomainError::Invalid(_))), "{hijack:?}");
    assert_eq!(saved_views::owned_view(&mut conn, &jwt("user-2"), theirs.id).await.unwrap(), Some(theirs));

    let blank =
        saved_views::update(&mut conn, &access, &jwt("user-1"), mine.id, &spec(" ", FilterKind::Movie, None), never_asked)
            .await;
    assert!(matches!(blank, Err(DomainError::Invalid(_))), "{blank:?}");
    assert_eq!(saved_views::owned_view(&mut conn, &jwt("user-1"), mine.id).await.unwrap(), Some(mine));
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn delete_removes_the_callers_own_view_and_refuses_the_rest() {
    let Some(world) = World::create().await else { return };
    world.user("user-1").await;
    world.user("user-2").await;
    let access = LibraryAccess::new();
    let mut conn = world.conn().await;
    let mine = saved_views::create(&mut conn, &access, &jwt("user-1"), &spec("Mine", FilterKind::Movie, None), valid)
        .await
        .unwrap();
    let theirs = saved_views::create(&mut conn, &access, &jwt("user-2"), &spec("Theirs", FilterKind::Movie, None), valid)
        .await
        .unwrap();

    let other = saved_views::delete(&mut conn, &jwt("user-1"), theirs.id).await;
    assert!(matches!(other, Err(DomainError::Invalid(_))), "{other:?}");
    let unknown = saved_views::delete(&mut conn, &jwt("user-1"), Uuid::new_v4()).await;
    assert!(matches!(unknown, Err(DomainError::Invalid(_))), "{unknown:?}");
    assert_eq!(world.count("saved_view_entity", "true").await, 2);

    assert!(saved_views::delete(&mut conn, &jwt("user-1"), mine.id).await.unwrap());
    assert_eq!(world.count("saved_view_entity", "true").await, 1);
    assert_eq!(world.count("saved_view_entity", &format!("id = '{}'", theirs.id)).await, 1);
    drop(conn);
    world.close().await;
}

// ===== Watch status =====

#[tokio::test]
async fn get_or_create_makes_one_row_per_episode_and_queue_item() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let show = world.show(world.library("SHOW").await, "Show", 2020).await;
    let season = world.season(show, 1).await;
    let episode = world.episode(show, season, 1).await;
    let item = Uuid::new_v4();
    let mut conn = world.conn().await;

    let created = watch_status::get_or_create(&mut conn, user, item, Some(episode), None).await.unwrap();
    assert!(!created.watched);
    assert_eq!(created.episode_entity_id, Some(episode));
    assert_eq!(created.play_queue_item_id, item);
    assert_eq!(created.progress_in_milliseconds, Some(0));
    assert_eq!(created.play_time_ms, 0);

    let again = watch_status::get_or_create(&mut conn, user, item, Some(episode), None).await.unwrap();
    assert_eq!(again, created);

    let other_item = watch_status::get_or_create(&mut conn, user, Uuid::new_v4(), Some(episode), None).await.unwrap();
    assert_ne!(other_item.id, created.id);
    assert_eq!(world.count("watch_status_entity", "true").await, 2);

    assert_eq!(watch_status::by_id(&mut conn, created.id).await.unwrap(), Some(created.clone()));
    assert_eq!(watch_status::find(&mut conn, user, Some(item), Subject::Episode(episode)).await.unwrap(), Some(created));
    drop(conn);
    world.close().await;
}

/// A movie is looked up by its own column: through the episode column it would never be found,
/// and every heartbeat would make another row.
#[tokio::test]
async fn get_or_create_for_a_movie_finds_the_existing_row() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let movie = world.movie(world.library("MOVIE").await, "Movie", 2020).await;
    let item = Uuid::new_v4();
    let mut conn = world.conn().await;

    let created = watch_status::get_or_create(&mut conn, user, item, None, Some(movie)).await.unwrap();
    assert!(!created.watched);
    assert_eq!(created.movie_entity_id, Some(movie));

    let again = watch_status::get_or_create(&mut conn, user, item, None, Some(movie)).await.unwrap();
    assert_eq!(again, created);
    assert_eq!(world.count("watch_status_entity", "true").await, 1);
    drop(conn);
    world.close().await;
}

/// A chapter, a book and a game have one row per user, keyed on themselves, whatever queue the
/// user plays from.
#[tokio::test]
async fn chapters_books_and_games_have_one_row_per_user() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let other = world.user("user-2").await;
    let author = world.person(None, "Author").await;
    let book = world.book(world.library("BOOK").await, Some(author), "Book", 0).await;
    let chapter = world.chapter(author, book, 1).await;
    let game = world.game(world.library("GAME").await, "Game").await;
    let mut conn = world.conn().await;

    let for_chapter = watch_status::get_or_create_for_chapter(&mut conn, user, chapter).await.unwrap();
    assert_eq!(for_chapter.play_queue_item_id, chapter);
    assert_eq!(for_chapter.chapter_entity_id, Some(chapter));
    assert!(!for_chapter.watched);
    assert_eq!(watch_status::get_or_create_for_chapter(&mut conn, user, chapter).await.unwrap(), for_chapter);

    let for_book = watch_status::get_or_create_for_book(&mut conn, user, book).await.unwrap();
    assert_eq!(for_book.play_queue_item_id, book);
    assert_eq!(for_book.book_entity_id, Some(book));
    assert!(!for_book.watched);
    assert_eq!(watch_status::get_or_create_for_book(&mut conn, user, book).await.unwrap(), for_book);

    let for_game = watch_status::get_or_create_for_game(&mut conn, user, game).await.unwrap();
    assert_eq!((for_game.play_queue_item_id, for_game.game_entity_id), (game, Some(game)));
    assert_eq!(watch_status::get_or_create_for_game(&mut conn, user, game).await.unwrap(), for_game);

    let theirs = watch_status::get_or_create_for_book(&mut conn, other, book).await.unwrap();
    assert_ne!(theirs.id, for_book.id);
    assert_eq!(world.count("watch_status_entity", "true").await, 4);
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn podcast_episodes_and_tracks_have_a_row_per_queue_item() {
    let Some(world) = World::create().await else { return };
    let user = world.user("user-1").await;
    let podcast = world.podcast(world.library("PODCAST").await).await;
    let episode = world.podcast_episode(podcast, "g1", None).await;
    let music = world.library("MUSIC").await;
    let artist = world.person(Some(music), "Artist").await;
    let album = world.album(music, artist, "Album", 2020).await;
    let track = world.track(artist, album, 1, 1).await;
    let item = Uuid::new_v4();
    let mut conn = world.conn().await;

    let created = watch_status::get_or_create_for_podcast_episode(&mut conn, user, item, episode).await.unwrap();
    assert_eq!(created.play_queue_item_id, item);
    assert_eq!(created.podcast_episode_entity_id, Some(episode));
    assert!(!created.watched);
    assert_eq!(watch_status::get_or_create_for_podcast_episode(&mut conn, user, item, episode).await.unwrap(), created);

    let first_play = watch_status::get_or_create_for_track(&mut conn, user, item, track).await.unwrap();
    assert_eq!(watch_status::get_or_create_for_track(&mut conn, user, item, track).await.unwrap(), first_play);
    // Replaying a track is a new queue item and a new row: the rows are the play count.
    let replay = watch_status::get_or_create_for_track(&mut conn, user, Uuid::new_v4(), track).await.unwrap();
    assert_ne!(replay.id, first_play.id);
    assert_eq!(world.count("watch_status_entity", &format!("track_entity_id = '{track}'")).await, 2);
    drop(conn);
    world.close().await;
}
