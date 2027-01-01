//! After a scan swept away media files, the tracks (and albums) they belonged to would linger
//! as empty rows: the album shows up twice, once without playable tracks. A moved or renamed
//! file comes back as a new track, so before an orphan is deleted its listening history (watch
//! status, queue and playlist items, rating) is handed to the track by the same artist with
//! the same title that still has a file, when there is one. Artists nothing refers to any more
//! go too: they would otherwise stay in the library's list of artists.

use chrono::Utc;
use ister_db::rows::Library;
use ister_wire::enums::SearchEntityType;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::events::Outbox;
use crate::removal;

/// Returns the number of orphaned tracks removed. Only a music library has any.
pub async fn clean_up(conn: &mut PgConnection, outbox: &mut Outbox, library: Option<&Library>) -> sqlx::Result<usize> {
    let Some(library) = library.filter(|library| library.library_type == "MUSIC") else { return Ok(0) };
    // Tracks whose media files have all been swept away.
    let orphans: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "select t.id, t.person_entity_id from track_entity t join album_entity a on a.id = t.album_entity_id
         where a.library_entity_id = $1
           and not exists (select 1 from media_file_entity m where m.track_entity_id = t.id)",
    )
    .bind(library.id)
    .fetch_all(&mut *conn)
    .await?;
    for (orphan, artist) in &orphans {
        let replacement = find_replacement(conn, *orphan, *artist).await?;
        match replacement {
            Some(target) => {
                tracing::info!("Track {orphan} lost its media file; moving its history to {target} and deleting it");
            }
            None => tracing::info!("Track {orphan} lost its media file and has no successor; deleting it"),
        }
        move_history(conn, *orphan, replacement).await?;
        removal::delete_track(conn, *orphan).await?;
        outbox.search_delete(SearchEntityType::Track, *orphan);
    }

    let empty_albums: Vec<(Uuid, String)> = sqlx::query_as(
        "select a.id, a.name from album_entity a
         where a.library_entity_id = $1
           and not exists (select 1 from track_entity t where t.album_entity_id = a.id)",
    )
    .bind(library.id)
    .fetch_all(&mut *conn)
    .await?;
    for (album, name) in empty_albums {
        tracing::info!("Album {album} ({name}) has no tracks left; deleting it");
        sqlx::query("delete from rating_entity where album_entity_id = $1").bind(album).execute(&mut *conn).await?;
        removal::delete_album(conn, album).await?;
        outbox.search_delete(SearchEntityType::Album, album);
    }

    // Artists that nothing refers to any more: no album, track or track credit, no film credit,
    // book, audiobook chapter or series. Track credits are rewritten by the analysis that
    // follows a scan, so an artist emptied there (a split "A & B" credit) is only seen here on
    // the next scan.
    let unused: Vec<(Uuid, String)> = sqlx::query_as(
        "select p.id, p.name from person_entity p join library_entity l on l.id = p.library_entity_id
         where p.library_entity_id = $1 and l.library_type = 'MUSIC'
           and not exists (select 1 from album_entity a where a.person_entity_id = p.id)
           and not exists (select 1 from track_entity t where t.person_entity_id = p.id)
           and not exists (select 1 from track_credit_entity c where c.person_entity_id = p.id)
           and not exists (select 1 from credit_entity c where c.person_entity_id = p.id)
           and not exists (select 1 from book_entity b where b.person_entity_id = p.id)
           and not exists (select 1 from chapter_entity c where c.person_entity_id = p.id)
           and not exists (select 1 from series_entity s where s.person_entity_id = p.id)",
    )
    .bind(library.id)
    .fetch_all(&mut *conn)
    .await?;
    for (person, name) in unused {
        tracing::info!("Artist {person} ({name}) has no albums, tracks or credits left; deleting it");
        removal::delete_person(conn, person).await?;
        outbox.search_delete(SearchEntityType::Person, person);
    }
    Ok(orphans.len())
}

/// Folds a track into another one: its listening history goes there and the row is deleted,
/// with the files it still has. Move its files first.
pub async fn replace(conn: &mut PgConnection, outbox: &mut Outbox, track: Uuid, target: Uuid) -> sqlx::Result<()> {
    move_history(conn, track, Some(target)).await?;
    removal::delete_track(conn, track).await?;
    outbox.search_delete(SearchEntityType::Track, track);
    Ok(())
}

/// A track by the same artist with one of the orphan's titles that still has a file: the
/// likely new home of a track whose file was moved or renamed. The newest one.
async fn find_replacement(conn: &mut PgConnection, orphan: Uuid, artist: Uuid) -> sqlx::Result<Option<Uuid>> {
    let titles: Vec<Option<String>> =
        sqlx::query_scalar("select title from metadata_entity where track_entity_id = $1 order by date_created, id")
            .bind(orphan)
            .fetch_all(&mut *conn)
            .await?;
    let mut seen: Vec<String> = Vec::new();
    for title in titles.into_iter().flatten().filter(|title| !crate::text::is_blank(title)) {
        if seen.contains(&title) {
            continue;
        }
        let candidate: Option<Uuid> = sqlx::query_scalar(
            "select t.id from track_entity t
             where t.person_entity_id = $1 and t.id <> $3
               and exists (select 1 from metadata_entity md
                           where md.track_entity_id = t.id and lower(md.title) = lower($2))
               and exists (select 1 from media_file_entity m where m.track_entity_id = t.id)
             order by t.date_created desc
             limit 1",
        )
        .bind(artist)
        .bind(&title)
        .bind(orphan)
        .fetch_optional(&mut *conn)
        .await?;
        if candidate.is_some() {
            return Ok(candidate);
        }
        seen.push(title);
    }
    Ok(None)
}

/// Everything a user attached to the track moves to `target`, or goes when there is none.
async fn move_history(conn: &mut PgConnection, track: Uuid, target: Option<Uuid>) -> sqlx::Result<()> {
    let Some(target) = target else {
        for table in ["watch_status_entity", "rating_entity", "play_queue_item_entity", "playlist_item_entity"] {
            sqlx::query(ister_db::sql(format!("delete from {table} where track_entity_id = $1")))
                .bind(track)
                .execute(&mut *conn)
                .await?;
        }
        return Ok(());
    };
    let now = Utc::now();
    // A play the target already has for the same user and queue item is not doubled.
    sqlx::query(
        "delete from watch_status_entity w where w.track_entity_id = $1
           and exists (select 1 from watch_status_entity o
                       where o.track_entity_id = $2 and o.user_entity_id = w.user_entity_id
                         and o.play_queue_item_id = w.play_queue_item_id)",
    )
    .bind(track)
    .bind(target)
    .execute(&mut *conn)
    .await?;
    sqlx::query("update watch_status_entity set track_entity_id = $2, date_updated = $3 where track_entity_id = $1")
        .bind(track)
        .bind(target)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    // The user's own rating of the target stays.
    sqlx::query(
        "delete from rating_entity r where r.track_entity_id = $1
           and exists (select 1 from rating_entity o
                       where o.track_entity_id = $2 and o.user_entity_id = r.user_entity_id)",
    )
    .bind(track)
    .bind(target)
    .execute(&mut *conn)
    .await?;
    sqlx::query("update rating_entity set track_entity_id = $2, date_updated = $3 where track_entity_id = $1")
        .bind(track)
        .bind(target)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    for table in ["play_queue_item_entity", "playlist_item_entity"] {
        sqlx::query(ister_db::sql(format!(
            "update {table} set track_entity_id = $2, date_updated = $3 where track_entity_id = $1"
        )))
        .bind(track)
        .bind(target)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}
