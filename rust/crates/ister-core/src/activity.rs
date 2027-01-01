//! What this node is working on right now, and the last word of every node in the cluster.
//!
//! The consumers register each delivery here while its handler runs; a handler says what it is
//! working on through [`subject`], [`step`], [`context`] and [`directory`], which do nothing
//! outside a delivery, so a handler never needs to know about the registry.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use ister_wire::messages::{NodeActivityStatusData, NodeFacts, ProcessingItem};

use crate::messaging::MessageSender;

/// An unchanged snapshot is still published this often, so clients can grey out a node whose
/// timestamp stops advancing.
pub const KEEPALIVE: Duration = Duration::from_secs(60);
/// At most one publication per this long: per-delivery publishing would double the broker
/// traffic during a scan.
pub const PUBLISH_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct NodeActivityRegistry {
    tokens: AtomicU64,
    in_flight: Mutex<BTreeMap<u64, ProcessingItem>>,
    processed: AtomicU64,
    failed: AtomicU64,
    nodes: Mutex<BTreeMap<String, NodeActivityStatusData>>,
}

impl NodeActivityRegistry {
    /// Registers work starting on this node; the token is for [`Self::finished`].
    pub fn started(&self, queue: &str, event_type: &str, started_at: DateTime<Utc>) -> u64 {
        let token = self.tokens.fetch_add(1, Ordering::Relaxed) + 1;
        let item = ProcessingItem {
            queue: Some(queue.to_string()),
            event_type: Some(event_type.to_string()),
            started_at: Some(started_at),
            ..ProcessingItem::default()
        };
        self.lock_in_flight().insert(token, item);
        token
    }

    pub fn update(&self, token: u64, change: impl FnOnce(&mut ProcessingItem)) {
        if let Some(item) = self.lock_in_flight().get_mut(&token) {
            change(item);
        }
    }

