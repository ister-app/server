//! The dead-letter queue holds events whose handler kept failing. Once the cause is fixed they
//! can be sent back to the queue they came from: the consumer kept that queue in the
//! `x-original-*` headers. A replayed message that fails again simply dead-letters again.
//!
//! The queue itself stays the only record: listing reads the messages without acknowledging
//! them and hands them straight back, and a selective replay or discard takes every message
//! off once and re-queues the ones it was not asked about.

use lapin::BasicProperties;
use lapin::options::{BasicGetOptions, BasicNackOptions};
use lapin::types::{AMQPValue, FieldTable, ShortString};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    Broker, DEAD_LETTER_QUEUE, HEADER_DEAD_LETTER_ID, HEADER_DEAD_LETTERED_AT, HEADER_EXCEPTION_MESSAGE,
    HEADER_EXCEPTION_STACKTRACE, HEADER_ORIGINAL_EXCHANGE, HEADER_ORIGINAL_ROUTING_KEY, MessageSender,
};

const TYPE_ID: &str = "__TypeId__";
/// Payloads and stack traces are cut off here: the list is for reading, the queue keeps the
/// whole message.
pub const MAX_TEXT: usize = 8_000;
/// Upper bound of one listing, whatever the caller asks for.
pub const MAX_LIST: usize = 1_000;

/// One event waiting in the dead-letter queue, as an admin sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadLetter {
    /// Stamped on the message when it was dead-lettered; a message from before that stamp gets
    /// a hash of its payload, so identical payloads then share an id.
    pub id: String,
    /// Simple name of the event's message type, e.g. `MovieFoundData`.
    pub event_type: Option<String>,
    /// The queue the handler failed on, where a replay sends it back to.
    pub queue: Option<String>,
    pub error_message: Option<String>,
    pub stack_trace: Option<String>,
    pub occurred_at: Option<String>,
    pub payload: Option<String>,
}

/// Selects dead letters; every condition that is set must hold, and a filter with none set
/// selects them all.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadLetterFilter {
    pub ids: Option<Vec<String>>,
    pub event_type: Option<String>,
    pub queue: Option<String>,
}

impl DeadLetterFilter {
    pub fn matches(&self, dead_letter: &DeadLetter) -> bool {
        let unset = |value: &Option<String>| value.as_deref().is_none_or(|text| text.trim().is_empty());
        self.ids.as_ref().is_none_or(|ids| ids.is_empty() || ids.contains(&dead_letter.id))
            && (unset(&self.event_type) || self.event_type == dead_letter.event_type)
            && (unset(&self.queue) || self.queue == dead_letter.queue)
    }
}

#[derive(Clone)]
pub struct DeadLetters {
    broker: Broker,
    sender: MessageSender,
    queue: String,
}

enum Action {
    Replay,
    Discard,
}

impl DeadLetters {
    pub fn new(broker: Broker, sender: MessageSender) -> Self {
        Self::of_queue(broker, sender, DEAD_LETTER_QUEUE)
    }

    /// Over another queue than the cluster's, for a test that must not see anybody else's.
    pub fn of_queue(broker: Broker, sender: MessageSender, queue: impl Into<String>) -> Self {
        Self { broker, sender, queue: queue.into() }
    }

    /// How many messages are waiting.
    pub async fn count(&self) -> anyhow::Result<u32> {
        Ok(self.broker.queue_info(&self.queue).await?.map_or(0, |(waiting, _)| waiting))
    }

