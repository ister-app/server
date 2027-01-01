//! Series of books and comics, and the direction the caller reads one in.

use std::collections::HashMap;

use ister_db::rows::{Book, Image, Person, Series};
use ister_domain::enums::{ReadingDirection, SortingEnum};
use ister_domain::preferences;
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

use super::support::media_common::{
    self as common, Browse, browse, domain_error, empty_page, find, load_children, load_images, load_metadata,
    load_parent_row, may_see, optional, page_args, prefixed, require_user, scope, signed_in, sort_args,
};
use crate::app::{self, App};
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::entity;
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("seriesById", series_by_id)
        .query("series", series)
        .mutation("setSeriesReadingDirection", set_reading_direction)
        .field("Series", "metadata", metadata)
        .field("Series", "images", images)
        .field("Series", "author", author)
        .field("Series", "books", books)
        .field("Series", "readingDirection", reading_direction)
        .field("Series", "userReadingDirection", user_reading_direction)
        .field("Series", "cover", cover);
}

async fn series_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let Some(series) = find::<Series>(&call.state.pool, call.arg("id")?).await? else { return Ok(Json::Null) };
    let allowed = common::allowed(call.state, principal).await?;
    optional(may_see(&allowed, series.library_entity_id).then_some(&series))
}

/// The grid of a comic library: series, not loose volumes.
async fn series(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let app = call.state;
    let paging = page_args(&call, 20)?;
    let (sorting, ascending) = sort_args(&call)?;
    let order = match sorting {
        SortingEnum::Name => "name",
        SortingEnum::DateCreated => "date_created",
        // A series has a start year and nothing that is called a release year.
        SortingEnum::ReleaseYear => return Err(ApiError::internal(anyhow::anyhow!("a series has no release year"))),
    };
    let allowed = common::allowed(app, principal).await?;
    let Some(libraries) = scope(&allowed, call.opt("libraryId")?) else { return Ok(empty_page(paging.0, paging.1)) };
    browse::<Series>(&app.pool, Browse::new(libraries, order, ascending, paging)).await
}

/// No direction takes the caller's choice away, so that the series' own applies again.
async fn set_reading_direction(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let series_id: Uuid = call.arg("seriesId")?;
    let direction = call
        .opt::<String>("direction")?
        .map(|name| ReadingDirection::parse(&name).ok_or_else(|| ApiError::bad_request("Invalid argument")))
        .transpose()?;
    let mut transaction = call.state.pool.begin().await?;
    preferences::set_reading_direction(&mut transaction, &app::caller(principal), series_id, direction)
        .await
        .map_err(domain_error)?;
    transaction.commit().await?;
    Ok(json!(true))
}

async fn metadata(call: Call<'_, App>) -> ApiResult<Json> {
    load_metadata(&call, "Series.metadata", "series_entity_id").await
}

async fn images(call: Call<'_, App>) -> ApiResult<Json> {
    load_images(&call, "Series.images", "series_entity_id").await
}

async fn author(call: Call<'_, App>) -> ApiResult<Json> {
    load_parent_row::<Person>(&call, "personEntityId").await
}

/// In the order of the series; a book whose place is not known comes last.
async fn books(call: Call<'_, App>) -> ApiResult<Json> {
    const ORDER: &str = "series_index asc nulls last, name asc, id asc";
    load_children::<Book>(&call, "Series.books", "series_entity_id", ORDER).await
}

/// The direction the caller chose for this series; null when they chose none.
async fn chosen_direction(call: &Call<'_, App>) -> ApiResult<Json> {
    let pool = &call.state.pool;
    let external_id = signed_in(call)?.subject.as_str();
    call.batch
        .load("Series.userReadingDirection", call.parent_field::<Uuid>("id")?, |ids| async move {
            let rows: Vec<(Uuid, String)> = sqlx::query_as(
                "select p.series_entity_id, p.reading_direction from user_series_preference p
                 join user_entity u on u.id = p.user_entity_id
                 where u.external_id = $1 and p.series_entity_id = any($2)",
            )
            .bind(external_id)
            .bind(&ids)
            .fetch_all(pool)
            .await?;
            Ok(rows.into_iter().map(|(series, direction)| (series, json!(direction))).collect::<HashMap<_, _>>())
        })
        .await
}

/// The caller's choice, else what was detected for the series, else left to right.
async fn reading_direction(call: Call<'_, App>) -> ApiResult<Json> {
    let direction = |value: Option<String>| value.as_deref().and_then(ReadingDirection::parse);
    let chosen = direction(chosen_direction(&call).await?.as_str().map(str::to_string));
    let detected = direction(call.parent_field("defaultReadingDirection")?);
    Ok(json!(preferences::resolve_reading_direction(chosen, detected).as_str()))
}

async fn user_reading_direction(call: Call<'_, App>) -> ApiResult<Json> {
    chosen_direction(&call).await
}

/// The series' own cover (the one an admin selected first), else the cover of its first book.
async fn cover(call: Call<'_, App>) -> ApiResult<Json> {
    let pool = &call.state.pool;
    call.batch
        .load("Series.cover", call.parent_field::<Uuid>("id")?, |ids| async move {
            let mut covers = HashMap::new();
            let own: Vec<Image> = sqlx::query_as(ister_db::sql(format!(
                "select distinct on (series_entity_id) {} from image_entity
                 where series_entity_id = any($1) and type = 'COVER'
                 order by series_entity_id, selected desc, id asc",
                Image::COLUMNS
            )))
            .bind(&ids)
            .fetch_all(pool)
            .await?;
            for image in own {
                if let Some(series) = image.series_entity_id {
                    covers.insert(series, entity(&image)?);
                }
            }
            let without: Vec<Uuid> = ids.into_iter().filter(|id| !covers.contains_key(id)).collect();
            if without.is_empty() {
                return Ok(covers);
            }
            let of_books = sqlx::query(ister_db::sql(format!(
                "select distinct on (b.series_entity_id) b.series_entity_id as of_series, {}
                 from book_entity b join image_entity i on i.book_entity_id = b.id
                 where b.series_entity_id = any($1) and i.type = 'COVER'
                 order by b.series_entity_id, b.series_index asc nulls last, b.name asc, b.id asc, i.id asc",
                prefixed("i", Image::COLUMNS)
            )))
            .bind(&without)
            .fetch_all(pool)
            .await?;
            for row in of_books {
                let series: Uuid = sqlx::Row::try_get(&row, "of_series")?;
                covers.insert(series, entity(&Image::from_row(&row)?)?);
            }
            Ok(covers)
        })
        .await
}
