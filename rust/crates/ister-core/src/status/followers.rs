use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};
use ister_wire::enums::DevicePlatform;
use ister_wire::messages::{DevicePresenceData, FollowerStatusData};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub struct FollowerInfo {
    pub user_id: Uuid,
    pub user_name: Option<String>,
    pub device_id: String,
    pub device_name: Option<String>,
    pub platform: Option<DevicePlatform>,
    pub since: DateTime<Utc>,
}

struct Entry {
    user_id: Uuid,
    user_name: Option<String>,
    device_name: Option<String>,
    platform: Option<DevicePlatform>,
    since: DateTime<Utc>,
    received_at: DateTime<Utc>,
}

#[derive(Default)]
struct Followers {
    followers: HashMap<Uuid, BTreeMap<String, Entry>>,
    kicked: HashMap<Uuid, HashMap<String, DateTime<Utc>>>,
}

/// The devices that follow along with a play queue (party mode), per queue.
#[derive(Default)]
pub struct FollowerRegistry {
    state: Mutex<Followers>,
}

impl FollowerRegistry {
    fn lock(&self) -> std::sync::MutexGuard<'_, Followers> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn update(&self, data: &FollowerStatusData, now: DateTime<Utc>) {
        let (Some(queue), Some(device), Some(user)) = (data.play_queue_id, data.device_id.clone(), data.user_id) else {
            return;
        };
        let mut state = self.lock();
        if data.active {
            let devices = state.followers.entry(queue).or_default();
            // A heartbeat keeps the moment this device started following.
            let since = devices.get(&device).map_or(now, |existing| existing.since);
            devices.insert(
                device,
                Entry {
                    user_id: user,
                    user_name: data.user_name.clone(),
                    device_name: data.device_name.clone(),
                    platform: data.platform,
                    since,
                    received_at: now,
                },
            );
            return;
        }
        // A follower only removes its own entry: the user id must match, so one user cannot
        // deregister another user's device by reusing its device id. A forced deregistration
        // is the session owner kicking someone, and skips that check.
        if let Some(devices) = state.followers.get_mut(&queue) {
            if devices.get(&device).is_some_and(|entry| data.forced || entry.user_id == user) {
                devices.remove(&device);
            }
            if devices.is_empty() {
                state.followers.remove(&queue);
            }
        }
        if data.forced {
            // Without this the kicked client's next heartbeat would simply register it again.
            state.kicked.entry(queue).or_default().insert(device, now);
        }
    }

    /// Whether any follower was dropped.
    pub fn remove_expired(&self, timeout: Duration, now: DateTime<Utc>) -> bool {
        let cutoff = now - timeout;
        let mut state = self.lock();
        let mut removed = false;
        state.followers.retain(|_, devices| {
            let before = devices.len();
            devices.retain(|_, entry| entry.received_at >= cutoff);
            removed |= devices.len() != before;
            !devices.is_empty()
        });
        state.kicked.retain(|_, devices| {
            devices.retain(|_, kicked_at| *kicked_at >= cutoff);
            !devices.is_empty()
        });
        removed
    }

    pub fn active_user_ids(&self, play_queue_id: Uuid) -> BTreeSet<Uuid> {
        self.lock()
            .followers
            .get(&play_queue_id)
            .map(|devices| devices.values().map(|entry| entry.user_id).collect())
            .unwrap_or_default()
    }

    pub fn device_count(&self, play_queue_id: Uuid) -> usize {
        self.lock().followers.get(&play_queue_id).map_or(0, BTreeMap::len)
    }

    /// The followers of a queue, the longest-following first.
    pub fn followers(&self, play_queue_id: Uuid) -> Vec<FollowerInfo> {
        let state = self.lock();
        let mut followers: Vec<FollowerInfo> = state
            .followers
            .get(&play_queue_id)
            .into_iter()
            .flatten()
            .map(|(device_id, entry)| FollowerInfo {
                user_id: entry.user_id,
                user_name: entry.user_name.clone(),
                device_id: device_id.clone(),
                device_name: entry.device_name.clone(),
                platform: entry.platform,
                since: entry.since,
            })
            .collect();
        followers.sort_by_key(|follower| follower.since);
        followers
    }

    pub fn is_kicked(&self, play_queue_id: Uuid, device_id: &str) -> bool {
        self.lock().kicked.get(&play_queue_id).is_some_and(|devices| devices.contains_key(device_id))
    }
}

