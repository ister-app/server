//! Folding one row into another when two turn out to be the same thing.

use chrono::Utc;
use ister_db::rows::{Album, Movie, WatchStatus};
use ister_wire::enums::SearchEntityType;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::continue_watching;
use crate::events::Outbox;
use crate::orphans;
use crate::removal;

/// Gives an album the name and year of its folder. An album's identity is that pair, so when
/// another row already has it the two are folded into one: tracks, images, metadata and
/// ratings move over, and of a track both have, the files and the listening history do.
pub async fn rename_album(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    album: &Album,
    name: &str,
    release_year: i32,
) -> sqlx::Result<()> {
    let other: Option<Album> = sqlx::query_as(ister_db::sql(format!(
        "select {} from album_entity where person_entity_id = $1 and name = $2 and release_year = $3",
        Album::COLUMNS
    )))
    .bind(album.person_entity_id)
    .bind(name)
    .bind(release_year)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(other) = other {
        if other.id != album.id {
            merge_album_into(conn, outbox, album, &other).await?;
        }
        return Ok(());
    }
    tracing::info!("Album '{}' ({}) is '{name}' ({release_year})", album.name, album.release_year);
    sqlx::query("update album_entity set name = $2, release_year = $3, date_updated = $4 where id = $1")
        .bind(album.id)
        .bind(name)
        .bind(release_year)
        .bind(Utc::now())
        .execute(conn)
        .await?;
    // The metadata was looked up by the wrong name.
    outbox.album_found(album.id);
    Ok(())
}

async fn merge_album_into(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    source: &Album,
    target: &Album,
) -> sqlx::Result<()> {
    tracing::info!(
        "Merging album '{}' ({}) into '{}' ({})",
        source.name,
        source.release_year,
        target.name,
        target.release_year
    );
    let now = Utc::now();
    let tracks: Vec<(Uuid, i32, i32)> =
        sqlx::query_as("select id, number, disc_number from track_entity where album_entity_id = $1")
            .bind(source.id)
            .fetch_all(&mut *conn)
            .await?;
    for (track, number, disc_number) in tracks {
        let kept: Option<Uuid> = sqlx::query_scalar(
            "select id from track_entity where album_entity_id = $1 and number = $2 and disc_number = $3",
        )
        .bind(target.id)
        .bind(number)
        .bind(disc_number)
        .fetch_optional(&mut *conn)
        .await?;
        match kept {
            Some(kept) => {
                sqlx::query("update media_file_entity set track_entity_id = $2, date_updated = $3 where track_entity_id = $1")
                    .bind(track)
                    .bind(kept)
                    .bind(now)
                    .execute(&mut *conn)
                    .await?;
                orphans::replace(conn, outbox, track, kept).await?;
            }
            None => {
                sqlx::query("update track_entity set album_entity_id = $2, date_updated = $3 where id = $1")
                    .bind(track)
                    .bind(target.id)
                    .bind(now)
                    .execute(&mut *conn)
                    .await?;
            }
        }
    }
    sqlx::query("update image_entity set album_entity_id = $2, date_updated = $3 where album_entity_id = $1")
        .bind(source.id)
        .bind(target.id)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    // Metadata from a source the target already has stays behind, and goes with the album.
    sqlx::query(
        "update metadata_entity m set album_entity_id = $2, date_updated = $3
         where m.album_entity_id = $1
           and not exists (select 1 from metadata_entity o
                           where o.album_entity_id = $2 and o.source_uri is not distinct from m.source_uri)",
    )
    .bind(source.id)
    .bind(target.id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "delete from rating_entity r where r.album_entity_id = $1
           and exists (select 1 from rating_entity o
                       where o.album_entity_id = $2 and o.user_entity_id = r.user_entity_id)",
    )
    .bind(source.id)
    .bind(target.id)
    .execute(&mut *conn)
    .await?;
    sqlx::query("update rating_entity set album_entity_id = $2, date_updated = $3 where album_entity_id = $1")
        .bind(source.id)
        .bind(target.id)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    // Takes along whatever still belongs to the album: what moved is no longer part of it.
    removal::delete_album(conn, source.id).await?;
    outbox.search_delete(SearchEntityType::Album, source.id);
    outbox.search_index(SearchEntityType::Album, target.id);
    Ok(())
}

/// Folds one movie row into another. A movie's identity comes from its path (`Title (year)`),
/// so two copies of one film in differently titled folders ("De Smurfen" next to "The Smurfs")
/// are two rows until TMDB matches both to the same id. The `MOVIE_FOUND` handler then merges
/// the newcomer into the row that already carries that id: the files, queue and playlist
/// entries and watch statuses move over, ratings move unless the user already has one on the
/// target, and the newcomer's own metadata, images and credits are dropped (the target has its
/// own). Afterwards [`crate::scanner::get_or_create_movie`] resolves the name that was merged
/// away through the moved files, so a rescan does not make it again.
pub async fn merge_movie_into(
    conn: &mut PgConnection,
    outbox: &mut Outbox,
    source: &Movie,
    target: &Movie,
) -> sqlx::Result<()> {
    tracing::info!(
        "Merging duplicate movie '{}' ({}) into '{}' ({}), TMDB {:?}",
        source.name,
        source.release_year,
        target.name,
        target.release_year,
        target.tmdb_id
    );
    let now = Utc::now();
    // Moving a file, a queue item or a playlist item is not a change to it: its modification
    // time stays.
    let files = sqlx::query("update media_file_entity set movie_entity_id = $2 where movie_entity_id = $1")
        .bind(source.id)
        .bind(target.id)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    for table in ["play_queue_item_entity", "playlist_item_entity"] {
        sqlx::query(ister_db::sql(format!("update {table} set movie_entity_id = $2 where movie_entity_id = $1")))
            .bind(source.id)
            .bind(target.id)
            .execute(&mut *conn)
            .await?;
    }
    // The source's continue-watching rows go; the moved watch statuses recompute the target's.
    continue_watching::delete_by_movie(conn, source.id).await?;
    let statuses: Vec<WatchStatus> = sqlx::query_as(ister_db::sql(format!(
        "update watch_status_entity set movie_entity_id = $2, date_updated = $3 where movie_entity_id = $1
         returning {}",
        WatchStatus::COLUMNS
    )))
    .bind(source.id)
    .bind(target.id)
    .bind(now)
    .fetch_all(&mut *conn)
    .await?;
    for status in &statuses {
        continue_watching::on_watch_status_changed(conn, status).await?;
    }
    sqlx::query(
        "delete from rating_entity r where r.movie_entity_id = $1
           and exists (select 1 from rating_entity o
                       where o.movie_entity_id = $2 and o.user_entity_id = r.user_entity_id)",
    )
    .bind(source.id)
    .bind(target.id)
    .execute(&mut *conn)
    .await?;
    sqlx::query("update rating_entity set movie_entity_id = $2, date_updated = $3 where movie_entity_id = $1")
        .bind(source.id)
        .bind(target.id)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    for table in ["credit_entity", "image_entity", "metadata_entity"] {
        sqlx::query(ister_db::sql(format!("delete from {table} where movie_entity_id = $1")))
            .bind(source.id)
            .execute(&mut *conn)
            .await?;
    }
    sqlx::query("delete from movie_entity where id = $1").bind(source.id).execute(&mut *conn).await?;
    outbox.search_delete(SearchEntityType::Movie, source.id);
    outbox.search_index(SearchEntityType::Movie, target.id);
    tracing::info!("Merged {files} file(s) of '{}' into '{}'", source.name, target.name);
    Ok(())
}
