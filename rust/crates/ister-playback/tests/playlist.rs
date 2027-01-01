mod common;

use std::collections::HashSet;

use common::{World, decimal, refused};
use ister_db::rows::{Image, Playlist, PlaylistItem};
use ister_playback::Caller;
use ister_playback::enums::{FilterKind, LibraryType, PlaylistType, SortingEnum, SortingOrder};
use ister_playback::filter::{self, MediaFilter};
use ister_playback::playlist::{self, PlaylistSpec, PlaylistWithItems};
use ister_playback::seams::{ChunkPage, FilterScope};
use ister_wire::enums::MediaType;
use uuid::Uuid;

fn empty_filter() -> MediaFilter {
    MediaFilter { match_: Some("ALL".into()), conditions: Some(Vec::new()), groups: Some(Vec::new()), limit: None }
}

fn manual_spec(name: &str, library_id: Option<Uuid>) -> PlaylistSpec {
    PlaylistSpec {
        name: Some(name.into()),
        library_id,
        playlist_type: Some(PlaylistType::Manual),
        ..PlaylistSpec::default()
    }
}

fn smart_spec(name: &str, library_id: Uuid, kind: Option<FilterKind>, filter: Option<MediaFilter>) -> PlaylistSpec {
    PlaylistSpec {
        name: Some(name.into()),
        library_id: Some(library_id),
        playlist_type: Some(PlaylistType::Smart),
        filter_kind: kind,
        filter,
        ..PlaylistSpec::default()
    }
}

/// An id that sorts by `n`: images come back by id, and "the first one found" is the lowest.
fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// What a stored playlist row holds besides its owner and library.
#[derive(Default)]
struct Row<'a> {
    name: &'a str,
    playlist_type: &'a str,
    filter_kind: Option<&'a str>,
    filter: Option<String>,
    sorting: Option<&'a str>,
    sorting_order: Option<&'a str>,
}

async fn playlist_row(world: &World, owner: &Caller, library: Uuid, row: Row<'_>) -> Playlist {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into playlist_entity
           (id, date_created, date_updated, user_entity_id, library_entity_id, name, type, filter_kind, filter,
            sorting, sorting_order)
         values ($1, now(), now(), $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(id)
    .bind(owner.user_id)
    .bind(library)
    .bind(row.name)
    .bind(row.playlist_type)
    .bind(row.filter_kind)
    .bind(row.filter)
    .bind(row.sorting)
    .bind(row.sorting_order)
    .execute(world.pool())
    .await
    .unwrap();
    stored(world, id).await.unwrap()
}

async fn stored(world: &World, id: Uuid) -> Option<Playlist> {
    sqlx::query_as(ister_db::sql(format!("select {} from playlist_entity where id = $1", Playlist::COLUMNS)))
        .bind(id)
        .fetch_optional(world.pool())
        .await
        .unwrap()
}

async fn manual(world: &World, owner: &Caller, library: Uuid) -> Playlist {
    playlist_row(world, owner, library, Row { name: "Mine", playlist_type: "MANUAL", ..Row::default() }).await
}

async fn smart(world: &World, owner: &Caller, library: Uuid, kind: Option<&str>, filter: Option<String>) -> Playlist {
    playlist_row(
        world,
        owner,
        library,
        Row { name: "Mine", playlist_type: "SMART", filter_kind: kind, filter, ..Row::default() },
    )
    .await
}

fn column_of(media_type: &str) -> &'static str {
    match media_type {
        "MOVIE" => "movie_entity_id",
        "EPISODE" => "episode_entity_id",
        "TRACK" => "track_entity_id",
        "BOOK" => "book_entity_id",
        "PODCAST_EPISODE" => "podcast_episode_entity_id",
        other => panic!("unsupported media type in test fixture: {other}"),
    }
}

/// An entry of a playlist at a position.
async fn item_row(world: &World, playlist: Uuid, media_type: &str, media: Uuid, position: &str) -> Uuid {
    insert_item(world, playlist, media_type, media, position, true).await
}

/// An entry that points at media that is not there (any more). The foreign keys would refuse
/// it, so they are switched off for this one insert.
async fn dangling_item(world: &World, playlist: Uuid, media_type: &str, media: Uuid, position: &str) -> Uuid {
    insert_item(world, playlist, media_type, media, position, false).await
}

async fn insert_item(
    world: &World,
    playlist: Uuid,
    media_type: &str,
    media: Uuid,
    position: &str,
    checked: bool,
) -> Uuid {
    let id = Uuid::new_v4();
    let mut tx = world.pool().begin().await.unwrap();
    if !checked {
        sqlx::query("set local session_replication_role = replica").execute(&mut *tx).await.unwrap();
    }
    sqlx::query(ister_db::sql(format!(
        "insert into playlist_item_entity (id, date_created, date_updated, playlist_entity_id, position, type, {})
         values ($1, now(), now(), $2, $3::numeric, $4, $5)",
        column_of(media_type)
    )))
    .bind(id)
    .bind(playlist)
    .bind(position)
    .bind(media_type)
    .bind(media)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

/// A new track in the library, on an album of its own.
async fn track_in(world: &World, library: Uuid) -> Uuid {
    world.album_with_tracks(library, 1).await.2[0]
}

/// An entry of a music playlist with a track of its own.
async fn track_item(world: &World, playlist: &Playlist, position: &str) -> Uuid {
    let track = track_in(world, playlist.library_entity_id).await;
    item_row(world, playlist.id, "TRACK", track, position).await
}

fn ids(result: &PlaylistWithItems) -> Vec<Uuid> {
    result.items.iter().map(|item| item.id).collect()
}

fn image_ids(images: &[Image]) -> Vec<Uuid> {
    images.iter().map(|image| image.id).collect()
}

async fn stored_items(world: &World, playlist: Uuid) -> Vec<PlaylistItem> {
    playlist::items(world.pool(), playlist).await.unwrap()
}

async fn playlist_count(world: &World) -> i64 {
    sqlx::query_scalar("select count(*) from playlist_entity").fetch_one(world.pool()).await.unwrap()
}

#[tokio::test]
async fn create_manual_playlist() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;

    let result =
        playlist::create(world.pool(), &world.seams(), &user, &manual_spec("Roadtrip", Some(music))).await.unwrap();

    assert_eq!(result.playlist.name, "Roadtrip");
    assert_eq!(result.playlist.r#type, "MANUAL");
    assert_eq!(result.playlist.library_entity_id, music);
    assert_eq!(result.playlist.user_entity_id, user.user_id);
    assert_eq!(stored(&world, result.playlist.id).await, Some(result.playlist));
    world.close().await;
}

#[tokio::test]
async fn create_rejects_a_blank_name() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;

    refused(playlist::create(world.pool(), &world.seams(), &user, &manual_spec("  ", Some(music))).await);
    assert_eq!(playlist_count(&world).await, 0);
    world.close().await;
}

