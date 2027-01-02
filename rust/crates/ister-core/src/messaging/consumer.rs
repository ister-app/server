//! Consumes the queues of the registered handlers.
//!
//! Per listener there are `concurrency` consumers, each on a channel of its own with a prefetch
//! of one over all the listener's queues: a consumer holds at most one unacknowledged message,
//! so the broker's consumer timeout only ever applies to the one being worked on.

use std::collections::{BTreeSet, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use futures_util::StreamExt;
use futures_util::stream::select_all;
use ister_wire::messages::EventFailureStatusData;
use ister_wire::{EventType, TYPE_ID_HEADER};
use lapin::message::Delivery;
use lapin::options::{
    BasicAckOptions, BasicConsumeOptions, BasicNackOptions, BasicQosOptions, ExchangeDeclareOptions,
    QueueDeclareOptions,
};
use lapin::types::{AMQPValue, FieldTable};
use lapin::{BasicProperties, ExchangeKind};

use super::sender::short;
use super::{
    Broker, DEAD_LETTER_QUEUE, HEADER_DEAD_LETTER_ID, HEADER_DEAD_LETTERED_AT, HEADER_EXCEPTION_MESSAGE,
    HEADER_EXCEPTION_STACKTRACE, HEADER_ORIGINAL_EXCHANGE, HEADER_ORIGINAL_ROUTING_KEY, Handler, MessageSender,
    RetryPolicy, STATUS_EXCHANGE, is_repeated_anyway, simple_type_name,
};
use crate::HandlerError;
use crate::activity::NodeActivityRegistry;

type Handling = Pin<Box<dyn Future<Output = Result<(), HandlerError>> + Send>>;
type Dispatch = Arc<dyn Fn(Arc<[u8]>) -> Handling + Send + Sync>;

/// One handler with the queues it consumes.
pub struct Listener {
    event: EventType,
    queues: Vec<String>,
    concurrency: usize,
    dispatch: Dispatch,
}

impl Listener {
    pub fn new<H: Handler>(handler: H, queues: Vec<String>, concurrency: usize) -> Self {
        let handler = Arc::new(handler);
        let event = handler.handles();
        let dispatch: Dispatch = Arc::new(move |body: Arc<[u8]>| {
            let handler = handler.clone();
            Box::pin(async move { dispatch_one(&*handler, &body).await })
        });
        Self { event, queues, concurrency: concurrency.max(1), dispatch }
    }

    pub fn event(&self) -> EventType {
        self.event
    }

    pub fn queues(&self) -> &[String] {
        &self.queues
    }
}

/// Reads the message and hands it to the handler, waiting out a database that is away.
async fn dispatch_one<H: Handler>(handler: &H, body: &[u8]) -> Result<(), HandlerError> {
    let value: serde_json::Value = serde_json::from_slice(body)?;
    let expected = serde_json::to_value(handler.handles())?;
    if value.get("eventType") != Some(&expected) {
        return Err(HandlerError::permanent(format!(
            "Expected event type {expected} but got {}",
            value.get("eventType").unwrap_or(&serde_json::Value::Null)
        )));
    }
    let message: H::Message = serde_json::from_value(value)?;
    crate::patience::run(|| handler.handle(message.clone())).await
}

/// All listeners of a node, and the loop that keeps them consuming.
pub struct Consumers {
    broker: Broker,
    sender: MessageSender,
    node_name: String,
    retry: RetryPolicy,
    disabled: HashSet<EventType>,
    listeners: Vec<Arc<Listener>>,
    declare_only: Vec<String>,
    activity: Option<Arc<NodeActivityRegistry>>,
}

impl Consumers {
    pub fn new(broker: Broker, sender: MessageSender, node_name: impl Into<String>, retry: RetryPolicy) -> Self {
        Self {
            broker,
            sender,
            node_name: node_name.into(),
            retry,
            disabled: HashSet::new(),
            listeners: Vec::new(),
            declare_only: Vec::new(),
            activity: None,
        }
    }

    /// Events this node leaves to others (`app.ister.events.disabled`): their queues are still
    /// declared, so the messages wait for a node that does consume them.
    pub fn disable(&mut self, events: impl IntoIterator<Item = EventType>) -> &mut Self {
        self.disabled.extend(events);
        self
    }

    /// Has every attempt of every delivery shown as in-flight work of this node.
    pub fn track(&mut self, registry: Arc<NodeActivityRegistry>) -> &mut Self {
        self.activity = Some(registry);
        self
    }

    pub fn add(&mut self, listener: Listener) -> &mut Self {
        self.listeners.push(Arc::new(listener));
        self
    }

    /// A queue this node publishes to and wants to exist, without consuming it.
    pub fn declare(&mut self, queue: impl Into<String>) -> &mut Self {
        self.declare_only.push(queue.into());
        self
    }

    /// Every queue this node declares.
    pub fn queue_names(&self) -> Vec<String> {
        let mut names: BTreeSet<String> = self.declare_only.iter().cloned().collect();
        names.insert(DEAD_LETTER_QUEUE.to_string());
        for listener in &self.listeners {
            names.extend(listener.queues.iter().cloned());
        }
        names.into_iter().collect()
    }

    /// Consumes until the task is dropped; a lost connection is opened again.
    pub async fn run(self) {
        let this = Arc::new(self);
        loop {
            if let Err(error) = this.clone().run_once().await {
                tracing::warn!("The consumers stopped ({error}); starting them again in 5 s");
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }

    /// Declares what this node needs: its queues, the dead-letter queue and the status exchange.
    pub async fn declare_all(&self) -> lapin::Result<()> {
        if let Some(local) = self.broker.as_local() {
            for queue in self.queue_names() {
                local.declare(&queue);
            }
            return Ok(());
        }
        let channel = self.broker.channel().await?;
        for queue in self.queue_names() {
            channel.queue_declare(short(&queue), QueueDeclareOptions::durable(), FieldTable::default()).await?;
        }
        channel
            .exchange_declare(
                short(STATUS_EXCHANGE),
                ExchangeKind::Fanout,
                ExchangeDeclareOptions { durable: true, ..ExchangeDeclareOptions::default() },
                FieldTable::default(),
            )
            .await?;
        Ok(())
    }

    async fn run_once(self: Arc<Self>) -> lapin::Result<()> {
        self.declare_all().await?;
        let mut tasks = tokio::task::JoinSet::new();
        for listener in &self.listeners {
            if self.disabled.contains(&listener.event) {
                tracing::info!("Not consuming {:?}: the event is in app.ister.events.disabled", listener.queues);
                continue;
            }
            if listener.queues.is_empty() {
                continue;
            }
            for _ in 0..listener.concurrency {
                tasks.spawn(self.clone().consume(listener.clone()));
            }
        }
        if tasks.is_empty() {
            std::future::pending::<()>().await;
        }
        // The first consumer that ends takes the others with it: they share the connection.
        let result = match tasks.join_next().await {
            Some(Ok(result)) => result,
            Some(Err(join)) => {
                tracing::error!("A consumer task failed: {join}");
                Ok(())
            }
            None => Ok(()),
        };
        tasks.abort_all();
        result
    }

    async fn consume(self: Arc<Self>, listener: Arc<Listener>) -> lapin::Result<()> {
        if let Some(local) = self.broker.as_local() {
            let mut subscription = local.subscribe(&listener.queues);
            loop {
                let lease = subscription.next().await;
                let message = lease.message();
                let settled = self
                    .settle(&listener, lease.queue(), &message.exchange, &message.properties, &message.body)
                    .await;
                if settled {
                    lease.ack();
                } else {
                    drop(lease);
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
        let channel = self.broker.channel().await?;
        channel.basic_qos(1, BasicQosOptions::default()).await?;
        let mut streams = Vec::new();
        for queue in &listener.queues {
            let consumer = channel
                .basic_consume(short(queue), short(""), BasicConsumeOptions::default(), FieldTable::default())
                .await?;
            let queue = queue.clone();
            streams.push(consumer.map(move |delivery| (queue.clone(), delivery)).boxed());
        }
        let mut deliveries = select_all(streams);
        while let Some((queue, delivery)) = deliveries.next().await {
            let delivery = delivery?;
            self.process(&listener, &queue, delivery).await?;
        }
        Ok(())
    }

    async fn process(&self, listener: &Listener, queue: &str, delivery: Delivery) -> lapin::Result<()> {
        if self.settle(listener, queue, delivery.exchange.as_str(), &delivery.properties, &delivery.data).await {
            delivery.ack(BasicAckOptions::default()).await?;
        } else {
            delivery.nack(BasicNackOptions { requeue: true, ..BasicNackOptions::default() }).await?;
        }
        Ok(())
    }

    /// Handles one message to the end: handled, dropped or dead-lettered. `false` when it could
    /// not be dead-lettered and has to be given out again: better handled twice than lost.
    async fn settle(
        &self,
        listener: &Listener,
        queue: &str,
        exchange: &str,
        properties: &BasicProperties,
        data: &[u8],
    ) -> bool {
        let type_id = header(properties, TYPE_ID_HEADER);
        let outcome = self.attempts(listener, queue, type_id.as_deref(), data.into()).await;
        match outcome {
            Ok(()) => {}
            Err(error) if is_repeated_anyway(type_id.as_deref()) => {
                tracing::warn!("Dropping a failed periodic event from queue {queue}; its scheduler sends the next one: {error}");
            }
            Err(error) => {
                tracing::error!("Dead-lettering message from queue {queue} after exhausted retries: {error:?}");
                crate::metrics::increment(crate::metrics::EVENTS_DEAD_LETTERED, &[("queue", queue)]);
                self.broadcast_failure(queue, type_id.as_deref(), &error).await;
                let dead = dead_letter_properties(properties, exchange, queue, &error);
                if let Err(publish) = self.sender.publish_raw("", DEAD_LETTER_QUEUE, data, dead).await {
                    tracing::error!("Could not dead-letter a message from queue {queue}: {publish:#}");
                    return false;
                }
            }
        }
        true
    }

    /// Tries the handler as often as the retry policy says, pausing in between.
    async fn attempts(
        &self,
        listener: &Listener,
        queue: &str,
        type_id: Option<&str>,
        body: Arc<[u8]>,
    ) -> Result<(), HandlerError> {
        let mut attempt = 1;
        loop {
            let handling = (listener.dispatch)(body.clone());
            let result = match &self.activity {
                Some(registry) => crate::activity::scope(registry, queue, simple_type_name(type_id), handling).await,
                None => handling.await,
            };
            match result {
                Ok(()) => return Ok(()),
                Err(error) => {
                    // Every failed attempt is logged, not just the last: the cause of the
                    // first is often the real one.
                    tracing::warn!("Handler for {:?} on {queue} failed (will retry or dead-letter): {error:?}", listener.event);
                    if !error.is_retryable() || attempt >= self.retry.max_attempts {
                        return Err(error);
                    }
                    attempt += 1;
                    tokio::time::sleep(self.retry.backoff(attempt)).await;
                }
            }
        }
    }

    /// Live visibility on the status exchange; must never prevent dead-lettering.
    async fn broadcast_failure(&self, queue: &str, type_id: Option<&str>, error: &HandlerError) {
        let status = EventFailureStatusData {
            node_name: Some(self.node_name.clone()),
            timestamp: Some(Utc::now()),
            queue: Some(queue.to_string()),
            event_type: Some(simple_type_name(type_id).to_string()),
            error_message: Some(error.cause().root_cause().to_string()),
            ..EventFailureStatusData::default()
        };
        if let Err(error) = self.sender.send_status(&status).await {
            tracing::warn!("Could not broadcast failure status for queue {queue}: {error:#}");
        }
    }
}

fn header(properties: &BasicProperties, name: &str) -> Option<String> {
    match properties.headers().as_ref()?.inner().get(name)? {
        AMQPValue::LongString(value) => Some(String::from_utf8_lossy(value.as_bytes()).into_owned()),
        AMQPValue::ShortString(value) => Some(value.as_str().to_string()),
        _ => None,
    }
}

/// The headers a dead letter carries on top of its own, as the Java server's recoverer sets them.
pub fn dead_letter_headers(queue: &str, exchange: &str, error: &HandlerError) -> Vec<(&'static str, String)> {
    vec![
        (HEADER_EXCEPTION_STACKTRACE, truncate(format!("{:?}", error.cause()), 20_000)),
        (HEADER_EXCEPTION_MESSAGE, truncate(error.cause().root_cause().to_string(), 20_000)),
        (HEADER_ORIGINAL_EXCHANGE, exchange.to_string()),
        (HEADER_ORIGINAL_ROUTING_KEY, queue.to_string()),
        (HEADER_DEAD_LETTER_ID, uuid::Uuid::new_v4().to_string()),
        (HEADER_DEAD_LETTERED_AT, Utc::now().to_rfc3339_opts(SecondsFormat::AutoSi, true)),
    ]
}

fn dead_letter_properties(
    properties: &BasicProperties,
    exchange: &str,
    queue: &str,
    error: &HandlerError,
) -> BasicProperties {
    let mut headers = properties.headers().clone().unwrap_or_default();
    for (name, value) in dead_letter_headers(queue, exchange, error) {
        headers.insert(short(name), AMQPValue::LongString(value.into()));
    }
    properties.clone().with_headers(headers).with_delivery_mode(2)
}

fn truncate(mut text: String, max: usize) -> String {
    if text.len() > max {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

