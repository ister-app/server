//! What the browse resolvers share: who may see which library, pages, and the batched loading
//! of rows by id and of the rows that hang under a parent.

use std::collections::HashMap;

use ister_db::rows::Library;
use ister_domain::DomainError;
use ister_domain::library_access::Allowed;
use ister_query::filter::{self, FilterEngine, FilterRow, FilterScope, MediaFilter, SortingEnum, SortingOrder};
use ister_web::{Principal, Role};
use serde::Serialize;
use serde_json::json;
use sqlx::postgres::PgRow;
use uuid::Uuid;

use crate::app::App;
use crate::gql::{Call, Json};
use crate::resolvers::entity;
use crate::{ApiError, ApiResult};

/// No page is ever larger than this, whatever a client asks for.
pub const MAX_PAGE_SIZE: i64 = 200;

/// A row that can be read from a query and handed to a client.
pub trait Row: for<'r> sqlx::FromRow<'r, PgRow> + Serialize + Send + Unpin {}

impl<T> Row for T where T: for<'r> sqlx::FromRow<'r, PgRow> + Serialize + Send + Unpin {}

/// For a field that is for users only; an admin who is no user, and a node, are refused.
pub fn require_user<'a>(call: &Call<'a, App>) -> ApiResult<&'a Principal> {
    match call.principal {
        None => Err(ApiError::Unauthorized),
        Some(principal) if principal.has(Role::User) => Ok(principal),
        Some(_) => Err(ApiError::Forbidden),
    }
}

/// For a field of a type that answers for the caller (their rating, their watch status): it
/// has no rule of its own, but nobody is nobody's caller.
pub fn signed_in<'a>(call: &Call<'a, App>) -> ApiResult<&'a Principal> {
    call.principal.ok_or(ApiError::Unauthorized)
}

/// The libraries the caller may see; `None` is all of them.
pub async fn allowed_libraries(app: &App, principal: &Principal) -> ApiResult<Allowed> {
    app.allowed_libraries(Some(principal)).await
}

/// No library is never accessible.
pub fn may_access(allowed: &Allowed, library_id: Option<Uuid>) -> bool {
    library_id.is_some_and(|id| allowed.as_ref().is_none_or(|ids| ids.contains(&id)))
}

/// The libraries a listing is narrowed to, for `($n::uuid[] is null or x = any($n))`: the one
/// asked for when the caller may see it, otherwise all the caller may see. `Err(())` when the
/// library asked for is not the caller's to see, which lists nothing.
pub fn scope(allowed: &Allowed, library_id: Option<Uuid>) -> Result<Option<Vec<Uuid>>, ()> {
    match library_id {
        Some(id) if may_access(allowed, Some(id)) => Ok(Some(vec![id])),
        Some(_) => Err(()),
        None => Ok(allowed.as_ref().map(|ids| ids.iter().copied().collect())),
    }
}

pub fn domain_error(error: DomainError) -> ApiError {
    match error {
        DomainError::Database(error) => ApiError::from(error),
        DomainError::NotFound(_) => ApiError::NotFound,
        DomainError::Invalid(message) => ApiError::BadRequest(message),
        DomainError::State(message) => ApiError::internal(anyhow::anyhow!(message)),
    }
}

/// `page` and `size` of a paged field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRequest {
    pub page: i64,
    pub size: i64,
}

impl PageRequest {
    /// A page before the first is the first; the size is kept between 1 and `max_size`.
    pub fn of(call: &Call<'_, App>, default_size: i64, max_size: i64) -> ApiResult<Self> {
        let page = call.opt::<i64>("page")?.unwrap_or(0).max(0);
        let size = call.opt::<i64>("size")?.unwrap_or(default_size).clamp(1, max_size);
        Ok(Self { page, size })
    }

    pub fn offset(&self) -> i64 {
        self.page * self.size
    }

    pub fn json(&self, content: Json, total: i64) -> Json {
        json!({
            "content": content,
            "totalElements": total,
            "totalPages": (total + self.size - 1) / self.size,
            "number": self.page,
            "size": self.size,
        })
    }

    pub fn empty(&self) -> Json {
        self.json(json!([]), 0)
    }
}

