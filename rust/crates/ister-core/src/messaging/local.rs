//! A broker inside the process, for a server that runs alone on one computer and has no
//! RabbitMQ to talk to.
//!
//! It keeps what the rest of the server relies on: queues by name on the default exchange, a
//! message that is handed out again when its consumer went away before acknowledging it, and a
//! status exchange every listener gets a copy from. What is waiting when the server stops is
//! written to a file and read back at the next start, as a durable queue would keep it.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use lapin::BasicProperties;
use lapin::types::{AMQPValue, FieldTable, ShortString};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, broadcast};

use super::STATUS_EXCHANGE;

/// One message as it was published.
#[derive(Debug, Clone)]
pub struct Stored {
    pub exchange: String,
    pub routing_key: String,
    pub properties: BasicProperties,
    pub body: Vec<u8>,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Stored>,
    consumers: u32,
}

pub struct LocalBroker {
    queues: Mutex<HashMap<String, Queue>>,
    arrived: Notify,
    status: broadcast::Sender<Arc<Stored>>,
}

impl Default for LocalBroker {
    fn default() -> Self {
        Self { queues: Mutex::default(), arrived: Notify::new(), status: broadcast::channel(1024).0 }
    }
}

impl LocalBroker {
    fn queues(&self) -> MutexGuard<'_, HashMap<String, Queue>> {
        // Nothing under this lock can leave the map half changed.
        self.queues.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn declare(&self, queue: &str) {
        self.queues().entry(queue.to_string()).or_default();
    }

    pub fn delete(&self, queue: &str) {
        self.queues().remove(queue);
    }

    /// How many messages wait in the queue and how many consumers it has; `None` when nobody
    /// declared it.
    pub fn info(&self, queue: &str) -> Option<(u32, u32)> {
        let queues = self.queues();
        let queue = queues.get(queue)?;
        Some((u32::try_from(queue.waiting.len()).unwrap_or(u32::MAX), queue.consumers))
    }

    /// To a queue through the default exchange, or to every listener of the status exchange.
    /// `false` when there is no such queue: the message is gone, as an unroutable one is.
    pub fn publish(&self, exchange: &str, routing_key: &str, body: &[u8], properties: BasicProperties) -> bool {
        let message = Stored {
            exchange: exchange.to_string(),
            routing_key: routing_key.to_string(),
            properties,
            body: body.to_vec(),
        };
        if exchange == STATUS_EXCHANGE {
            // Nobody listening is not an error: status is only of use while it is fresh.
            let _ = self.status.send(Arc::new(message));
            return true;
        }
        if !exchange.is_empty() {
            return false;
        }
        let routed = match self.queues().get_mut(routing_key) {
            Some(queue) => {
                queue.waiting.push_back(message);
                true
            }
            None => false,
        };
        if routed {
            self.arrived.notify_waiters();
        }
        routed
    }

    /// Takes the oldest message off the queue for good.
    pub fn take(&self, queue: &str) -> Option<Stored> {
        self.queues().get_mut(queue)?.waiting.pop_front()
    }

    /// The oldest messages of the queue, which stay where they are.
    pub fn peek(&self, queue: &str, max: usize) -> Vec<Stored> {
        self.queues().get(queue).map(|queue| queue.waiting.iter().take(max).cloned().collect()).unwrap_or_default()
    }

    /// What is published to the status exchange from now on.
    pub fn status(&self) -> broadcast::Receiver<Arc<Stored>> {
        self.status.subscribe()
    }

    /// A consumer of these queues, which are declared if they were not.
    pub fn subscribe(self: &Arc<Self>, queues: &[String]) -> Subscription {
        let mut all = self.queues();
        for queue in queues {
            all.entry(queue.clone()).or_default().consumers += 1;
        }
        Subscription { broker: self.clone(), queues: queues.to_vec(), turn: 0 }
    }

    fn put_back(&self, queue: &str, message: Stored) {
        if let Some(queue) = self.queues().get_mut(queue) {
            queue.waiting.push_front(message);
        }
        self.arrived.notify_waiters();
    }