    /// The first `limit` dead letters, oldest first. Nothing is consumed: the messages are
    /// fetched unacknowledged and rejected with requeue, which puts them back where they were.
    pub async fn list(&self, limit: i32) -> anyhow::Result<Vec<DeadLetter>> {
        let max = usize::try_from(limit).unwrap_or(0).clamp(1, MAX_LIST);
        if let Some(local) = self.broker.as_local() {
            let waiting = local.peek(&self.queue, max);
            return Ok(waiting.iter().map(|message| describe(&message.properties, &message.body)).collect());
        }
        let channel = self.broker.channel().await?;
        let mut found = Vec::new();
        let mut last_tag = None;
        let mut failure = None;
        while found.len() < max {
            match channel.basic_get(self.name(), BasicGetOptions { no_ack: false }).await {
                Ok(Some(message)) => {
                    last_tag = Some(message.delivery.delivery_tag);
                    found.push(describe(&message.delivery.properties, &message.delivery.data));
                }
                Ok(None) => break,
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        if let Some(tag) = last_tag {
            channel.basic_nack(tag, BasicNackOptions { multiple: true, requeue: true }).await?;
        }
        let _ = channel.close(200, ShortString::truncated("OK")).await;
        match failure {
            Some(error) => Err(error.into()),
            None => Ok(found),
        }
    }

    /// Sends the selected dead letters back to the queue they failed on; the others stay.
    /// Answers how many were replayed.
    pub async fn replay(&self, filter: &DeadLetterFilter) -> anyhow::Result<u32> {
        let (replayed, waiting) = self.for_each(filter, Action::Replay).await?;
        tracing::info!("Replayed {replayed} of {waiting} dead-lettered message(s)");
        Ok(replayed)
    }

    /// Throws the selected dead letters away for good, e.g. events for media that no longer
    /// exists. Answers how many were discarded.
    pub async fn discard(&self, filter: &DeadLetterFilter) -> anyhow::Result<u32> {
        let (discarded, waiting) = self.for_each(filter, Action::Discard).await?;
        tracing::info!("Discarded {discarded} of {waiting} dead-lettered message(s)");
        Ok(discarded)
    }

    /// Takes every message that is waiting now off the queue once: a selected one gets the
    /// action, the others go back to the end of the queue, which keeps their order.
    async fn for_each(&self, filter: &DeadLetterFilter, action: Action) -> anyhow::Result<(u32, u32)> {
        // Bounds the loop: a message that fails again lands back here.
        let waiting = self.count().await?;
        let channel = match self.broker.as_local() {
            Some(_) => None,
            None => Some(self.broker.channel().await?),
        };
        let mut done = 0;
        for _ in 0..waiting {
            let (data, properties) = match (&channel, self.broker.as_local()) {
                (Some(channel), _) => {
                    let Some(message) = channel.basic_get(self.name(), BasicGetOptions { no_ack: true }).await? else {
                        break;
                    };
                    (message.delivery.data, message.delivery.properties)
                }
                (None, Some(local)) => {
                    let Some(message) = local.take(&self.queue) else { break };
                    (message.body, message.properties)
                }
                (None, None) => break,
            };
            if !filter.matches(&describe(&properties, &data)) {
                self.sender.publish_raw("", &self.queue, &data, properties).await?;
                continue;
            }
            match action {
                Action::Discard => done += 1,
                Action::Replay => {
                    if self.replay_one(&data, properties).await? {
                        done += 1;
                    }
                }
            }
        }
        if let Some(channel) = channel {
            let _ = channel.close(200, ShortString::truncated("OK")).await;
        }
        Ok((done, waiting))
    }

    /// Sends one message back to where it came from; false when it carries no origin and
    /// stays dead-lettered.
    async fn replay_one(&self, body: &[u8], properties: BasicProperties) -> anyhow::Result<bool> {
        let routing_key = header(&properties, HEADER_ORIGINAL_ROUTING_KEY).filter(|key| !key.trim().is_empty());
        let Some(routing_key) = routing_key else {
            tracing::warn!("Dead-lettered message without an original queue; leaving it in place");
            self.sender.publish_raw("", &self.queue, body, properties).await?;
            return Ok(false);
        };
        let exchange = header(&properties, HEADER_ORIGINAL_EXCHANGE).unwrap_or_default();
        let mut headers = FieldTable::default();
        for (name, value) in properties.headers().iter().flat_map(FieldTable::inner) {
            let name_text = name.as_str();
            let of_the_failure = name_text.starts_with("x-exception-")
                || name_text.starts_with("x-original-")
                || name_text.starts_with("x-ister-dead-letter");
            if !of_the_failure {
                headers.insert(name.clone(), value.clone());
            }
        }
        self.sender.publish_raw(&exchange, &routing_key, body, properties.with_headers(headers)).await?;
        Ok(true)
    }

    fn name(&self) -> ShortString {
        ShortString::truncated(&self.queue)
    }
}

fn header(properties: &BasicProperties, name: &str) -> Option<String> {
    match properties.headers().as_ref()?.inner().get(name)? {
        AMQPValue::LongString(value) => Some(String::from_utf8_lossy(value.as_bytes()).into_owned()),
        AMQPValue::ShortString(value) => Some(value.as_str().to_string()),
        AMQPValue::Void => None,
        other => Some(format!("{other:?}")),
    }
}

pub fn describe(properties: &BasicProperties, body: &[u8]) -> DeadLetter {
    let type_id = header(properties, TYPE_ID);
    DeadLetter {
        id: header(properties, HEADER_DEAD_LETTER_ID).unwrap_or_else(|| payload_hash(body)),
        event_type: type_id.map(|name| name.rsplit('.').next().unwrap_or_default().to_string()),
        queue: header(properties, HEADER_ORIGINAL_ROUTING_KEY),
        error_message: header(properties, HEADER_EXCEPTION_MESSAGE),
        stack_trace: header(properties, HEADER_EXCEPTION_STACKTRACE).map(cut),
        occurred_at: header(properties, HEADER_DEAD_LETTERED_AT),
        payload: Some(cut(String::from_utf8_lossy(body).into_owned())),
    }
}

/// Counted in UTF-16 units, as the limit has always been.
fn cut(text: String) -> String {
    let mut units = 0;
    for (index, character) in text.char_indices() {
        units += character.len_utf16();
        if units > MAX_TEXT {
            return format!("{}…", &text[..index]);
        }
    }
    text
}

fn payload_hash(body: &[u8]) -> String {
    Sha256::digest(body)[..16].iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letter(id: &str, event_type: &str, queue: &str) -> DeadLetter {
        DeadLetter {
            id: id.into(),
            event_type: Some(event_type.into()),
            queue: Some(queue.into()),
            error_message: None,
            stack_trace: None,
            occurred_at: None,
            payload: None,
        }
    }

    #[test]
    fn a_filter_without_conditions_selects_everything() {
        let one = letter("1", "MovieFoundData", "q");
        assert!(DeadLetterFilter::default().matches(&one));
        let blank = DeadLetterFilter { ids: Some(vec![]), event_type: Some(" ".into()), queue: Some(String::new()) };
        assert!(blank.matches(&one));
    }

    #[test]
    fn every_condition_that_is_set_must_hold() {
        let one = letter("1", "MovieFoundData", "q");
        let by_id = DeadLetterFilter { ids: Some(vec!["2".into()]), ..Default::default() };
        assert!(!by_id.matches(&one));
        let both = DeadLetterFilter { event_type: Some("MovieFoundData".into()), queue: Some("other".into()), ids: None };
        assert!(!both.matches(&one));
        let right = DeadLetterFilter { ids: Some(vec!["1".into()]), event_type: Some("MovieFoundData".into()), queue: Some("q".into()) };
        assert!(right.matches(&one));
    }

    #[test]
    fn a_message_without_a_stamp_is_known_by_its_payload() {
        let described = describe(&BasicProperties::default(), b"{}");
        assert_eq!(described.id, "44136fa355b3678a1146ad16f7e8649e");
        assert_eq!(described.event_type, None);
        assert_eq!(described.payload.as_deref(), Some("{}"));
    }

    #[test]
    fn long_text_is_cut_off() {
        assert_eq!(cut("a".repeat(MAX_TEXT)).len(), MAX_TEXT);
        let long = cut("a".repeat(MAX_TEXT + 5));
        assert_eq!(long.chars().count(), MAX_TEXT + 1);
        assert!(long.ends_with('…'));
    }
}
