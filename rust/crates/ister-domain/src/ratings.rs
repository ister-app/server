//! A user's own rating of a movie, show, episode, album, track, book, podcast or game.

use chrono::Utc;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::enums::RatingMediaType;
use crate::error::{DomainError, Result};
use crate::users::{self, Caller};

impl RatingMediaType {
    /// The table of the rated thing, the column of `rating_entity` that points at it, and what
    /// it is called when it is missing.
    fn target(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Movie => ("movie_entity", "movie_entity_id", "Movie"),
            Self::Show => ("show_entity", "show_entity_id", "Show"),
            Self::Episode => ("episode_entity", "episode_entity_id", "Episode"),
            Self::Album => ("album_entity", "album_entity_id", "Album"),
            Self::Track => ("track_entity", "track_entity_id", "Track"),
            Self::Book => ("book_entity", "book_entity_id", "Book"),
            Self::Podcast => ("podcast_entity", "podcast_entity_id", "Podcast"),
            Self::Game => ("game_entity", "game_entity_id", "Game"),
        }
    }
}

/// Sets, changes or (with `None`) clears the caller's rating. A rating is 1 to 10.
pub async fn set_rating(
    conn: &mut PgConnection,
    caller: &Caller,
    media_type: RatingMediaType,
    media_id: Uuid,
    rating: Option<i32>,
) -> Result<()> {
    if rating.is_some_and(|value| !(1..=10).contains(&value)) {
        return Err(DomainError::Invalid("Rating must be between 1 and 10, or null to clear it.".into()));
    }
    let user = users::get_or_create(conn, caller).await?;
    let (table, column, kind) = media_type.target();
    let exists: bool = sqlx::query_scalar(ister_db::sql(format!("select exists (select 1 from {table} where id = $1)")))
        .bind(media_id)
        .fetch_one(&mut *conn)
        .await?;
    if !exists {
        return Err(DomainError::not_found(kind, media_id));
    }
    let existing: Option<(Uuid, i32)> = sqlx::query_as(ister_db::sql(format!(
        "select id, value from rating_entity where user_entity_id = $1 and {column} = $2"
    )))
    .bind(user.id)
    .bind(media_id)
    .fetch_optional(&mut *conn)
    .await?;
    match (rating, existing) {
        (None, Some((id, _))) => {
            sqlx::query("delete from rating_entity where id = $1").bind(id).execute(conn).await?;
        }
        (None, None) => {}
        (Some(value), Some((_, old))) if old == value => {}
        (Some(value), Some((id, _))) => {
            sqlx::query("update rating_entity set value = $2, date_updated = $3 where id = $1")
                .bind(id)
                .bind(value)
                .bind(Utc::now())
                .execute(conn)
                .await?;
        }
        (Some(value), None) => {
            sqlx::query(ister_db::sql(format!(
                "insert into rating_entity (id, date_created, date_updated, user_entity_id, {column}, value)
                 values ($1, $2, $2, $3, $4, $5)"
            )))
            .bind(Uuid::new_v4())
            .bind(Utc::now())
            .bind(user.id)
            .bind(media_id)
            .bind(value)
            .execute(conn)
            .await?;
        }
    }
    Ok(())
}
