//! Remote control: the owner of a session, and whoever the owner lets, sends transport
//! commands to the client that plays a queue. They reach that client on whichever node it
//! listens; a queue nobody listens to drops them.

use std::collections::HashSet;

use futures_util::StreamExt;
use ister_wire::enums::{PlaybackCommandType, RepeatMode};
use ister_wire::messages::PlaybackCommandData;
use serde_json::json;
use uuid::Uuid;

use super::support::playback_common::{live, playback_error, require_user, who};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers, SubscriptionStream};
use crate::time::instant_or_null;
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers.mutation("sendPlaybackCommand", send).subscription("playbackCommands", commands);
}

/// `false` both for a session that is not there and for one the caller may not steer: one who
/// is refused cannot tell a session that is not shared from one that stopped.
async fn send(call: Call<'_, App>) -> ApiResult<Json> {
    require_user(&call)?;
    let play_queue_id: Uuid = call.arg("playQueueId")?;
    let command: PlaybackCommandType = call.arg("command")?;
    let position: Option<i64> = call.opt("positionInMilliseconds")?;
    let play_queue_item_id: Option<Uuid> = call.opt("playQueueItemId")?;
    let repeat_mode: Option<RepeatMode> = call.opt("repeatMode")?;
    let volume: Option<i32> = call.opt("volume")?;
    // Removing a follower is the owner's, through `removeFollower`: taken here, anyone who
    // may steer could remove anyone.
    if command == PlaybackCommandType::StopFollow {
        return Ok(json!(false));
    }
    if command == PlaybackCommandType::SetVolume && volume.is_none() {
        return Ok(json!(false));
    }
    let app = call.state;
    let Some(session) = app.status.sessions.find(play_queue_id) else { return Ok(json!(false)) };
    let viewer = who(&call).await?.user.id;
    let allowed: HashSet<Uuid> = session.control_allowed_user_ids.iter().flatten().copied().collect();
    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    let may_steer = app
        .sharing
        .can_control(&mut connection, Some(viewer), session.user_id, session.control_scope_override, Some(&allowed))
        .await
        .map_err(playback_error)?;
    drop(connection);
    if !may_steer {
        return Ok(json!(false));
    }
    let sent = match (command, volume) {
        (PlaybackCommandType::SetVolume, Some(volume)) => app.publisher.volume(play_queue_id, volume.clamp(0, 100)).await,
        _ => app.publisher.command(play_queue_id, command, position, play_queue_item_id, repeat_mode).await,
    };
    sent.map_err(ApiError::Internal)?;
    Ok(json!(true))
}

/// The commands for one queue, from the moment of subscribing: a client that subscribes
/// again must not carry out the last command a second time.
async fn commands(call: Call<'_, App>) -> ApiResult<SubscriptionStream> {
    require_user(&call)?;
    let play_queue_id: Uuid = call.arg("playQueueId")?;
    let stream = live(call.state.status.broadcaster.subscribe_commands())
        .filter(move |command| futures_util::future::ready(command.play_queue_id == Some(play_queue_id)))
        .map(|command| Ok(command_json(&command)));
    Ok(stream.boxed())
}

fn command_json(command: &PlaybackCommandData) -> Json {
    json!({
        "playQueueId": command.play_queue_id,
        "command": command.command,
        "positionInMilliseconds": command.position_in_milliseconds,
        "playQueueItemId": command.play_queue_item_id,
        "targetDeviceId": command.target_device_id,
        "repeatMode": command.repeat_mode,
        "volume": command.volume,
        "timestamp": instant_or_null(command.timestamp),
    })
}
