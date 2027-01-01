//! The libraries a caller may see, and how they like each of them sorted.

use std::collections::HashMap;

use ister_db::rows::Library;
use ister_domain::enums::{SortingEnum, SortingOrder};
use ister_domain::preferences::{self, DEFAULT_SORTING, DEFAULT_SORTING_ORDER};
use serde_json::json;
use uuid::Uuid;

use super::support::video_browse::{allowed_libraries, domain_error, may_access, require_user, signed_in};
use crate::app::{self, App};
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::entities;
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("libraries", libraries)
        .mutation("setLibrarySorting", set_library_sorting)
        .field("Library", "sorting", sorting)
        .field("Library", "sortingOrder", sorting_order);
}

async fn libraries(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let allowed = allowed_libraries(call.state, principal).await?;
    let rows: Vec<Library> =
        sqlx::query_as(ister_db::sql(format!("select {} from library_entity order by date_created, id", Library::COLUMNS)))
            .fetch_all(&call.state.pool)
            .await?;
    let visible: Vec<Library> = rows.into_iter().filter(|library| may_access(&allowed, Some(library.id))).collect();
    entities(&visible)
}

/// False for a library the caller may not see.
async fn set_library_sorting(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let library: Uuid = call.arg("libraryId")?;
    let sorting = SortingEnum::parse(&call.arg::<String>("sorting")?);
    let order = SortingOrder::parse(&call.arg::<String>("sortingOrder")?);
    let (Some(sorting), Some(order)) = (sorting, order) else { return Err(ApiError::bad_request("Invalid argument")) };
    if !may_access(&allowed_libraries(call.state, principal).await?, Some(library)) {
        return Ok(json!(false));
    }
    let mut transaction = call.state.pool.begin().await?;
    preferences::set_sorting(&mut transaction, &app::caller(principal), library, sorting, order)
        .await
        .map_err(domain_error)?;
    transaction.commit().await?;
    Ok(json!(true))
}

/// What the caller chose for the library of this call; the default where they chose nothing.
async fn preference(call: &Call<'_, App>) -> ApiResult<(String, String)> {
    let principal = signed_in(call)?;
    let library: Uuid = call.parent_field("id")?;
    let pool = &call.state.pool;
    let chosen = call
        .batch
        .load("Library.preference", library, |libraries| async move {
            let rows: Vec<(Uuid, String, String)> = sqlx::query_as(
                "select p.library_entity_id, p.sorting, p.sorting_order
                 from user_library_preference p join user_entity u on u.id = p.user_entity_id
                 where p.library_entity_id = any($1) and u.external_id = $2",
            )
            .bind(libraries)
            .bind(&principal.subject)
            .fetch_all(pool)
            .await?;
            Ok(rows.into_iter().map(|(library, sorting, order)| (library, json!([sorting, order]))).collect::<HashMap<_, _>>())
        })
        .await?;
    Ok(match (chosen[0].as_str(), chosen[1].as_str()) {
        (Some(sorting), Some(order)) => (sorting.to_string(), order.to_string()),
        _ => (DEFAULT_SORTING.as_str().to_string(), DEFAULT_SORTING_ORDER.as_str().to_string()),
    })
}

async fn sorting(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(preference(&call).await?.0))
}

async fn sorting_order(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(preference(&call).await?.1))
}
