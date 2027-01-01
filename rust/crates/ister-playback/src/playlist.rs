//! A user's playlists. Strictly personal: every lookup goes through the owner, and someone
//! else's playlist behaves like a missing one. A playlist belongs to one library and only
//! holds that library's playable items: a manual one checks every entry against it, a smart
//! one has its filter narrowed to it.

use std::collections::{HashMap, HashSet};

use bigdecimal::BigDecimal;
use ister_db::rows::{Image, Playlist, PlaylistItem};
use ister_wire::enums::MediaType;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::enums::{self, FilterKind, LibraryType, PlaylistType, SortingEnum, SortingOrder};
use crate::filter::{self, MediaFilter};
use crate::play_queue::source;
use crate::seams::{ChunkPage, FilterScope, Seams};
use crate::{Caller, Result, gap, invalid, media, now};

const PLAYLIST_NOT_FOUND: &str = "Playlist not found";
/// How many entries are looked at for distinct covers.
const COVER_SCAN: i32 = 40;
/// The mosaic a client draws from them; it repeats what it gets when there are fewer.
const COVER_COUNT: usize = 4;

/// A playlist with its entries, in play order. A smart playlist has none: its filter yields them.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaylistWithItems {
    pub playlist: Playlist,
    pub items: Vec<PlaylistItem>,
}

/// Everything that defines a playlist, for making and for changing one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlaylistSpec {
    pub name: Option<String>,
    pub library_id: Option<Uuid>,
    pub playlist_type: Option<PlaylistType>,
    pub filter_kind: Option<FilterKind>,
    pub filter: Option<MediaFilter>,
    pub sorting: Option<SortingEnum>,
    pub sorting_order: Option<SortingOrder>,
}

/// The caller's playlists by name, of one library when one is given.
pub async fn playlists(pool: &PgPool, caller: &Caller, library_id: Option<Uuid>) -> Result<Vec<Playlist>> {
    Ok(sqlx::query_as(ister_db::sql(format!(
        "select {} from playlist_entity
         where user_entity_id = $1 and ($2::uuid is null or library_entity_id = $2)
         order by name asc",
        Playlist::COLUMNS
    )))
    .bind(caller.user_id)
    .bind(library_id)
    .fetch_all(pool)
    .await?)
}

/// The caller's playlists in the given libraries, by name.
pub async fn playlists_in_libraries(pool: &PgPool, caller: &Caller, library_ids: &[Uuid]) -> Result<Vec<Playlist>> {
    Ok(sqlx::query_as(ister_db::sql(format!(
        "select {} from playlist_entity
         where user_entity_id = $1 and library_entity_id = any($2)
         order by name asc",
        Playlist::COLUMNS
    )))
    .bind(caller.user_id)
    .bind(library_ids)
    .fetch_all(pool)
    .await?)
}

/// The caller's own playlist; `None` for an unknown id and for someone else's playlist.
pub async fn owned_playlist(pool: &PgPool, caller: &Caller, id: Uuid) -> Result<Option<Playlist>> {
    let mut conn = pool.acquire().await?;
    find_owned(&mut conn, caller, id).await
}

pub(crate) async fn find_owned(conn: &mut PgConnection, caller: &Caller, id: Uuid) -> Result<Option<Playlist>> {
    let playlist: Option<Playlist> =
        sqlx::query_as(ister_db::sql(format!("select {} from playlist_entity where id = $1", Playlist::COLUMNS)))
            .bind(id)
            .fetch_optional(conn)
            .await?;
    Ok(playlist.filter(|playlist| playlist.user_entity_id == caller.user_id))
}

/// The entries of a playlist, in play order.
pub async fn items(pool: &PgPool, playlist_id: Uuid) -> Result<Vec<PlaylistItem>> {
    let mut conn = pool.acquire().await?;
    load_items(&mut conn, playlist_id).await
}

