//! The caller's own rating of a movie, show, episode, album, track, book, podcast or game.

use std::collections::HashMap;

use ister_domain::enums::RatingMediaType;
use ister_domain::ratings;
use serde_json::json;
use uuid::Uuid;

use super::support::video_browse::{allowed_libraries, domain_error, may_access, require_user, signed_in};
use crate::app::{self, App};
use crate::gql::{Call, Json, Resolvers};
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .mutation("setRating", set_rating)
        .field("Movie", "rating", movie_rating)
        .field("Game", "rating", game_rating)
        .field("Show", "rating", show_rating)
        .field("Episode", "rating", episode_rating)
        .field("Album", "rating", album_rating)
        .field("Track", "rating", track_rating)
        .field("Book", "rating", book_rating)
        .field("Podcast", "rating", podcast_rating);
}

/// The library of what is rated: an episode is in the library of its show, a track in that
/// of its album.
fn library_of(media_type: RatingMediaType) -> &'static str {
    match media_type {
        RatingMediaType::Movie => "select library_entity_id from movie_entity where id = $1",
        RatingMediaType::Show => "select library_entity_id from show_entity where id = $1",
        RatingMediaType::Episode => {
            "select s.library_entity_id from episode_entity e join show_entity s on s.id = e.show_entity_id
             where e.id = $1"
        }
        RatingMediaType::Album => "select library_entity_id from album_entity where id = $1",
        RatingMediaType::Track => {
            "select a.library_entity_id from track_entity t join album_entity a on a.id = t.album_entity_id
             where t.id = $1"
        }
        RatingMediaType::Book => "select library_entity_id from book_entity where id = $1",
        RatingMediaType::Podcast => "select library_entity_id from podcast_entity where id = $1",
        RatingMediaType::Game => "select library_entity_id from game_entity where id = $1",
    }
}

/// Sets, changes or (without a rating) clears the caller's rating. False for something that
/// is not there or that the caller may not see.
async fn set_rating(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let media_type = RatingMediaType::parse(&call.arg::<String>("mediaType")?)
        .ok_or_else(|| ApiError::bad_request("Invalid argument"))?;
    let media_id: Uuid = call.arg("mediaId")?;
    let rating: Option<i32> = call.opt("rating")?;
    let pool = &call.state.pool;
    let library: Option<Uuid> = sqlx::query_scalar(library_of(media_type)).bind(media_id).fetch_optional(pool).await?;
    if !may_access(&allowed_libraries(call.state, principal).await?, library) {
        return Ok(json!(false));
    }
    let mut transaction = pool.begin().await?;
    ratings::set_rating(&mut transaction, &app::caller(principal), media_type, media_id, rating)
        .await
        .map_err(domain_error)?;
    transaction.commit().await?;
    Ok(json!(true))
}

/// The caller's rating of the parent of this call, null when they gave none. `column` is the
/// column of a rating that points at the parent's kind.
async fn rating(call: &Call<'_, App>, name: &str, column: &'static str) -> ApiResult<Json> {
    let principal = signed_in(call)?;
    let id: Uuid = call.parent_field("id")?;
    let pool = &call.state.pool;
    call.batch
        .load(name, id, |ids| async move {
            let rows: Vec<(Uuid, i32)> = sqlx::query_as(ister_db::sql(format!(
                "select r.{column}, r.value from rating_entity r join user_entity u on u.id = r.user_entity_id
                 where r.{column} = any($1) and u.external_id = $2"
            )))
            .bind(ids)
            .bind(&principal.subject)
            .fetch_all(pool)
            .await?;
            Ok(rows.into_iter().map(|(id, value)| (id, json!(value))).collect::<HashMap<_, _>>())
        })
        .await
}

async fn movie_rating(call: Call<'_, App>) -> ApiResult<Json> {
    rating(&call, "Movie.rating", "movie_entity_id").await
}

async fn game_rating(call: Call<'_, App>) -> ApiResult<Json> {
    rating(&call, "Game.rating", "game_entity_id").await
}

async fn show_rating(call: Call<'_, App>) -> ApiResult<Json> {
    rating(&call, "Show.rating", "show_entity_id").await
}

async fn episode_rating(call: Call<'_, App>) -> ApiResult<Json> {
    rating(&call, "Episode.rating", "episode_entity_id").await
}

async fn album_rating(call: Call<'_, App>) -> ApiResult<Json> {
    rating(&call, "Album.rating", "album_entity_id").await
}

async fn track_rating(call: Call<'_, App>) -> ApiResult<Json> {
    rating(&call, "Track.rating", "track_entity_id").await
}

async fn book_rating(call: Call<'_, App>) -> ApiResult<Json> {
    rating(&call, "Book.rating", "book_entity_id").await
}

async fn podcast_rating(call: Call<'_, App>) -> ApiResult<Json> {
    rating(&call, "Podcast.rating", "podcast_entity_id").await
}
