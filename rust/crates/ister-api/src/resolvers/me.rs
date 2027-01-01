//! Who the caller is.

use serde_json::json;

use super::support::playback_common::require_user;
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::ApiResult;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers.query("me", me);
}

/// Whether the caller is an admin is what the login says, not what the row remembers.
async fn me(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let user = call.state.user(Some(principal)).await?;
    Ok(json!({"id": user.id, "name": user.name, "email": user.email, "isAdmin": principal.is_admin()}))
}
