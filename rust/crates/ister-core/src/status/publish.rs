//! What a node tells the cluster about playback, followers and devices.

use chrono::Utc;
use ister_wire::enums::{DevicePlatform, PlayState, PlaybackCommandType, RepeatMode};
use ister_wire::messages::{
    DeviceCommandData, DevicePresenceData, FollowerStatusData, PlaybackCommandData, PlaybackStatusData,
};
use uuid::Uuid;

use crate::messaging::MessageSender;

#[derive(Clone)]
pub struct StatusPublisher {
    sender: MessageSender,
    node_name: String,
}

impl StatusPublisher {
    pub fn new(sender: MessageSender, node_name: impl Into<String>) -> Self {
        Self { sender, node_name: node_name.into() }
    }

    /// A heartbeat of a session; the node and the time are filled in here.
    pub async fn playback(&self, mut data: PlaybackStatusData) -> anyhow::Result<()> {
        data.node_name = Some(self.node_name.clone());
        data.timestamp = Some(Utc::now());
        if data.play_state.is_none() {
            data.play_state = Some(PlayState::Playing);
        }
        self.sender.send_status(&data).await
    }

    pub async fn playback_ended(&self, session_id: Uuid, user_id: Uuid) -> anyhow::Result<()> {
        let data = PlaybackStatusData {
            play_queue_id: Some(session_id),
            user_id: Some(user_id),
            ended: true,
            node_name: Some(self.node_name.clone()),
            timestamp: Some(Utc::now()),
            ..PlaybackStatusData::default()
        };
        self.sender.send_status(&data).await
    }

    pub async fn command(
        &self,
        play_queue_id: Uuid,
        command: PlaybackCommandType,
        position_in_milliseconds: Option<i64>,
        play_queue_item_id: Option<Uuid>,
        repeat_mode: Option<RepeatMode>,
    ) -> anyhow::Result<()> {
        let data = PlaybackCommandData {
            play_queue_id: Some(play_queue_id),
            command: Some(command),
            position_in_milliseconds,
            play_queue_item_id,
            repeat_mode,
            timestamp: Some(Utc::now()),
            ..PlaybackCommandData::default()
        };
        self.sender.send_status(&data).await
    }

    pub async fn volume(&self, play_queue_id: Uuid, volume: i32) -> anyhow::Result<()> {
        let data = PlaybackCommandData {
            play_queue_id: Some(play_queue_id),
            command: Some(PlaybackCommandType::SetVolume),
            volume: Some(volume),
            timestamp: Some(Utc::now()),
            ..PlaybackCommandData::default()
        };
        self.sender.send_status(&data).await
    }

    pub async fn queue_changed(&self, play_queue_id: Uuid) -> anyhow::Result<()> {
        self.command(play_queue_id, PlaybackCommandType::QueueChanged, None, None, None).await
    }

    pub async fn stop_follow(&self, play_queue_id: Uuid, target_device_id: &str) -> anyhow::Result<()> {
        let data = PlaybackCommandData {
            play_queue_id: Some(play_queue_id),
            command: Some(PlaybackCommandType::StopFollow),
            target_device_id: Some(target_device_id.to_string()),
            timestamp: Some(Utc::now()),
            ..PlaybackCommandData::default()
        };
        self.sender.send_status(&data).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn follower(
        &self,
        play_queue_id: Uuid,
        device_id: &str,
        user_id: Uuid,
        user_name: Option<&str>,
        device_name: Option<&str>,
        platform: Option<DevicePlatform>,
        active: bool,
    ) -> anyhow::Result<()> {
        let data = FollowerStatusData {
            play_queue_id: Some(play_queue_id),
            device_id: Some(device_id.to_string()),
            user_id: Some(user_id),
            user_name: user_name.map(str::to_string),
            device_name: device_name.map(str::to_string),
            platform,
            active,
            forced: false,
            timestamp: Some(Utc::now()),
        };
        self.sender.send_status(&data).await
    }

    /// The session's owner removes a follower.
    pub async fn kick(&self, play_queue_id: Uuid, device_id: &str, user_id: Uuid) -> anyhow::Result<()> {
        let data = FollowerStatusData {
            play_queue_id: Some(play_queue_id),
            device_id: Some(device_id.to_string()),
            user_id: Some(user_id),
            active: false,
            forced: true,
            timestamp: Some(Utc::now()),
            ..FollowerStatusData::default()
        };
        self.sender.send_status(&data).await
    }

    pub async fn device_command(&self, mut command: DeviceCommandData) -> anyhow::Result<()> {
        command.timestamp = Some(Utc::now());
        self.sender.send_status(&command).await
    }

    pub async fn device_presence(&self, owner_user_id: Uuid, device_id: Uuid) -> anyhow::Result<()> {
        let data = DevicePresenceData {
            owner_user_id: Some(owner_user_id),
            device_id: Some(device_id),
            timestamp: Some(Utc::now()),
        };
        self.sender.send_status(&data).await
    }
}
