//! Publishes events to their queues and status to the fanout exchange.

use std::sync::Arc;

use ister_wire::{CONTENT_ENCODING, CONTENT_TYPE, EventType, TYPE_ID_HEADER, WireMessage};
use lapin::options::{BasicPublishOptions, ConfirmSelectOptions};
use lapin::types::{AMQPValue, FieldTable, ShortString};
use lapin::{BasicProperties, Channel};
use tokio::sync::Mutex;

use super::{Broker, STATUS_EXCHANGE};

/// All events go to the default exchange with the queue name as the routing key.
#[derive(Clone)]
pub struct MessageSender {
    broker: Broker,
    channel: Arc<Mutex<Option<Channel>>>,
}

impl MessageSender {
    pub fn new(broker: Broker) -> Self {
        Self { broker, channel: Arc::new(Mutex::new(None)) }
    }

    /// To the queue every node shares for this event.
    pub async fn send<T: WireMessage>(&self, event: EventType, message: &T) -> anyhow::Result<()> {
        let queue = event.queue_base().ok_or_else(|| anyhow::anyhow!("{event:?} is no longer published"))?;
        self.send_to_queue(queue, message).await
    }

    /// To the queue of one directory or node (`<base>.<suffix>`).
    pub async fn send_scoped<T: WireMessage>(&self, event: EventType, suffix: &str, message: &T) -> anyhow::Result<()> {
        let queue =
            event.scoped_queue(suffix).ok_or_else(|| anyhow::anyhow!("{event:?} is no longer published"))?;
        self.send_to_queue(&queue, message).await
    }

    pub async fn send_to_queue<T: WireMessage>(&self, queue: &str, message: &T) -> anyhow::Result<()> {
        tracing::debug!("Sending message for queue: {queue}");
        self.publish("", queue, &message.to_body(), properties(T::TYPE_ID), true).await
    }

    /// A message whose body was made earlier (an [`super::Outbox`]).
    pub async fn send_raw_to_queue(&self, queue: &str, type_id: &str, body: &[u8]) -> anyhow::Result<()> {
        tracing::debug!("Sending message for queue: {queue}");
        self.publish("", queue, body, properties(type_id), true).await
    }

    /// Broadcasts a status message (node activity, queue stats, failure, playback) to all nodes.
    pub async fn send_status<T: WireMessage>(&self, status: &T) -> anyhow::Result<()> {
        self.publish(STATUS_EXCHANGE, "", &status.to_body(), properties(T::TYPE_ID), false).await
    }

    /// A message as it is, properties and all: a dead letter, or a replay of one.
    pub async fn publish_raw(
        &self,
        exchange: &str,
        routing_key: &str,
        body: &[u8],
        properties: BasicProperties,
    ) -> anyhow::Result<()> {
        self.publish(exchange, routing_key, body, properties, false).await
    }

    async fn publish(
        &self,
        exchange: &str,
        routing_key: &str,
        body: &[u8],
        properties: BasicProperties,
        mandatory: bool,
    ) -> anyhow::Result<()> {
        if let Some(local) = self.broker.as_local() {
            if !local.publish(exchange, routing_key, body, properties) && mandatory {
                unroutable(routing_key, "no such queue in this process");
            }
            return Ok(());
        }
        // One more try on a fresh channel: the first failure is usually a connection that
        // went away while nothing was being sent.
        let mut last = None;
        for _ in 0..2 {
            match self.publish_once(exchange, routing_key, body, properties.clone(), mandatory).await {
                Ok(()) => return Ok(()),
                Err(error) => {
                    *self.channel.lock().await = None;
                    last = Some(error);
                }
            }
        }
        Err(anyhow::Error::from(last.expect("two attempts were made"))
            .context(format!("publishing to {}", if exchange.is_empty() { routing_key } else { exchange })))
    }

    async fn publish_once(
        &self,
        exchange: &str,
        routing_key: &str,
        body: &[u8],
        properties: BasicProperties,
        mandatory: bool,
    ) -> lapin::Result<()> {
        let channel = self.channel().await?;
        let options = BasicPublishOptions { mandatory, ..BasicPublishOptions::default() };
        let confirmation = channel
            .basic_publish(short(exchange), short(routing_key), options, body, properties)
            .await?
            .await?;
        // A message for a queue that no node declared is returned instead of silently dropped,
        // which turns a routing bug into a loud log line.
        if let Some(returned) = confirmation.take_message() {
            unroutable(routing_key, &format!("replyCode={}, replyText={}", returned.reply_code, returned.reply_text));
        }
        Ok(())
    }

    async fn channel(&self) -> lapin::Result<Channel> {
        let mut guard = self.channel.lock().await;
        if let Some(channel) = guard.as_ref()
            && channel.status().connected()
        {
            return Ok(channel.clone());
        }
        let channel = self.broker.channel().await?;
        channel.confirm_select(ConfirmSelectOptions::default()).await?;
        *guard = Some(channel.clone());
        Ok(channel)
    }
}

fn unroutable(routing_key: &str, reply: &str) {
    tracing::error!(
        "Message returned as unroutable: no queue {routing_key} exists ({reply}). \
         The event is lost; check the queue naming/declaration config for this directory or node."
    );
    crate::metrics::increment(crate::metrics::EVENTS_UNROUTABLE, &[("queue", routing_key)]);
}

/// The properties the Java server's converter gives a message.
pub(super) fn properties(type_id: &str) -> BasicProperties {
    let mut headers = FieldTable::default();
    headers.insert(short(TYPE_ID_HEADER), AMQPValue::LongString(type_id.into()));
    BasicProperties::default()
        .with_content_type(short(CONTENT_TYPE))
        .with_content_encoding(short(CONTENT_ENCODING))
        .with_headers(headers)
        .with_delivery_mode(2)
        .with_priority(0)
}

pub(super) fn short(text: &str) -> ShortString {
    ShortString::truncated(text)
}
