//! For admins: the users and which libraries each may see. Who is an admin is decided where
//! people sign in; here only what the others get to see. A user exists from their first
//! request on, so one who never signed in cannot be granted anything yet.

use std::collections::HashMap;

use chrono::Utc;
use ister_db::rows::Library;
use ister_domain::users;
use serde_json::json;
use sqlx::{FromRow, Row as _};
use uuid::Uuid;

use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::entity;
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("users", all_users)
        .field("User", "grantedLibraries", granted_libraries)
        .mutation("setLibraryVisibleToAll", set_library_visible_to_all)
        .mutation("setUserLibraryAccess", set_user_library_access);
}

async fn all_users(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let mut connection = call.state.pool.acquire().await.map_err(ApiError::internal)?;
    let users = users::all(&mut connection).await?;
    Ok(users
        .iter()
        .map(|user| json!({"id": user.id, "name": user.name, "email": user.email, "isAdmin": user.admin}))
        .collect())
}

/// The libraries a user was granted by name, in the order they were granted.
async fn granted_libraries(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let user: Uuid = call.parent_field("id")?;
    let pool = &call.state.pool;
    let granted = call
        .batch
        .load("User.grantedLibraries", user, |users| async move {
            let columns: Vec<String> = Library::COLUMNS.split(", ").map(|column| format!("l.{column}")).collect();
            let rows = sqlx::query(ister_db::sql(format!(
                "select a.user_entity_id, {} from user_library_access a
                 join library_entity l on l.id = a.library_entity_id
                 where a.user_entity_id = any($1)
                 order by a.date_created, a.id",
                columns.join(", ")
            )))
            .bind(&users)
            .fetch_all(pool)
            .await?;
            let mut by_user: HashMap<Uuid, Vec<Json>> = HashMap::new();
            for row in &rows {
                let library = entity(&Library::from_row(row)?)?;
                by_user.entry(row.try_get("user_entity_id")?).or_default().push(library);
            }
            Ok(by_user.into_iter().map(|(user, libraries)| (user, Json::Array(libraries))).collect())
        })
        .await?;
    Ok(if granted.is_null() { json!([]) } else { granted })
}

async fn set_library_visible_to_all(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let library_id: Uuid = call.arg("libraryId")?;
    let visible_to_all: bool = call.arg("visibleToAll")?;
    let app = call.state;
    let stored: Option<bool> = sqlx::query_scalar("select visible_to_all from library_entity where id = $1")
        .bind(library_id)
        .fetch_optional(&app.pool)
        .await?;
    let stored = stored.ok_or(ApiError::NotFound)?;
    if stored != visible_to_all {
        sqlx::query("update library_entity set visible_to_all = $2, date_updated = $3 where id = $1")
            .bind(library_id)
            .bind(visible_to_all)
            .bind(Utc::now())
            .execute(&app.pool)
            .await?;
    }
    app.library_access.invalidate_cache();
    Ok(json!(true))
}

async fn set_user_library_access(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let user_id: Uuid = call.arg("userId")?;
    let library_id: Uuid = call.arg("libraryId")?;
    let granted: bool = call.arg("granted")?;
    let app = call.state;
    let mut tx = app.pool.begin().await?;
    users::find(&mut tx, user_id).await?.ok_or(ApiError::NotFound)?;
    let library: Option<Uuid> = sqlx::query_scalar("select id from library_entity where id = $1")
        .bind(library_id)
        .fetch_optional(&mut *tx)
        .await?;
    library.ok_or(ApiError::NotFound)?;
    if granted {
        sqlx::query(
            "insert into user_library_access (id, date_created, date_updated, user_entity_id, library_entity_id)
             select $1, $2, $2, $3, $4
             where not exists
               (select 1 from user_library_access where user_entity_id = $3 and library_entity_id = $4)",
        )
        .bind(Uuid::new_v4())
        .bind(Utc::now())
        .bind(user_id)
        .bind(library_id)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query("delete from user_library_access where user_entity_id = $1 and library_entity_id = $2")
            .bind(user_id)
            .bind(library_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    app.library_access.invalidate_cache();
    Ok(json!(true))
}