/// The page of a browse query that came with a `filter`, from the filter engine; `None` without
/// one, and the query lists its table as it is. A library the caller may not see lists
/// nothing, as it does without a filter.
pub async fn filtered_page<T: FilterRow + Serialize>(
    call: &Call<'_, App>,
    principal: &Principal,
    sorting: Sorting,
    ascending: bool,
    page: PageRequest,
) -> ApiResult<Option<Json>> {
    let Some(filter) = call.opt::<MediaFilter>("filter")? else { return Ok(None) };
    let library_id: Option<Uuid> = call.opt("libraryId")?;
    let allowed = allowed_libraries(call.state, principal).await?;
    if library_id.is_some() && !may_access(&allowed, library_id) {
        return Ok(Some(page.empty()));
    }
    let scope = FilterScope { allowed_library_ids: allowed, library_id, external_id: principal.subject.clone() };
    let sorting = match sorting {
        Sorting::DateCreated => SortingEnum::DateCreated,
        Sorting::Name => SortingEnum::Name,
        Sorting::ReleaseYear => SortingEnum::ReleaseYear,
    };
    let order = if ascending { SortingOrder::Ascending } else { SortingOrder::Descending };
    // Both are within the bounds of `PageRequest::of`, far inside an `i32`.
    let request = filter::PageRequest::of(page.page as i32, page.size as i32).map_err(query_error)?;
    let mut connection = call.state.pool.acquire().await.map_err(ApiError::internal)?;
    let found = FilterEngine::new()
        .page::<T>(&mut connection, &filter, Some(sorting), Some(order), &scope, request)
        .await
        .map_err(query_error)?;
    Ok(Some(page.json(crate::resolvers::entities(&found.content)?, found.total)))
}

/// For a browse query whose `filter` argument is not connected to the filter engine yet;
/// [`filtered_page`] is the connection.
pub fn filtered_browse_not_wired() -> ApiError {
    ApiError::Internal(anyhow::anyhow!("filtered browse is not wired yet"))
}

pub fn query_error(error: ister_query::Error) -> ApiError {
    match error {
        ister_query::Error::InvalidArgument(message) => ApiError::BadRequest(message),
        ister_query::Error::NotFound(_) => ApiError::NotFound,
        ister_query::Error::Database(error) => ApiError::from(error),
    }
}

/// `a, b` as `x.a, x.b`.
pub fn prefixed(columns: &str, alias: &str) -> String {
    columns.split(", ").map(|column| format!("{alias}.{column}")).collect::<Vec<_>>().join(", ")
}

/// The row of `table` with this id, fetched together with every other one asked for at this
/// moment. Null without an id and for a row that is gone.
pub async fn row<T: Row>(call: &Call<'_, App>, table: &'static str, columns: &'static str, id: Option<Uuid>) -> ApiResult<Json> {
    let Some(id) = id else { return Ok(Json::Null) };
    let pool = &call.state.pool;
    call.batch
        .load(&format!("row:{table}"), id, |ids| async move {
            let rows: Vec<T> = sqlx::query_as(ister_db::sql(format!("select {columns} from {table} where id = any($1)")))
                .bind(&ids)
                .fetch_all(pool)
                .await?;
            by_id(rows)
        })
        .await
}

/// The row a key of the parent points at.
pub async fn parent_row<T: Row>(
    call: &Call<'_, App>,
    table: &'static str,
    columns: &'static str,
    key: &str,
) -> ApiResult<Json> {
    row::<T>(call, table, columns, call.parent_field::<Option<Uuid>>(key)?).await
}

fn by_id<T: Row>(rows: Vec<T>) -> ApiResult<HashMap<Uuid, Json>> {
    let mut found = HashMap::with_capacity(rows.len());
    for row in &rows {
        let json = entity(row)?;
        let id = json.get("id").and_then(Json::as_str).and_then(|id| Uuid::parse_str(id).ok());
        if let Some(id) = id {
            found.insert(id, json);
        }
    }
    Ok(found)
}

/// The rows of `table` with these ids, in the order of the ids; ids of rows that are gone are
/// left out.
pub async fn rows_in_order<T: Row>(
    pool: &sqlx::PgPool,
    table: &'static str,
    columns: &'static str,
    ids: &[Uuid],
) -> ApiResult<Json> {
    if ids.is_empty() {
        return Ok(json!([]));
    }
    let rows: Vec<T> = sqlx::query_as(ister_db::sql(format!("select {columns} from {table} where id = any($1)")))
        .bind(ids)
        .fetch_all(pool)
        .await?;
    let mut found = by_id(rows)?;
    Ok(Json::Array(ids.iter().filter_map(|id| found.remove(id)).collect()))
}

