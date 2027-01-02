//! Consumes the status exchange into the registries.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use ister_wire::messages::{
    DeviceCommandData, DevicePresenceData, EventFailureStatusData, FollowerStatusData, NodeActivityStatusData,
    PlaybackCommandData, PlaybackStatusData, QueueStatsStatusData, TranscodeActivityStatusData,
};
use ister_wire::{TYPE_ID_HEADER, WireMessage};
use lapin::options::{BasicConsumeOptions, ExchangeDeclareOptions, QueueBindOptions, QueueDeclareOptions};
use lapin::types::{AMQPValue, FieldTable, ShortString};
use lapin::ExchangeKind;

use super::{
    ActivityEvent, DevicePresenceRegistry, FollowerRegistry, PlaybackSessionRegistry, QueueStatsRegistry,
    RecentFailuresBuffer, SESSION_TIMEOUT, StatusBroadcaster, TranscodeActivityRegistry,
};
use crate::activity::NodeActivityRegistry;
use crate::messaging::{Broker, STATUS_EXCHANGE};

/// Everything a node knows of the cluster's live state.
#[derive(Default)]
pub struct ClusterStatus {
    pub node_activity: Arc<NodeActivityRegistry>,
    pub transcode_activity: TranscodeActivityRegistry,
    pub queue_stats: QueueStatsRegistry,
    pub recent_failures: RecentFailuresBuffer,
    pub sessions: PlaybackSessionRegistry,
    pub followers: FollowerRegistry,
    pub devices: DevicePresenceRegistry,
    pub broadcaster: StatusBroadcaster,
}