#[tokio::test]
async fn create_rejects_a_missing_library() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    refused(playlist::create(world.pool(), &world.seams(), &user, &manual_spec("Roadtrip", None)).await);
    world.close().await;
}

#[tokio::test]
async fn create_rejects_an_inaccessible_library_as_not_found() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.private_library("MUSIC").await;

    let message =
        refused(playlist::create(world.pool(), &world.seams(), &user, &manual_spec("Roadtrip", Some(music))).await);
    assert_eq!(message, "Library not found");
    world.close().await;
}

#[tokio::test]
async fn create_rejects_a_comic_library() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let comics = world.library("COMIC").await;

    refused(playlist::create(world.pool(), &world.seams(), &user, &manual_spec("Comics", Some(comics))).await);
    world.close().await;
}

#[tokio::test]
async fn create_rejects_filter_fields_on_a_manual_playlist() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let spec = PlaylistSpec {
        filter_kind: Some(FilterKind::Track),
        filter: Some(empty_filter()),
        ..manual_spec("Roadtrip", Some(music))
    };

    refused(playlist::create(world.pool(), &world.seams(), &user, &spec).await);
    world.close().await;
}

#[tokio::test]
async fn create_smart_playlist_validates_its_filter() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;

    let result = playlist::create(
        world.pool(),
        &world.seams(),
        &user,
        &smart_spec("Never played", music, Some(FilterKind::Track), Some(empty_filter())),
    )
    .await
    .unwrap();

    assert_eq!(result.playlist.r#type, "SMART");
    assert_eq!(result.playlist.filter_kind.as_deref(), Some("TRACK"));
    assert_eq!(world.filters.validated(), vec![(FilterKind::Track, empty_filter())]);
    world.close().await;
}

#[tokio::test]
async fn create_smart_playlist_rejects_a_kind_not_matching_the_library_type() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;

    let message = refused(
        playlist::create(
            world.pool(),
            &world.seams(),
            &user,
            &smart_spec("Movies in music", music, Some(FilterKind::Movie), Some(empty_filter())),
        )
        .await,
    );
    assert_eq!(message, "A smart playlist over a MUSIC library filters on TRACK items");
    world.close().await;
}

#[tokio::test]
async fn create_smart_playlist_rejects_a_book_library() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let books = world.library("BOOK").await;

    let message = refused(
        playlist::create(
            world.pool(),
            &world.seams(),
            &user,
            &smart_spec("Smart books", books, Some(FilterKind::Track), Some(empty_filter())),
        )
        .await,
    );
    assert_eq!(message, "Smart playlists are not supported for BOOK libraries");
    world.close().await;
}

#[tokio::test]
async fn owned_playlist_denies_someone_elses_as_not_found() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let someone_else = world.user().await;
    let music = world.library("MUSIC").await;
    let other = playlist_row(
        &world,
        &someone_else,
        music,
        Row { name: "Not mine", playlist_type: "MANUAL", ..Row::default() },
    )
    .await;
    let track = track_in(&world, music).await;

    assert!(playlist::owned_playlist(world.pool(), &user, other.id).await.unwrap().is_none());
    assert_eq!(refused(playlist::delete(world.pool(), &user, other.id).await), "Playlist not found");
    assert_eq!(refused(playlist::add_item(world.pool(), &user, other.id, track, None).await), "Playlist not found");
    assert!(stored(&world, other.id).await.is_some());
    world.close().await;
}

#[tokio::test]
async fn update_rejects_changing_the_library_or_type() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;

    let other_library = manual_spec("Mine", Some(Uuid::new_v4()));
    refused(playlist::update(world.pool(), &world.seams(), &user, mine.id, &other_library).await);

    let other_type = smart_spec("Mine", music, Some(FilterKind::Track), Some(empty_filter()));
    refused(playlist::update(world.pool(), &world.seams(), &user, mine.id, &other_type).await);
    assert_eq!(stored(&world, mine.id).await, Some(mine));
    world.close().await;
}

#[tokio::test]
async fn update_renames_a_manual_playlist() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;

    let result =
        playlist::update(world.pool(), &world.seams(), &user, mine.id, &manual_spec("Renamed", None)).await.unwrap();

    assert_eq!(result.playlist.name, "Renamed");
    assert_eq!(stored(&world, mine.id).await.unwrap().name, "Renamed");
    world.close().await;
}

