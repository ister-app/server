//! The messages a unit of work wants to send, and where they go once its transaction committed.
//!
//! A consumer looks up the row a message names, so a message that leaves before the commit
//! finds nothing. Code that writes rows collects its messages in [`Events`] and hands them to
//! the [`Publisher`] after the commit; a rollback drops them.

use std::sync::{Arc, Mutex};

use ister_core::messaging::{MessageSender, Outbox, Outgoing};
use ister_domain::events::{Message, Outbox as DomainOutbox};
use ister_wire::{EventType, WireMessage};

/// What one unit of work has to say, in the order it was raised.
#[derive(Debug, Default)]
pub struct Events {
    outbox: Outbox,
    domain: DomainOutbox,
}

impl Events {
    pub fn new() -> Self {
        Self::default()
    }

    /// The outbox the row services of `ister-domain` raise their events in.
    pub fn domain(&mut self) -> &mut DomainOutbox {
        &mut self.domain
    }

    /// For the queue every node shares for this event.
    pub fn push<T: WireMessage>(&mut self, event: EventType, message: &T) {
        self.settle();
        self.outbox.push(event, message);
    }

    /// For the queue of one directory or node.
    pub fn push_scoped<T: WireMessage>(&mut self, event: EventType, suffix: &str, message: &T) {
        self.settle();
        self.outbox.push_scoped(event, suffix, message);
    }

    pub fn append(&mut self, mut other: Events) {
        self.settle();
        other.settle();
        self.outbox.append(other.outbox);
    }

    pub fn is_empty(&self) -> bool {
        self.outbox.is_empty() && self.domain.is_empty()
    }

    /// Moves what the row services raised behind what is already there.
    fn settle(&mut self) {
        for event in self.domain.take() {
            let queue = event.queue;
            match event.message {
                Message::MovieFound(data) => self.outbox.push_to_queue(queue, &data),
                Message::ShowFound(data) => self.outbox.push_to_queue(queue, &data),
                Message::EpisodeFound(data) => self.outbox.push_to_queue(queue, &data),
                Message::PersonFound(data) => self.outbox.push_to_queue(queue, &data),
                Message::AlbumFound(data) => self.outbox.push_to_queue(queue, &data),
                Message::BookFound(data) => self.outbox.push_to_queue(queue, &data),
                Message::ComicSeriesFound(data) => self.outbox.push_to_queue(queue, &data),
                Message::GameFound(data) => self.outbox.push_to_queue(queue, &data),
                Message::SearchIndexRequested(data) => self.outbox.push_to_queue(queue, &data),
                Message::SearchReindexRequested(data) => self.outbox.push_to_queue(queue, &data),
                Message::AudioFileFound(data) => self.outbox.push_to_queue(queue, &data),
                Message::EpubFileFound(data) => self.outbox.push_to_queue(queue, &data),
                Message::ComicFileFound(data) => self.outbox.push_to_queue(queue, &data),
                Message::MediaFileFound(data) => self.outbox.push_to_queue(queue, &data),
                Message::TranscodeRequested(data) => self.outbox.push_to_queue(queue, data.as_ref()),
            }
        }
    }

    pub fn into_messages(mut self) -> Vec<Outgoing> {
        self.settle();
        self.outbox.messages().to_vec()
    }
}

/// Where events go: the broker, or a list a test reads back.
#[derive(Clone)]
pub enum Publisher {
    Broker(MessageSender),
    Recording(Arc<Mutex<Vec<Outgoing>>>),
}

impl Publisher {
    pub fn recording() -> Self {
        Self::Recording(Arc::default())
    }

    /// Sends everything, in order. Call it after the commit.
    pub async fn publish(&self, mut events: Events) -> anyhow::Result<()> {
        events.settle();
        match self {
            Self::Broker(sender) => events.outbox.publish(sender).await,
            Self::Recording(sent) => {
                sent.lock().unwrap_or_else(|e| e.into_inner()).extend(events.outbox.messages().iter().cloned());
                Ok(())
            }
        }
    }

    /// One message, sent at once: for what names no row of an open transaction.
    pub async fn send_scoped<T: WireMessage>(&self, event: EventType, suffix: &str, message: &T) -> anyhow::Result<()> {
        let mut events = Events::new();
        events.push_scoped(event, suffix, message);
        self.publish(events).await
    }

    /// What a recording publisher was given since the last call; nothing for the broker.
    pub fn take(&self) -> Vec<Sent> {
        match self {
            Self::Broker(_) => Vec::new(),
            Self::Recording(sent) => {
                std::mem::take(&mut *sent.lock().unwrap_or_else(|e| e.into_inner())).into_iter().map(Sent::from).collect()
            }
        }
    }
}

/// A recorded message, readable.
#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    pub queue: String,
    pub type_id: &'static str,
    pub body: serde_json::Value,
}

impl From<Outgoing> for Sent {
    fn from(message: Outgoing) -> Self {
        let body = serde_json::from_slice(&message.body).unwrap_or(serde_json::Value::Null);
        Self { queue: message.queue, type_id: message.type_id, body }
    }
}

impl Sent {
    /// The message as `T`, when that is what it is.
    pub fn as_message<T: WireMessage>(&self) -> Option<T> {
        (self.type_id == T::TYPE_ID).then(|| serde_json::from_value(self.body.clone()).ok()).flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_wire::messages::{MediaFileFoundData, MovieFoundData};
    use uuid::Uuid;

    #[tokio::test]
    async fn events_of_the_row_services_keep_their_place_between_the_others() {
        let mut events = Events::new();
        let movie = Uuid::new_v4();
        events.domain().movie_found(movie);
        events.push_scoped(EventType::MediaFileFound, "disk1", &MediaFileFoundData::default());
        events.domain().show_found(Uuid::new_v4());
        assert!(!events.is_empty());

        let publisher = Publisher::recording();
        publisher.publish(events).await.unwrap();
        let sent = publisher.take();
        let queues: Vec<_> = sent.iter().map(|m| m.queue.as_str()).collect();
        assert_eq!(
            queues,
            [
                "app.ister.server.MovieFound",
                "app.ister.server.SearchIndexRequested",
                "app.ister.server.MediaFileFound.disk1",
                "app.ister.server.ShowFound",
                "app.ister.server.SearchIndexRequested",
            ]
        );
        assert_eq!(sent[0].as_message::<MovieFoundData>().unwrap().movie_id, Some(movie));
        assert!(sent[0].as_message::<MediaFileFoundData>().is_none());
        assert!(publisher.take().is_empty());
    }
}
