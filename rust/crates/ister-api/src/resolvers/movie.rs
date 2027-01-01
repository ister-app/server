//! Movies: the grid of a library, one movie, and what hangs under a movie.

use ister_db::rows::{Image, MediaFile, Metadata, Movie, WatchStatus};
use uuid::Uuid;

use super::support::video_browse::{
    self as browse, PageRequest, Sorting, allowed_libraries, ascending, children,
    may_access, prefixed, require_user, signed_in,
};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::optional_entity;
use crate::ApiResult;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("movies", movies)
        .query("movieById", movie_by_id)
        .field("Movie", "metadata", metadata)
        .field("Movie", "images", images)
        .field("Movie", "watchStatus", watch_status)
        .field("Movie", "mediaFile", media_file);
}

/// Newest first unless asked otherwise.
async fn movies(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let page = PageRequest::of(&call, 10, browse::MAX_PAGE_SIZE)?;
    let sorting = Sorting::of(&call, Sorting::DateCreated)?;
    let ascending = ascending(&call, false)?;
    if let Some(filtered) = browse::filtered_page::<Movie>(&call, principal, sorting, ascending, page).await? {
        return Ok(filtered);
    }
    let allowed = allowed_libraries(call.state, principal).await?;
    let Ok(libraries) = browse::scope(&allowed, call.opt("libraryId")?) else { return Ok(page.empty()) };
    browse::library_page::<Movie>(
        &call.state.pool,
        Movie::TABLE,
        Movie::COLUMNS,
        libraries,
        sorting.column(),
        ascending,
        page,
    )
    .await
}

async fn movie_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let id: Uuid = call.arg("id")?;
    let movie: Option<Movie> =
        sqlx::query_as(ister_db::sql(format!("select {} from movie_entity where id = $1", Movie::COLUMNS)))
            .bind(id)
            .fetch_optional(&call.state.pool)
            .await?;
    let allowed = allowed_libraries(call.state, principal).await?;
    optional_entity(movie.as_ref().filter(|movie| may_access(&allowed, Some(movie.library_entity_id))))
}

async fn metadata(call: Call<'_, App>) -> ApiResult<Json> {
    let sql = format!("select {} from metadata_entity where movie_entity_id = any($1) order by id", Metadata::COLUMNS);
    children::<Metadata>(&call, "Movie.metadata", sql, None, |row| row.movie_entity_id).await
}

async fn images(call: Call<'_, App>) -> ApiResult<Json> {
    let sql = format!("select {} from image_entity where movie_entity_id = any($1) order by id", Image::COLUMNS);
    children::<Image>(&call, "Movie.images", sql, None, |row| row.movie_entity_id).await
}

/// The caller's own plays of the movie, the last one first.
async fn watch_status(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = signed_in(&call)?;
    let sql = format!(
        "select {} from watch_status_entity w join user_entity u on u.id = w.user_entity_id
         where w.movie_entity_id = any($1) and u.external_id = $2 order by w.date_updated desc",
        prefixed(WatchStatus::COLUMNS, "w")
    );
    children::<WatchStatus>(&call, "Movie.watchStatus", sql, Some(&principal.subject), |row| row.movie_entity_id).await
}

/// In the order of their id: a client takes the first file of a movie that has several.
async fn media_file(call: Call<'_, App>) -> ApiResult<Json> {
    let sql = format!("select {} from media_file_entity where movie_entity_id = any($1) order by id", MediaFile::COLUMNS);
    children::<MediaFile>(&call, "Movie.mediaFile", sql, None, |row| row.movie_entity_id).await
}
