//! Seasons.

use ister_db::rows::{Episode, Season, Show};
use uuid::Uuid;

use super::support::video_browse::{allowed_libraries, children, may_access, parent_row, require_user};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::entity;
use crate::ApiResult;


pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers.query("seasonById", season_by_id).field("Season", "show", show).field("Season", "episodes", episodes);
}

async fn season_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let id: Uuid = call.arg("id")?;
    let pool = &call.state.pool;
    let Some(season) = sqlx::query_as::<_, Season>(ister_db::sql(format!(
        "select {} from season_entity where id = $1",
        Season::COLUMNS
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(Json::Null);
    };
    let library: Option<Uuid> = sqlx::query_scalar("select library_entity_id from show_entity where id = $1")
        .bind(season.show_entity_id)
        .fetch_optional(pool)
        .await?;
    if !may_access(&allowed_libraries(call.state, principal).await?, library) {
        return Ok(Json::Null);
    }
    entity(&season)
}

async fn show(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Show>(&call, Show::TABLE, Show::COLUMNS, "showEntityId").await
}

async fn episodes(call: Call<'_, App>) -> ApiResult<Json> {
    let sql =
        format!("select {} from episode_entity where season_entity_id = any($1) order by number, id", Episode::COLUMNS);
    children::<Episode>(&call, "Season.episodes", sql, None, |row| Some(row.season_entity_id)).await
}
