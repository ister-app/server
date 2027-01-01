//! Listening along: a second device, the owner's or that of a user who may steer the session,
//! plays the same queue and says so. Followers never report progress; the owner's heartbeat
//! writes a watch status for each of them. The owner sees who listens along and can remove them.

use ister_core::status::FollowerInfo;
use ister_playback::enums::FollowResult;
use ister_playback::play_queue;
use ister_wire::messages::PlaybackStatusData;
use serde_json::json;
use uuid::Uuid;

use super::support::playback_common::{name, playback_error, seams, who};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::time::instant;
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .mutation("followPlayQueue", follow)
        .query("sessionFollowers", followers)
        .mutation("removeFollower", remove_follower);
}

async fn follow(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let play_queue_id: Uuid = call.arg("playQueueId")?;
    let device_id: String = call.arg("deviceId")?;
    let active: bool = call.arg("active")?;
    let app = call.state;
    if !active {
        // Always succeeds: the session may be gone already, and only the caller's own
        // registration of the device is taken away.
        app.publisher
            .follower(play_queue_id, &device_id, who.user.id, None, None, None, false)
            .await
            .map_err(ApiError::Internal)?;
        return Ok(json!(name(&FollowResult::Ok)));
    }
    // The order matters: that a library is closed to the caller may only be told to one who
    // has a live session before them that they may steer.
    if app.status.sessions.find(play_queue_id).is_none() {
        return Ok(json!(name(&FollowResult::NotFound)));
    }
    // A device the owner removed stays out for as long as that lasts.
    if app.status.followers.is_kicked(play_queue_id, &device_id) {
        return Ok(json!(name(&FollowResult::NotFound)));
    }
    let access = play_queue::check_follow_access(&app.pool, &seams(app), &who.caller, play_queue_id)
        .await
        .map_err(playback_error)?;
    if access != FollowResult::Ok {
        return Ok(json!(name(&access)));
    }
    // Looked up here: the list of followers is read from memory, where there is no database.
    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    let (device_name, platform) = app.playback.follower_device(&mut connection, who.user.id, &device_id).await?;
    drop(connection);
    app.publisher
        .follower(
            play_queue_id,
            &device_id,
            who.user.id,
            who.user.name.as_deref(),
            device_name.as_deref(),
            platform,
            true,
        )
        .await
        .map_err(ApiError::Internal)?;
    Ok(json!(name(&FollowResult::Ok)))
}

/// The live session of the queue, for its owner only; to anyone else there is none.
fn owned_session(app: &App, play_queue_id: Uuid, caller_id: Uuid) -> Option<PlaybackStatusData> {
    app.status.sessions.find(play_queue_id).filter(|session| session.user_id == Some(caller_id))
}

/// The devices that listen along with one of the caller's own sessions.
async fn followers(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let play_queue_id: Uuid = call.arg("playQueueId")?;
    let app = call.state;
    if owned_session(app, play_queue_id, who.user.id).is_none() {
        return Ok(json!([]));
    }
    Ok(app.status.followers.followers(play_queue_id).iter().map(follower).collect())
}

fn follower(info: &FollowerInfo) -> Json {
    json!({
        "userId": info.user_id,
        "userName": info.user_name,
        "deviceId": info.device_id,
        "deviceName": info.device_name,
        "platform": info.platform,
        "since": instant(info.since),
    })
}

/// Removes a follower from one of the caller's own sessions: one device, or without a device
/// every device of that user. Each device is told to stop and is kept out for a while.
async fn remove_follower(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let play_queue_id: Uuid = call.arg("playQueueId")?;
    let user_id: Uuid = call.arg("userId")?;
    let device_id: Option<String> = call.opt("deviceId")?;
    let app = call.state;
    if owned_session(app, play_queue_id, who.user.id).is_none() {
        return Ok(json!(false));
    }
    // A command per device: a follower then only has to know the id of its own install.
    let targets: Vec<String> = app
        .status
        .followers
        .followers(play_queue_id)
        .into_iter()
        .filter(|follower| follower.user_id == user_id)
        .filter(|follower| device_id.as_ref().is_none_or(|device| *device == follower.device_id))
        .map(|follower| follower.device_id)
        .collect();
    for target in &targets {
        app.publisher.kick(play_queue_id, target, user_id).await.map_err(ApiError::Internal)?;
        app.publisher.stop_follow(play_queue_id, target).await.map_err(ApiError::Internal)?;
    }
    Ok(json!(!targets.is_empty()))
}