#[tokio::test]
async fn add_item_appends_a_track_of_the_same_library() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;
    let track = track_in(&world, music).await;

    let result = playlist::add_item(world.pool(), &user, mine.id, track, None).await.unwrap();

    assert_eq!(result.items.len(), 1);
    let item = &result.items[0];
    assert_eq!(item.r#type, "TRACK");
    assert_eq!(item.track_entity_id, Some(track));
    assert_eq!(item.position, decimal("1000"));
    assert_eq!(stored_items(&world, mine.id).await, result.items);
    world.close().await;
}

#[tokio::test]
async fn add_item_rejects_an_item_from_another_library() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let other_library = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;
    let track = track_in(&world, other_library).await;

    let message = refused(playlist::add_item(world.pool(), &user, mine.id, track, None).await);
    assert_eq!(message, "Media item not found");
    world.close().await;
}

#[tokio::test]
async fn add_item_rejects_a_missing_media_item() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;

    let message = refused(playlist::add_item(world.pool(), &user, mine.id, Uuid::new_v4(), None).await);
    assert_eq!(message, "Media item not found");
    world.close().await;
}

#[tokio::test]
async fn add_item_rejects_a_smart_playlist() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let smart = smart(&world, &user, music, None, None).await;

    let message = refused(playlist::add_item(world.pool(), &user, smart.id, Uuid::new_v4(), None).await);
    assert_eq!(message, "A smart playlist's items come from its filter");
    world.close().await;
}

#[tokio::test]
async fn add_item_uses_the_library_types_item_kind() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let movies = world.library("MOVIE").await;
    let mine = manual(&world, &user, movies).await;
    let movie = world.movie(movies).await;

    let result = playlist::add_item(world.pool(), &user, mine.id, movie, None).await.unwrap();

    assert_eq!(result.items[0].r#type, "MOVIE");
    assert_eq!(result.items[0].movie_entity_id, Some(movie));
    world.close().await;
}

#[tokio::test]
async fn add_item_inserts_after_an_existing_entry() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;
    let first = track_item(&world, &mine, "1000").await;
    track_item(&world, &mine, "2000").await;
    let track = track_in(&world, music).await;

    let result = playlist::add_item(world.pool(), &user, mine.id, track, Some(first)).await.unwrap();

    assert_eq!(result.items.len(), 3);
    assert_eq!(result.items[1].track_entity_id, Some(track));
    assert_eq!(result.items[1].position, decimal("1500.0000000000"));
    assert_eq!(stored_items(&world, mine.id).await, result.items);
    world.close().await;
}

#[tokio::test]
async fn move_item_reorders_entries() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;
    let first = track_item(&world, &mine, "1000").await;
    let second = track_item(&world, &mine, "2000").await;

    let result = playlist::move_item(world.pool(), &user, mine.id, second, None).await.unwrap();

    assert_eq!(ids(&result), vec![second, first]);
    assert_eq!(stored_items(&world, mine.id).await, result.items);
    world.close().await;
}

#[tokio::test]
async fn move_item_rejects_moving_after_itself() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;
    let first = track_item(&world, &mine, "1000").await;

    let message = refused(playlist::move_item(world.pool(), &user, mine.id, first, Some(first)).await);
    assert_eq!(message, "Cannot move an item after itself");
    world.close().await;
}

#[tokio::test]
async fn remove_item_deletes_the_entry() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;
    let first = track_item(&world, &mine, "1000").await;

    let result = playlist::remove_item(world.pool(), &user, mine.id, first).await.unwrap();

    assert!(result.items.is_empty());
    assert!(stored_items(&world, mine.id).await.is_empty());
    world.close().await;
}

#[tokio::test]
async fn remove_item_rejects_an_unknown_entry() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;

    let message = refused(playlist::remove_item(world.pool(), &user, mine.id, Uuid::new_v4()).await);
    assert_eq!(message, "Item not in playlist");
    world.close().await;
}

// --- cover mosaic ---

/// A manual music playlist whose entries are one track off each of the given albums, in that
/// order.
async fn music_playlist_with_tracks(world: &World, user: &Caller, music: Uuid, albums: &[Uuid]) -> Playlist {
    let mine = manual(world, user, music).await;
    let person = world.person().await;
    for (index, album) in albums.iter().enumerate() {
        let number = index as i32 + 1;
        let track = world.track(*album, person, 1, number).await;
        item_row(world, mine.id, "TRACK", track, &(1000 * number).to_string()).await;
    }
    mine
}

async fn albums(world: &World, music: Uuid, count: usize) -> Vec<Uuid> {
    let person = world.person().await;
    let mut albums = Vec::new();
    for _ in 0..count {
        albums.push(world.album(music, person).await);
    }
    albums
}

#[tokio::test]
async fn cover_images_take_the_first_four_distinct_covers() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let albums = albums(&world, music, 6).await;
    let mine = music_playlist_with_tracks(&world, &user, music, &albums).await;
    let mut covers = Vec::new();
    for album in &albums {
        covers.push(world.image("album_entity_id", *album, "COVER").await);
    }

    let result = playlist::cover_images(world.pool(), &world.seams(), &user, &mine).await.unwrap();

    assert_eq!(image_ids(&result), covers[..4], "four covers, in playlist order");
    world.close().await;
}

#[tokio::test]
async fn cover_images_return_only_what_is_distinct_when_albums_repeat() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    // Six tracks off two albums: the client repeats the two covers over the mosaic.
    let two = albums(&world, music, 2).await;
    let (a, b) = (two[0], two[1]);
    let mine = music_playlist_with_tracks(&world, &user, music, &[a, a, b, a, b, b]).await;
    let cover_a = world.image("album_entity_id", a, "COVER").await;
    let cover_b = world.image("album_entity_id", b, "COVER").await;

    let result = playlist::cover_images(world.pool(), &world.seams(), &user, &mine).await.unwrap();

    assert_eq!(image_ids(&result), vec![cover_a, cover_b]);
    world.close().await;
}

