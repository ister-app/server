//! Bridges the registries to whoever subscribes (the GraphQL websocket subscriptions).
//!
//! Two invariants. The activity and now-playing streams replay their latest value: a new
//! subscriber must get the current state at once, and an emit from the status listener must
//! never block. The command streams deliberately do not replay: a (re)subscriber replaying
//! the last command would execute it again, and with no live subscriber a command has no
//! addressee.

use std::sync::Mutex;

use ister_wire::messages::{
    DeviceCommandData, EventFailureStatusData, NodeActivityStatusData, PlaybackCommandData, PlaybackStatusData,
    QueueStatsStatusData, TranscodeActivityStatusData,
};
use tokio::sync::{broadcast, watch};

/// One piece of news on the `serverActivity` stream.
#[derive(Debug, Clone, PartialEq)]
pub enum ActivityEvent {
    NodeActivity(NodeActivityStatusData),
    TranscodeActivity(TranscodeActivityStatusData),
    QueueStats(QueueStatsStatusData),
    Failure(EventFailureStatusData),
}

pub struct StatusBroadcaster {
    activity: broadcast::Sender<ActivityEvent>,
    last_activity: Mutex<Option<ActivityEvent>>,
    now_playing: watch::Sender<Vec<PlaybackStatusData>>,
    commands: broadcast::Sender<PlaybackCommandData>,
    device_commands: broadcast::Sender<DeviceCommandData>,
}

impl Default for StatusBroadcaster {
    fn default() -> Self {
        Self {
            activity: broadcast::channel(1024).0,
            last_activity: Mutex::new(None),
            // Seeded, so that a subscriber on a fresh node gets the (empty) list at once
            // instead of waiting for the first heartbeat.
            now_playing: watch::channel(Vec::new()).0,
            commands: broadcast::channel(256).0,
            device_commands: broadcast::channel(256).0,
        }
    }
}

impl StatusBroadcaster {
    pub fn emit_activity(&self, event: ActivityEvent) {
        // Under the lock, so that a subscriber sees either the replayed value or the live
        // one for every event, never neither.
        let mut last = self.last_activity.lock().unwrap_or_else(|e| e.into_inner());
        *last = Some(event.clone());
        let _ = self.activity.send(event);
    }

    /// The latest event, if there was one, and everything after it.
    pub fn subscribe_activity(&self) -> (Option<ActivityEvent>, broadcast::Receiver<ActivityEvent>) {
        let last = self.last_activity.lock().unwrap_or_else(|e| e.into_inner());
        (last.clone(), self.activity.subscribe())
    }

    /// Every change of the registry emits the full new list, so the replayed value always
    /// equals the current state.
    pub fn emit_now_playing(&self, sessions: Vec<PlaybackStatusData>) {
        self.now_playing.send_replace(sessions);
    }

    pub fn subscribe_now_playing(&self) -> watch::Receiver<Vec<PlaybackStatusData>> {
        self.now_playing.subscribe()
    }

    pub fn emit_command(&self, command: PlaybackCommandData) {
        let _ = self.commands.send(command);
    }

    pub fn subscribe_commands(&self) -> broadcast::Receiver<PlaybackCommandData> {
        self.commands.subscribe()
    }

    pub fn emit_device_command(&self, command: DeviceCommandData) {
        let _ = self.device_commands.send(command);
    }

    pub fn subscribe_device_commands(&self) -> broadcast::Receiver<DeviceCommandData> {
        self.device_commands.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_new_subscriber_gets_the_latest_activity_and_the_current_sessions() {
        let broadcaster = StatusBroadcaster::default();
        assert!(broadcaster.subscribe_activity().0.is_none());
        assert!(broadcaster.subscribe_now_playing().borrow().is_empty());

        let event = ActivityEvent::Failure(EventFailureStatusData { queue: Some("q".into()), ..Default::default() });
        broadcaster.emit_activity(event.clone());
        broadcaster.emit_now_playing(vec![PlaybackStatusData::default()]);

        let (latest, mut live) = broadcaster.subscribe_activity();
        assert_eq!(latest, Some(event.clone()));
        broadcaster.emit_activity(event.clone());
        assert_eq!(live.recv().await.unwrap(), event);
        assert_eq!(broadcaster.subscribe_now_playing().borrow().len(), 1);
    }

    #[tokio::test]
    async fn a_command_is_not_replayed() {
        let broadcaster = StatusBroadcaster::default();
        broadcaster.emit_command(PlaybackCommandData::default());
        let mut late = broadcaster.subscribe_commands();
        assert!(matches!(late.try_recv(), Err(broadcast::error::TryRecvError::Empty)));
        broadcaster.emit_command(PlaybackCommandData::default());
        assert!(late.recv().await.is_ok());
    }
}