/// How many entries a playlist has.
pub async fn item_count(pool: &PgPool, playlist_id: Uuid) -> Result<i64> {
    Ok(sqlx::query_scalar("select count(*) from playlist_item_entity where playlist_entity_id = $1")
        .bind(playlist_id)
        .fetch_one(pool)
        .await?)
}

/// A page of a manual playlist's entries in play order, as the id of whatever each entry holds.
pub async fn media_ids_ordered(pool: &PgPool, playlist_id: Uuid, limit: i32, offset: i32) -> Result<Vec<Uuid>> {
    let mut conn = pool.acquire().await?;
    source::playlist_ordered(&mut conn, playlist_id, i64::from(limit), i64::from(offset)).await
}

/// A page of a manual playlist's entries in the random order a seed stands for, without the
/// entries that hold `exclude_id`. The same seed always gives the same order.
pub async fn media_ids_shuffled(
    pool: &PgPool,
    playlist_id: Uuid,
    seed: &str,
    exclude_id: Uuid,
    limit: i32,
    offset: i32,
) -> Result<Vec<Uuid>> {
    let mut conn = pool.acquire().await?;
    source::playlist_shuffled(&mut conn, playlist_id, seed, exclude_id, i64::from(limit), i64::from(offset)).await
}

/// The id of whatever a playlist entry holds.
pub fn media_id(item: &PlaylistItem) -> Option<Uuid> {
    item.movie_entity_id
        .or(item.episode_entity_id)
        .or(item.track_entity_id)
        .or(item.book_entity_id)
        .or(item.podcast_episode_entity_id)
}

async fn load_items(conn: &mut PgConnection, playlist_id: Uuid) -> Result<Vec<PlaylistItem>> {
    Ok(sqlx::query_as(ister_db::sql(format!(
        "select {} from playlist_item_entity where playlist_entity_id = $1 order by position, id",
        PlaylistItem::COLUMNS
    )))
    .bind(playlist_id)
    .fetch_all(conn)
    .await?)
}

pub(crate) async fn library_type_of(conn: &mut PgConnection, playlist: &Playlist) -> Result<LibraryType> {
    let library_type: String = sqlx::query_scalar("select library_type from library_entity where id = $1")
        .bind(playlist.library_entity_id)
        .fetch_one(conn)
        .await?;
    enums::parse(&library_type)
}

/// The type of the library a playlist is in; `None` when the playlist is gone.
pub(crate) async fn library_type_of_playlist(conn: &mut PgConnection, playlist_id: Uuid) -> Result<Option<LibraryType>> {
    let library_type: Option<String> = sqlx::query_scalar(
        "select l.library_type from playlist_entity p join library_entity l on l.id = p.library_entity_id
         where p.id = $1",
    )
    .bind(playlist_id)
    .fetch_optional(conn)
    .await?;
    enums::parse_opt(library_type.as_deref())
}

/// Up to four different cover images from the first entries of the playlist, so that it can be
/// shown as a mosaic. A manual playlist reads its own order, a smart one runs its filter as of
/// now, for the caller. Only the first entries are looked at: a playlist that opens with forty
/// tracks of one album gets one cover, not a scan of the whole list.
pub async fn cover_images(pool: &PgPool, seams: &Seams<'_>, caller: &Caller, playlist: &Playlist) -> Result<Vec<Image>> {
    let mut conn = pool.acquire().await?;
    let media_ids = first_media_ids(&mut conn, seams, caller, playlist).await?;
    if media_ids.is_empty() {
        return Ok(Vec::new());
    }
    let library_type = library_type_of(&mut conn, playlist).await?;
    let owner_ids = cover_owner_ids(&mut conn, library_type, &media_ids).await?;
    let mut covers = covers_by_owner(&mut conn, library_type, &owner_ids).await?;
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for owner_id in owner_ids {
        // Different by image: a playlist of one album is one cover.
        if let Some(cover) = covers.remove(&owner_id).filter(|cover| seen.insert(cover.id)) {
            result.push(cover);
            if result.len() == COVER_COUNT {
                break;
            }
        }
    }
    Ok(result)
}