#[tokio::test]
async fn cover_images_prefer_a_cover_and_skip_items_without_artwork() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let two = albums(&world, music, 2).await;
    let mine = music_playlist_with_tracks(&world, &user, music, &two).await;
    // The background is found first; album B has no artwork at all, so it adds nothing.
    world.image_with_id(id(1), "album_entity_id", two[0], "BACKGROUND").await;
    let cover = world.image_with_id(id(2), "album_entity_id", two[0], "COVER").await;

    let result = playlist::cover_images(world.pool(), &world.seams(), &user, &mine).await.unwrap();

    assert_eq!(image_ids(&result), vec![cover]);
    world.close().await;
}

#[tokio::test]
async fn cover_images_of_a_smart_playlist_resolve_through_its_filter() {
    let Some(world) = World::create().await else { return };
    let user = world.admin().await;
    let music = world.library("MUSIC").await;
    let smart =
        smart(&world, &user, music, Some("TRACK"), Some(filter::write_filter(&empty_filter()).unwrap())).await;
    let (_person, album, tracks) = world.album_with_tracks(music, 1).await;
    world.filters.chunk_at(0, vec![tracks[0]]);
    let cover = world.image("album_entity_id", album, "COVER").await;

    let result = playlist::cover_images(world.pool(), &world.seams(), &user, &smart).await.unwrap();

    assert_eq!(image_ids(&result), vec![cover]);
    let calls = world.filters.chunk_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].kind, FilterKind::Track);
    assert_eq!(calls[0].scope.library_id, Some(music));
    world.close().await;
}

#[tokio::test]
async fn cover_images_of_an_empty_playlist_are_empty() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let empty =
        playlist_row(&world, &user, music, Row { name: "Empty", playlist_type: "MANUAL", ..Row::default() }).await;

    assert!(playlist::cover_images(world.pool(), &world.seams(), &user, &empty).await.unwrap().is_empty());
    world.close().await;
}

// --- listing ---

#[tokio::test]
async fn playlists_can_be_narrowed_to_one_library() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let movies = world.library("MOVIE").await;
    let in_music =
        playlist_row(&world, &user, music, Row { name: "A", playlist_type: "MANUAL", ..Row::default() }).await;
    let in_movies =
        playlist_row(&world, &user, movies, Row { name: "B", playlist_type: "MANUAL", ..Row::default() }).await;

    assert_eq!(playlist::playlists(world.pool(), &user, None).await.unwrap(), vec![in_music, in_movies.clone()]);
    assert_eq!(playlist::playlists(world.pool(), &user, Some(movies)).await.unwrap(), vec![in_movies]);
    assert!(playlist::playlists(world.pool(), &user, Some(Uuid::new_v4())).await.unwrap().is_empty());
    world.close().await;
}

#[tokio::test]
async fn playlists_in_libraries_asks_for_the_callers_own_playlists_only() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let someone_else = world.user().await;
    let music = world.library("MUSIC").await;
    let movies = world.library("MOVIE").await;
    let mine = manual(&world, &user, music).await;
    manual(&world, &user, movies).await;
    manual(&world, &someone_else, music).await;

    assert_eq!(playlist::playlists_in_libraries(world.pool(), &user, &[music]).await.unwrap(), vec![mine]);
    world.close().await;
}

#[tokio::test]
async fn owned_playlist_returns_the_callers_own() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;

    assert_eq!(playlist::owned_playlist(world.pool(), &user, mine.id).await.unwrap(), Some(mine));
    world.close().await;
}

// --- create / update / delete: the remaining branches ---

#[tokio::test]
async fn create_rejects_a_missing_type() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let spec = PlaylistSpec { playlist_type: None, ..manual_spec("Roadtrip", Some(music)) };

    assert_eq!(
        refused(playlist::create(world.pool(), &world.seams(), &user, &spec).await),
        "A playlist needs a type"
    );
    assert_eq!(playlist_count(&world).await, 0);
    world.close().await;
}

#[tokio::test]
async fn create_rejects_sorting_on_a_manual_playlist() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let sorting = PlaylistSpec { sorting: Some(SortingEnum::Name), ..manual_spec("Roadtrip", Some(music)) };
    let order =
        PlaylistSpec { sorting_order: Some(SortingOrder::Descending), ..manual_spec("Roadtrip", Some(music)) };

    refused(playlist::create(world.pool(), &world.seams(), &user, &sorting).await);
    refused(playlist::create(world.pool(), &world.seams(), &user, &order).await);
    assert_eq!(playlist_count(&world).await, 0);
    world.close().await;
}

#[tokio::test]
async fn create_smart_playlist_needs_both_a_filter_and_its_kind() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let no_filter = smart_spec("Smart", music, Some(FilterKind::Track), None);
    let no_kind = smart_spec("Smart", music, None, Some(empty_filter()));

    refused(playlist::create(world.pool(), &world.seams(), &user, &no_filter).await);
    refused(playlist::create(world.pool(), &world.seams(), &user, &no_kind).await);
    assert_eq!(playlist_count(&world).await, 0);
    assert!(world.filters.validated().is_empty());
    world.close().await;
}

