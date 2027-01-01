//! What the resolvers of play queues, playlists, sessions, devices and accounts share: who is
//! calling, how a refusal of the services reads for a client, rows fetched for many parents
//! at once, stored filters as the tree clients read, and streams that are never replayed.

use std::collections::HashMap;

use futures_util::Stream;
use ister_db::rows::User;
use ister_domain::DomainError;
use ister_domain::users;
use ister_playback::filter::{self, MediaFilter};
use ister_playback::seams::Seams;
use ister_web::{Principal, Role};
use serde::Serialize;
use serde_json::json;
use sqlx::FromRow;
use sqlx::postgres::PgRow;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::app::{self, App};
use crate::gql::{Call, Json};
use crate::resolvers::entity;
use crate::{ApiError, ApiResult};

/// The caller, who must hold the role of a user.
pub fn require_user<'a>(call: &Call<'a, App>) -> ApiResult<&'a Principal> {
    match call.principal {
        None => Err(ApiError::Unauthorized),
        Some(principal) if principal.has(Role::User) => Ok(principal),
        Some(_) => Err(ApiError::Forbidden),
    }
}

/// The calling user, in every shape a service asks for.
pub struct Who {
    pub user: User,
    /// For the playback services.
    pub caller: ister_playback::Caller,
    /// For the domain services.
    pub domain: users::Caller,
}

/// The calling user, who must hold the role of a user; their row is made on a first request.
pub async fn who(call: &Call<'_, App>) -> ApiResult<Who> {
    let principal = require_user(call)?;
    let user = call.state.user(Some(principal)).await?;
    // A login says itself whether it is an admin's; a stream token carries no roles, and the
    // row remembers what the last login said.
    let admin = if principal.bearer { principal.is_admin() } else { user.admin };
    let caller = ister_playback::Caller { user_id: user.id, external_id: user.external_id.clone(), admin };
    Ok(Who { user, caller, domain: app::caller(principal) })
}

pub fn seams(app: &App) -> Seams<'_> {
    app.playback.seams(&app.sharing)
}

pub fn playback_error(error: ister_playback::Error) -> ApiError {
    match error {
        ister_playback::Error::InvalidArgument(message) => ApiError::BadRequest(message),
        ister_playback::Error::AccessDenied(_) => ApiError::Forbidden,
        ister_playback::Error::NotFound(_) => ApiError::NotFound,
        ister_playback::Error::Database(error) => ApiError::internal(error),
        ister_playback::Error::Other(error) => ApiError::Internal(error),
    }
}

pub fn domain_error(error: DomainError) -> ApiError {
    match error {
        DomainError::NotFound(_) => ApiError::NotFound,
        DomainError::Invalid(message) => ApiError::BadRequest(message),
        other => ApiError::internal(other),
    }
}

/// Whether a request failed on the database itself, not on what was asked.
pub fn database_trouble(error: &ApiError) -> bool {
    let ApiError::Internal(cause) = error else { return false };
    cause.downcast_ref::<sqlx::Error>().is_some()
        || matches!(cause.downcast_ref::<DomainError>(), Some(DomainError::Database(_)))
        || matches!(cause.downcast_ref::<ister_playback::Error>(), Some(ister_playback::Error::Database(_)))
}

/// The row of `table` with this id as an entity, fetched together with whatever else is asked
/// of that table at this moment; null without an id and for a row that is gone.
pub async fn row<T>(call: &Call<'_, App>, table: &'static str, columns: &'static str, id: Option<Uuid>) -> ApiResult<Json>
where
    T: for<'r> FromRow<'r, PgRow> + Serialize + Send + Unpin,
{
    let Some(id) = id else { return Ok(Json::Null) };
    let pool = &call.state.pool;
    call.batch
        .load(&format!("playback row of {table}"), id, |ids| async move {
            let rows: Vec<T> =
                sqlx::query_as(ister_db::sql(format!("select {columns} from {table} where id = any($1)")))
                    .bind(&ids)
                    .fetch_all(pool)
                    .await?;
            let mut found = HashMap::new();
            for row in &rows {
                let json = entity(row)?;
                if let Some(id) = json.get("id").and_then(Json::as_str).and_then(|id| Uuid::parse_str(id).ok()) {
                    found.insert(id, json);
                }
            }
            Ok(found)
        })
        .await
}

/// [`row`] for a parent that names the row in one of its keys.
pub async fn parent_row<T>(call: &Call<'_, App>, table: &'static str, columns: &'static str, key: &str) -> ApiResult<Json>
where
    T: for<'r> FromRow<'r, PgRow> + Serialize + Send + Unpin,
{
    row::<T>(call, table, columns, call.parent_field::<Option<Uuid>>(key)?).await
}

/// A filter as a `FilterGroup`: every group has its lists, empty when it was stored without.
pub fn filter_tree(filter: &MediaFilter) -> Json {
    json!({
        "match": filter.match_,
        "conditions": filter
            .conditions
            .iter()
            .flatten()
            .map(|condition| json!({
                "field": condition.field,
                "operator": condition.operator,
                "value": condition.value,
            }))
            .collect::<Vec<_>>(),
        "groups": filter.groups.iter().flatten().map(filter_tree).collect::<Vec<_>>(),
        "limit": filter.limit,
    })
}

/// The `FilterGroup` of a filter as a row keeps it.
pub fn stored_filter_tree(stored: &str) -> ApiResult<Json> {
    Ok(filter_tree(&filter::read_filter(stored).map_err(playback_error)?))
}

/// What comes over a channel from now on. A subscriber that cannot keep up misses messages;
/// nothing that was sent before is ever handed out.
pub fn live<T: Clone + Send + 'static>(receiver: broadcast::Receiver<T>) -> impl Stream<Item = T> + Send {
    futures_util::stream::unfold(receiver, |mut receiver| async move {
        loop {
            match receiver.recv().await {
                Ok(message) => return Some((message, receiver)),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
}

/// The constant name of an enum value of the wire or of the playback services.
pub fn name<T: Serialize>(value: &T) -> String {
    ister_playback::enums::name(value)
}