/// The first entries of the playlist, in play order.
async fn first_media_ids(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    caller: &Caller,
    playlist: &Playlist,
) -> Result<Vec<Uuid>> {
    if enums::parse::<PlaylistType>(&playlist.r#type)? == PlaylistType::Manual {
        return source::playlist_ordered(conn, playlist.id, i64::from(COVER_SCAN), 0).await;
    }
    let (Some(stored), Some(kind)) = (playlist.filter.as_deref(), playlist.filter_kind.as_deref()) else {
        return Ok(Vec::new());
    };
    let scope = FilterScope {
        allowed_library_ids: seams.access.allowed_library_ids_for_user(conn, caller.user_id).await?,
        library_id: Some(playlist.library_entity_id),
        external_id: caller.external_id.clone(),
    };
    // As of now, like browsing the playlist: there is no moment to hold on to here.
    let page = ChunkPage { shuffle_seed: None, exclude_id: None, as_of: None, limit: COVER_SCAN, offset: 0 };
    seams
        .filters
        .chunk_ids(
            conn,
            enums::parse(kind)?,
            &filter::read_filter(stored)?,
            enums::parse_opt(playlist.sorting.as_deref())?.unwrap_or(SortingEnum::Name),
            enums::parse_opt(playlist.sorting_order.as_deref())?.unwrap_or(SortingOrder::Ascending),
            &scope,
            &page,
        )
        .await
}

/// Whose artwork stands for each entry, in the order of the entries and each once: the album
/// of a track, the podcast of an episode, the item itself for movies, episodes and books.
/// Entries whose owner is gone are left out.
async fn cover_owner_ids(conn: &mut PgConnection, library_type: LibraryType, media_ids: &[Uuid]) -> Result<Vec<Uuid>> {
    let query = match library_type {
        LibraryType::Music => "select id, album_entity_id from track_entity where id = any($1)",
        LibraryType::Podcast => "select id, podcast_entity_id from podcast_episode_entity where id = any($1)",
        LibraryType::Movie | LibraryType::Show | LibraryType::Book => return Ok(distinct(media_ids.to_vec())),
        LibraryType::Comic | LibraryType::Game | LibraryType::Photo => return Ok(Vec::new()),
    };
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(query).bind(media_ids).fetch_all(conn).await?;
    let owner_by_media: HashMap<Uuid, Uuid> = rows.into_iter().collect();
    Ok(distinct(media_ids.iter().filter_map(|id| owner_by_media.get(id).copied()).collect()))
}

fn distinct(ids: Vec<Uuid>) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    ids.into_iter().filter(|id| seen.insert(*id)).collect()
}

/// The cover of each owner. An episode without artwork of its own gets the cover of its show,
/// the order of preference the clients use too.
async fn covers_by_owner(
    conn: &mut PgConnection,
    library_type: LibraryType,
    owner_ids: &[Uuid],
) -> Result<HashMap<Uuid, Image>> {
    let mut by_owner = HashMap::new();
    if owner_ids.is_empty() {
        return Ok(by_owner);
    }
    let column = match library_type {
        LibraryType::Music => "album_entity_id",
        LibraryType::Movie => "movie_entity_id",
        LibraryType::Show => "episode_entity_id",
        LibraryType::Book => "book_entity_id",
        LibraryType::Podcast => "podcast_entity_id",
        LibraryType::Comic | LibraryType::Game | LibraryType::Photo => return Ok(by_owner),
    };
    for image in images_by(conn, column, owner_ids).await? {
        let owner = match library_type {
            LibraryType::Music => image.album_entity_id,
            LibraryType::Movie => image.movie_entity_id,
            LibraryType::Show => image.episode_entity_id,
            LibraryType::Book => image.book_entity_id,
            _ => image.podcast_entity_id,
        };
        if let Some(owner) = owner {
            prefer_cover(&mut by_owner, owner, image);
        }
    }
    if library_type == LibraryType::Show {
        add_show_fallbacks(conn, owner_ids, &mut by_owner).await?;
    }
    Ok(by_owner)
}