#[tokio::test]
async fn create_smart_playlist_stores_the_filter_json_and_sorting_and_uses_the_librarys_own_kind() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let spec = PlaylistSpec {
        sorting: Some(SortingEnum::DateCreated),
        sorting_order: Some(SortingOrder::Descending),
        ..smart_spec(" Unwatched ", shows, Some(FilterKind::Episode), Some(empty_filter()))
    };

    let result = playlist::create(world.pool(), &world.seams(), &user, &spec).await.unwrap().playlist;

    assert_eq!(result.name, "Unwatched");
    assert_eq!(result.filter_kind.as_deref(), Some("EPISODE"));
    assert_eq!(filter::read_filter(result.filter.as_deref().unwrap()).unwrap(), empty_filter());
    assert_eq!(result.sorting.as_deref(), Some("DATE_CREATED"));
    assert_eq!(result.sorting_order.as_deref(), Some("DESCENDING"));
    assert_eq!(stored(&world, result.id).await, Some(result));
    world.close().await;
}

#[tokio::test]
async fn a_movie_librarys_smart_playlist_filters_on_movies() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let movies = world.library("MOVIE").await;
    let episodes = smart_spec("Smart", movies, Some(FilterKind::Episode), Some(empty_filter()));

    refused(playlist::create(world.pool(), &world.seams(), &user, &episodes).await);
    let created = playlist::create(
        world.pool(),
        &world.seams(),
        &user,
        &smart_spec("Smart", movies, Some(FilterKind::Movie), Some(empty_filter())),
    )
    .await
    .unwrap();
    assert_eq!(created.playlist.filter_kind.as_deref(), Some("MOVIE"));
    world.close().await;
}

#[tokio::test]
async fn update_replaces_a_smart_playlists_filter() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let smart =
        smart(&world, &user, music, Some("TRACK"), Some(filter::write_filter(&empty_filter()).unwrap())).await;
    let limited =
        MediaFilter { match_: Some("ANY".into()), conditions: Some(Vec::new()), groups: Some(Vec::new()), limit: Some(10) };
    let spec = PlaylistSpec {
        sorting: Some(SortingEnum::Name),
        sorting_order: Some(SortingOrder::Ascending),
        ..smart_spec("Top ten", music, Some(FilterKind::Track), Some(limited.clone()))
    };

    let result = playlist::update(world.pool(), &world.seams(), &user, smart.id, &spec).await.unwrap().playlist;

    assert_eq!(result.id, smart.id);
    assert_eq!(result.name, "Top ten");
    assert_eq!(filter::read_filter(result.filter.as_deref().unwrap()).unwrap(), limited);
    assert_eq!(result.sorting.as_deref(), Some("NAME"));
    assert_eq!(world.filters.validated(), vec![(FilterKind::Track, limited)]);
    assert_eq!(stored(&world, smart.id).await, Some(result));
    world.close().await;
}

#[tokio::test]
async fn update_of_an_unknown_playlist_throws() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;

    let result =
        playlist::update(world.pool(), &world.seams(), &user, Uuid::new_v4(), &manual_spec("Renamed", None)).await;
    assert_eq!(refused(result), "Playlist not found");
    assert_eq!(playlist_count(&world).await, 0);
    world.close().await;
}

#[tokio::test]
async fn delete_removes_the_callers_own_playlist() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;

    assert!(playlist::delete(world.pool(), &user, mine.id).await.unwrap());
    assert!(stored(&world, mine.id).await.is_none());
    world.close().await;
}

// --- item_type_for ---

#[test]
fn every_playable_library_type_has_its_item_type() {
    assert_eq!(playlist::item_type_for(LibraryType::Music).unwrap(), MediaType::Track);
    assert_eq!(playlist::item_type_for(LibraryType::Movie).unwrap(), MediaType::Movie);
    assert_eq!(playlist::item_type_for(LibraryType::Show).unwrap(), MediaType::Episode);
    assert_eq!(playlist::item_type_for(LibraryType::Podcast).unwrap(), MediaType::PodcastEpisode);
    assert_eq!(playlist::item_type_for(LibraryType::Book).unwrap(), MediaType::Book);
}

#[test]
fn comic_game_and_photo_libraries_have_no_playlists() {
    refused(playlist::item_type_for(LibraryType::Comic));
    refused(playlist::item_type_for(LibraryType::Game));
    refused(playlist::item_type_for(LibraryType::Photo));
}

// --- add_item / move_item: the remaining item kinds and the exhausted gap ---

#[tokio::test]
async fn add_item_stores_an_episode_of_a_show_library() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let mine = manual(&world, &user, shows).await;
    let episode = world.show_with_episodes(shows, 1).await.1[0];

    let result = playlist::add_item(world.pool(), &user, mine.id, episode, None).await.unwrap();

    let item = &result.items[0];
    assert_eq!(item.r#type, "EPISODE");
    assert_eq!(item.episode_entity_id, Some(episode));
    assert_eq!(item.playlist_entity_id, mine.id);
    world.close().await;
}

#[tokio::test]
async fn add_item_stores_a_whole_book_of_a_book_library() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let books = world.library("BOOK").await;
    let mine = manual(&world, &user, books).await;
    let book = world.book(books).await;

    let result = playlist::add_item(world.pool(), &user, mine.id, book, None).await.unwrap();

    assert_eq!(result.items[0].r#type, "BOOK");
    assert_eq!(result.items[0].book_entity_id, Some(book));
    world.close().await;
}

#[tokio::test]
async fn add_item_stores_a_podcast_episode_of_a_podcast_library() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let podcasts = world.library("PODCAST").await;
    let mine = manual(&world, &user, podcasts).await;
    let podcast = world.podcast(podcasts).await;
    let episode = world.podcast_episode(podcast, 1).await;

    let result = playlist::add_item(world.pool(), &user, mine.id, episode, None).await.unwrap();

    assert_eq!(result.items[0].r#type, "PODCAST_EPISODE");
    assert_eq!(result.items[0].podcast_episode_entity_id, Some(episode));
    world.close().await;
}

