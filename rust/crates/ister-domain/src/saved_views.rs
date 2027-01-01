//! Filters a user saved under a name, optionally tied to one library.

use chrono::Utc;
use ister_db::rows::SavedView;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::enums::{FilterKind, SortingEnum, SortingOrder};
use crate::error::{DomainError, Result};
use crate::library_access::LibraryAccess;
use crate::users::{self, Caller};

/// What a saved view is made of.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedViewSpec {
    pub name: Option<String>,
    pub kind: FilterKind,
    pub library_id: Option<Uuid>,
    /// The filter as its stored JSON.
    pub filter: String,
    pub sorting: Option<SortingEnum>,
    pub sorting_order: Option<SortingOrder>,
}

/// The caller's views by name, optionally only those of one library and of one kind.
pub async fn saved_views(
    conn: &mut PgConnection,
    caller: &Caller,
    library_id: Option<Uuid>,
    kind: Option<FilterKind>,
) -> Result<Vec<SavedView>> {
    let user = users::get_or_create(conn, caller).await?;
    Ok(sqlx::query_as(ister_db::sql(format!(
        "select {} from saved_view_entity
         where user_entity_id = $1
           and ($2::uuid is null or library_entity_id = $2)
           and ($3::text is null or kind = $3)
         order by name asc",
        SavedView::COLUMNS
    )))
    .bind(user.id)
    .bind(library_id)
    .bind(kind.map(FilterKind::as_str))
    .fetch_all(conn)
    .await?)
}

/// Someone else's view behaves like a missing one.
pub async fn owned_view(conn: &mut PgConnection, caller: &Caller, id: Uuid) -> Result<Option<SavedView>> {
    let user = users::get_or_create(conn, caller).await?;
    Ok(sqlx::query_as(ister_db::sql(format!(
        "select {} from saved_view_entity where id = $1 and user_entity_id = $2",
        SavedView::COLUMNS
    )))
    .bind(id)
    .bind(user.id)
    .fetch_optional(conn)
    .await?)
}

/// `validate` is the filter engine's check of the filter for this kind; nothing is written when
/// it refuses.
pub async fn create(
    conn: &mut PgConnection,
    access: &LibraryAccess,
    caller: &Caller,
    spec: &SavedViewSpec,
    validate: impl FnOnce(FilterKind, &str) -> Result<()>,
) -> Result<SavedView> {
    let user = users::get_or_create(conn, caller).await?;
    let name = checked(conn, access, caller, spec, validate).await?;
    Ok(sqlx::query_as(ister_db::sql(format!(
        "insert into saved_view_entity
           (id, date_created, date_updated, user_entity_id, library_entity_id, name, kind, filter, sorting, sorting_order)
         values ($1, $2, $2, $3, $4, $5, $6, $7, $8, $9) returning {}",
        SavedView::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(user.id)
    .bind(spec.library_id)
    .bind(name)
    .bind(spec.kind.as_str())
    .bind(&spec.filter)
    .bind(spec.sorting.map(SortingEnum::as_str))
    .bind(spec.sorting_order.map(SortingOrder::as_str))
    .fetch_one(conn)
    .await?)
}

/// Replaces everything on the caller's own view.
pub async fn update(
    conn: &mut PgConnection,
    access: &LibraryAccess,
    caller: &Caller,
    id: Uuid,
    spec: &SavedViewSpec,
    validate: impl FnOnce(FilterKind, &str) -> Result<()>,
) -> Result<SavedView> {
    let view = owned_view(conn, caller, id).await?.ok_or_else(not_found)?;
    let name = checked(conn, access, caller, spec, validate).await?;
    Ok(sqlx::query_as(ister_db::sql(format!(
        "update saved_view_entity set library_entity_id = $2, name = $3, kind = $4, filter = $5, sorting = $6,
           sorting_order = $7, date_updated = $8
         where id = $1 returning {}",
        SavedView::COLUMNS
    )))
    .bind(view.id)
    .bind(spec.library_id)
    .bind(name)
    .bind(spec.kind.as_str())
    .bind(&spec.filter)
    .bind(spec.sorting.map(SortingEnum::as_str))
    .bind(spec.sorting_order.map(SortingOrder::as_str))
    .bind(Utc::now())
    .fetch_one(conn)
    .await?)
}

pub async fn delete(conn: &mut PgConnection, caller: &Caller, id: Uuid) -> Result<bool> {
    let view = owned_view(conn, caller, id).await?.ok_or_else(not_found)?;
    sqlx::query("delete from saved_view_entity where id = $1").bind(view.id).execute(conn).await?;
    Ok(true)
}

fn not_found() -> DomainError {
    DomainError::Invalid("Saved view not found".into())
}

/// The name to store. A library the caller may not see is reported exactly like one that does
/// not exist.
async fn checked<'a>(
    conn: &mut PgConnection,
    access: &LibraryAccess,
    caller: &Caller,
    spec: &'a SavedViewSpec,
    validate: impl FnOnce(FilterKind, &str) -> Result<()>,
) -> Result<&'a str> {
    let name = spec.name.as_deref().unwrap_or("");
    if crate::text::is_blank(name) {
        return Err(DomainError::Invalid("A saved view needs a name".into()));
    }
    validate(spec.kind, &spec.filter)?;
    if let Some(library_id) = spec.library_id {
        let exists: bool = sqlx::query_scalar("select exists (select 1 from library_entity where id = $1)")
            .bind(library_id)
            .fetch_one(&mut *conn)
            .await?;
        if !exists || !access.can_access(conn, Some(library_id), caller).await? {
            return Err(DomainError::Invalid("Library not found".into()));
        }
    }
    Ok(name.trim_matches(|c: char| c <= ' '))
}
