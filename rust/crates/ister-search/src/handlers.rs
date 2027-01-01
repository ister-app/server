//! The consumers of `SEARCH_INDEX_REQUESTED` and `SEARCH_REINDEX_REQUESTED`.
//!
//! Both look at `app.ister.typesense.enabled` when a message arrives. With search switched off
//! the message is taken from the queue and dropped: the queues exist on every node, and nothing
//! may pile up in them.

use std::sync::Arc;

use async_trait::async_trait;
use ister_core::HandlerError;
use ister_core::messaging::{Handler, Listener};
use ister_wire::EventType;
use ister_wire::enums::SearchIndexAction;
use ister_wire::messages::{SearchIndexRequestedData, SearchReindexRequestedData};

use crate::index::SearchIndexService;

pub struct SearchIndexRequestedHandler {
    service: Arc<SearchIndexService>,
}

impl SearchIndexRequestedHandler {
    pub fn new(service: Arc<SearchIndexService>) -> Self {
        Self { service }
    }
}

#[async_trait]
impl Handler for SearchIndexRequestedHandler {
    type Message = SearchIndexRequestedData;

    fn handles(&self) -> EventType {
        EventType::SearchIndexRequested
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        if !self.service.is_enabled() {
            tracing::debug!("Typesense is disabled, skipping index event for {:?}", message.entity_id);
            return Ok(());
        }
        let action = message.action.ok_or_else(|| HandlerError::permanent("an index request without an action"))?;
        let entity_id =
            message.entity_id.ok_or_else(|| HandlerError::permanent("an index request without an entity id"))?;
        match action {
            SearchIndexAction::Upsert => {
                let entity_type = message
                    .entity_type
                    .ok_or_else(|| HandlerError::permanent("an index request without an entity type"))?;
                self.service.upsert(entity_type, entity_id).await?;
            }
            SearchIndexAction::Delete => self.service.delete(entity_id).await?,
        }
        Ok(())
    }
}

pub struct SearchReindexRequestedHandler {
    service: Arc<SearchIndexService>,
}

impl SearchReindexRequestedHandler {
    pub fn new(service: Arc<SearchIndexService>) -> Self {
        Self { service }
    }
}

#[async_trait]
impl Handler for SearchReindexRequestedHandler {
    type Message = SearchReindexRequestedData;

    fn handles(&self) -> EventType {
        EventType::SearchReindexRequested
    }

    async fn handle(&self, _message: Self::Message) -> Result<(), HandlerError> {
        if !self.service.is_enabled() {
            tracing::debug!("Typesense is disabled, skipping reindex event");
            return Ok(());
        }
        self.service.reindex().await?;
        Ok(())
    }
}

/// Both handlers on their queues, which are the same on every node. `concurrency` is the
/// number of consumers per queue (`spring.rabbitmq.listener.simple.concurrency`).
pub fn listeners(service: Arc<SearchIndexService>, concurrency: usize) -> Vec<Listener> {
    let queue = |event: EventType| event.queue_base().map(str::to_string).into_iter().collect::<Vec<_>>();
    vec![
        Listener::new(
            SearchIndexRequestedHandler::new(service.clone()),
            queue(EventType::SearchIndexRequested),
            concurrency,
        ),
        Listener::new(
            SearchReindexRequestedHandler::new(service),
            queue(EventType::SearchReindexRequested),
            concurrency,
        ),
    ]
}