#[tokio::test]
async fn add_item_to_a_game_librarys_playlist_is_rejected_before_any_lookup() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let games = world.library("GAME").await;
    let mine = manual(&world, &user, games).await;

    let message = refused(playlist::add_item(world.pool(), &user, mine.id, Uuid::new_v4(), None).await);
    assert_eq!(message, "Game libraries cannot have playlists");
    assert!(stored_items(&world, mine.id).await.is_empty());
    world.close().await;
}

#[tokio::test]
async fn add_item_appends_after_the_highest_position() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;
    track_item(&world, &mine, "1000").await;
    track_item(&world, &mine, "2500").await;
    let track = track_in(&world, music).await;

    let result = playlist::add_item(world.pool(), &user, mine.id, track, None).await.unwrap();

    let last = result.items.last().unwrap();
    assert_eq!(last.track_entity_id, Some(track));
    assert_eq!(last.position, decimal("3500"));
    world.close().await;
}

#[tokio::test]
async fn add_item_rebalances_when_the_gap_between_the_neighbours_is_exhausted() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;
    let first = track_item(&world, &mine, "1000").await;
    let second = track_item(&world, &mine, "1000.0000000001").await;
    let track = track_in(&world, music).await;

    let result = playlist::add_item(world.pool(), &user, mine.id, track, Some(first)).await.unwrap();

    assert_eq!(vec![result.items[0].id, result.items[2].id], vec![first, second]);
    assert_eq!(result.items[1].track_entity_id, Some(track));
    assert_eq!(result.items[0].position, decimal("1000"));
    assert_eq!(result.items[1].position, decimal("1500"));
    assert_eq!(result.items[2].position, decimal("2000"));
    assert_eq!(stored_items(&world, mine.id).await, result.items);
    world.close().await;
}

#[tokio::test]
async fn add_item_after_an_entry_that_is_not_in_the_playlist_is_rejected() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;
    track_item(&world, &mine, "1000").await;
    let track = track_in(&world, music).await;

    refused(playlist::add_item(world.pool(), &user, mine.id, track, Some(Uuid::new_v4())).await);
    assert_eq!(stored_items(&world, mine.id).await.len(), 1);
    world.close().await;
}

#[tokio::test]
async fn move_item_places_an_entry_between_two_others() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;
    let first = track_item(&world, &mine, "1000").await;
    let second = track_item(&world, &mine, "2000").await;
    let third = track_item(&world, &mine, "3000").await;

    let result = playlist::move_item(world.pool(), &user, mine.id, third, Some(first)).await.unwrap();

    assert_eq!(ids(&result), vec![first, third, second]);
    assert_eq!(result.items[1].position, decimal("1500"));
    assert_eq!(stored_items(&world, mine.id).await, result.items);
    world.close().await;
}

#[tokio::test]
async fn move_item_to_the_front_rebalances_when_there_is_no_room_left_before_the_first_entry() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;
    let first = track_item(&world, &mine, "0.0000000001").await;
    let second = track_item(&world, &mine, "2000").await;

    let result = playlist::move_item(world.pool(), &user, mine.id, second, None).await.unwrap();

    assert_eq!(ids(&result), vec![second, first]);
    assert_eq!(result.items[0].position, decimal("500"));
    assert_eq!(result.items[1].position, decimal("1000"));
    assert_eq!(stored_items(&world, mine.id).await, result.items);
    world.close().await;
}

#[tokio::test]
async fn move_item_rejects_an_entry_that_is_not_in_the_playlist() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;
    track_item(&world, &mine, "1000").await;

    let message = refused(playlist::move_item(world.pool(), &user, mine.id, Uuid::new_v4(), None).await);
    assert_eq!(message, "Item not in playlist");
    assert_eq!(stored_items(&world, mine.id).await[0].position, decimal("1000"));
    world.close().await;
}

#[tokio::test]
async fn a_smart_playlists_items_cannot_be_moved_or_removed() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let smart = smart(&world, &user, music, None, None).await;
    let item = Uuid::new_v4();

    refused(playlist::move_item(world.pool(), &user, smart.id, item, None).await);
    refused(playlist::remove_item(world.pool(), &user, smart.id, item).await);
    world.close().await;
}

#[tokio::test]
async fn remove_item_keeps_the_other_entries() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let mine = manual(&world, &user, music).await;
    let first = track_item(&world, &mine, "1000").await;
    let second = track_item(&world, &mine, "2000").await;

    let result = playlist::remove_item(world.pool(), &user, mine.id, first).await.unwrap();

    assert_eq!(ids(&result), vec![second]);
    assert_eq!(stored_items(&world, mine.id).await, result.items);
    world.close().await;
}

// --- cover mosaic: the other library types ---

#[tokio::test]
async fn cover_images_of_a_movie_playlist_are_the_movies_own_covers_in_playlist_order() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let movies = world.library("MOVIE").await;
    let mine = manual(&world, &user, movies).await;
    let movie_a = world.movie(movies).await;
    let movie_b = world.movie(movies).await;
    item_row(&world, mine.id, "MOVIE", movie_a, "1000").await;
    item_row(&world, mine.id, "MOVIE", movie_b, "2000").await;
    item_row(&world, mine.id, "MOVIE", movie_a, "3000").await;
    // The order the images are found in is not the order of the playlist.
    let cover_b = world.image_with_id(id(1), "movie_entity_id", movie_b, "COVER").await;
    let cover_a = world.image_with_id(id(2), "movie_entity_id", movie_a, "COVER").await;

    let result = playlist::cover_images(world.pool(), &world.seams(), &user, &mine).await.unwrap();

    assert_eq!(image_ids(&result), vec![cover_a, cover_b]);
    world.close().await;
}

