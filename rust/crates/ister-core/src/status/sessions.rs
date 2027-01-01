use std::collections::HashMap;
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};
use ister_wire::enums::{ActivityKind, PlayState};
use ister_wire::messages::PlaybackStatusData;
use uuid::Uuid;

struct Entry {
    data: PlaybackStatusData,
    received_at: DateTime<Utc>,
    paused_since: Option<DateTime<Utc>>,
}

/// Somebody watching a media file: where, and for how long paused.
#[derive(Debug, Clone, PartialEq)]
pub struct Viewer {
    pub position_in_milliseconds: i64,
    pub paused_for: Duration,
}

/// Who is playing what, from the heartbeats of every node's clients.
#[derive(Default)]
pub struct PlaybackSessionRegistry {
    sessions: Mutex<HashMap<Uuid, Entry>>,
}

impl PlaybackSessionRegistry {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Entry>> {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn update(&self, heartbeat: PlaybackStatusData, now: DateTime<Utc>) {
        let Some(id) = heartbeat.play_queue_id else { return };
        let paused = heartbeat.play_state == Some(PlayState::Paused);
        let mut sessions = self.lock();
        let paused_since = match sessions.get(&id) {
            Some(existing) => {
                // Heartbeats of one session can overtake each other between nodes.
                if let (Some(old), Some(new)) = (existing.data.timestamp, heartbeat.timestamp)
                    && new < old
                {
                    return;
                }
                // A pause began when it was first seen, not at its latest heartbeat.
                if paused { existing.paused_since.or(Some(now)) } else { None }
            }
            None => paused.then_some(now),
        };
        sessions.insert(id, Entry { data: heartbeat, received_at: now, paused_since });
    }

    /// The viewers of a media file, on whichever node they are. Only real playback counts: a
    /// reading or game session does not need segments.
    pub fn viewers_of(&self, media_file_id: Uuid, now: DateTime<Utc>) -> Vec<Viewer> {
        self.lock()
            .values()
            .filter(|entry| entry.data.media_file_id == Some(media_file_id))
            .filter(|entry| entry.data.activity_kind.is_none_or(|kind| kind == ActivityKind::Playback))
            .map(|entry| Viewer {
                position_in_milliseconds: entry.data.progress_in_milliseconds,
                paused_for: entry.paused_since.map_or(Duration::zero(), |since| now - since),
            })
            .collect()
    }

    /// Whether any session was dropped.
    pub fn remove_expired(&self, timeout: Duration, now: DateTime<Utc>) -> bool {
        let cutoff = now - timeout;
        let mut sessions = self.lock();
        let before = sessions.len();
        sessions.retain(|_, entry| entry.received_at >= cutoff);
        sessions.len() != before
    }

    pub fn remove(&self, play_queue_id: Uuid) -> bool {
        self.lock().remove(&play_queue_id).is_some()
    }

    pub fn find(&self, play_queue_id: Uuid) -> Option<PlaybackStatusData> {
        self.lock().get(&play_queue_id).map(|entry| entry.data.clone())
    }

    /// Every session, by user name, the nameless last.
    pub fn snapshot(&self) -> Vec<PlaybackStatusData> {
        let mut sessions: Vec<PlaybackStatusData> = self.lock().values().map(|entry| entry.data.clone()).collect();
        sessions.sort_by(|a, b| match (&a.user_name, &b.user_name) {
            (Some(a), Some(b)) => a.cmp(b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });
        sessions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heartbeat(queue: Uuid, file: Uuid, state: PlayState, at: DateTime<Utc>) -> PlaybackStatusData {
        PlaybackStatusData {
            play_queue_id: Some(queue),
            media_file_id: Some(file),
            play_state: Some(state),
            timestamp: Some(at),
            progress_in_milliseconds: 1000,
            ..Default::default()
        }
    }

    #[test]
    fn a_pause_began_when_it_was_first_seen() {
        let registry = PlaybackSessionRegistry::default();
        let (queue, file) = (Uuid::new_v4(), Uuid::new_v4());
        let start = Utc::now();
        registry.update(heartbeat(queue, file, PlayState::Paused, start), start);
        let later = start + Duration::seconds(30);
        registry.update(heartbeat(queue, file, PlayState::Paused, later), later);
        assert_eq!(registry.viewers_of(file, later + Duration::seconds(10))[0].paused_for, Duration::seconds(40));

        let playing = later + Duration::seconds(20);
        registry.update(heartbeat(queue, file, PlayState::Playing, playing), playing);
        assert_eq!(registry.viewers_of(file, playing)[0].paused_for, Duration::zero());
    }

    #[test]
    fn an_older_heartbeat_does_not_replace_a_newer_one() {
        let registry = PlaybackSessionRegistry::default();
        let (queue, file) = (Uuid::new_v4(), Uuid::new_v4());
        let now = Utc::now();
        let mut newer = heartbeat(queue, file, PlayState::Playing, now);
        newer.progress_in_milliseconds = 9000;
        registry.update(newer, now);
        registry.update(heartbeat(queue, file, PlayState::Playing, now - Duration::seconds(5)), now);
        assert_eq!(registry.find(queue).unwrap().progress_in_milliseconds, 9000);
    }

    #[test]
    fn only_playback_makes_a_viewer_and_sessions_expire() {
        let registry = PlaybackSessionRegistry::default();
        let file = Uuid::new_v4();
        let now = Utc::now();
        let mut reading = heartbeat(Uuid::new_v4(), file, PlayState::Playing, now);
        reading.activity_kind = Some(ActivityKind::Reading);
        registry.update(reading, now);
        registry.update(heartbeat(Uuid::new_v4(), file, PlayState::Playing, now), now);
        assert_eq!(registry.viewers_of(file, now).len(), 1);
        assert_eq!(registry.snapshot().len(), 2);

        assert!(!registry.remove_expired(Duration::seconds(60), now + Duration::seconds(30)));
        assert!(registry.remove_expired(Duration::seconds(60), now + Duration::seconds(61)));
        assert!(registry.snapshot().is_empty());
    }

    #[test]
    fn the_snapshot_is_sorted_by_user_name_with_the_nameless_last() {
        let registry = PlaybackSessionRegistry::default();
        let now = Utc::now();
        for name in [Some("zoe"), None, Some("adam")] {
            let mut data = heartbeat(Uuid::new_v4(), Uuid::new_v4(), PlayState::Playing, now);
            data.user_name = name.map(str::to_string);
            registry.update(data, now);
        }
        let names: Vec<_> = registry.snapshot().into_iter().map(|s| s.user_name).collect();
        assert_eq!(names, [Some("adam".to_string()), Some("zoe".to_string()), None]);
    }
}