    /// Writes what is waiting to `path`, for [`Self::restore`] at the next start.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let kept: BTreeMap<String, Vec<Kept>> = self
            .queues()
            .iter()
            .map(|(name, queue)| (name.clone(), queue.waiting.iter().filter_map(Kept::of).collect::<Vec<_>>()))
            .filter(|(_, messages)| !messages.is_empty())
            .collect();
        let text = serde_json::to_vec(&kept).map_err(std::io::Error::other)?;
        let partial = path.with_extension("partial");
        std::fs::write(&partial, text)?;
        std::fs::rename(partial, path)
    }

    /// Reads what [`Self::save`] wrote and removes the file: after a crash the messages of the
    /// start before it must not come back a second time. Answers how many messages came back.
    pub fn restore(&self, path: &Path) -> std::io::Result<usize> {
        let text = match std::fs::read(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error),
        };
        std::fs::remove_file(path)?;
        let kept: BTreeMap<String, Vec<Kept>> = serde_json::from_slice(&text).map_err(std::io::Error::other)?;
        let mut count = 0;
        let mut queues = self.queues();
        for (name, messages) in kept {
            let queue = queues.entry(name.clone()).or_default();
            for message in messages {
                queue.waiting.push_back(message.stored(&name));
                count += 1;
            }
        }
        drop(queues);
        self.arrived.notify_waiters();
        Ok(count)
    }
}

/// A message in the file: its text headers and its body, which is JSON.
#[derive(Serialize, Deserialize)]
struct Kept {
    headers: BTreeMap<String, String>,
    content_type: Option<String>,
    content_encoding: Option<String>,
    body: String,
}

impl Kept {
    fn of(message: &Stored) -> Option<Self> {
        let body = String::from_utf8(message.body.clone()).ok()?;
        let mut headers = BTreeMap::new();
        for (name, value) in message.properties.headers().iter().flat_map(FieldTable::inner) {
            let text = match value {
                AMQPValue::LongString(text) => String::from_utf8_lossy(text.as_bytes()).into_owned(),
                AMQPValue::ShortString(text) => text.as_str().to_string(),
                _ => continue,
            };
            headers.insert(name.as_str().to_string(), text);
        }
        Some(Self {
            headers,
            content_type: message.properties.content_type().as_ref().map(|text| text.as_str().to_string()),
            content_encoding: message.properties.content_encoding().as_ref().map(|text| text.as_str().to_string()),
            body,
        })
    }

    fn stored(self, queue: &str) -> Stored {
        let mut headers = FieldTable::default();
        for (name, value) in self.headers {
            headers.insert(ShortString::truncated(&name), AMQPValue::LongString(value.into()));
        }
        let mut properties = BasicProperties::default().with_headers(headers).with_delivery_mode(2).with_priority(0);
        if let Some(content_type) = self.content_type {
            properties = properties.with_content_type(ShortString::truncated(&content_type));
        }
        if let Some(content_encoding) = self.content_encoding {
            properties = properties.with_content_encoding(ShortString::truncated(&content_encoding));
        }
        Stored { exchange: String::new(), routing_key: queue.to_string(), properties, body: self.body.into_bytes() }
    }
}

/// One consumer: it holds at most one message at a time, as a prefetch of one does.
pub struct Subscription {
    broker: Arc<LocalBroker>,
    queues: Vec<String>,
    turn: usize,
}

impl Subscription {
    /// The next message of any of the queues, waiting until there is one. The queues take
    /// turns, so a busy one does not starve the others.
    pub async fn next(&mut self) -> Lease {
        let broker = self.broker.clone();
        loop {
            let arrived = broker.arrived.notified();
            tokio::pin!(arrived);
            // Registered before looking, so a message published in between is not missed.
            arrived.as_mut().enable();
            if let Some(lease) = self.try_next() {
                return lease;
            }
            arrived.await;
        }
    }

    fn try_next(&mut self) -> Option<Lease> {
        let count = self.queues.len();
        let mut all = self.broker.queues();
        for offset in 0..count {
            let index = (self.turn + offset) % count;
            let name = &self.queues[index];
            if let Some(message) = all.get_mut(name).and_then(|queue| queue.waiting.pop_front()) {
                self.turn = index + 1;
                return Some(Lease { broker: self.broker.clone(), queue: name.clone(), message: Some(message) });
            }
        }
        None
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut all = self.broker.queues();
        for queue in &self.queues {
            if let Some(queue) = all.get_mut(queue) {
                queue.consumers = queue.consumers.saturating_sub(1);
            }
        }
    }
}