/// Which devices of a user are online, from their presence heartbeats.
#[derive(Default)]
pub struct DevicePresenceRegistry {
    online: Mutex<HashMap<Uuid, HashMap<Uuid, DateTime<Utc>>>>,
}

impl DevicePresenceRegistry {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, HashMap<Uuid, DateTime<Utc>>>> {
        self.online.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn update(&self, data: &DevicePresenceData, now: DateTime<Utc>) {
        if let (Some(owner), Some(device)) = (data.owner_user_id, data.device_id) {
            self.lock().entry(owner).or_default().insert(device, now);
        }
    }

    pub fn remove_expired(&self, timeout: Duration, now: DateTime<Utc>) -> bool {
        let cutoff = now - timeout;
        let mut removed = false;
        self.lock().retain(|_, devices| {
            let before = devices.len();
            devices.retain(|_, received_at| *received_at >= cutoff);
            removed |= devices.len() != before;
            !devices.is_empty()
        });
        removed
    }

    pub fn is_online(&self, owner_user_id: Uuid, device_id: Uuid) -> bool {
        self.lock().get(&owner_user_id).is_some_and(|devices| devices.contains_key(&device_id))
    }

    pub fn online_device_ids(&self, owner_user_id: Uuid) -> BTreeSet<Uuid> {
        self.lock().get(&owner_user_id).map(|devices| devices.keys().copied().collect()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn follower(queue: Uuid, device: &str, user: Uuid, active: bool, forced: bool) -> FollowerStatusData {
        FollowerStatusData {
            play_queue_id: Some(queue),
            device_id: Some(device.into()),
            user_id: Some(user),
            active,
            forced,
            ..Default::default()
        }
    }

    #[test]
    fn a_heartbeat_keeps_the_moment_following_started() {
        let registry = FollowerRegistry::default();
        let (queue, user) = (Uuid::new_v4(), Uuid::new_v4());
        let start = Utc::now();
        registry.update(&follower(queue, "tv", user, true, false), start);
        registry.update(&follower(queue, "tv", user, true, false), start + Duration::seconds(20));
        registry.update(&follower(queue, "phone", user, true, false), start + Duration::seconds(5));
        let followers = registry.followers(queue);
        assert_eq!(followers.iter().map(|f| f.device_id.as_str()).collect::<Vec<_>>(), ["tv", "phone"]);
        assert_eq!(followers[0].since, start);
        assert_eq!(registry.device_count(queue), 2);
        assert_eq!(registry.active_user_ids(queue).len(), 1);
    }

    #[test]
    fn only_the_follower_itself_or_a_kick_removes_a_device() {
        let registry = FollowerRegistry::default();
        let (queue, user, other) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let now = Utc::now();
        registry.update(&follower(queue, "tv", user, true, false), now);
        registry.update(&follower(queue, "tv", other, false, false), now);
        assert_eq!(registry.device_count(queue), 1);

        registry.update(&follower(queue, "tv", other, false, true), now);
        assert_eq!(registry.device_count(queue), 0);
        assert!(registry.is_kicked(queue, "tv"));

        registry.remove_expired(Duration::seconds(60), now + Duration::seconds(61));
        assert!(!registry.is_kicked(queue, "tv"));
    }

    #[test]
    fn followers_and_devices_expire() {
        let followers = FollowerRegistry::default();
        let devices = DevicePresenceRegistry::default();
        let (queue, user, device) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let now = Utc::now();
        followers.update(&follower(queue, "tv", user, true, false), now);
        devices.update(&DevicePresenceData { owner_user_id: Some(user), device_id: Some(device), ..Default::default() }, now);
        assert!(devices.is_online(user, device));
        assert_eq!(devices.online_device_ids(user).len(), 1);

        assert!(!followers.remove_expired(Duration::seconds(60), now + Duration::seconds(10)));
        assert!(followers.remove_expired(Duration::seconds(60), now + Duration::seconds(61)));
        assert!(devices.remove_expired(Duration::seconds(60), now + Duration::seconds(61)));
        assert!(!devices.is_online(user, device));
        assert!(followers.followers(queue).is_empty());
    }
}
