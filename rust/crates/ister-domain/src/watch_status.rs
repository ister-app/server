//! The row that holds how far a user got in something.
//!
//! What a row is keyed by differs per kind of media: a movie, episode, podcast episode or track
//! has one row per play queue item (a replay is a new row), a chapter, a book and a game have
//! one row per user, whose `play_queue_item_id` is the id of the thing itself.

use chrono::Utc;
use ister_db::rows::WatchStatus;
use sqlx::PgConnection;
use uuid::Uuid;

/// What a watch status is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    Movie(Uuid),
    Episode(Uuid),
    PodcastEpisode(Uuid),
    Track(Uuid),
    Chapter(Uuid),
    Book(Uuid),
    Game(Uuid),
}

impl Subject {
    fn column(self) -> &'static str {
        match self {
            Self::Movie(_) => "movie_entity_id",
            Self::Episode(_) => "episode_entity_id",
            Self::PodcastEpisode(_) => "podcast_episode_entity_id",
            Self::Track(_) => "track_entity_id",
            Self::Chapter(_) => "chapter_entity_id",
            Self::Book(_) => "book_entity_id",
            Self::Game(_) => "game_entity_id",
        }
    }

    fn id(self) -> Uuid {
        match self {
            Self::Movie(id)
            | Self::Episode(id)
            | Self::PodcastEpisode(id)
            | Self::Track(id)
            | Self::Chapter(id)
            | Self::Book(id)
            | Self::Game(id) => id,
        }
    }

    /// Whether there is one row per user, whatever queue it was played from.
    fn one_per_user(self) -> bool {
        matches!(self, Self::Chapter(_) | Self::Book(_) | Self::Game(_))
    }
}

/// The user's row for a movie or an episode played from this queue item.
pub async fn get_or_create(
    conn: &mut PgConnection,
    user_id: Uuid,
    play_queue_item_id: Uuid,
    episode_id: Option<Uuid>,
    movie_id: Option<Uuid>,
) -> sqlx::Result<WatchStatus> {
    // By whichever is set. Looking a movie up through the episode column compares with null,
    // which matches nothing, and made a fresh row on every heartbeat.
    let found = match (episode_id, movie_id) {
        (Some(episode_id), _) => find(conn, user_id, Some(play_queue_item_id), Subject::Episode(episode_id)).await?,
        (None, Some(movie_id)) => find(conn, user_id, Some(play_queue_item_id), Subject::Movie(movie_id)).await?,
        (None, None) => None,
    };
    if let Some(found) = found {
        return Ok(found);
    }
    insert(conn, user_id, play_queue_item_id, &[("episode_entity_id", episode_id), ("movie_entity_id", movie_id)]).await
}

/// Listening progress of an audiobook chapter. Not tied to a play queue item: the reader writes
/// this position too, and clients expect a single row per chapter.
pub async fn get_or_create_for_chapter(
    conn: &mut PgConnection,
    user_id: Uuid,
    chapter_id: Uuid,
) -> sqlx::Result<WatchStatus> {
    get_or_create_for(conn, user_id, chapter_id, Subject::Chapter(chapter_id)).await
}

pub async fn get_or_create_for_podcast_episode(
    conn: &mut PgConnection,
    user_id: Uuid,
    play_queue_item_id: Uuid,
    podcast_episode_id: Uuid,
) -> sqlx::Result<WatchStatus> {
    get_or_create_for(conn, user_id, play_queue_item_id, Subject::PodcastEpisode(podcast_episode_id)).await
}

/// A play of a music track. Replaying a track (a new queue item) makes a new row, so a user's
/// play count of a track is their number of rows.
pub async fn get_or_create_for_track(
    conn: &mut PgConnection,
    user_id: Uuid,
    play_queue_item_id: Uuid,
    track_id: Uuid,
) -> sqlx::Result<WatchStatus> {
    get_or_create_for(conn, user_id, play_queue_item_id, Subject::Track(track_id)).await
}

/// A game's single row per user: last played (`date_updated`) and accumulated play time.
pub async fn get_or_create_for_game(conn: &mut PgConnection, user_id: Uuid, game_id: Uuid) -> sqlx::Result<WatchStatus> {
    get_or_create_for(conn, user_id, game_id, Subject::Game(game_id)).await
}

/// The reading position in an epub. Reading has no play queue, so there is one row per user
/// per book.
pub async fn get_or_create_for_book(conn: &mut PgConnection, user_id: Uuid, book_id: Uuid) -> sqlx::Result<WatchStatus> {
    get_or_create_for(conn, user_id, book_id, Subject::Book(book_id)).await
}

async fn get_or_create_for(
    conn: &mut PgConnection,
    user_id: Uuid,
    play_queue_item_id: Uuid,
    subject: Subject,
) -> sqlx::Result<WatchStatus> {
    let item = (!subject.one_per_user()).then_some(play_queue_item_id);
    if let Some(found) = find(conn, user_id, item, subject).await? {
        return Ok(found);
    }
    insert(conn, user_id, play_queue_item_id, &[(subject.column(), Some(subject.id()))]).await
}

/// The user's row for the subject; of one play queue item when one is given.
pub async fn find(
    conn: &mut PgConnection,
    user_id: Uuid,
    play_queue_item_id: Option<Uuid>,
    subject: Subject,
) -> sqlx::Result<Option<WatchStatus>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from watch_status_entity
         where user_entity_id = $1 and {} = $2 and ($3::uuid is null or play_queue_item_id = $3)
         limit 1",
        WatchStatus::COLUMNS,
        subject.column()
    )))
    .bind(user_id)
    .bind(subject.id())
    .bind(play_queue_item_id)
    .fetch_optional(conn)
    .await
}

pub async fn by_id(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<WatchStatus>> {
    sqlx::query_as(ister_db::sql(format!("select {} from watch_status_entity where id = $1", WatchStatus::COLUMNS)))
        .bind(id)
        .fetch_optional(conn)
        .await
}

async fn insert(
    conn: &mut PgConnection,
    user_id: Uuid,
    play_queue_item_id: Uuid,
    subjects: &[(&'static str, Option<Uuid>)],
) -> sqlx::Result<WatchStatus> {
    let mut columns = String::new();
    let mut values = String::new();
    for (index, (column, _)) in subjects.iter().enumerate() {
        columns.push_str(&format!(", {column}"));
        values.push_str(&format!(", ${}", index + 5));
    }
    let text = format!(
        "insert into watch_status_entity
           (id, date_created, date_updated, play_queue_item_id, user_entity_id, watched, progress_in_milliseconds,
            play_time_ms{columns})
         values ($1, $2, $2, $3, $4, false, 0, 0{values}) returning {}",
        WatchStatus::COLUMNS
    );
    let mut query = sqlx::query_as(ister_db::sql(text))
        .bind(Uuid::new_v4())
        .bind(Utc::now())
        .bind(play_queue_item_id)
        .bind(user_id);
    for (_, id) in subjects {
        query = query.bind(*id);
    }
    query.fetch_one(conn).await
}