/// A message handed to a consumer. Dropped without [`Lease::ack`] it goes back to the front
/// of its queue: a consumer that was stopped halfway did not handle it.
pub struct Lease {
    broker: Arc<LocalBroker>,
    queue: String,
    message: Option<Stored>,
}

impl Lease {
    pub fn queue(&self) -> &str {
        &self.queue
    }

    pub fn message(&self) -> &Stored {
        self.message.as_ref().expect("a lease holds its message until it is acknowledged or dropped")
    }

    pub fn ack(mut self) {
        self.message = None;
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(message) = self.message.take() {
            self.broker.put_back(&self.queue, message);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn text(properties: &BasicProperties, name: &str) -> Option<String> {
        match properties.headers().as_ref()?.inner().get(name)? {
            AMQPValue::LongString(value) => Some(String::from_utf8_lossy(value.as_bytes()).into_owned()),
            _ => None,
        }
    }

    #[test]
    fn a_message_for_a_queue_nobody_declared_is_not_routed() {
        let broker = LocalBroker::default();
        assert!(!broker.publish("", "q", b"{}", BasicProperties::default()));
        broker.declare("q");
        assert!(broker.publish("", "q", b"{}", BasicProperties::default()));
        assert_eq!(broker.info("q"), Some((1, 0)));
        assert_eq!(broker.info("other"), None);
    }

    #[tokio::test]
    async fn a_consumer_gets_messages_in_order_and_an_unacknowledged_one_again() {
        let broker = Arc::new(LocalBroker::default());
        let mut consumer = broker.subscribe(&["q".to_string()]);
        assert_eq!(broker.info("q"), Some((0, 1)));
        broker.publish("", "q", b"1", BasicProperties::default());
        broker.publish("", "q", b"2", BasicProperties::default());

        let first = consumer.next().await;
        assert_eq!(first.message().body, b"1");
        drop(first);
        let again = consumer.next().await;
        assert_eq!(again.message().body, b"1");
        again.ack();
        assert_eq!(consumer.next().await.message().body, b"2");

        drop(consumer);
        assert_eq!(broker.info("q"), Some((1, 0)));
    }

    #[tokio::test]
    async fn a_waiting_consumer_wakes_up_for_a_message() {
        let broker = Arc::new(LocalBroker::default());
        let mut consumer = broker.subscribe(&["a".to_string(), "b".to_string()]);
        let waiting = tokio::spawn(async move {
            let lease = consumer.next().await;
            let queue = lease.queue().to_string();
            lease.ack();
            queue
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        broker.publish("", "b", b"{}", BasicProperties::default());
        assert_eq!(tokio::time::timeout(Duration::from_secs(5), waiting).await.unwrap().unwrap(), "b");
    }

    #[tokio::test]
    async fn status_reaches_every_listener() {
        let broker = LocalBroker::default();
        let (mut one, mut two) = (broker.status(), broker.status());
        assert!(broker.publish(STATUS_EXCHANGE, "", b"s", BasicProperties::default()));
        assert_eq!(one.recv().await.unwrap().body, b"s");
        assert_eq!(two.recv().await.unwrap().body, b"s");
    }

    #[test]
    fn what_waits_survives_a_restart_once() {
        let file = std::env::temp_dir().join(format!("ister-local-broker-{}.json", uuid::Uuid::new_v4()));
        let before = LocalBroker::default();
        before.declare("q");
        before.declare("empty");
        before.publish("", "q", br#"{"a":1}"#, super::super::sender::properties("app.Type"));
        before.save(&file).unwrap();

        let after = LocalBroker::default();
        assert_eq!(after.restore(&file).unwrap(), 1);
        let message = after.take("q").unwrap();
        assert_eq!(message.body, br#"{"a":1}"#);
        assert_eq!(text(&message.properties, ister_wire::TYPE_ID_HEADER).as_deref(), Some("app.Type"));
        assert_eq!(after.info("empty"), None);
        assert_eq!(LocalBroker::default().restore(&file).unwrap(), 0);
    }
}