    pub fn finished(&self, token: u64, failed: bool) {
        if self.lock_in_flight().remove(&token).is_some() {
            if failed { &self.failed } else { &self.processed }.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// This node's own activity, for publication on the status exchange.
    pub fn local_snapshot(&self, node_name: &str, now: DateTime<Utc>) -> NodeActivityStatusData {
        let mut processing: Vec<ProcessingItem> = self.lock_in_flight().values().cloned().collect();
        processing.sort_by_key(|item| item.started_at);
        NodeActivityStatusData {
            node_name: Some(node_name.to_string()),
            timestamp: Some(now),
            processing: Some(processing),
            processed_count: self.processed.load(Ordering::Relaxed) as i64,
            failed_count: self.failed.load(Ordering::Relaxed) as i64,
            facts: None,
        }
    }

    /// Stores the latest snapshot received from any node, this one included.
    pub fn update_node(&self, data: NodeActivityStatusData) {
        if let Some(name) = data.node_name.clone() {
            self.nodes.lock().unwrap_or_else(|e| e.into_inner()).insert(name, data);
        }
    }

    /// Last known activity per node, by node name.
    pub fn nodes_snapshot(&self) -> Vec<NodeActivityStatusData> {
        self.nodes.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect()
    }

    fn lock_in_flight(&self) -> std::sync::MutexGuard<'_, BTreeMap<u64, ProcessingItem>> {
        self.in_flight.lock().unwrap_or_else(|e| e.into_inner())
    }
}

tokio::task_local! {
    static CURRENT: (Arc<NodeActivityRegistry>, u64);
}

/// Runs `work` as the handling of one delivery, so that it can say what it is working on.
pub async fn scope<T>(
    registry: &Arc<NodeActivityRegistry>,
    queue: &str,
    event_type: &str,
    work: impl Future<Output = Result<T, crate::HandlerError>>,
) -> Result<T, crate::HandlerError> {
    let token = registry.started(queue, event_type, Utc::now());
    let result = CURRENT.scope((registry.clone(), token), work).await;
    registry.finished(token, result.is_err());
    result
}

fn annotate(change: impl FnOnce(&mut ProcessingItem)) {
    let _ = CURRENT.try_with(|(registry, token)| registry.update(*token, change));
}

/// Reports what is being worked on (a file name, an entity's title).
pub fn subject(subject: impl Into<String>) {
    let subject = subject.into();
    annotate(|item| item.subject = Some(subject));
}

/// Reports the current sub-step as a machine token (`probe`, …).
pub fn step(step: impl Into<String>) {
    let step = step.into();
    annotate(|item| item.step = Some(step));
}

/// Reports the entity the work belongs to: a machine token for its kind (`show`, `movie`,
/// `album`, `book`, `podcast`, `person`, `library`), its id and a display title. Clients group
/// work items on it, so every step of one media file lands under one heading.
pub fn context(kind: &str, id: &str, title: &str) {
    annotate(|item| {
        item.context_type = Some(kind.to_string());
        item.context_id = Some(id.to_string());
        item.context = Some(title.to_string());
    });
}

/// Reports the directory (disk) and library the work runs on.
pub fn directory(directory: Option<&str>, library: Option<&str>) {
    annotate(|item| {
        item.directory = directory.map(str::to_string);
        item.library = library.map(str::to_string);
    });
}

/// Decides when a snapshot is worth publishing: when it changed, or as a heartbeat.
#[derive(Default)]
pub struct PublishThrottle {
    last: Option<(Vec<ProcessingItem>, i64, i64, DateTime<Utc>)>,
}

impl PublishThrottle {
    pub fn should_publish(&mut self, snapshot: &NodeActivityStatusData) -> bool {
        let processing = snapshot.processing.clone().unwrap_or_default();
        let now = snapshot.timestamp.unwrap_or_else(Utc::now);
        if let Some((last_processing, processed, failed, at)) = &self.last
            && *last_processing == processing
            && *processed == snapshot.processed_count
            && *failed == snapshot.failed_count
            && (now - *at).to_std().is_ok_and(|age| age < KEEPALIVE)
        {
            return false;
        }
        self.last = Some((processing, snapshot.processed_count, snapshot.failed_count, now));
        true
    }
}

/// Publishes this node's activity on the status exchange until the task is dropped. The facts
/// (disk space, versions) ride on every publication; the keepalive is the floor of their
/// refresh rate.
pub async fn publish_loop(
    registry: Arc<NodeActivityRegistry>,
    sender: MessageSender,
    node_name: String,
    facts: impl Fn() -> Option<NodeFacts> + Send + 'static,
) {
    let mut throttle = PublishThrottle::default();
    loop {
        let mut snapshot = registry.local_snapshot(&node_name, Utc::now());
        if throttle.should_publish(&snapshot) {
            snapshot.facts = facts();
            if let Err(error) = sender.send_status(&snapshot).await {
                tracing::debug!("Could not publish the node activity: {error:#}");
                // Tried again at once when the broker is back, not after the keepalive.
                throttle = PublishThrottle::default();
            }
        }
        tokio::time::sleep(PUBLISH_INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HandlerError;

    #[tokio::test]
    async fn a_handler_annotates_its_own_delivery_and_is_counted() {
        let registry = Arc::new(NodeActivityRegistry::default());
        let seen = registry.clone();
        scope(&registry, "q.disk1", "MediaFileFoundData", async move {
            subject("s01e01.mkv");
            step("probe");
            context("show", "42", "Seinfeld");
            directory(Some("disk1"), Some("shows"));
            let snapshot = seen.local_snapshot("node", Utc::now());
            let item = &snapshot.processing.unwrap()[0];
            assert_eq!(item.queue.as_deref(), Some("q.disk1"));
            assert_eq!(item.event_type.as_deref(), Some("MediaFileFoundData"));
            assert_eq!(item.subject.as_deref(), Some("s01e01.mkv"));
            assert_eq!(item.step.as_deref(), Some("probe"));
            assert_eq!(
                (item.context_type.as_deref(), item.context_id.as_deref(), item.context.as_deref()),
                (Some("show"), Some("42"), Some("Seinfeld"))
            );
            assert_eq!((item.directory.as_deref(), item.library.as_deref()), (Some("disk1"), Some("shows")));
            Ok(())
        })
        .await
        .unwrap();
        let _ = scope(&registry, "q", "X", async { Err::<(), _>(HandlerError::permanent("no")) }).await;

        let snapshot = registry.local_snapshot("node", Utc::now());
        assert!(snapshot.processing.unwrap().is_empty());
        assert_eq!((snapshot.processed_count, snapshot.failed_count), (1, 1));
    }

    #[test]
    fn outside_a_delivery_the_annotations_do_nothing() {
        subject("nothing");
        step("nothing");
    }

    #[test]
    fn publishes_on_a_change_and_as_a_heartbeat() {
        let registry = NodeActivityRegistry::default();
        let mut throttle = PublishThrottle::default();
        let start = Utc::now();
        assert!(throttle.should_publish(&registry.local_snapshot("n", start)));
        assert!(!throttle.should_publish(&registry.local_snapshot("n", start + chrono::Duration::seconds(2))));

        let token = registry.started("q", "X", start);
        assert!(throttle.should_publish(&registry.local_snapshot("n", start + chrono::Duration::seconds(4))));
        registry.update(token, |item| item.step = Some("probe".into()));
        assert!(throttle.should_publish(&registry.local_snapshot("n", start + chrono::Duration::seconds(6))));
        assert!(!throttle.should_publish(&registry.local_snapshot("n", start + chrono::Duration::seconds(8))));
        assert!(throttle.should_publish(&registry.local_snapshot("n", start + chrono::Duration::seconds(70))));
    }

    #[test]
    fn the_last_snapshot_of_every_node_is_kept_by_name() {
        let registry = NodeActivityRegistry::default();
        for name in ["b", "a", "b"] {
            registry.update_node(NodeActivityStatusData { node_name: Some(name.into()), ..Default::default() });
        }
        let names: Vec<_> = registry.nodes_snapshot().into_iter().map(|n| n.node_name.unwrap()).collect();
        assert_eq!(names, ["a", "b"]);
    }
}
