//! The pages of ids a play queue is filled from, per kind of source.

use chrono::{DateTime, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::Result;

/// "By this artist": on the track, on its album, or among the track's credits. `$1` is the person.
macro_rules! by_person {
    () => {
        "(t.person_entity_id = $1 OR a.person_entity_id = $1
          OR EXISTS (SELECT 1 FROM track_credit_entity tc WHERE tc.track_entity_id = t.id AND tc.person_entity_id = $1))"
    };
}

/// A show's episodes in play order (season, episode).
pub(super) async fn show_ordered(conn: &mut PgConnection, show: Uuid, limit: i64, offset: i64) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT e.id FROM episode_entity e
         JOIN season_entity s ON e.season_entity_id = s.id
         WHERE e.show_entity_id = $1
         ORDER BY s.number, e.number, e.id
         LIMIT $2 OFFSET $3",
    )
    .bind(show)
    .bind(limit)
    .bind(offset)
    .fetch_all(conn)
    .await?)
}

/// A show's episodes in the random order the seed stands for.
pub(super) async fn show_shuffled(
    conn: &mut PgConnection,
    show: Uuid,
    seed: &str,
    exclude: Uuid,
    limit: i64,
    offset: i64,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT e.id FROM episode_entity e
         WHERE e.show_entity_id = $1 AND e.id <> $3
         ORDER BY md5(e.id::text || $2), e.id
         LIMIT $4 OFFSET $5",
    )
    .bind(show)
    .bind(seed)
    .bind(exclude)
    .bind(limit)
    .bind(offset)
    .fetch_all(conn)
    .await?)
}

/// An album's tracks in play order (disc, track).
pub(super) async fn album_ordered(conn: &mut PgConnection, album: Uuid, limit: i64, offset: i64) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT t.id FROM track_entity t
         WHERE t.album_entity_id = $1
         ORDER BY t.disc_number, t.number, t.id
         LIMIT $2 OFFSET $3",
    )
    .bind(album)
    .bind(limit)
    .bind(offset)
    .fetch_all(conn)
    .await?)
}

pub(super) async fn album_shuffled(
    conn: &mut PgConnection,
    album: Uuid,
    seed: &str,
    exclude: Uuid,
    limit: i64,
    offset: i64,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT t.id FROM track_entity t
         WHERE t.album_entity_id = $1 AND t.id <> $3
         ORDER BY md5(t.id::text || $2), t.id
         LIMIT $4 OFFSET $5",
    )
    .bind(album)
    .bind(seed)
    .bind(exclude)
    .bind(limit)
    .bind(offset)
    .fetch_all(conn)
    .await?)
}

pub(super) async fn library_movies_shuffled(
    conn: &mut PgConnection,
    library: Uuid,
    seed: &str,
    exclude: Uuid,
    limit: i64,
    offset: i64,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT m.id FROM movie_entity m
         WHERE m.library_entity_id = $1 AND m.id <> $3
         ORDER BY md5(m.id::text || $2), m.id
         LIMIT $4 OFFSET $5",
    )
    .bind(library)
    .bind(seed)
    .bind(exclude)
    .bind(limit)
    .bind(offset)
    .fetch_all(conn)
    .await?)
}

pub(super) async fn library_episodes_shuffled(
    conn: &mut PgConnection,
    library: Uuid,
    seed: &str,
    exclude: Uuid,
    limit: i64,
    offset: i64,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT e.id FROM episode_entity e
         JOIN show_entity s ON e.show_entity_id = s.id
         WHERE s.library_entity_id = $1 AND e.id <> $3
         ORDER BY md5(e.id::text || $2), e.id
         LIMIT $4 OFFSET $5",
    )
    .bind(library)
    .bind(seed)
    .bind(exclude)
    .bind(limit)
    .bind(offset)
    .fetch_all(conn)
    .await?)
}

pub(super) async fn library_tracks_shuffled(
    conn: &mut PgConnection,
    library: Uuid,
    seed: &str,
    exclude: Uuid,
    limit: i64,
    offset: i64,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT t.id FROM track_entity t
         JOIN album_entity a ON t.album_entity_id = a.id
         WHERE a.library_entity_id = $1 AND t.id <> $3
         ORDER BY md5(t.id::text || $2), t.id
         LIMIT $4 OFFSET $5",
    )
    .bind(library)
    .bind(seed)
    .bind(exclude)
    .bind(limit)
    .bind(offset)
    .fetch_all(conn)
    .await?)
}