async fn images_by(conn: &mut PgConnection, column: &'static str, owner_ids: &[Uuid]) -> Result<Vec<Image>> {
    Ok(sqlx::query_as(ister_db::sql(format!(
        "select {} from image_entity where {column} = any($1) order by id",
        Image::COLUMNS
    )))
    .bind(owner_ids)
    .fetch_all(conn)
    .await?)
}

async fn add_show_fallbacks(
    conn: &mut PgConnection,
    episode_ids: &[Uuid],
    by_owner: &mut HashMap<Uuid, Image>,
) -> Result<()> {
    let episodes: Vec<(Uuid, Uuid)> =
        sqlx::query_as("select id, show_entity_id from episode_entity where id = any($1)")
            .bind(episode_ids)
            .fetch_all(&mut *conn)
            .await?;
    let missing: Vec<(Uuid, Uuid)> = episodes.into_iter().filter(|(id, _)| !by_owner.contains_key(id)).collect();
    if missing.is_empty() {
        return Ok(());
    }
    let show_ids = distinct(missing.iter().map(|(_, show)| *show).collect());
    let mut by_show = HashMap::new();
    for image in images_by(conn, "show_entity_id", &show_ids).await? {
        if let Some(show) = image.show_entity_id {
            prefer_cover(&mut by_show, show, image);
        }
    }
    for (episode, show) in missing {
        if let Some(cover) = by_show.get(&show) {
            by_owner.insert(episode, cover.clone());
        }
    }
    Ok(())
}

/// A cover wins over any other type; between equals the first one found stays.
fn prefer_cover(by_owner: &mut HashMap<Uuid, Image>, owner: Uuid, candidate: Image) {
    match by_owner.get(&owner) {
        Some(current) if current.r#type == "COVER" || candidate.r#type != "COVER" => {}
        _ => {
            by_owner.insert(owner, candidate);
        }
    }
}

