//! Filters the caller saved under a name.

use ister_domain::DomainError;
use ister_domain::enums::{FilterKind, SortingEnum, SortingOrder};
use ister_domain::saved_views::{self, SavedViewSpec};
use ister_playback::filter::{self, MediaFilter};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::support::playback_common::{domain_error, playback_error, stored_filter_tree, who};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::{entities, entity};
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("savedViews", views)
        .mutation("createSavedView", create)
        .mutation("updateSavedView", update)
        .mutation("deleteSavedView", delete)
        .field("SavedView", "libraryId", library_id)
        .field("SavedView", "filter", filter_of);
}

fn invalid_argument() -> ApiError {
    ApiError::bad_request("Invalid argument")
}

async fn views(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let library_id: Option<Uuid> = call.opt("libraryId")?;
    let kind = match call.opt::<String>("kind")? {
        Some(kind) => Some(FilterKind::parse(&kind).ok_or_else(invalid_argument)?),
        None => None,
    };
    let mut connection = call.state.pool.acquire().await.map_err(ApiError::internal)?;
    let views = saved_views::saved_views(&mut connection, &who.domain, library_id, kind).await;
    entities(&views.map_err(domain_error)?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    name: Option<String>,
    kind: String,
    library_id: Option<Uuid>,
    filter: MediaFilter,
    sorting: Option<String>,
    sorting_order: Option<String>,
}

fn spec(call: &Call<'_, App>) -> ApiResult<SavedViewSpec> {
    let input: Input = call.arg("input")?;
    Ok(SavedViewSpec {
        name: input.name,
        kind: FilterKind::parse(&input.kind).ok_or_else(invalid_argument)?,
        library_id: input.library_id,
        filter: filter::write_filter(&input.filter).map_err(playback_error)?,
        sorting: match input.sorting {
            Some(sorting) => Some(SortingEnum::parse(&sorting).ok_or_else(invalid_argument)?),
            None => None,
        },
        sorting_order: match input.sorting_order {
            Some(order) => Some(SortingOrder::parse(&order).ok_or_else(invalid_argument)?),
            None => None,
        },
    })
}

/// Whether the filter engine can run the stored filter for this kind.
fn validate(app: &App, kind: FilterKind, stored: &str) -> ister_domain::Result<()> {
    let invalid = |error: &dyn std::fmt::Display| DomainError::Invalid(error.to_string());
    let kind = ister_playback::enums::parse(kind.as_str()).map_err(|error| invalid(&error))?;
    let filter = filter::read_filter(stored).map_err(|error| invalid(&error))?;
    app.playback.filters.validate(kind, &filter).map_err(|error| match error {
        ister_query::Error::Database(error) => DomainError::Database(error),
        other => invalid(&other),
    })
}

async fn create(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let spec = spec(&call)?;
    let app = call.state;
    let mut tx = app.pool.begin().await?;
    let check = |kind, stored: &str| validate(app, kind, stored);
    let view =
        saved_views::create(&mut tx, &app.library_access, &who.domain, &spec, check).await.map_err(domain_error)?;
    tx.commit().await?;
    entity(&view)
}

async fn update(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let id: Uuid = call.arg("id")?;
    let spec = spec(&call)?;
    let app = call.state;
    let mut tx = app.pool.begin().await?;
    let check = |kind, stored: &str| validate(app, kind, stored);
    let view = saved_views::update(&mut tx, &app.library_access, &who.domain, id, &spec, check)
        .await
        .map_err(domain_error)?;
    tx.commit().await?;
    entity(&view)
}

async fn delete(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let id: Uuid = call.arg("id")?;
    let mut tx = call.state.pool.begin().await?;
    let deleted = saved_views::delete(&mut tx, &who.domain, id).await.map_err(domain_error)?;
    tx.commit().await?;
    Ok(json!(deleted))
}

async fn library_id(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(call.parent.get("libraryEntityId").cloned().unwrap_or(Json::Null))
}

async fn filter_of(call: Call<'_, App>) -> ApiResult<Json> {
    stored_filter_tree(&call.parent_field::<String>("filter")?)
}
