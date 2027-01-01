//! Messages that must only go out once the transaction that made them true has committed.
//!
//! Every event carries an id the consumer looks up, so publishing mid-transaction races the
//! commit: the consumer reads before the write is visible and skips, or dead-letters, flakily.
//! The same holds for deletes. So a transaction collects what it wants to say here, and the
//! caller publishes after `commit()` — and drops the outbox when it rolls back.

use ister_wire::{EventType, WireMessage};

use super::MessageSender;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub queue: String,
    pub type_id: &'static str,
    pub body: Vec<u8>,
}

#[derive(Debug, Default)]
#[must_use = "an outbox that is not published loses its messages"]
pub struct Outbox {
    messages: Vec<Outgoing>,
}

impl Outbox {
    pub fn new() -> Self {
        Self::default()
    }

    /// For the queue every node shares for this event.
    pub fn push<T: WireMessage>(&mut self, event: EventType, message: &T) {
        if let Some(queue) = event.queue_base() {
            self.push_to_queue(queue.to_string(), message);
        }
    }

    /// For the queue of one directory or node.
    pub fn push_scoped<T: WireMessage>(&mut self, event: EventType, suffix: &str, message: &T) {
        if let Some(queue) = event.scoped_queue(suffix) {
            self.push_to_queue(queue, message);
        }
    }

    pub fn push_to_queue<T: WireMessage>(&mut self, queue: String, message: &T) {
        self.messages.push(Outgoing { queue, type_id: T::TYPE_ID, body: message.to_body() });
    }

    pub fn append(&mut self, mut other: Outbox) {
        self.messages.append(&mut other.messages);
    }

    pub fn messages(&self) -> &[Outgoing] {
        &self.messages
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// Sends everything, in order; the first failure is returned and the rest is not sent.
    pub async fn publish(self, sender: &MessageSender) -> anyhow::Result<()> {
        for message in self.messages {
            sender.send_raw_to_queue(&message.queue, message.type_id, &message.body).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_wire::messages::MovieFoundData;

    #[test]
    fn messages_keep_their_order_and_their_queue() {
        let mut outbox = Outbox::new();
        let movie = MovieFoundData::default();
        outbox.push(EventType::MovieFound, &movie);
        outbox.push_scoped(EventType::MediaFileFound, "disk1", &movie);
        outbox.push(EventType::TrackFound, &movie);
        let queues: Vec<_> = outbox.messages().iter().map(|m| m.queue.as_str()).collect();
        assert_eq!(queues, ["app.ister.server.MovieFound", "app.ister.server.MediaFileFound.disk1"]);
        assert_eq!(outbox.messages()[0].type_id, "app.ister.core.eventdata.MovieFoundData");
    }
}
