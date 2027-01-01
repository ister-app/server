//! The HLS output of one media file: what is on this node, and the passes of the cluster.

use serde_json::json;
use uuid::Uuid;

use super::status::{ended_pass, transcode_pass};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers.query("transcodeState", transcode_state);
}

async fn transcode_state(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let app = call.state;
    let media_file_id: Uuid = call.arg("mediaFileId")?;
    let files = app
        .transcode_state
        .as_ref()
        .ok_or_else(|| ApiError::internal(anyhow::anyhow!("this server has no transcoder")))?;
    let mut state = files(media_file_id).await;
    let id = media_file_id.to_string();
    let activity = &app.status.transcode_activity;
    let running: Vec<Json> = activity
        .nodes_snapshot()
        .iter()
        .flat_map(|node| {
            node.passes
                .iter()
                .flatten()
                .filter(|pass| pass.media_file_id.as_deref() == Some(id.as_str()))
                .map(|pass| transcode_pass(node.node_name.as_deref(), pass))
        })
        .collect();
    let mut ended: Vec<_> = activity
        .history_snapshot()
        .iter()
        .flat_map(|node| {
            node.ended
                .iter()
                .flatten()
                .filter(|pass| pass.media_file_id.as_deref() == Some(id.as_str()))
                .map(|pass| (pass.ended_at, ended_pass(node.node_name.as_deref(), pass)))
        })
        .collect();
    ended.sort_by(|a, b| b.0.cmp(&a.0));
    if let Json::Object(fields) = &mut state {
        fields.insert("running".into(), json!(running));
        fields.insert("ended".into(), Json::Array(ended.into_iter().map(|(_, pass)| pass).collect()));
    }
    Ok(state)
}