/// A book's chapters in order.
pub(crate) async fn book_ordered(conn: &mut PgConnection, book: Uuid, limit: i64, offset: i64) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT c.id FROM chapter_entity c
         WHERE c.book_entity_id = $1
         ORDER BY c.number, c.id
         LIMIT $2 OFFSET $3",
    )
    .bind(book)
    .bind(limit)
    .bind(offset)
    .fetch_all(conn)
    .await?)
}

/// A podcast's episodes, newest first or (ascending) oldest first.
pub(super) async fn podcast_ordered(
    conn: &mut PgConnection,
    podcast: Uuid,
    ascending: bool,
    limit: i64,
    offset: i64,
) -> Result<Vec<Uuid>> {
    let query = if ascending {
        "SELECT e.id FROM podcast_episode_entity e
         WHERE e.podcast_entity_id = $1
         ORDER BY e.published_at ASC NULLS LAST, e.id
         LIMIT $2 OFFSET $3"
    } else {
        "SELECT e.id FROM podcast_episode_entity e
         WHERE e.podcast_entity_id = $1
         ORDER BY e.published_at DESC NULLS LAST, e.id
         LIMIT $2 OFFSET $3"
    };
    Ok(sqlx::query_scalar(query).bind(podcast).bind(limit).bind(offset).fetch_all(conn).await?)
}

/// A manual playlist's entries in play order, as the id of whatever each entry holds.
pub(crate) async fn playlist_ordered(
    conn: &mut PgConnection,
    playlist: Uuid,
    limit: i64,
    offset: i64,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(i.movie_entity_id, i.episode_entity_id, i.track_entity_id, i.book_entity_id, i.podcast_episode_entity_id)
         FROM playlist_item_entity i
         WHERE i.playlist_entity_id = $1
         ORDER BY i.position, i.id
         LIMIT $2 OFFSET $3",
    )
    .bind(playlist)
    .bind(limit)
    .bind(offset)
    .fetch_all(conn)
    .await?)
}

/// A manual playlist's entries in a seeded random order. Shuffled by entry, so something that
/// is in the playlist twice takes two places.
pub(crate) async fn playlist_shuffled(
    conn: &mut PgConnection,
    playlist: Uuid,
    seed: &str,
    exclude: Uuid,
    limit: i64,
    offset: i64,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(i.movie_entity_id, i.episode_entity_id, i.track_entity_id, i.book_entity_id, i.podcast_episode_entity_id)
         FROM playlist_item_entity i
         WHERE i.playlist_entity_id = $1
           AND COALESCE(i.movie_entity_id, i.episode_entity_id, i.track_entity_id, i.book_entity_id, i.podcast_episode_entity_id) <> $3
         ORDER BY md5(i.id::text || $2), i.id
         LIMIT $4 OFFSET $5",
    )
    .bind(playlist)
    .bind(seed)
    .bind(exclude)
    .bind(limit)
    .bind(offset)
    .fetch_all(conn)
    .await?)
}

/// What an artist ranking is asked with. `libraries` narrows it to the libraries the user may
/// see; `None` is all of them.
pub(super) struct Ranked<'a> {
    pub person: Uuid,
    pub external_id: &'a str,
    pub libraries: Option<&'a [Uuid]>,
    pub as_of: DateTime<Utc>,
    pub limit: i64,
    pub offset: i64,
}

/// The user's most played tracks of an artist. A play is a watch-status row; only the ones
/// made up to `as_of` count (by `date_created`: progress moves `date_updated`), so a queue
/// that pages through the ranking with its own creation time sees a frozen order.
pub(super) async fn artist_most_played(conn: &mut PgConnection, ranked: &Ranked<'_>) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(concat!(
        "SELECT t.id FROM track_entity t
         JOIN album_entity a ON t.album_entity_id = a.id
         JOIN watch_status_entity ws ON ws.track_entity_id = t.id AND ws.date_created <= $3
         JOIN user_entity u ON u.id = ws.user_entity_id AND u.external_id = $2
         WHERE ",
        by_person!(),
        " AND ($4::uuid[] IS NULL OR a.library_entity_id = ANY($4))
         GROUP BY t.id
         ORDER BY COUNT(ws.id) DESC, MAX(ws.date_updated) DESC, t.id
         LIMIT $5 OFFSET $6"
    ))
    .bind(ranked.person)
    .bind(ranked.external_id)
    .bind(ranked.as_of)
    .bind(ranked.libraries)
    .bind(ranked.limit)
    .bind(ranked.offset)
    .fetch_all(conn)
    .await?)
}

