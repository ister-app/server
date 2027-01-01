//! What the resolvers of albums, tracks, books, series, chapters, podcasts and games share:
//! who may see what, paging, and the one-query-for-all-parents loaders of rows that hang off
//! another row.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use ister_db::rows;
use ister_domain::DomainError;
use ister_domain::enums::{SortingEnum, SortingOrder};
use ister_domain::library_access::Allowed;
use ister_web::{Principal, Role};
use serde::Serialize;
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgPool, Row as _};
use uuid::Uuid;

use crate::app::App;
use crate::gql::{Call, Json};
use crate::resolvers::{entities, entity};
use crate::time::instant;
use crate::{ApiError, ApiResult};

/// No query hands out more than this at once.
pub const MAX_PAGE_SIZE: i64 = 200;

/// A table whose rows travel as entities.
pub trait Row: for<'r> FromRow<'r, PgRow> + Serialize + Send + Unpin {
    const TABLE: &'static str;
    const COLUMNS: &'static str;
}

macro_rules! rows {
    ($($name:ident),+ $(,)?) => {
        $(impl Row for rows::$name {
            const TABLE: &'static str = rows::$name::TABLE;
            const COLUMNS: &'static str = rows::$name::COLUMNS;
        })+
    };
}

rows!(
    Album, Book, Chapter, Game, GameAchievement, GameSave, Image, Library, MediaFile, Metadata, Person, Podcast,
    PodcastEpisode, Series, Track, TrackCredit, WatchStatus,
);

/// The caller, who must hold the role of a user.
pub fn require_user<'a>(call: &Call<'a, App>) -> ApiResult<&'a Principal> {
    match call.principal {
        None => Err(ApiError::Unauthorized),
        Some(principal) if principal.has(Role::User) => Ok(principal),
        Some(_) => Err(ApiError::Forbidden),
    }
}

/// Whoever is signed in, for a field that shows something of the caller's own.
pub fn signed_in<'a>(call: &Call<'a, App>) -> ApiResult<&'a Principal> {
    call.principal.ok_or(ApiError::Unauthorized)
}

pub fn domain_error(error: DomainError) -> ApiError {
    match error {
        DomainError::NotFound(_) => ApiError::NotFound,
        DomainError::Invalid(message) => ApiError::BadRequest(message),
        other => ApiError::internal(other),
    }
}

/// The libraries the caller may see; `None` is all of them.
pub async fn allowed(app: &App, principal: &Principal) -> ApiResult<Allowed> {
    app.allowed_libraries(Some(principal)).await
}

pub fn may_see(allowed: &Allowed, library_id: Uuid) -> bool {
    allowed.as_ref().is_none_or(|ids| ids.contains(&library_id))
}

/// The libraries a list reads from: the one asked for when the caller may see it, otherwise
/// all the caller may see. The outer `None` is "nothing at all", the inner one "every library".
pub fn scope(allowed: &Allowed, library_id: Option<Uuid>) -> Option<Option<Vec<Uuid>>> {
    match library_id {
        Some(id) => may_see(allowed, id).then(|| Some(vec![id])),
        None => Some(allowed.as_ref().map(|ids| ids.iter().copied().collect())),
    }
}

/// `page` (from 0) and `size` (1 to [`MAX_PAGE_SIZE`]) as the caller gave them.
pub fn page_args(call: &Call<'_, App>, default_size: i64) -> ApiResult<(i64, i64)> {
    let page = call.opt::<i64>("page")?.unwrap_or(0).max(0);
    let size = call.opt::<i64>("size")?.unwrap_or(default_size).clamp(1, MAX_PAGE_SIZE);
    Ok((page, size))
}

/// `sorting` and whether `sortingOrder` is ascending; by name, ascending, when not given.
pub fn sort_args(call: &Call<'_, App>) -> ApiResult<(SortingEnum, bool)> {
    let sorting = match call.opt::<String>("sorting")? {
        Some(name) => SortingEnum::parse(&name).ok_or_else(|| ApiError::bad_request("Invalid argument"))?,
        None => SortingEnum::Name,
    };
    Ok((sorting, order_arg(call, "sortingOrder")?.is_none_or(|order| order == SortingOrder::Ascending)))
}

pub fn order_arg(call: &Call<'_, App>, name: &str) -> ApiResult<Option<SortingOrder>> {
    call.opt::<String>(name)?
        .map(|text| SortingOrder::parse(&text).ok_or_else(|| ApiError::bad_request("Invalid argument")))
        .transpose()
}

pub fn page(content: Json, total: i64, page: i64, size: i64) -> Json {
    json!({
        "content": content,
        "totalElements": total,
        "totalPages": if total == 0 { 0 } else { (total + size - 1) / size },
        "number": page,
        "size": size,
    })
}

pub fn empty_page(number: i64, size: i64) -> Json {
    page(Json::Array(Vec::new()), 0, number, size)
}