impl ClusterStatus {
    /// Takes one status message in. `false` when the type is not one this node knows: a node
    /// of a later version may say more than this one understands, which is no reason to fail.
    pub fn accept(&self, type_id: &str, body: &[u8]) -> serde_json::Result<bool> {
        let now = Utc::now();
        if type_id == NodeActivityStatusData::TYPE_ID {
            let data = NodeActivityStatusData::from_body(body)?;
            self.node_activity.update_node(data.clone());
            self.broadcaster.emit_activity(ActivityEvent::NodeActivity(data));
        } else if type_id == TranscodeActivityStatusData::TYPE_ID {
            let data = TranscodeActivityStatusData::from_body(body)?;
            self.transcode_activity.update(data.clone());
            self.broadcaster.emit_activity(ActivityEvent::TranscodeActivity(data));
        } else if type_id == QueueStatsStatusData::TYPE_ID {
            let data = QueueStatsStatusData::from_body(body)?;
            self.queue_stats.update(&data);
            self.broadcaster.emit_activity(ActivityEvent::QueueStats(data));
        } else if type_id == EventFailureStatusData::TYPE_ID {
            let data = EventFailureStatusData::from_body(body)?;
            self.recent_failures.add(data.clone());
            self.broadcaster.emit_activity(ActivityEvent::Failure(data));
        } else if type_id == PlaybackStatusData::TYPE_ID {
            let data = PlaybackStatusData::from_body(body)?;
            match (data.ended, data.play_queue_id) {
                (true, Some(id)) => {
                    self.sessions.remove(id);
                }
                _ => self.sessions.update(data, now),
            }
            self.broadcaster.emit_now_playing(self.sessions.snapshot());
        } else if type_id == PlaybackCommandData::TYPE_ID {
            self.broadcaster.emit_command(PlaybackCommandData::from_body(body)?);
        } else if type_id == DeviceCommandData::TYPE_ID {
            self.broadcaster.emit_device_command(DeviceCommandData::from_body(body)?);
        } else if type_id == DevicePresenceData::TYPE_ID {
            // Registry only: whether a device is online is asked for, not broadcast.
            self.devices.update(&DevicePresenceData::from_body(body)?, now);
        } else if type_id == FollowerStatusData::TYPE_ID {
            self.followers.update(&FollowerStatusData::from_body(body)?, now);
            // The follower count rides on the now-playing sessions.
            self.broadcaster.emit_now_playing(self.sessions.snapshot());
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// Drops what was not heard of for too long. Run every fifteen seconds or so.
    pub fn sweep(&self) {
        let now = Utc::now();
        let timeout = chrono::Duration::from_std(SESSION_TIMEOUT).unwrap_or(chrono::Duration::seconds(60));
        let sessions_expired = self.sessions.remove_expired(timeout, now);
        let followers_expired = self.followers.remove_expired(timeout, now);
        self.devices.remove_expired(timeout, now);
        if sessions_expired || followers_expired {
            self.broadcaster.emit_now_playing(self.sessions.snapshot());
        }
        self.transcode_activity.sweep(now);
    }
}

/// Consumes the status exchange until the task is dropped, on a queue of this node's own that
/// goes away with its connection: status never piles up for a node that is down.
pub async fn run_listener(broker: Broker, status: Arc<ClusterStatus>) {
    let sweeper = {
        let status = status.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(15)).await;
                status.sweep();
            }
        })
    };
    loop {
        if let Err(error) = listen_once(&broker, &status).await {
            tracing::warn!("The status listener stopped ({error}); connecting again in 5 s");
        }
        if sweeper.is_finished() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn listen_once(broker: &Broker, status: &ClusterStatus) -> lapin::Result<()> {
    if let Some(local) = broker.as_local() {
        let mut messages = local.status();
        loop {
            match messages.recv().await {
                Ok(message) => take_in(status, text_header(&message.properties, TYPE_ID_HEADER), &message.body),
                // Status is only of use while it is fresh: what was missed is not asked for again.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::debug!("The status listener fell {missed} message(s) behind");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return Ok(()),
            }
        }
    }
    let channel = broker.channel().await?;
    channel
        .exchange_declare(
            ShortString::truncated(STATUS_EXCHANGE),
            ExchangeKind::Fanout,
            ExchangeDeclareOptions { durable: true, ..ExchangeDeclareOptions::default() },
            FieldTable::default(),
        )
        .await?;
    let name = format!("ister.status.{}", uuid::Uuid::new_v4().simple());
    let queue = channel
        .queue_declare(
            ShortString::truncated(&name),
            QueueDeclareOptions { exclusive: true, auto_delete: true, ..QueueDeclareOptions::default() },
            FieldTable::default(),
        )
        .await?;
    channel
        .queue_bind(
            queue.name().clone(),
            ShortString::truncated(STATUS_EXCHANGE),
            ShortString::truncated(""),
            QueueBindOptions::default(),
            FieldTable::default(),
        )
        .await?;
    let mut consumer = channel
        .basic_consume(
            queue.name().clone(),
            ShortString::truncated(""),
            BasicConsumeOptions { no_ack: true, ..BasicConsumeOptions::default() },
            FieldTable::default(),
        )
        .await?;
    while let Some(delivery) = consumer.next().await {
        let delivery = delivery?;
        take_in(status, text_header(&delivery.properties, TYPE_ID_HEADER), &delivery.data);
    }
    Ok(())
}

fn text_header(properties: &lapin::BasicProperties, name: &str) -> Option<String> {
    match properties.headers().as_ref()?.inner().get(name)? {
        AMQPValue::LongString(value) => Some(String::from_utf8_lossy(value.as_bytes()).into_owned()),
        _ => None,
    }
}

fn take_in(status: &ClusterStatus, type_id: Option<String>, body: &[u8]) {
    match status.accept(type_id.as_deref().unwrap_or(""), body) {
        Ok(true) => {}
        Ok(false) => tracing::debug!("Ignoring a status message of unknown type {type_id:?}"),
        Err(error) => tracing::warn!("A status message of type {type_id:?} cannot be read: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_wire::enums::PlayState;
    use uuid::Uuid;

    #[test]
    fn a_heartbeat_makes_a_session_and_its_end_removes_it() {
        let status = ClusterStatus::default();
        let queue = Uuid::new_v4();
        let playing = PlaybackStatusData {
            play_queue_id: Some(queue),
            play_state: Some(PlayState::Playing),
            ..Default::default()
        };
        assert!(status.accept(PlaybackStatusData::TYPE_ID, &playing.to_body()).unwrap());
        assert_eq!(status.broadcaster.subscribe_now_playing().borrow().len(), 1);

        let ended = PlaybackStatusData { play_queue_id: Some(queue), ended: true, ..Default::default() };
        status.accept(PlaybackStatusData::TYPE_ID, &ended.to_body()).unwrap();
        assert!(status.broadcaster.subscribe_now_playing().borrow().is_empty());
    }

    #[test]
    fn each_kind_of_status_lands_in_its_registry() {
        let status = ClusterStatus::default();
        let node = NodeActivityStatusData { node_name: Some("a".into()), ..Default::default() };
        status.accept(NodeActivityStatusData::TYPE_ID, &node.to_body()).unwrap();
        let failure = EventFailureStatusData { queue: Some("q".into()), ..Default::default() };
        status.accept(EventFailureStatusData::TYPE_ID, &failure.to_body()).unwrap();

        assert_eq!(status.node_activity.nodes_snapshot().len(), 1);
        assert_eq!(status.recent_failures.snapshot().len(), 1);
        assert_eq!(status.broadcaster.subscribe_activity().0, Some(ActivityEvent::Failure(failure)));
    }

    #[test]
    fn a_type_of_a_later_version_is_ignored_and_a_broken_body_is_an_error() {
        let status = ClusterStatus::default();
        assert!(!status.accept("app.ister.core.eventdata.SomethingNewStatusData", b"{}").unwrap());
        assert!(status.accept(PlaybackStatusData::TYPE_ID, b"not json").is_err());
    }
}
