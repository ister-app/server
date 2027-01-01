//! Who plays in a movie, a show or an episode, and what a credit points back at.

use ister_db::rows::{Credit, Episode, Movie, Person, Show};
use uuid::Uuid;

use super::support::video_browse::{
    self as browse, PageRequest, allowed_libraries, children, may_access, parent_row, require_user,
};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::entities;
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("cast", cast)
        .field("Movie", "cast", movie_cast)
        .field("Show", "cast", show_cast)
        .field("Episode", "cast", episode_cast)
        .field("Credit", "person", person)
        .field("Credit", "movie", movie)
        .field("Credit", "show", show)
        .field("Credit", "episode", episode);
}

/// The order of a cast list: as billed, those without a place last.
const BILLING: &str = "cast_order asc nulls last, id";

/// The cast of exactly one movie, show or episode, a page at a time.
async fn cast(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let show: Option<Uuid> = call.opt("showId")?;
    let movie: Option<Uuid> = call.opt("movieId")?;
    let episode: Option<Uuid> = call.opt("episodeId")?;
    // Which column of a credit is asked about, and how to find the library of what it names.
    let (column, id, library_of) = match (show, movie, episode) {
        (Some(id), None, None) => ("show_entity_id", id, "select library_entity_id from show_entity where id = $1"),
        (None, Some(id), None) => ("movie_entity_id", id, "select library_entity_id from movie_entity where id = $1"),
        (None, None, Some(id)) => (
            "episode_entity_id",
            id,
            "select s.library_entity_id from episode_entity e join show_entity s on s.id = e.show_entity_id
             where e.id = $1",
        ),
        _ => return Err(ApiError::bad_request("Exactly one of showId, movieId or episodeId must be provided.")),
    };
    let page = PageRequest::of(&call, 20, browse::MAX_PAGE_SIZE)?;
    let pool = &call.state.pool;
    let library: Option<Uuid> = sqlx::query_scalar(library_of).bind(id).fetch_optional(pool).await?;
    if !may_access(&allowed_libraries(call.state, principal).await?, library) {
        return Ok(page.empty());
    }
    let credits: Vec<Credit> = sqlx::query_as(ister_db::sql(format!(
        "select {} from credit_entity where {column} = $1 order by {BILLING} limit $2 offset $3",
        Credit::COLUMNS
    )))
    .bind(id)
    .bind(page.size)
    .bind(page.offset())
    .fetch_all(pool)
    .await?;
    let total: i64 = sqlx::query_scalar(ister_db::sql(format!("select count(*) from credit_entity where {column} = $1")))
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok(page.json(entities(&credits)?, total))
}

fn cast_of(column: &str) -> String {
    format!("select {} from credit_entity where {column} = any($1) order by {BILLING}", Credit::COLUMNS)
}

async fn movie_cast(call: Call<'_, App>) -> ApiResult<Json> {
    children::<Credit>(&call, "Movie.cast", cast_of("movie_entity_id"), None, |row| row.movie_entity_id).await
}

async fn show_cast(call: Call<'_, App>) -> ApiResult<Json> {
    children::<Credit>(&call, "Show.cast", cast_of("show_entity_id"), None, |row| row.show_entity_id).await
}

async fn episode_cast(call: Call<'_, App>) -> ApiResult<Json> {
    children::<Credit>(&call, "Episode.cast", cast_of("episode_entity_id"), None, |row| row.episode_entity_id).await
}

async fn person(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Person>(&call, Person::TABLE, Person::COLUMNS, "personEntityId").await
}

async fn movie(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Movie>(&call, Movie::TABLE, Movie::COLUMNS, "movieEntityId").await
}

async fn show(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Show>(&call, Show::TABLE, Show::COLUMNS, "showEntityId").await
}

async fn episode(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Episode>(&call, Episode::TABLE, Episode::COLUMNS, "episodeEntityId").await
}
