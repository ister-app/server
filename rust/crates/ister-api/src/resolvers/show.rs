//! Shows: the grid of a library, one show, and what hangs under a show.

use ister_db::rows::{Episode, Image, Metadata, Season, Show};
use uuid::Uuid;

use crate::resolvers::support::video_browse::{
    self as browse, PageRequest, Sorting, allowed_libraries, ascending, children,
    may_access, parent_row, require_user, rows_in_order,
};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::optional_entity;
use crate::ApiResult;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("showById", show_by_id)
        .query("shows", shows)
        .field("Show", "episodes", episodes)
        .field("Show", "seasons", seasons)
        .field("Show", "related", related)
        .field("Show", "metadata", metadata)
        .field("Show", "images", images)
        .field("Image", "show", show_of_image);
}

async fn show_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let id: Uuid = call.arg("id")?;
    let show: Option<Show> =
        sqlx::query_as(ister_db::sql(format!("select {} from show_entity where id = $1", Show::COLUMNS)))
            .bind(id)
            .fetch_optional(&call.state.pool)
            .await?;
    let allowed = allowed_libraries(call.state, principal).await?;
    optional_entity(show.as_ref().filter(|show| may_access(&allowed, Some(show.library_entity_id))))
}

/// By name unless asked otherwise.
async fn shows(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let page = PageRequest::of(&call, 10, browse::MAX_PAGE_SIZE)?;
    let sorting = Sorting::of(&call, Sorting::Name)?;
    let ascending = ascending(&call, true)?;
    if let Some(filtered) = browse::filtered_page::<Show>(&call, principal, sorting, ascending, page).await? {
        return Ok(filtered);
    }
    let allowed = allowed_libraries(call.state, principal).await?;
    let Ok(libraries) = browse::scope(&allowed, call.opt("libraryId")?) else { return Ok(page.empty()) };
    browse::library_page::<Show>(&call.state.pool, Show::TABLE, Show::COLUMNS, libraries, sorting.column(), ascending, page)
        .await
}

async fn episodes(call: Call<'_, App>) -> ApiResult<Json> {
    let sql =
        format!("select {} from episode_entity where show_entity_id = any($1) order by number, id", Episode::COLUMNS);
    children::<Episode>(&call, "Show.episodes", sql, None, |row| Some(row.show_entity_id)).await
}

async fn seasons(call: Call<'_, App>) -> ApiResult<Json> {
    let sql =
        format!("select {} from season_entity where show_entity_id = any($1) order by number, id", Season::COLUMNS);
    children::<Season>(&call, "Show.seasons", sql, None, |row| Some(row.show_entity_id)).await
}

/// Shows of the same library that resemble this one, the best match first.
///
/// Shared keywords weigh heaviest (3 each, at most five of them count), then shared genres
/// (1.5 each, compared within one language because genre names are translated), then shared
/// cast members (1 each, at most three). Network, country of origin and a release year within
/// five years add half a point each, but only order shows that already share content. A show
/// that shares nothing is left out, so a show nothing is known about has no related shows
/// rather than arbitrary ones.
const RELATED: &str = "
    with me as (
        select s.id, s.library_entity_id, s.release_year,
               array_remove(string_to_array(lower(coalesce(s.keywords, '')), ', '), '') as kw,
               array_remove(string_to_array(lower(coalesce(s.networks, '')), ', '), '') as nets,
               array_remove(string_to_array(lower(coalesce(s.origin_country, '')), ', '), '') as countries
        from show_entity s
        where s.id = $1
    ),
    candidate as (
        select s.id, s.name, s.vote_average, s.release_year,
               array_remove(string_to_array(lower(coalesce(s.keywords, '')), ', '), '') as kw,
               array_remove(string_to_array(lower(coalesce(s.networks, '')), ', '), '') as nets,
               array_remove(string_to_array(lower(coalesce(s.origin_country, '')), ', '), '') as countries
        from show_entity s
        cross join me
        where s.library_entity_id = me.library_entity_id and s.id <> me.id
    ),
    genre_overlap as (
        select other.show_entity_id as show_id,
               max(cardinality(array(
                   select unnest(array_remove(string_to_array(lower(mine.genre), ', '), ''))
                   intersect
                   select unnest(array_remove(string_to_array(lower(other.genre), ', '), ''))))) as shared
        from metadata_entity mine
        join me on mine.show_entity_id = me.id
        join metadata_entity other on other.language = mine.language
                                  and other.show_entity_id is not null
                                  and other.show_entity_id <> me.id
        where mine.genre is not null and other.genre is not null
        group by other.show_entity_id
    ),
    cast_overlap as (
        select theirs.show_entity_id as show_id, count(distinct theirs.person_entity_id) as shared
        from credit_entity ours
        join me on ours.show_entity_id = me.id
        join credit_entity theirs on theirs.person_entity_id = ours.person_entity_id
                                 and theirs.show_entity_id is not null
                                 and theirs.show_entity_id <> me.id
        group by theirs.show_entity_id
    ),
    scored as (
        select c.id, c.name, c.vote_average,
               3.0 * least(cardinality(array(select unnest(c.kw) intersect select unnest(me.kw))), 5)
                 + 1.5 * coalesce(g.shared, 0)
                 + 1.0 * least(coalesce(ca.shared, 0), 3) as content_score,
               case when c.nets && me.nets then 0.5 else 0 end
                 + case when c.countries && me.countries then 0.5 else 0 end
                 + case when abs(c.release_year - me.release_year) <= 5 then 0.5 else 0 end as context_score
        from candidate c
        cross join me
        left join genre_overlap g on g.show_id = c.id
        left join cast_overlap ca on ca.show_id = c.id
    )
    select id from scored
    where content_score > 0
    order by content_score + context_score desc, vote_average desc nulls last, name asc, id
    limit $2";

/// Asked for on the page of one show, so every show fetches its own.
async fn related(call: Call<'_, App>) -> ApiResult<Json> {
    let id: Uuid = call.parent_field("id")?;
    let limit = call.opt::<i64>("limit")?.unwrap_or(15).clamp(1, 50);
    let pool = &call.state.pool;
    let ids: Vec<Uuid> = sqlx::query_scalar(RELATED).bind(id).bind(limit).fetch_all(pool).await?;
    rows_in_order::<Show>(pool, Show::TABLE, Show::COLUMNS, &ids).await
}

async fn metadata(call: Call<'_, App>) -> ApiResult<Json> {
    let sql = format!("select {} from metadata_entity where show_entity_id = any($1) order by id", Metadata::COLUMNS);
    children::<Metadata>(&call, "Show.metadata", sql, None, |row| row.show_entity_id).await
}

async fn images(call: Call<'_, App>) -> ApiResult<Json> {
    let sql = format!("select {} from image_entity where show_entity_id = any($1) order by id", Image::COLUMNS);
    children::<Image>(&call, "Show.images", sql, None, |row| row.show_entity_id).await
}

async fn show_of_image(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Show>(&call, Show::TABLE, Show::COLUMNS, "showEntityId").await
}