/// The rows under the parent of this call, as a list: one query for all parents that ask at
/// this moment. `sql` selects the rows of every parent in `$1` (a `uuid[]`), in the order the
/// lists are to have; `key` reads from a row the parent it belongs to. With `subject`, `$2` is
/// the `external_id` of the caller.
pub async fn children<T: Row>(
    call: &Call<'_, App>,
    name: &str,
    sql: String,
    subject: Option<&str>,
    key: fn(&T) -> Option<Uuid>,
) -> ApiResult<Json> {
    let parent: Uuid = call.parent_field("id")?;
    let pool = &call.state.pool;
    let list = call
        .batch
        .load(name, parent, |parents| async move {
            let mut query = sqlx::query_as::<_, T>(ister_db::sql(sql)).bind(parents);
            if let Some(subject) = subject {
                query = query.bind(subject.to_string());
            }
            group(query.fetch_all(pool).await?, key)
        })
        .await?;
    Ok(if list.is_null() { json!([]) } else { list })
}

fn group<T: Row>(rows: Vec<T>, key: fn(&T) -> Option<Uuid>) -> ApiResult<HashMap<Uuid, Json>> {
    let mut lists: HashMap<Uuid, Vec<Json>> = HashMap::new();
    for row in &rows {
        if let Some(parent) = key(row) {
            lists.entry(parent).or_default().push(entity(row)?);
        }
    }
    Ok(lists.into_iter().map(|(parent, list)| (parent, Json::Array(list))).collect())
}

/// One page of `table`, narrowed to `libraries` (`None` is all), in the order of
/// `order_column`, with the id as the tie-break that keeps consecutive pages apart.
pub async fn library_page<T: Row>(
    pool: &sqlx::PgPool,
    table: &'static str,
    columns: &'static str,
    libraries: Option<Vec<Uuid>>,
    order_column: &'static str,
    ascending: bool,
    page: PageRequest,
) -> ApiResult<Json> {
    let direction = if ascending { "asc" } else { "desc" };
    let rows: Vec<T> = sqlx::query_as(ister_db::sql(format!(
        "select {columns} from {table} where ($1::uuid[] is null or library_entity_id = any($1))
         order by {order_column} {direction}, id limit $2 offset $3"
    )))
    .bind(&libraries)
    .bind(page.size)
    .bind(page.offset())
    .fetch_all(pool)
    .await?;
    let total: i64 = sqlx::query_scalar(ister_db::sql(format!(
        "select count(*) from {table} where ($1::uuid[] is null or library_entity_id = any($1))"
    )))
    .bind(&libraries)
    .fetch_one(pool)
    .await?;
    Ok(page.json(crate::resolvers::entities(&rows)?, total))
}

/// The row of the library, when it is one the caller may see.
pub async fn visible_library(app: &App, principal: &Principal, id: Uuid) -> ApiResult<Option<Library>> {
    if !may_access(&allowed_libraries(app, principal).await?, Some(id)) {
        return Ok(None);
    }
    Ok(sqlx::query_as(ister_db::sql(format!("select {} from library_entity where id = $1", Library::COLUMNS)))
        .bind(id)
        .fetch_optional(&app.pool)
        .await?)
}

/// Sorting arguments of the browse queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sorting {
    DateCreated,
    Name,
    ReleaseYear,
}

impl Sorting {
    pub fn of(call: &Call<'_, App>, default: Self) -> ApiResult<Self> {
        Ok(match call.opt::<String>("sorting")?.as_deref() {
            None => default,
            Some("DATE_CREATED") => Self::DateCreated,
            Some("NAME") => Self::Name,
            Some("RELEASE_YEAR") => Self::ReleaseYear,
            Some(_) => return Err(ApiError::bad_request("Invalid argument")),
        })
    }

    /// The column of a table that has all three.
    pub fn column(self) -> &'static str {
        match self {
            Self::DateCreated => "date_created",
            Self::Name => "name",
            Self::ReleaseYear => "release_year",
        }
    }
}

/// Whether `sortingOrder` asks for ascending.
pub fn ascending(call: &Call<'_, App>, default: bool) -> ApiResult<bool> {
    Ok(match call.opt::<String>("sortingOrder")?.as_deref() {
        None => default,
        Some("ASCENDING") => true,
        Some("DESCENDING") => false,
        Some(_) => return Err(ApiError::bad_request("Invalid argument")),
    })
}
