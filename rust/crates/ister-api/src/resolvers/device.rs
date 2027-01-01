//! The caller's devices and the commands sent to them: play this there, hand the queue over,
//! listen along. Strictly the caller's own: a device of somebody else is a device that does
//! not exist. A command reaches a device that is online, on whichever node it listens; that
//! it was sent does not say it was carried out.

use futures_util::StreamExt;
use ister_db::rows::Device;
use ister_domain::devices;
use ister_domain::enums::DevicePlatform;
use ister_wire::enums::{DeviceCommandType, MediaType};
use ister_wire::messages::DeviceCommandData;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::support::playback_common::{domain_error, live, who};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers, SubscriptionStream};
use crate::time::{instant, instant_or_null};
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("myDevices", my_devices)
        .mutation("registerDevice", register_device)
        .mutation("renameDevice", rename_device)
        .mutation("removeDevice", remove_device)
        .mutation("pingDevice", ping_device)
        .mutation("sendDeviceCommand", send_command)
        .subscription("deviceCommands", commands);
}

fn device_json(device: &Device, online: bool) -> Json {
    json!({
        "deviceId": device.device_id,
        "name": device.name,
        "platform": device.platform,
        "online": online,
        "lastSeenAt": instant(device.last_seen_at),
        "createdAt": instant(device.date_created),
    })
}

async fn my_devices(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let app = call.state;
    let online = app.status.devices.online_device_ids(who.user.id);
    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    let devices = devices::list_for_user(&mut connection, &who.domain).await.map_err(domain_error)?;
    Ok(devices.iter().map(|device| device_json(device, online.contains(&device.device_id))).collect())
}

async fn register_device(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let device_id: Uuid = call.arg("deviceId")?;
    let name: String = call.arg("name")?;
    let platform = DevicePlatform::parse(&call.arg::<String>("platform")?)
        .ok_or_else(|| ApiError::bad_request("Invalid argument"))?;
    let app = call.state;
    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    let device =
        devices::register(&mut connection, &who.domain, device_id, &name, platform).await.map_err(domain_error)?;
    drop(connection);
    // Registering is the first sign of life, so that the device can be sent to at once.
    app.publisher.device_presence(who.user.id, device_id).await.map_err(ApiError::Internal)?;
    Ok(device_json(&device, true))
}

async fn rename_device(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let device_id: Uuid = call.arg("deviceId")?;
    let name: String = call.arg("name")?;
    let app = call.state;
    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    let renamed = devices::rename(&mut connection, &who.domain, device_id, &name).await.map_err(domain_error)?;
    Ok(renamed.map_or(Json::Null, |device| device_json(&device, app.status.devices.is_online(who.user.id, device_id))))
}

async fn remove_device(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let device_id: Uuid = call.arg("deviceId")?;
    let mut tx = call.state.pool.begin().await?;
    let removed = devices::remove(&mut tx, &who.domain, device_id).await.map_err(domain_error)?;
    tx.commit().await?;
    Ok(json!(removed))
}

async fn ping_device(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let device_id: Uuid = call.arg("deviceId")?;
    let app = call.state;
    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    if !devices::ping(&mut connection, &who.domain, device_id).await.map_err(domain_error)? {
        return Ok(json!(false));
    }
    drop(connection);
    app.publisher.device_presence(who.user.id, device_id).await.map_err(ApiError::Internal)?;
    Ok(json!(true))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommandArguments {
    device_id: Uuid,
    command: DeviceCommandType,
    media_type: Option<MediaType>,
    media_id: Option<Uuid>,
    start_id: Option<Uuid>,
    play_queue_id: Option<Uuid>,
    /// A position can be beyond what the integer of the schema holds.
    position_in_milliseconds: Option<f64>,
    target_device_id: Option<Uuid>,
}

async fn send_command(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let args: CommandArguments = call.args_as()?;
    let app = call.state;
    let user_id = who.user.id;
    let status = &app.status;
    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    // A device that is unknown and one of somebody else look the same.
    if devices::find_owned(&mut connection, user_id, args.device_id).await?.is_none() {
        return Ok(json!(false));
    }
    // Only a device that is online listens: refused here, so that the sender can say so.
    if !status.devices.is_online(user_id, args.device_id) {
        return Ok(json!(false));
    }
    let needs_session = matches!(
        args.command,
        DeviceCommandType::TakeoverQueue | DeviceCommandType::StartFollow | DeviceCommandType::HandoffQueue
    );
    let session = args.play_queue_id.and_then(|queue| status.sessions.find(queue));
    if needs_session && session.is_none() {
        return Ok(json!(false));
    }
    if args.command == DeviceCommandType::HandoffQueue {
        // The queue goes on to the target, which has to be another device of the caller that
        // is online as well.
        let Some(target) = args.target_device_id.filter(|target| *target != args.device_id) else {
            return Ok(json!(false));
        };
        if devices::find_owned(&mut connection, user_id, target).await?.is_none()
            || !status.devices.is_online(user_id, target)
        {
            return Ok(json!(false));
        }
        // The device that is asked has to be the one that plays the queue. A session that
        // names no device is let through: the device itself knows whether the queue is its own.
        let playing_on = session.as_ref().and_then(|session| session.device_id);
        if playing_on.is_some_and(|device| device != args.device_id) {
            return Ok(json!(false));
        }
    }
    drop(connection);
    app.publisher
        .device_command(DeviceCommandData {
            owner_user_id: Some(user_id),
            device_id: Some(args.device_id),
            command: Some(args.command),
            media_type: args.media_type,
            media_id: args.media_id,
            start_id: args.start_id,
            play_queue_id: args.play_queue_id,
            position_in_milliseconds: args.position_in_milliseconds.map(|position| position as i64),
            target_device_id: args.target_device_id,
            ..DeviceCommandData::default()
        })
        .await
        .map_err(ApiError::Internal)?;
    Ok(json!(true))
}

/// The commands for one of the caller's own devices, from the moment of subscribing. That the
/// device is the caller's is settled once, here; after that a command counts when it names
/// both the owner and the device, because the id of a device is only unique per user.
async fn commands(call: Call<'_, App>) -> ApiResult<SubscriptionStream> {
    let who = who(&call).await?;
    let device_id: Uuid = call.arg("deviceId")?;
    let app = call.state;
    let user_id = who.user.id;
    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    if devices::find_owned(&mut connection, user_id, device_id).await?.is_none() {
        return Err(ApiError::bad_request("Unknown device"));
    }
    let stream = live(app.status.broadcaster.subscribe_device_commands())
        .filter(move |command| {
            futures_util::future::ready(command.owner_user_id == Some(user_id) && command.device_id == Some(device_id))
        })
        .map(|command| Ok(command_json(&command)));
    Ok(stream.boxed())
}

fn command_json(command: &DeviceCommandData) -> Json {
    json!({
        "deviceId": command.device_id,
        "command": command.command,
        "mediaType": command.media_type,
        "mediaId": command.media_id,
        "startId": command.start_id,
        "playQueueId": command.play_queue_id,
        "positionInMilliseconds": command.position_in_milliseconds.map(|position| position as f64),
        "targetDeviceId": command.target_device_id,
        "timestamp": instant_or_null(command.timestamp),
    })
}
