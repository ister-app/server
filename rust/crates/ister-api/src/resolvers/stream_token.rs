//! A short-lived token for what a player fetches without its login: playlists, segments,
//! the pages of a book.

use ister_domain::tokens;
use serde_json::json;

use super::support::playback_common::who;
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::time::instant;
use crate::ApiResult;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers.mutation("createStreamToken", create);
}

async fn create(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let token = tokens::create_token(&call.state.pool, who.user.id).await?;
    Ok(json!({"id": token.id, "token": token.token, "expiresAt": instant(token.expires_at)}))
}
