//! The live state of the cluster.
//!
//! Separate from the work queues, every node publishes its state to a fanout exchange that
//! each node consumes on a queue of its own, so the state converges everywhere and any node can
//! answer a subscription. Nothing in here touches the database.

mod broadcaster;
mod followers;
mod listener;
mod publish;
mod queue_depth;
mod registries;
mod sessions;

pub use broadcaster::{ActivityEvent, StatusBroadcaster};
pub use followers::{DevicePresenceRegistry, FollowerInfo, FollowerRegistry};
pub use listener::{ClusterStatus, run_listener};
pub use publish::StatusPublisher;
pub use queue_depth::poll_queue_depths;
pub use registries::{QueueStatsRegistry, RecentFailuresBuffer, TranscodeActivityRegistry};
pub use sessions::{PlaybackSessionRegistry, Viewer};

/// A playback session, a follower or a device that was not heard of for this long is gone.
pub const SESSION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
