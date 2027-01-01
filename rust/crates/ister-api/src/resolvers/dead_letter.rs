//! The events whose handler kept failing: see them, send them back, throw them away.

use ister_core::messaging::DeadLetterFilter;
use serde_json::json;

use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("deadLetterCount", count)
        .query("deadLetters", list)
        .mutation("replayDeadLetters", replay)
        .mutation("discardDeadLetters", discard);
}

async fn count(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    Ok(json!(call.state.dead_letters.count().await.map_err(ApiError::internal)?))
}

async fn list(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let limit = call.opt::<i32>("limit")?.unwrap_or(100);
    let letters = call.state.dead_letters.list(limit).await.map_err(ApiError::internal)?;
    serde_json::to_value(letters).map_err(ApiError::internal)
}

async fn replay(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let filter = filter(&call)?;
    tracing::info!("replayDeadLetters requested with {filter:?}");
    Ok(json!(call.state.dead_letters.replay(&filter).await.map_err(ApiError::internal)?))
}

async fn discard(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let filter = filter(&call)?;
    tracing::info!("discardDeadLetters requested with {filter:?}");
    Ok(json!(call.state.dead_letters.discard(&filter).await.map_err(ApiError::internal)?))
}

/// No filter selects them all.
fn filter(call: &Call<'_, App>) -> ApiResult<DeadLetterFilter> {
    Ok(call.opt::<DeadLetterFilter>("filter")?.unwrap_or_default())
}