/// A page of the rows of one table.
pub struct Browse {
    /// `None` reads every library.
    pub libraries: Option<Vec<Uuid>>,
    /// A column that must hold this person.
    pub person: Option<(&'static str, Uuid)>,
    /// A column that must hold this text.
    pub text: Option<(&'static str, String)>,
    /// One more condition, without values.
    pub fixed: Option<&'static str>,
    pub order_column: &'static str,
    pub ascending: bool,
    pub page: i64,
    pub size: i64,
}

impl Browse {
    pub fn new(libraries: Option<Vec<Uuid>>, order_column: &'static str, ascending: bool, paging: (i64, i64)) -> Self {
        Self {
            libraries,
            person: None,
            text: None,
            fixed: None,
            order_column,
            ascending,
            page: paging.0,
            size: paging.1,
        }
    }
}

/// The rows a [`Browse`] asks for, ordered by its column and then by id, so that rows with the
/// same value do not move between two pages.
pub async fn browse<T: Row>(pool: &PgPool, browse: Browse) -> ApiResult<Json> {
    // A condition that is not asked for compares with a null and holds for every row.
    let mut conditions = format!(
        "($1::uuid[] is null or library_entity_id = any($1)) and ($2::uuid is null or {} = $2) \
         and ($3::text is null or {} = $3)",
        browse.person.map_or("id", |(column, _)| column),
        browse.text.as_ref().map_or("id::text", |(column, _)| column),
    );
    if let Some(fixed) = browse.fixed {
        conditions.push_str(&format!(" and {fixed}"));
    }
    let person = browse.person.map(|(_, id)| id);
    let text = browse.text.map(|(_, text)| text);
    let direction = if browse.ascending { "asc" } else { "desc" };
    let rows: Vec<T> = sqlx::query_as(ister_db::sql(format!(
        "select {} from {} where {conditions} order by {} {direction}, id asc limit $4 offset $5",
        T::COLUMNS,
        T::TABLE,
        browse.order_column
    )))
    .bind(&browse.libraries)
    .bind(person)
    .bind(&text)
    .bind(browse.size)
    .bind(browse.page * browse.size)
    .fetch_all(pool)
    .await?;
    let total: i64 = sqlx::query_scalar(ister_db::sql(format!(
        "select count(*) from {} where {conditions}",
        T::TABLE
    )))
    .bind(&browse.libraries)
    .bind(person)
    .bind(&text)
    .fetch_one(pool)
    .await?;
    Ok(page(entities(&rows)?, total, browse.page, browse.size))
}

/// The column of the three every browsable table sorts on.
pub fn sort_column(sorting: SortingEnum) -> &'static str {
    match sorting {
        SortingEnum::DateCreated => "date_created",
        SortingEnum::Name => "name",
        SortingEnum::ReleaseYear => "release_year",
    }
}

pub async fn find<T: Row>(pool: &PgPool, id: Uuid) -> ApiResult<Option<T>> {
    Ok(sqlx::query_as(ister_db::sql(format!("select {} from {} where id = $1", T::COLUMNS, T::TABLE)))
        .bind(id)
        .fetch_optional(pool)
        .await?)
}

/// The row with this id as an entity, fetched together with whatever else is asked of its
/// table at this moment.
pub async fn load_row<T: Row>(call: &Call<'_, App>, id: Uuid) -> ApiResult<Json> {
    let pool = &call.state.pool;
    call.batch
        .load(&format!("row of {}", T::TABLE), id, |ids| async move {
            let rows: Vec<PgRow> =
                sqlx::query(ister_db::sql(format!("select {} from {} where id = any($1)", T::COLUMNS, T::TABLE)))
                    .bind(&ids)
                    .fetch_all(pool)
                    .await?;
            let mut found = HashMap::new();
            for row in rows {
                found.insert(row.try_get::<Uuid, _>("id")?, entity(&T::from_row(&row)?)?);
            }
            Ok(found)
        })
        .await
}

/// [`load_row`] for a parent that names the row in one of its keys; null when that is empty.
pub async fn load_parent_row<T: Row>(call: &Call<'_, App>, key: &str) -> ApiResult<Json> {
    match call.parent_field::<Option<Uuid>>(key)? {
        Some(id) => load_row::<T>(call, id).await,
        None => Ok(Json::Null),
    }
}

/// The rows of `T` whose `column` names one of `parents`, per parent, in `order`.
pub async fn children<T: Row>(
    pool: &PgPool,
    column: &'static str,
    order: &'static str,
    parents: &[Uuid],
) -> ApiResult<HashMap<Uuid, Vec<T>>> {
    let rows: Vec<PgRow> = sqlx::query(ister_db::sql(format!(
        "select {} from {} where {column} = any($1) order by {order}",
        T::COLUMNS,
        T::TABLE
    )))
    .bind(parents)
    .fetch_all(pool)
    .await?;
    let mut by_parent: HashMap<Uuid, Vec<T>> = HashMap::new();
    for row in rows {
        by_parent.entry(row.try_get::<Uuid, _>(column)?).or_default().push(T::from_row(&row)?);
    }
    Ok(by_parent)
}

/// The list of `T` that hangs off the parent of this call through `column`; empty when there
/// is none. `field` is the `Type.field` being resolved.
pub async fn load_children<T: Row>(
    call: &Call<'_, App>,
    field: &str,
    column: &'static str,
    order: &'static str,
) -> ApiResult<Json> {
    let pool = &call.state.pool;
    let loaded = call
        .batch
        .load(field, call.parent_field::<Uuid>("id")?, |ids| async move {
            let mut lists = HashMap::new();
            for (parent, rows) in children::<T>(pool, column, order, &ids).await? {
                lists.insert(parent, entities(&rows)?);
            }
            Ok(lists)
        })
        .await?;
    Ok(or_empty(loaded))
}

pub fn or_empty(list: Json) -> Json {
    if list.is_null() { Json::Array(Vec::new()) } else { list }
}

/// Metadata has no order of its own; the oldest row comes first.
pub const METADATA_ORDER: &str = "date_created asc, id asc";

pub async fn load_metadata(call: &Call<'_, App>, field: &str, column: &'static str) -> ApiResult<Json> {
    load_children::<rows::Metadata>(call, field, column, METADATA_ORDER).await
}

pub async fn load_images(call: &Call<'_, App>, field: &str, column: &'static str) -> ApiResult<Json> {
    load_children::<rows::Image>(call, field, column, "id asc").await
}

pub async fn load_media_files(call: &Call<'_, App>, field: &str, column: &'static str) -> ApiResult<Json> {
    load_children::<rows::MediaFile>(call, field, column, "id asc").await
}

/// The caller's watch statuses of the parent of this call, the most recently touched first.
pub async fn load_watch_statuses(call: &Call<'_, App>, field: &str, column: &'static str) -> ApiResult<Json> {
    let pool = &call.state.pool;
    let external_id = signed_in(call)?.subject.as_str();
    let loaded = call
        .batch
        .load(field, call.parent_field::<Uuid>("id")?, |ids| async move {
            let rows: Vec<PgRow> = sqlx::query(ister_db::sql(format!(
                "select {} from watch_status_entity w
                 where w.{column} = any($1)
                   and w.user_entity_id in (select id from user_entity where external_id = $2)
                 order by w.date_updated desc",
                prefixed("w", rows::WatchStatus::COLUMNS)
            )))
            .bind(&ids)
            .bind(external_id)
            .fetch_all(pool)
            .await?;
            let mut by_parent: HashMap<Uuid, Vec<Json>> = HashMap::new();
            for row in rows {
                let status = entity(&rows::WatchStatus::from_row(&row)?)?;
                by_parent.entry(row.try_get::<Uuid, _>(column)?).or_default().push(status);
            }
            Ok(by_parent.into_iter().map(|(parent, statuses)| (parent, Json::Array(statuses))).collect())
        })
        .await?;
    Ok(or_empty(loaded))
}

/// A column list with every column named through a table alias.
pub fn prefixed(alias: &str, columns: &str) -> String {
    columns.split(", ").map(|column| format!("{alias}.{column}")).collect::<Vec<_>>().join(", ")
}

/// A moment the parent carries, as clients read moments; null when it carries none.
pub fn parent_instant(call: &Call<'_, App>, key: &str) -> ApiResult<Json> {
    Ok(call.parent_field::<Option<DateTime<Utc>>>(key)?.map_or(Json::Null, |moment| Json::String(instant(moment))))
}

/// The year something came out: its own when it has one, otherwise the earliest its metadata
/// names, otherwise 0. `column` is the metadata column that names the parent.
pub async fn load_release_year(call: &Call<'_, App>, field: &str, column: &'static str) -> ApiResult<Json> {
    let own: i32 = call.parent_field("releaseYear")?;
    if own > 0 {
        return Ok(json!(own));
    }
    let pool = &call.state.pool;
    let year = call
        .batch
        .load(field, call.parent_field::<Uuid>("id")?, |ids| async move {
            let rows: Vec<(Uuid, i32)> = sqlx::query_as(ister_db::sql(format!(
                "select {column}, min(extract(year from released))::int4 from metadata_entity
                 where {column} = any($1) and released is not null group by {column}"
            )))
            .bind(&ids)
            .fetch_all(pool)
            .await?;
            Ok(rows.into_iter().map(|(id, year)| (id, json!(year))).collect())
        })
        .await?;
    Ok(if year.is_null() { json!(0) } else { year })
}

/// The entity of a row that may not be there, or may not be shown.
pub fn optional<T: Serialize>(row: Option<&T>) -> ApiResult<Json> {
    crate::resolvers::optional_entity(row)
}

/// The page of a list that was asked for with a `filter`; `None` when it was not, and the
/// list is read the plain way.
pub async fn filtered<T: ister_query::filter::FilterRow + Serialize>(
    call: &Call<'_, App>,
    principal: &Principal,
    sorting: SortingEnum,
    ascending: bool,
    (page, size): (i64, i64),
) -> ApiResult<Option<Json>> {
    use super::video_browse::{PageRequest, Sorting, filtered_page};
    let sorting = match sorting {
        SortingEnum::DateCreated => Sorting::DateCreated,
        SortingEnum::Name => Sorting::Name,
        SortingEnum::ReleaseYear => Sorting::ReleaseYear,
    };
    filtered_page::<T>(call, principal, sorting, ascending, PageRequest { page, size }).await
}