/// Makes a playlist for the caller.
pub async fn create(pool: &PgPool, seams: &Seams<'_>, caller: &Caller, spec: &PlaylistSpec) -> Result<PlaylistWithItems> {
    let playlist_type = spec.playlist_type.ok_or_else(|| invalid("A playlist needs a type"))?;
    let library_id = spec.library_id.ok_or_else(|| invalid("A playlist needs a library"))?;
    let mut tx = pool.begin().await?;
    let library = match media::library(&mut tx, library_id).await? {
        Some(library) if seams.access.can_access(&mut tx, caller, library.id).await? => library,
        _ => return Err(invalid("Library not found")),
    };
    let library_type: LibraryType = enums::parse(&library.library_type)?;
    if library_type == LibraryType::Comic {
        return Err(invalid("Comic libraries cannot have playlists; comics are read, not played"));
    }
    let stamp = now();
    let mut playlist = Playlist {
        id: Uuid::new_v4(),
        date_created: stamp,
        date_updated: stamp,
        user_entity_id: caller.user_id,
        library_entity_id: library.id,
        name: String::new(),
        r#type: enums::name(&playlist_type),
        filter_kind: None,
        filter: None,
        sorting: None,
        sorting_order: None,
    };
    apply(seams, &mut playlist, library_type, spec)?;
    sqlx::query(
        "insert into playlist_entity
           (id, date_created, date_updated, user_entity_id, library_entity_id, name, type, filter_kind, filter,
            sorting, sorting_order)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(playlist.id)
    .bind(playlist.date_created)
    .bind(playlist.date_updated)
    .bind(playlist.user_entity_id)
    .bind(playlist.library_entity_id)
    .bind(&playlist.name)
    .bind(&playlist.r#type)
    .bind(&playlist.filter_kind)
    .bind(&playlist.filter)
    .bind(&playlist.sorting)
    .bind(&playlist.sorting_order)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(PlaylistWithItems { playlist, items: Vec::new() })
}

/// Changes a playlist. Its library and type stay what they are: the entries belong to the
/// library and the filter to the type.
pub async fn update(
    pool: &PgPool,
    seams: &Seams<'_>,
    caller: &Caller,
    id: Uuid,
    spec: &PlaylistSpec,
) -> Result<PlaylistWithItems> {
    let mut tx = pool.begin().await?;
    let stored = find_owned(&mut tx, caller, id).await?.ok_or_else(|| invalid(PLAYLIST_NOT_FOUND))?;
    if spec.library_id.is_some_and(|library_id| library_id != stored.library_entity_id) {
        return Err(invalid("A playlist cannot move to another library"));
    }
    if spec.playlist_type.is_some_and(|wanted| enums::name(&wanted) != stored.r#type) {
        return Err(invalid("A playlist cannot change type"));
    }
    let library_type = library_type_of(&mut tx, &stored).await?;
    let mut playlist = stored.clone();
    apply(seams, &mut playlist, library_type, spec)?;
    if playlist != stored {
        playlist.date_updated = now();
        sqlx::query(
            "update playlist_entity set name = $2, filter_kind = $3, filter = $4, sorting = $5, sorting_order = $6,
               date_updated = $7
             where id = $1",
        )
        .bind(playlist.id)
        .bind(&playlist.name)
        .bind(&playlist.filter_kind)
        .bind(&playlist.filter)
        .bind(&playlist.sorting)
        .bind(&playlist.sorting_order)
        .bind(playlist.date_updated)
        .execute(&mut *tx)
        .await?;
    }
    let items = load_items(&mut tx, playlist.id).await?;
    tx.commit().await?;
    Ok(PlaylistWithItems { playlist, items })
}

/// Removes a playlist and its entries. Play queues made from it are left alone: they carry
/// their own items or their own copy of the filter.
pub async fn delete(pool: &PgPool, caller: &Caller, id: Uuid) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let playlist = find_owned(&mut tx, caller, id).await?.ok_or_else(|| invalid(PLAYLIST_NOT_FOUND))?;
    sqlx::query("delete from playlist_item_entity where playlist_entity_id = $1")
        .bind(playlist.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("delete from playlist_entity where id = $1").bind(playlist.id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}

fn apply(seams: &Seams<'_>, playlist: &mut Playlist, library_type: LibraryType, spec: &PlaylistSpec) -> Result<()> {
    let name = spec.name.as_deref().filter(|name| !name.trim().is_empty()).ok_or_else(|| invalid("A playlist needs a name"))?;
    let name = name.trim_matches(|c: char| c <= ' ').to_string();
    if enums::parse::<PlaylistType>(&playlist.r#type)? == PlaylistType::Manual {
        if spec.filter.is_some() || spec.filter_kind.is_some() || spec.sorting.is_some() || spec.sorting_order.is_some()
        {
            return Err(invalid("filter, filterKind and sorting only apply to smart playlists"));
        }
        playlist.name = name;
        return Ok(());
    }
    let (Some(kind), Some(filter)) = (spec.filter_kind, &spec.filter) else {
        return Err(invalid("A smart playlist needs a filter with filterKind"));
    };
    let expected = smart_kind_for(library_type)?;
    if kind != expected {
        return Err(invalid(format!(
            "A smart playlist over a {library_type} library filters on {expected} items"
        )));
    }
    seams.filters.validate(kind, filter)?;
    playlist.name = name;
    playlist.filter_kind = Some(enums::name(&kind));
    playlist.filter = Some(filter::write_filter(filter)?);
    playlist.sorting = spec.sorting.as_ref().map(enums::name);
    playlist.sorting_order = spec.sorting_order.as_ref().map(enums::name);
    Ok(())
}

/// The one filter kind of a library type that can be played. Smart playlists only exist for
/// what the filter engine can play (tracks, movies, episodes).
fn smart_kind_for(library_type: LibraryType) -> Result<FilterKind> {
    match library_type {
        LibraryType::Music => Ok(FilterKind::Track),
        LibraryType::Movie => Ok(FilterKind::Movie),
        LibraryType::Show => Ok(FilterKind::Episode),
        other => Err(invalid(format!("Smart playlists are not supported for {other} libraries"))),
    }
}

/// What a manual playlist of this library type holds.
pub fn item_type_for(library_type: LibraryType) -> Result<MediaType> {
    match library_type {
        LibraryType::Music => Ok(MediaType::Track),
        LibraryType::Movie => Ok(MediaType::Movie),
        LibraryType::Show => Ok(MediaType::Episode),
        LibraryType::Podcast => Ok(MediaType::PodcastEpisode),
        LibraryType::Book => Ok(MediaType::Book),
        LibraryType::Comic => Err(invalid("Comic libraries cannot have playlists")),
        LibraryType::Game => Err(invalid("Game libraries cannot have playlists")),
        LibraryType::Photo => Err(invalid("Photo libraries have albums, not playlists")),
    }
}

/// A manual playlist as it is worked on, with the positions the database holds.
struct Working {
    playlist: Playlist,
    items: Vec<PlaylistItem>,
    stored_positions: HashMap<Uuid, BigDecimal>,
}

async fn editable_manual_playlist(conn: &mut PgConnection, caller: &Caller, playlist_id: Uuid) -> Result<Working> {
    let playlist = find_owned(conn, caller, playlist_id).await?.ok_or_else(|| invalid(PLAYLIST_NOT_FOUND))?;
    if enums::parse::<PlaylistType>(&playlist.r#type)? != PlaylistType::Manual {
        return Err(invalid("A smart playlist's items come from its filter"));
    }
    let items = load_items(conn, playlist.id).await?;
    let stored_positions = items.iter().map(|item| (item.id, item.position.clone())).collect();
    Ok(Working { playlist, items, stored_positions })
}

/// Writes the entries that are new or moved and removes the rows of the ones that left.
async fn save_items(conn: &mut PgConnection, working: &mut Working) -> Result<()> {
    for item in &mut working.items {
        match working.stored_positions.get(&item.id) {
            None => {
                sqlx::query(
                    "insert into playlist_item_entity
                       (id, date_created, date_updated, playlist_entity_id, position, type, movie_entity_id,
                        episode_entity_id, track_entity_id, book_entity_id, podcast_episode_entity_id)
                     values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
                )
                .bind(item.id)
                .bind(item.date_created)
                .bind(item.date_updated)
                .bind(item.playlist_entity_id)
                .bind(&item.position)
                .bind(&item.r#type)
                .bind(item.movie_entity_id)
                .bind(item.episode_entity_id)
                .bind(item.track_entity_id)
                .bind(item.book_entity_id)
                .bind(item.podcast_episode_entity_id)
                .execute(&mut *conn)
                .await?;
            }
            Some(stored) if stored != &item.position => {
                item.date_updated = now();
                sqlx::query("update playlist_item_entity set position = $2, date_updated = $3 where id = $1")
                    .bind(item.id)
                    .bind(&item.position)
                    .bind(item.date_updated)
                    .execute(&mut *conn)
                    .await?;
            }
            Some(_) => {}
        }
    }
    let kept: HashSet<Uuid> = working.items.iter().map(|item| item.id).collect();
    let removed: Vec<Uuid> = working.stored_positions.keys().filter(|id| !kept.contains(id)).copied().collect();
    if !removed.is_empty() {
        sqlx::query("delete from playlist_item_entity where id = any($1)").bind(&removed).execute(&mut *conn).await?;
    }
    Ok(())
}

fn position_after(working: &mut Working, after_item_id: Option<Uuid>, moving: Option<Uuid>) -> Result<BigDecimal> {
    if let Some(position) = gap::target_position(&working.items, after_item_id, moving)? {
        return Ok(position);
    }
    gap::rebalance(&mut working.items);
    gap::target_position(&working.items, after_item_id, moving)?
        .ok_or_else(|| invalid("No room between the neighbouring items"))
}

/// Adds a media item of the playlist's library, at the end or directly after another entry.
/// What kind of item it is follows from the library type; an item of another library is
/// refused as not found. The same item may be in a playlist more than once.
pub async fn add_item(
    pool: &PgPool,
    caller: &Caller,
    playlist_id: Uuid,
    media_id: Uuid,
    after_item_id: Option<Uuid>,
) -> Result<PlaylistWithItems> {
    let mut tx = pool.begin().await?;
    let mut working = editable_manual_playlist(&mut tx, caller, playlist_id).await?;
    let media_type = item_type_for(library_type_of(&mut tx, &working.playlist).await?)?;
    // An item of another library is not found either: the caller learns nothing about what
    // other libraries hold.
    match media::library_of(&mut tx, media_type, media_id).await? {
        Some(library) if library.id == working.playlist.library_entity_id => {}
        _ => return Err(invalid("Media item not found")),
    }
    let position = match after_item_id {
        None => gap::next_position(gap::max_position(&working.items).as_ref()),
        Some(_) => position_after(&mut working, after_item_id, None)?,
    };
    let stamp = now();
    let mut item = PlaylistItem {
        id: Uuid::new_v4(),
        date_created: stamp,
        date_updated: stamp,
        playlist_entity_id: working.playlist.id,
        position,
        r#type: enums::name(&media_type),
        movie_entity_id: None,
        episode_entity_id: None,
        track_entity_id: None,
        book_entity_id: None,
        podcast_episode_entity_id: None,
    };
    match media_type {
        MediaType::Movie => item.movie_entity_id = Some(media_id),
        MediaType::Episode => item.episode_entity_id = Some(media_id),
        MediaType::Track => item.track_entity_id = Some(media_id),
        MediaType::Book => item.book_entity_id = Some(media_id),
        MediaType::PodcastEpisode => item.podcast_episode_entity_id = Some(media_id),
        other => return Err(invalid(format!("Media type cannot be playlisted: {}", enums::name(&other)))),
    }
    working.items.push(item);
    gap::sort(&mut working.items);
    save_items(&mut tx, &mut working).await?;
    tx.commit().await?;
    Ok(PlaylistWithItems { playlist: working.playlist, items: working.items })
}

/// Moves an entry to directly after another one, or to the front without one.
pub async fn move_item(
    pool: &PgPool,
    caller: &Caller,
    playlist_id: Uuid,
    playlist_item_id: Uuid,
    after_item_id: Option<Uuid>,
) -> Result<PlaylistWithItems> {
    let mut tx = pool.begin().await?;
    let mut working = editable_manual_playlist(&mut tx, caller, playlist_id).await?;
    if Some(playlist_item_id) == after_item_id {
        return Err(invalid("Cannot move an item after itself"));
    }
    let index = working
        .items
        .iter()
        .position(|item| item.id == playlist_item_id)
        .ok_or_else(|| invalid("Item not in playlist"))?;
    let position = position_after(&mut working, after_item_id, Some(playlist_item_id))?;
    working.items[index].position = position;
    gap::sort(&mut working.items);
    save_items(&mut tx, &mut working).await?;
    tx.commit().await?;
    Ok(PlaylistWithItems { playlist: working.playlist, items: working.items })
}

pub async fn remove_item(
    pool: &PgPool,
    caller: &Caller,
    playlist_id: Uuid,
    playlist_item_id: Uuid,
) -> Result<PlaylistWithItems> {
    let mut tx = pool.begin().await?;
    let mut working = editable_manual_playlist(&mut tx, caller, playlist_id).await?;
    let before = working.items.len();
    working.items.retain(|item| item.id != playlist_item_id);
    if working.items.len() == before {
        return Err(invalid("Item not in playlist"));
    }
    save_items(&mut tx, &mut working).await?;
    tx.commit().await?;
    Ok(PlaylistWithItems { playlist: working.playlist, items: working.items })
}
