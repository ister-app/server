use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};
use ister_wire::messages::{EventFailureStatusData, QueueStat, QueueStatsStatusData, TranscodeActivityStatusData};

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The depth and consumers of every queue any node reported, by queue name.
#[derive(Default)]
pub struct QueueStatsRegistry {
    stats: Mutex<BTreeMap<String, QueueStat>>,
}

impl QueueStatsRegistry {
    pub fn update(&self, data: &QueueStatsStatusData) {
        let mut stats = lock(&self.stats);
        for stat in data.stats.iter().flatten() {
            if let Some(queue) = &stat.queue {
                stats.insert(queue.clone(), stat.clone());
            }
        }
    }

    pub fn snapshot(&self) -> Vec<QueueStat> {
        lock(&self.stats).values().cloned().collect()
    }
}

/// The last hundred dead-lettered events of the cluster, newest first. Live visibility only:
/// the dead-letter queue remains the durable record.
#[derive(Default)]
pub struct RecentFailuresBuffer {
    failures: Mutex<VecDeque<EventFailureStatusData>>,
}

impl RecentFailuresBuffer {
    pub const CAPACITY: usize = 100;

    pub fn add(&self, failure: EventFailureStatusData) {
        let mut failures = lock(&self.failures);
        failures.push_front(failure);
        failures.truncate(Self::CAPACITY);
    }

    pub fn snapshot(&self) -> Vec<EventFailureStatusData> {
        lock(&self.failures).iter().cloned().collect()
    }
}

/// What every node is transcoding, and what it was up to in the last hours.
#[derive(Default)]
pub struct TranscodeActivityRegistry {
    nodes: Mutex<BTreeMap<String, TranscodeActivityStatusData>>,
    history: Mutex<BTreeMap<String, TranscodeActivityStatusData>>,
}

impl TranscodeActivityRegistry {
    /// A node that stopped publishing (crashed mid-pass) disappears after this long.
    pub const EXPIRY: Duration = Duration::seconds(90);
    pub const HISTORY_EXPIRY: Duration = Duration::hours(6);

    pub fn update(&self, data: TranscodeActivityStatusData) {
        let Some(node) = data.node_name.clone() else { return };
        let waiting = data.capacity.as_ref().is_some_and(|capacity| capacity.passes_waiting > 0);
        if data.passes.as_ref().is_none_or(Vec::is_empty) && !waiting {
            // The publisher's final empty publication on the busy->idle transition.
            lock(&self.nodes).remove(&node);
        } else {
            lock(&self.nodes).insert(node.clone(), data.clone());
        }
        if data.capacity.is_some() || data.ended.is_some() {
            lock(&self.history).insert(node, data);
        }
    }

    pub fn nodes_snapshot(&self) -> Vec<TranscodeActivityStatusData> {
        lock(&self.nodes).values().cloned().collect()
    }

    pub fn history_snapshot(&self) -> Vec<TranscodeActivityStatusData> {
        lock(&self.history).values().cloned().collect()
    }

    pub fn sweep(&self, now: DateTime<Utc>) {
        let fresh = |cutoff: DateTime<Utc>| {
            move |_: &String, node: &mut TranscodeActivityStatusData| node.timestamp.is_none_or(|at| at >= cutoff)
        };
        lock(&self.nodes).retain(fresh(now - Self::EXPIRY));
        lock(&self.history).retain(fresh(now - Self::HISTORY_EXPIRY));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_wire::messages::{Capacity, TranscodePass};

    #[test]
    fn the_buffer_keeps_the_newest_hundred_newest_first() {
        let buffer = RecentFailuresBuffer::default();
        for i in 0..150 {
            buffer.add(EventFailureStatusData { queue: Some(format!("q{i}")), ..Default::default() });
        }
        let snapshot = buffer.snapshot();
        assert_eq!(snapshot.len(), 100);
        assert_eq!(snapshot[0].queue.as_deref(), Some("q149"));
        assert_eq!(snapshot[99].queue.as_deref(), Some("q50"));
    }

    #[test]
    fn queue_stats_are_kept_per_queue_and_sorted() {
        let registry = QueueStatsRegistry::default();
        let stat = |queue: &str, depth| QueueStat { queue: Some(queue.into()), depth, consumers: 1 };
        registry.update(&QueueStatsStatusData { stats: Some(vec![stat("b", 1), stat("a", 2)]), ..Default::default() });
        registry.update(&QueueStatsStatusData { stats: Some(vec![stat("b", 5)]), ..Default::default() });
        let snapshot = registry.snapshot();
        assert_eq!(snapshot.iter().map(|s| (s.queue.as_deref().unwrap(), s.depth)).collect::<Vec<_>>(), [("a", 2), ("b", 5)]);
    }

    #[test]
    fn an_idle_node_leaves_the_list_but_stays_in_the_history() {
        let registry = TranscodeActivityRegistry::default();
        let now = Utc::now();
        let busy = TranscodeActivityStatusData {
            node_name: Some("a".into()),
            timestamp: Some(now),
            passes: Some(vec![TranscodePass::default()]),
            capacity: Some(Capacity::default()),
            ..Default::default()
        };
        registry.update(busy.clone());
        assert_eq!(registry.nodes_snapshot().len(), 1);

        registry.update(TranscodeActivityStatusData { passes: Some(vec![]), ..busy.clone() });
        assert!(registry.nodes_snapshot().is_empty());
        assert_eq!(registry.history_snapshot().len(), 1);

        // Nothing running, but passes waiting for a slot: still shown.
        let waiting = TranscodeActivityStatusData {
            passes: Some(vec![]),
            capacity: Some(Capacity { passes_waiting: 2, ..Capacity::default() }),
            ..busy.clone()
        };
        registry.update(waiting);
        assert_eq!(registry.nodes_snapshot().len(), 1);

        registry.sweep(now + Duration::seconds(91));
        assert!(registry.nodes_snapshot().is_empty());
        assert_eq!(registry.history_snapshot().len(), 1);
        registry.sweep(now + Duration::hours(7));
        assert!(registry.history_snapshot().is_empty());
    }
}
