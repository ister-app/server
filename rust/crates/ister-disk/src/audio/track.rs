//! What the tags of a file change in the database: the track it is, who performs it, and the
//! title, date and genre of the track, its album or its audiobook chapter.
//!
//! An album is what its folder says it is. Its name and year are the key every scanner finds it
//! by, so nothing a tag says ever lands on the album row itself: tag values go to metadata rows.

use chrono::{NaiveDate, Utc};
use ister_db::rows::{Album, Chapter, MediaFile, Person, Track, TrackCredit};
use ister_domain::{orphans, scanner as rows};
use ister_storage::{ObjectRef, source_uris};
use ister_wire::enums::SearchEntityType;
use sqlx::PgConnection;
use uuid::Uuid;

use super::probe::AudioTags;
use super::tags;
use crate::events::Events;
use crate::scanner::{MusicPathObject, artist_tag};
use crate::store::metadata_source_of;

const CREDIT_PRIMARY: &str = "PRIMARY";
const CREDIT_FEATURED: &str = "FEATURED";

/// The text a tag read yields for one track, album or chapter.
#[derive(Debug, Default)]
struct NewMetadata<'a> {
    title: Option<&'a str>,
    description: Option<&'a str>,
    released: Option<NaiveDate>,
    genre: Option<&'a str>,
    track_id: Option<Uuid>,
    album_id: Option<Uuid>,
    chapter_id: Option<Uuid>,
    source_uri: &'a str,
}

