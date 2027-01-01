//! Turns a play-queue heartbeat into watch statuses: one per listener (the owner and everyone
//! listening along), with the thresholds per kind of media for "this counts" and "this is
//! watched". The only place a heartbeat writes a watch status, and always inside the
//! transaction of that heartbeat, so that the continue-watching list changes in the same commit.

use ister_db::rows::{PlayQueue, PlayQueueItem, WatchStatus};
use ister_wire::enums::MediaType;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::media::{self, FileRef, playing_file};
use crate::seams::{Seams, WatchTarget};
use crate::{Result, enums, now};

/// An audiobook chapter records progress from here on: its position is shared with the reader,
/// so the first minute of a chapter has to be there when someone switches to the text.
pub const CHAPTER_PROGRESS_THRESHOLD_MS: i64 = 5000;
/// How much of a track has to be heard before it counts as a play.
pub const TRACK_PLAY_THRESHOLD_MS: i64 = 30000;
/// What everything else needs before progress is recorded, and how close to the end counts as
/// watched.
const MINUTE_MS: i64 = 60000;

/// Writes the watch status of every listener for a heartbeat on `item`. Only the owner ever
/// reports progress, so the ones listening along get theirs written here too.
pub(crate) async fn record(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    progress_in_milliseconds: i64,
    listeners: &[Uuid],
    item: &PlayQueueItem,
    queue: &PlayQueue,
) -> Result<()> {
    let media_type: MediaType = enums::parse(&item.r#type)?;
    let minimum =
        if media_type == MediaType::Chapter { CHAPTER_PROGRESS_THRESHOLD_MS } else { MINUTE_MS };
    let chosen = chosen_file_of(item, queue);
    for &listener in listeners {
        if progress_in_milliseconds > minimum {
            match media_type {
                MediaType::Episode => episode(conn, seams, progress_in_milliseconds, listener, item, chosen).await?,
                MediaType::Movie => movie(conn, seams, progress_in_milliseconds, listener, item, chosen).await?,
                MediaType::Chapter => chapter(conn, seams, progress_in_milliseconds, listener, item).await?,
                MediaType::PodcastEpisode => {
                    podcast_episode(conn, seams, progress_in_milliseconds, listener, item).await?
                }
                _ => {}
            }
        }
        // Many tracks are barely longer than a minute, so they have a threshold of their own.
        if media_type == MediaType::Track {
            track(conn, seams, progress_in_milliseconds, listener, item).await?;
        }
    }
    Ok(())
}

/// The file the playing client reported for this item; `None` when it is not the current item
/// or none was reported.
pub fn chosen_file_of(item: &PlayQueueItem, queue: &PlayQueue) -> Option<Uuid> {
    if queue.current_item == Some(item.id) { queue.current_media_file_id } else { None }
}

async fn track(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    progress: i64,
    listener: Uuid,
    item: &PlayQueueItem,
) -> Result<()> {
    let Some(track_id) = item.track_entity_id else { return Ok(()) };
    if !media::exists(conn, "track_entity", track_id).await? {
        return Ok(());
    }
    let files = media::files_by(conn, "track_entity_id", track_id).await?;
    // Half the track when it is shorter than a minute.
    let threshold = files
        .first()
        .map_or(TRACK_PLAY_THRESHOLD_MS, |file| TRACK_PLAY_THRESHOLD_MS.min(file.duration_in_milliseconds / 2));
    if progress > threshold {
        let status = seams.watch_statuses.get_or_create(conn, listener, item.id, WatchTarget::Track(track_id)).await?;
        write(conn, seams, status, progress, end_of_first(&files)).await?;
    }
    Ok(())
}

async fn episode(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    progress: i64,
    listener: Uuid,
    item: &PlayQueueItem,
    chosen: Option<Uuid>,
) -> Result<()> {
    let Some(episode_id) = item.episode_entity_id else { return Ok(()) };
    if !media::exists(conn, "episode_entity", episode_id).await? {
        return Ok(());
    }
    let status = seams.watch_statuses.get_or_create(conn, listener, item.id, WatchTarget::Episode(episode_id)).await?;
    // Progress is a position in the file. An episode inside a multi-episode file ends where
    // its part ends, not where the file does: otherwise only the last episode of the file
    // could ever become watched. Of the file that is playing: another version of the episode
    // can be cut differently.
    let files = media::files_for_episode(conn, episode_id).await?;
    let end = match playing_file(&files, chosen) {
        None => 0,
        Some(file) => match media::segment_for(conn, file.id, episode_id).await? {
            Some((start, duration)) if duration > 0 => start + duration,
            _ => file.duration_in_milliseconds,
        },
    };
    write(conn, seams, status, progress, end).await
}

async fn movie(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    progress: i64,
    listener: Uuid,
    item: &PlayQueueItem,
    chosen: Option<Uuid>,
) -> Result<()> {
    let Some(movie_id) = item.movie_entity_id else { return Ok(()) };
    if !media::exists(conn, "movie_entity", movie_id).await? {
        return Ok(());
    }
    let status = seams.watch_statuses.get_or_create(conn, listener, item.id, WatchTarget::Movie(movie_id)).await?;
    let files = media::files_by(conn, "movie_entity_id", movie_id).await?;
    let end = playing_file(&files, chosen).map_or(0, |file| file.duration_in_milliseconds);
    write(conn, seams, status, progress, end).await
}

async fn chapter(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    progress: i64,
    listener: Uuid,
    item: &PlayQueueItem,
) -> Result<()> {
    let Some(chapter_id) = item.chapter_entity_id else { return Ok(()) };
    if !media::exists(conn, "chapter_entity", chapter_id).await? {
        return Ok(());
    }
    let status =
        seams.watch_statuses.get_or_create(conn, listener, chapter_id, WatchTarget::Chapter(chapter_id)).await?;
    let files = media::files_by(conn, "chapter_entity_id", chapter_id).await?;
    write(conn, seams, status, progress, end_of_first(&files)).await
}

async fn podcast_episode(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    progress: i64,
    listener: Uuid,
    item: &PlayQueueItem,
) -> Result<()> {
    let Some(episode_id) = item.podcast_episode_entity_id else { return Ok(()) };
    if !media::exists(conn, "podcast_episode_entity", episode_id).await? {
        return Ok(());
    }
    let status =
        seams.watch_statuses.get_or_create(conn, listener, item.id, WatchTarget::PodcastEpisode(episode_id)).await?;
    let files = media::files_by(conn, "podcast_episode_entity_id", episode_id).await?;
    write(conn, seams, status, progress, end_of_first(&files)).await
}

fn end_of_first(files: &[FileRef]) -> i64 {
    files.first().map_or(0, |file| file.duration_in_milliseconds)
}

/// An end of 0 is an unknown one: progress is recorded and watched is left as it is.
async fn write(
    conn: &mut PgConnection,
    seams: &Seams<'_>,
    mut status: WatchStatus,
    progress: i64,
    end_of_item: i64,
) -> Result<()> {
    // Within a minute of the end counts as watched, and so does past it: playback of a
    // multi-episode file runs across the boundary of an episode.
    let watched = if end_of_item > 0 { end_of_item - progress < MINUTE_MS } else { status.watched };
    // A heartbeat that changes nothing (a paused player) must not move "last played".
    if status.progress_in_milliseconds != Some(progress) || status.watched != watched {
        status.progress_in_milliseconds = Some(progress);
        status.watched = watched;
        status.date_updated = now();
        sqlx::query(
            "update watch_status_entity set progress_in_milliseconds = $2, watched = $3, date_updated = $4
             where id = $1",
        )
        .bind(status.id)
        .bind(progress)
        .bind(watched)
        .bind(status.date_updated)
        .execute(&mut *conn)
        .await?;
    }
    // Finishing an episode here is what makes the next one show up in the user's list.
    seams.continue_watching.on_watch_status_changed(conn, &status).await
}