#[tokio::test]
async fn cover_images_of_a_book_playlist_are_the_books_covers() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let books = world.library("BOOK").await;
    let mine = manual(&world, &user, books).await;
    let book = world.book(books).await;
    item_row(&world, mine.id, "BOOK", book, "1000").await;
    let cover = world.image("book_entity_id", book, "COVER").await;

    let result = playlist::cover_images(world.pool(), &world.seams(), &user, &mine).await.unwrap();

    assert_eq!(image_ids(&result), vec![cover]);
    world.close().await;
}

#[tokio::test]
async fn cover_images_of_a_podcast_playlist_are_the_podcasts_covers_once_per_podcast() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let podcasts = world.library("PODCAST").await;
    let mine = manual(&world, &user, podcasts).await;
    let podcast = world.podcast(podcasts).await;
    let episode_a = world.podcast_episode(podcast, 2).await;
    let episode_b = world.podcast_episode(podcast, 1).await;
    item_row(&world, mine.id, "PODCAST_EPISODE", episode_a, "1000").await;
    // An episode that has no row any more is left out.
    dangling_item(&world, mine.id, "PODCAST_EPISODE", Uuid::new_v4(), "2000").await;
    item_row(&world, mine.id, "PODCAST_EPISODE", episode_b, "3000").await;
    let cover = world.image("podcast_entity_id", podcast, "COVER").await;

    let result = playlist::cover_images(world.pool(), &world.seams(), &user, &mine).await.unwrap();

    assert_eq!(image_ids(&result), vec![cover]);
    world.close().await;
}

#[tokio::test]
async fn cover_images_of_a_show_playlist_fall_back_to_the_shows_cover_for_an_episode_without_artwork() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let mine = manual(&world, &user, shows).await;
    let (show, episodes) = world.show_with_episodes(shows, 2).await;
    let (without_still, with_still) = (episodes[0], episodes[1]);
    // The orphan's show has no artwork either: it adds nothing.
    let orphan = world.show_with_episodes(shows, 1).await.1[0];
    item_row(&world, mine.id, "EPISODE", without_still, "1000").await;
    item_row(&world, mine.id, "EPISODE", with_still, "2000").await;
    item_row(&world, mine.id, "EPISODE", orphan, "3000").await;
    let still = world.image("episode_entity_id", with_still, "BACKGROUND").await;
    world.image_with_id(id(1), "show_entity_id", show, "BACKGROUND").await;
    let show_cover = world.image_with_id(id(2), "show_entity_id", show, "COVER").await;

    let result = playlist::cover_images(world.pool(), &world.seams(), &user, &mine).await.unwrap();

    assert_eq!(image_ids(&result), vec![show_cover, still]);
    world.close().await;
}

#[tokio::test]
async fn cover_images_of_a_show_playlist_skip_the_show_lookup_when_every_episode_has_artwork() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let shows = world.library("SHOW").await;
    let mine = manual(&world, &user, shows).await;
    let (show, episodes) = world.show_with_episodes(shows, 1).await;
    item_row(&world, mine.id, "EPISODE", episodes[0], "1000").await;
    let still = world.image("episode_entity_id", episodes[0], "COVER").await;
    // The show has a cover too; the episode's own wins.
    world.image("show_entity_id", show, "COVER").await;

    let result = playlist::cover_images(world.pool(), &world.seams(), &user, &mine).await.unwrap();

    assert_eq!(image_ids(&result), vec![still]);
    world.close().await;
}

#[tokio::test]
async fn cover_images_keep_the_first_image_when_an_owner_has_no_cover_type() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let movies = world.library("MOVIE").await;
    let mine = manual(&world, &user, movies).await;
    let movie = world.movie(movies).await;
    item_row(&world, mine.id, "MOVIE", movie, "1000").await;
    let background = world.image_with_id(id(1), "movie_entity_id", movie, "BACKGROUND").await;
    world.image_with_id(id(2), "movie_entity_id", movie, "BACKGROUND").await;

    let result = playlist::cover_images(world.pool(), &world.seams(), &user, &mine).await.unwrap();

    assert_eq!(image_ids(&result), vec![background]);
    world.close().await;
}

#[tokio::test]
async fn cover_images_of_a_game_library_playlist_are_empty() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let games = world.library("GAME").await;
    let mine = manual(&world, &user, games).await;
    dangling_item(&world, mine.id, "MOVIE", Uuid::new_v4(), "1000").await;

    assert!(playlist::cover_images(world.pool(), &world.seams(), &user, &mine).await.unwrap().is_empty());
    world.close().await;
}

#[tokio::test]
async fn cover_images_of_a_smart_playlist_without_a_filter_are_empty() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let no_filter = smart(&world, &user, music, Some("TRACK"), None).await;
    let no_kind =
        smart(&world, &user, music, None, Some(filter::write_filter(&empty_filter()).unwrap())).await;

    assert!(playlist::cover_images(world.pool(), &world.seams(), &user, &no_filter).await.unwrap().is_empty());
    assert!(playlist::cover_images(world.pool(), &world.seams(), &user, &no_kind).await.unwrap().is_empty());
    assert!(world.filters.chunk_calls().is_empty());
    world.close().await;
}

