//! What a handler wants said once its transaction has committed, in the order it was raised.

use ister_core::messaging::{MessageSender, Outbox, Outgoing};
use ister_domain::events::{Message, Outbox as DomainOutbox};
use ister_wire::enums::{SearchEntityType, SearchIndexAction};
use ister_wire::messages::SearchIndexRequestedData;
use ister_wire::{EventType, WireMessage};
use uuid::Uuid;

/// The messages of one unit of work. A handler fills it while it works, commits, and only
/// then publishes: a consumer looks the rows up by id and must find them.
#[derive(Debug, Default)]
#[must_use = "events that are not published are lost"]
pub struct Events {
    pub outbox: Outbox,
}

impl Events {
    pub fn new() -> Self {
        Self::default()
    }

    /// Has the search index take the row in again.
    pub fn search_index(&mut self, entity_type: SearchEntityType, entity_id: Uuid) {
        let data = SearchIndexRequestedData {
            event_type: Some(EventType::SearchIndexRequested),
            entity_type: Some(entity_type),
            entity_id: Some(entity_id),
            action: Some(SearchIndexAction::Upsert),
            ..Default::default()
        };
        self.outbox.push(EventType::SearchIndexRequested, &data);
    }

    /// Takes over what a domain service raised, keeping its order and its queues.
    pub fn absorb(&mut self, mut domain: DomainOutbox) {
        for event in domain.take() {
            let queue = event.queue;
            match &event.message {
                Message::MovieFound(data) => self.outbox.push_to_queue(queue, data),
                Message::ShowFound(data) => self.outbox.push_to_queue(queue, data),
                Message::EpisodeFound(data) => self.outbox.push_to_queue(queue, data),
                Message::PersonFound(data) => self.outbox.push_to_queue(queue, data),
                Message::AlbumFound(data) => self.outbox.push_to_queue(queue, data),
                Message::BookFound(data) => self.outbox.push_to_queue(queue, data),
                Message::ComicSeriesFound(data) => self.outbox.push_to_queue(queue, data),
                Message::GameFound(data) => self.outbox.push_to_queue(queue, data),
                Message::SearchIndexRequested(data) => self.outbox.push_to_queue(queue, data),
                Message::SearchReindexRequested(data) => self.outbox.push_to_queue(queue, data),
                Message::AudioFileFound(data) => self.outbox.push_to_queue(queue, data),
                Message::EpubFileFound(data) => self.outbox.push_to_queue(queue, data),
                Message::ComicFileFound(data) => self.outbox.push_to_queue(queue, data),
                Message::MediaFileFound(data) => self.outbox.push_to_queue(queue, data),
                Message::TranscodeRequested(data) => self.outbox.push_to_queue(queue, data.as_ref()),
            }
        }
    }

    pub fn append(&mut self, other: Events) {
        self.outbox.append(other.outbox);
    }

    pub fn messages(&self) -> &[Outgoing] {
        self.outbox.messages()
    }

    pub fn is_empty(&self) -> bool {
        self.outbox.is_empty()
    }

    /// Every message of one type, with the queue it goes to.
    pub fn sent<T: WireMessage>(&self) -> Vec<(String, T)> {
        self.outbox
            .messages()
            .iter()
            .filter(|message| message.type_id == T::TYPE_ID)
            .filter_map(|message| T::from_body(&message.body).ok().map(|data| (message.queue.clone(), data)))
            .collect()
    }

    /// Sends everything, in order. Call it after the commit.
    pub async fn publish(self, sender: &MessageSender) -> anyhow::Result<()> {
        self.outbox.publish(sender).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_wire::messages::{MovieFoundData, PersonFoundData};

    #[test]
    fn what_a_domain_service_raised_keeps_its_order_and_queues() {
        let mut events = Events::new();
        let (movie, person) = (Uuid::new_v4(), Uuid::new_v4());
        events.search_index(SearchEntityType::Person, person);
        let mut domain = DomainOutbox::new();
        domain.movie_found(movie);
        events.absorb(domain);

        let queues: Vec<_> = events.messages().iter().map(|message| message.queue.as_str()).collect();
        assert_eq!(
            queues,
            ["app.ister.server.SearchIndexRequested", "app.ister.server.MovieFound", "app.ister.server.SearchIndexRequested"]
        );
        let movies = events.sent::<MovieFoundData>();
        assert_eq!(movies.len(), 1);
        assert_eq!(movies[0].1.movie_id, Some(movie));
        assert!(events.sent::<PersonFoundData>().is_empty());
        let indexed = events.sent::<SearchIndexRequestedData>();
        assert_eq!(indexed[0].1.entity_type, Some(SearchEntityType::Person));
        assert_eq!(indexed[0].1.action, Some(SearchIndexAction::Upsert));
        assert_eq!(indexed[1].1.entity_id, Some(movie));
    }
}
