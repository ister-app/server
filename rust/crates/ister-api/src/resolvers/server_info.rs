use ister_db::rows::Node;
use ister_web::Role;
use serde_json::json;

use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::ApiResult;

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers.query("getServerInfo", server_info);
}

/// Readable without a login: a player needs the name, the url and the OIDC url to start one.
/// The nodes are only for somebody who is signed in as a user.
async fn server_info(call: Call<'_, App>) -> ApiResult<Json> {
    let app = call.state;
    let signed_in = call.principal.is_some_and(|principal| principal.has_any(&[Role::User, Role::Admin]));
    let nodes: Vec<Node> = if signed_in {
        let query = format!("select {} from {}", Node::COLUMNS, Node::TABLE);
        sqlx::query_as(ister_db::sql(query)).fetch_all(&app.pool).await?
    } else {
        Vec::new()
    };
    Ok(json!({
        "name": app.meta.cluster_name,
        "url": app.meta.url,
        "openIdUrl": app.meta.open_id_url,
        "nodes": nodes
            .iter()
            .map(|node| json!({"id": node.id, "name": node.name, "url": node.url, "version": node.version}))
            .collect::<Vec<_>>(),
        "burnInTextSubtitles": app.burn_in.text,
        "burnInBitmapSubtitles": app.burn_in.bitmap,
    }))
}