#[tokio::test]
async fn cover_images_of_a_smart_playlist_are_scoped_to_the_caller_and_use_the_playlists_sorting() {
    let Some(world) = World::create().await else { return };
    let caller = world.user().await;
    let music = world.library("MUSIC").await;
    // Not for this caller: it must stay out of the libraries the filter may look in.
    world.private_library("MUSIC").await;
    let smart = playlist_row(
        &world,
        &caller,
        music,
        Row {
            name: "Mine",
            playlist_type: "SMART",
            filter_kind: Some("TRACK"),
            filter: Some(filter::write_filter(&empty_filter()).unwrap()),
            sorting: Some("DATE_CREATED"),
            sorting_order: Some("DESCENDING"),
        },
    )
    .await;

    assert!(playlist::cover_images(world.pool(), &world.seams(), &caller, &smart).await.unwrap().is_empty());

    let calls = world.filters.chunk_calls();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.kind, FilterKind::Track);
    assert_eq!(call.filter, empty_filter());
    assert_eq!(call.sorting, SortingEnum::DateCreated);
    assert_eq!(call.sorting_order, SortingOrder::Descending);
    assert_eq!(
        call.scope,
        FilterScope {
            allowed_library_ids: Some(HashSet::from([music])),
            library_id: Some(music),
            external_id: caller.external_id.clone(),
        }
    );
    assert_eq!(call.page, ChunkPage { shuffle_seed: None, exclude_id: None, as_of: None, limit: 40, offset: 0 });
    world.close().await;
}

#[tokio::test]
async fn cover_images_of_a_smart_playlist_without_sorting_default_to_name_ascending() {
    let Some(world) = World::create().await else { return };
    let user = world.admin().await;
    let music = world.library("MUSIC").await;
    let smart =
        smart(&world, &user, music, Some("TRACK"), Some(filter::write_filter(&empty_filter()).unwrap())).await;

    assert!(playlist::cover_images(world.pool(), &world.seams(), &user, &smart).await.unwrap().is_empty());

    let calls = world.filters.chunk_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].sorting, SortingEnum::Name);
    assert_eq!(calls[0].sorting_order, SortingOrder::Ascending);
    // Someone who may see everything has no list of libraries; the playlist's own library
    // still narrows the query.
    assert_eq!(calls[0].scope.allowed_library_ids, None);
    assert_eq!(calls[0].scope.library_id, Some(music));
    world.close().await;
}

// --- the stored rows and the queries over them ---

/// A manual music playlist with `count` tracks, positions in the order they were added.
async fn manual_music_playlist(world: &World, count: i32) -> (Playlist, Vec<Uuid>) {
    let user = world.user().await;
    let music = world.library("MUSIC").await;
    let (_person, _album, tracks) = world.album_with_tracks(music, count).await;
    let mine = manual(world, &user, music).await;
    for (index, track) in tracks.iter().enumerate() {
        item_row(world, mine.id, "TRACK", *track, &(1000 * (index + 1)).to_string()).await;
    }
    (mine, tracks)
}

#[tokio::test]
async fn ordered_query_follows_positions_and_pages() {
    let Some(world) = World::create().await else { return };
    let (mine, tracks) = manual_music_playlist(&world, 5).await;

    assert_eq!(playlist::media_ids_ordered(world.pool(), mine.id, 10, 0).await.unwrap(), tracks);
    assert_eq!(playlist::media_ids_ordered(world.pool(), mine.id, 2, 2).await.unwrap(), tracks[2..4]);
    assert_eq!(playlist::item_count(world.pool(), mine.id).await.unwrap(), 5);
    world.close().await;
}

#[tokio::test]
async fn shuffled_query_is_deterministic_per_seed_and_excludes_the_start_item() {
    let Some(world) = World::create().await else { return };
    let (mine, tracks) = manual_music_playlist(&world, 10).await;
    let start = tracks[0];

    let first = playlist::media_ids_shuffled(world.pool(), mine.id, "seed-1", start, 20, 0).await.unwrap();
    let again = playlist::media_ids_shuffled(world.pool(), mine.id, "seed-1", start, 20, 0).await.unwrap();
    let other = playlist::media_ids_shuffled(world.pool(), mine.id, "seed-2", start, 20, 0).await.unwrap();

    assert_eq!(first, again, "the same seed yields the same permutation");
    assert_eq!(first.len(), 9, "the start item is excluded");
    assert_eq!(
        first.iter().copied().collect::<HashSet<_>>(),
        tracks[1..].iter().copied().collect::<HashSet<_>>()
    );
    assert_ne!(first, other, "another seed yields another permutation");
    world.close().await;
}

#[tokio::test]
async fn mixed_media_columns_resolve_through_coalesce() {
    let Some(world) = World::create().await else { return };
    let user = world.user().await;
    let books = world.library("BOOK").await;
    let book = world.book(books).await;
    let mine =
        playlist_row(&world, &user, books, Row { name: "Reading list", playlist_type: "MANUAL", ..Row::default() })
            .await;
    item_row(&world, mine.id, "BOOK", book, "1000").await;

    assert_eq!(playlist::media_ids_ordered(world.pool(), mine.id, 10, 0).await.unwrap(), vec![book]);
    world.close().await;
}

#[tokio::test]
async fn deleting_a_playlist_cascades_to_its_items() {
    let Some(world) = World::create().await else { return };
    let (mine, _tracks) = manual_music_playlist(&world, 3).await;
    let owner = Caller { user_id: mine.user_entity_id, external_id: String::new(), admin: false };

    assert!(playlist::delete(world.pool(), &owner, mine.id).await.unwrap());

    assert_eq!(playlist::item_count(world.pool(), mine.id).await.unwrap(), 0);
    assert!(stored(&world, mine.id).await.is_none());
    world.close().await;
}