/// The user's most recently played tracks of an artist, counting plays up to `as_of`.
pub(super) async fn artist_recently_played(conn: &mut PgConnection, ranked: &Ranked<'_>) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(concat!(
        "SELECT t.id FROM track_entity t
         JOIN album_entity a ON t.album_entity_id = a.id
         JOIN watch_status_entity ws ON ws.track_entity_id = t.id AND ws.date_created <= $3
         JOIN user_entity u ON u.id = ws.user_entity_id AND u.external_id = $2
         WHERE ",
        by_person!(),
        " AND ($4::uuid[] IS NULL OR a.library_entity_id = ANY($4))
         GROUP BY t.id
         ORDER BY MAX(ws.date_updated) DESC, t.id
         LIMIT $5 OFFSET $6"
    ))
    .bind(ranked.person)
    .bind(ranked.external_id)
    .bind(ranked.as_of)
    .bind(ranked.libraries)
    .bind(ranked.limit)
    .bind(ranked.offset)
    .fetch_all(conn)
    .await?)
}

/// The user's highest rated tracks of an artist; the most recently rated wins a tie. A rating
/// changes in place, so this ranking cannot be frozen at a moment.
pub(super) async fn artist_highest_rated(conn: &mut PgConnection, ranked: &Ranked<'_>) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(concat!(
        "SELECT t.id FROM track_entity t
         JOIN album_entity a ON t.album_entity_id = a.id
         JOIN rating_entity r ON r.track_entity_id = t.id
         JOIN user_entity u ON u.id = r.user_entity_id AND u.external_id = $2
         WHERE ",
        by_person!(),
        " AND ($3::uuid[] IS NULL OR a.library_entity_id = ANY($3))
         ORDER BY r.value DESC, r.date_updated DESC, t.id
         LIMIT $4 OFFSET $5"
    ))
    .bind(ranked.person)
    .bind(ranked.external_id)
    .bind(ranked.libraries)
    .bind(ranked.limit)
    .bind(ranked.offset)
    .fetch_all(conn)
    .await?)
}

/// An artist's newest tracks by when they were added, up to `as_of`. Not per user.
pub(super) async fn artist_recently_added(conn: &mut PgConnection, ranked: &Ranked<'_>) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(concat!(
        "SELECT t.id FROM track_entity t
         JOIN album_entity a ON t.album_entity_id = a.id
         WHERE ",
        by_person!(),
        " AND ($2::uuid[] IS NULL OR a.library_entity_id = ANY($2))
           AND t.date_created <= $3
         ORDER BY t.date_created DESC, t.id
         LIMIT $4 OFFSET $5"
    ))
    .bind(ranked.person)
    .bind(ranked.libraries)
    .bind(ranked.as_of)
    .bind(ranked.limit)
    .bind(ranked.offset)
    .fetch_all(conn)
    .await?)
}

/// Every track an artist is on, added up to `as_of`, in a seeded random order.
pub(super) async fn artist_shuffled(
    conn: &mut PgConnection,
    ranked: &Ranked<'_>,
    seed: &str,
    exclude: Uuid,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(concat!(
        "SELECT t.id FROM track_entity t
         JOIN album_entity a ON t.album_entity_id = a.id
         WHERE ",
        by_person!(),
        " AND ($2::uuid[] IS NULL OR a.library_entity_id = ANY($2))
           AND t.date_created <= $3
           AND t.id <> $5
         ORDER BY md5(t.id::text || $4), t.id
         LIMIT $6 OFFSET $7"
    ))
    .bind(ranked.person)
    .bind(ranked.libraries)
    .bind(ranked.as_of)
    .bind(seed)
    .bind(exclude)
    .bind(ranked.limit)
    .bind(ranked.offset)
    .fetch_all(conn)
    .await?)
}

/// All episodes of a show in play order, to find where one of them is.
pub(super) async fn show_all(conn: &mut PgConnection, show: Uuid) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT e.id FROM episode_entity e
         LEFT JOIN season_entity s ON e.season_entity_id = s.id
         WHERE e.show_entity_id = $1
         ORDER BY s.number, e.number, e.id",
    )
    .bind(show)
    .fetch_all(conn)
    .await?)
}

/// All tracks of an album in play order.
pub(super) async fn album_all(conn: &mut PgConnection, album: Uuid) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT t.id FROM track_entity t WHERE t.album_entity_id = $1 ORDER BY t.disc_number, t.number, t.id",
    )
    .bind(album)
    .fetch_all(conn)
    .await?)
}

/// All chapters of a book in order.
pub(super) async fn book_all(conn: &mut PgConnection, book: Uuid) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar("SELECT c.id FROM chapter_entity c WHERE c.book_entity_id = $1 ORDER BY c.number, c.id")
        .bind(book)
        .fetch_all(conn)
        .await?)
}