async fn insert_metadata(conn: &mut PgConnection, metadata: &NewMetadata<'_>) -> sqlx::Result<()> {
    sqlx::query(
        "insert into metadata_entity
           (id, date_created, date_updated, title, description, released, genre, track_entity_id, album_entity_id,
            chapter_entity_id, source_uri, source)
         values ($1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(metadata.title)
    .bind(metadata.description)
    .bind(metadata.released)
    .bind(metadata.genre)
    .bind(metadata.track_id)
    .bind(metadata.album_id)
    .bind(metadata.chapter_id)
    .bind(metadata.source_uri)
    .bind(metadata_source_of(metadata.source_uri))
    .execute(conn)
    .await?;
    Ok(())
}

async fn find_track(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<Track>> {
    sqlx::query_as(ister_db::sql(format!("select {} from track_entity where id = $1", Track::COLUMNS)))
        .bind(id)
        .fetch_optional(conn)
        .await
}

async fn find_album(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<Album>> {
    sqlx::query_as(ister_db::sql(format!("select {} from album_entity where id = $1", Album::COLUMNS)))
        .bind(id)
        .fetch_optional(conn)
        .await
}

async fn find_person(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<Person>> {
    sqlx::query_as(ister_db::sql(format!("select {} from person_entity where id = $1", Person::COLUMNS)))
        .bind(id)
        .fetch_optional(conn)
        .await
}

/// The id and path of every file of an album.
async fn album_files(conn: &mut PgConnection, album_id: Uuid) -> sqlx::Result<Vec<(Uuid, String)>> {
    sqlx::query_as(
        "select mf.id, mf.path from media_file_entity mf
         join track_entity t on t.id = mf.track_entity_id
         where t.album_entity_id = $1",
    )
    .bind(album_id)
    .fetch_all(conn)
    .await
}

/// Writes what the tags say about the track of a music file. `media_file` is re-pointed when
/// the tags name another track number than the path did. `flat_album` says that the file sits
/// one folder below the library root.
pub(super) async fn save_track(
    conn: &mut PgConnection,
    events: &mut Events,
    track_id: Uuid,
    media_file: &mut MediaFile,
    tags: &AudioTags,
    flat_album: bool,
) -> sqlx::Result<()> {
    let Some(track) = find_track(conn, track_id).await? else {
        return Ok(());
    };
    let Some(album) = find_album(conn, track.album_entity_id).await? else {
        return Ok(());
    };
    let mut track = correct_track_number(conn, events, media_file, track, tags).await?;
    update_track_artist(conn, events, &mut track, &album, tags).await?;

    let source_uri = source_uris::of(&media_file.path);
    if let Some(title) = tags::title(tags, &media_file.path) {
        sqlx::query("delete from metadata_entity where track_entity_id = $1").bind(track.id).execute(&mut *conn).await?;
        let (description, genre) = (tags::description(tags), tags::genre(tags));
        let metadata = NewMetadata {
            title: Some(&title),
            description: description.as_deref(),
            released: tags::release_date(tags),
            genre: genre.as_deref(),
            track_id: Some(track.id),
            source_uri: &source_uri,
            ..NewMetadata::default()
        };
        insert_metadata(conn, &metadata).await?;
        events.domain().search_index(SearchEntityType::Track, track.id);
    }
    save_album(conn, events, &album, &source_uri, tags, flat_album).await
}

/// Audiobook chapters keep their path-derived number (the order is what matters); only the
/// title comes from the tags, falling back to the file name.
pub(super) async fn save_chapter(
    conn: &mut PgConnection,
    chapter_id: Uuid,
    media_file: &MediaFile,
    tags: &AudioTags,
) -> sqlx::Result<()> {
    let chapter: Option<Chapter> =
        sqlx::query_as(ister_db::sql(format!("select {} from chapter_entity where id = $1", Chapter::COLUMNS)))
            .bind(chapter_id)
            .fetch_optional(&mut *conn)
            .await?;
    let (Some(chapter), Some(title)) = (chapter, tags::title(tags, &media_file.path)) else {
        return Ok(());
    };
    sqlx::query("delete from metadata_entity where chapter_entity_id = $1")
        .bind(chapter.id)
        .execute(&mut *conn)
        .await?;
    let source_uri = source_uris::of(&media_file.path);
    let metadata =
        NewMetadata { title: Some(&title), chapter_id: Some(chapter.id), source_uri: &source_uri, ..NewMetadata::default() };
    insert_metadata(conn, &metadata).await
}

/// The track the file really is: the one its tags number, or for a file that carries no number
/// anywhere its place among the album's files.
async fn correct_track_number(
    conn: &mut PgConnection,
    events: &mut Events,
    media_file: &mut MediaFile,
    current: Track,
    tags: &AudioTags,
) -> sqlx::Result<Track> {
    let tag_track = tags::track_number(tags);
    if tag_track <= 0 && current.number == 0 {
        return assign_sequential_number(conn, events, media_file, current).await;
    }
    if tag_track <= 0 {
        return Ok(current);
    }
    let mut tag_disc = tags::disc_number(tags);
    // The current track may carry a "disc" that was really the track number ("15-405.flac").
    if tag_disc <= 0 {
        tag_disc = MusicPathObject::disc_number_for_track(&media_file.path, tag_track);
    }
    if current.number == tag_track && current.disc_number == tag_disc {
        return Ok(current);
    }
    tracing::info!(
        "Correcting track number for {}: {}/{} → {tag_disc}/{tag_track}",
        media_file.path,
        current.disc_number,
        current.number
    );
    reassign(conn, events, media_file, current, tag_track, tag_disc).await
}

async fn assign_sequential_number(
    conn: &mut PgConnection,
    events: &mut Events,
    media_file: &mut MediaFile,
    current: Track,
) -> sqlx::Result<Track> {
    let mut files = album_files(conn, current.album_entity_id).await?;
    files.sort_by(|a, b| a.1.cmp(&b.1));
    let Some(index) = files.iter().position(|(id, _)| *id == media_file.id) else {
        return Ok(current);
    };
    let position = i32::try_from(index + 1).unwrap_or(i32::MAX);
    tracing::info!("Assigning sequential track number {position} for {}", media_file.path);
    let disc = current.disc_number;
    reassign(conn, events, media_file, current, position, disc).await
}

/// Points the file at the track with this number and drops the track it leaves behind when no
/// other file is that track.
async fn reassign(
    conn: &mut PgConnection,
    events: &mut Events,
    media_file: &mut MediaFile,
    current: Track,
    number: i32,
    disc: i32,
) -> sqlx::Result<Track> {
    let correct =
        rows::get_or_create_track(conn, events.domain(), current.person_entity_id, current.album_entity_id, number, disc)
            .await?;
    if media_file.track_entity_id != Some(correct.id) {
        sqlx::query("update media_file_entity set track_entity_id = $2, date_updated = $3 where id = $1")
            .bind(media_file.id)
            .bind(correct.id)
            .bind(Utc::now())
            .execute(&mut *conn)
            .await?;
        media_file.track_entity_id = Some(correct.id);
    }
    if correct.id == current.id {
        return Ok(correct);
    }
    let still_used: bool =
        sqlx::query_scalar("select exists(select 1 from media_file_entity where track_entity_id = $1)")
            .bind(current.id)
            .fetch_one(&mut *conn)
            .await?;
    if !still_used {
        orphans::replace(conn, events.domain(), current.id, correct.id).await?;
    }
    Ok(correct)
}

/// The path-derived artist is the album artist; on a compilation the performer of a track only
/// exists in its `artist` tag. The album keeps its path-derived artist: that is its identity
/// for the cover and NFO scanners.
async fn update_track_artist(
    conn: &mut PgConnection,
    events: &mut Events,
    track: &mut Track,
    album: &Album,
    tags: &AudioTags,
) -> sqlx::Result<()> {
    let Some(tag_artist) = tags::artist(tags) else {
        return Ok(());
    };
    let library = album.library_entity_id;
    let performers = credited_artists(conn, library, &tag_artist, tags).await?;
    let Some((primary_name, guest_names)) = performers.split_first() else {
        return Ok(());
    };
    let current = find_person(conn, track.person_entity_id).await?;
    let primary = match current {
        Some(current) if current.name == *primary_name => current.id,
        _ => rows::get_or_create_person(conn, events.domain(), library, primary_name, 0).await?.id,
    };
    if primary != track.person_entity_id {
        sqlx::query("update track_entity set person_entity_id = $2, date_updated = $3 where id = $1")
            .bind(track.id)
            .bind(primary)
            .bind(Utc::now())
            .execute(&mut *conn)
            .await?;
        track.person_entity_id = primary;
    }
    let mut wanted = vec![primary];
    for name in guest_names {
        let guest = rows::get_or_create_person(conn, events.domain(), library, name, 0).await?.id;
        if !wanted.contains(&guest) {
            wanted.push(guest);
        }
    }
    write_track_credits(conn, track.id, &wanted).await
}

/// Everybody a track is credited to, the track artist first. When the file itself tells how
/// many artists there are (an `ARTISTS` tag, or several MusicBrainz artist ids) the credit is
/// split into that many, and artists the server does not know yet are believed too. A single
/// id proves nothing: some taggers only write that of the first artist.
async fn credited_artists(
    conn: &mut PgConnection,
    library: Uuid,
    tag_artist: &str,
    tags: &AudioTags,
) -> sqlx::Result<Vec<String>> {
    let artists = artist_tag::count_musicbrainz_ids(tags.first(&[
        "MUSICBRAINZ_ARTISTID",
        "musicbrainz_artistid",
        "MusicBrainz Artist Id",
    ]));
    let listed = artist_tag::listed_artists(tags.first(&["ARTISTS", "artists"]), artists);
    if !listed.is_empty() {
        return Ok(listed);
    }
    if artists > 1 {
        let mut readings = artist_tag::split_into(tag_artist, artists);
        if readings.len() > 1 {
            let mut known = Vec::new();
            for names in readings {
                if all_known(conn, library, &names).await? {
                    known.push(names);
                }
            }
            readings = known;
        }
        if readings.len() == 1 {
            return Ok(readings.remove(0));
        }
    }
    let credits = artist_tag::parse(Some(tag_artist));
    let Some(primary) = credits.primary else {
        return Ok(vec![tag_artist.to_owned()]);
    };
    let mut performers = performers_of(conn, library, &primary).await?;
    performers.extend(credits.featured);
    Ok(performers)
}

async fn all_known(conn: &mut PgConnection, library: Uuid, names: &[String]) -> sqlx::Result<bool> {
    for name in names {
        if rows::find_person(conn, library, name).await?.is_none() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Splits a collaboration credit ("Victoria Justice & Elizabeth Gillies") into its performers,
/// but only when every part is a person the server already knows and the whole name is not an
/// album artist itself. Nothing in the tag tells "Mumford & Sons" or "Selena Gomez & The Scene"
/// apart from a duet: known people are the only evidence, and inventing an artist is worse than
/// missing a credit. The first performer becomes the track artist, the others are guests.
async fn performers_of(conn: &mut PgConnection, library: Uuid, primary: &str) -> sqlx::Result<Vec<String>> {
    let whole = || vec![primary.to_owned()];
    let parts = artist_tag::collaborators(Some(primary));
    if parts.len() < 2 {
        return Ok(whole());
    }
    if let Some(act) = rows::find_person(conn, library, primary).await? {
        let has_albums: bool =
            sqlx::query_scalar("select exists(select 1 from album_entity where person_entity_id = $1)")
                .bind(act.id)
                .fetch_one(&mut *conn)
                .await?;
        if has_albums {
            return Ok(whole());
        }
    }
    Ok(if all_known(conn, library, &parts).await? { parts } else { whole() })
}

/// The credits are rewritten on every scan of the file: a corrected tag must not leave the
/// previous artist credited, and a re-scan must not double the rows. `wanted` is everybody
/// credited, the track artist first, nobody twice.
async fn write_track_credits(conn: &mut PgConnection, track_id: Uuid, wanted: &[Uuid]) -> sqlx::Result<()> {
    let existing: Vec<TrackCredit> = sqlx::query_as(ister_db::sql(format!(
        "select {} from track_credit_entity where track_entity_id = $1 order by position asc",
        TrackCredit::COLUMNS
    )))
    .bind(track_id)
    .fetch_all(&mut *conn)
    .await?;
    let stale: Vec<Uuid> =
        existing.iter().filter(|credit| !wanted.contains(&credit.person_entity_id)).map(|credit| credit.id).collect();
    if !stale.is_empty() {
        sqlx::query("delete from track_credit_entity where id = any($1)").bind(&stale).execute(&mut *conn).await?;
    }
    for (index, person) in wanted.iter().enumerate() {
        let credit_type = if index == 0 { CREDIT_PRIMARY } else { CREDIT_FEATURED };
        let position = i32::try_from(index).unwrap_or(i32::MAX);
        match existing.iter().find(|credit| credit.person_entity_id == *person) {
            Some(credit) if credit.credit_type == credit_type && credit.position == position => {}
            Some(credit) => {
                sqlx::query(
                    "update track_credit_entity set credit_type = $2, position = $3, date_updated = $4 where id = $1",
                )
                .bind(credit.id)
                .bind(credit_type)
                .bind(position)
                .bind(Utc::now())
                .execute(&mut *conn)
                .await?;
            }
            None => {
                sqlx::query(
                    "insert into track_credit_entity
                       (id, date_created, date_updated, track_entity_id, person_entity_id, credit_type, position)
                     values ($1, $2, $2, $3, $4, $5, $6)",
                )
                .bind(Uuid::new_v4())
                .bind(Utc::now())
                .bind(track_id)
                .bind(person)
                .bind(credit_type)
                .bind(position)
                .execute(&mut *conn)
                .await?;
            }
        }
    }
    Ok(())
}

/// The album's title, date and genre as the tags give them, in a metadata row of the album.
async fn save_album(
    conn: &mut PgConnection,
    events: &mut Events,
    album: &Album,
    source_uri: &str,
    tags: &AudioTags,
    flat_album: bool,
) -> sqlx::Result<()> {
    let title = tags::album_title(tags);
    let released = tags::release_date(tags);
    let genre = tags::genre(tags);
    if title.is_none() && released.is_none() && genre.is_none() {
        return Ok(());
    }
    // One folder without an artist level is read as one album, but it is just as often an artist
    // folder holding loose singles. There the album tag describes a single and not the folder,
    // and titling the folder after it makes two unrelated albums show the same name in the
    // clients: the tag is only believed when it names the folder itself.
    if flat_album && !tags::names_the_same_album(title.as_deref(), &album.name) {
        return Ok(());
    }
    // The tracks of one album are consumed at the same time; without the lock two of them both
    // see no metadata and both insert a row.
    let locked: Option<Uuid> = sqlx::query_scalar("select id from album_entity where id = $1 for update")
        .bind(album.id)
        .fetch_optional(&mut *conn)
        .await?;
    if locked.is_none() {
        return Ok(());
    }
    let existing: Vec<(Uuid, Option<String>)> =
        sqlx::query_as("select id, source_uri from metadata_entity where album_entity_id = $1")
            .bind(album.id)
            .fetch_all(&mut *conn)
            .await?;
    if !existing.is_empty() && !all_left_by_files_that_are_gone(conn, album.id, &existing).await? {
        return Ok(());
    }
    if !existing.is_empty() {
        sqlx::query("delete from metadata_entity where album_entity_id = $1").bind(album.id).execute(&mut *conn).await?;
    }
    let metadata = NewMetadata {
        title: title.as_deref(),
        released,
        genre: genre.as_deref(),
        album_id: Some(album.id),
        source_uri,
        ..NewMetadata::default()
    };
    insert_metadata(conn, &metadata).await?;
    events.domain().search_index(SearchEntityType::Album, album.id);
    Ok(())
}

/// True when every metadata row of the album was read from a file that is no longer one of the
/// album's files (moved out of the folder, or deleted). Such a row can otherwise never heal
/// (the first writer wins) and keeps titling the album after a track that left; a re-scan
/// replaces it. Rows from an NFO or an online provider are richer than tags and are left alone.
async fn all_left_by_files_that_are_gone(
    conn: &mut PgConnection,
    album_id: Uuid,
    existing: &[(Uuid, Option<String>)],
) -> sqlx::Result<bool> {
    let files: Vec<String> =
        album_files(conn, album_id).await?.into_iter().map(|(_, path)| source_uris::of(&path)).collect();
    Ok(existing.iter().all(|(_, source_uri)| {
        source_uri.as_deref().is_some_and(|uri| is_file_derived(uri) && !files.iter().any(|file| file == uri))
    }))
}

/// A source uri as this module writes it: a media file's own path, local or in S3.
fn is_file_derived(source_uri: &str) -> bool {
    source_uri.starts_with("file://") || ObjectRef::is_s3_uri(source_uri)
}
