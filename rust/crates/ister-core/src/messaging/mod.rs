//! The RabbitMQ side of the server: what is published, what is consumed, and what happens to a
//! message whose handler fails.
//!
//! The rules are those of the Java server, because both run in one cluster: durable queues on
//! the default exchange, a prefetch of one, three attempts with a backoff, then the dead-letter
//! queue with the headers an administrator replays it by.

mod broker;
mod consumer;
mod dead_letters;
mod handler;
mod local;
mod outbox;
mod sender;

pub use broker::{Broker, BrokerSettings};
pub use consumer::{Consumers, Listener, dead_letter_headers};
pub use dead_letters::{DeadLetter, DeadLetterFilter, DeadLetters, MAX_LIST, MAX_TEXT};
pub use handler::{Handler, RetryPolicy};
pub use local::{Lease, LocalBroker, Stored, Subscription};
pub use outbox::{Outbox, Outgoing};
pub use sender::MessageSender;

/// Where a message goes whose handler kept failing.
pub const DEAD_LETTER_QUEUE: &str = "app.ister.server.dead-letter";
/// The fanout exchange every node publishes its live status to, and reads from.
pub const STATUS_EXCHANGE: &str = "app.ister.server.status";

pub const HEADER_ORIGINAL_EXCHANGE: &str = "x-original-exchange";
pub const HEADER_ORIGINAL_ROUTING_KEY: &str = "x-original-routingKey";
pub const HEADER_EXCEPTION_MESSAGE: &str = "x-exception-message";
pub const HEADER_EXCEPTION_STACKTRACE: &str = "x-exception-stacktrace";
/// What an administrator selects a dead letter by; a replay strips it again.
pub const HEADER_DEAD_LETTER_ID: &str = "x-ister-dead-letter-id";
pub const HEADER_DEAD_LETTERED_AT: &str = "x-ister-dead-lettered-at";

/// Messages a scheduler publishes again within minutes whatever became of the last one. A failed
/// one in the dead-letter queue is of no use to anybody: replaying it does what the next tick
/// does anyway.
const PERIODIC_MESSAGES: &[&str] = &["PreTranscodeRecentlyWatchedData"];

pub fn is_repeated_anyway(type_id: Option<&str>) -> bool {
    type_id.is_some_and(|id| PERIODIC_MESSAGES.iter().any(|name| id.ends_with(&format!(".{name}"))))
}

/// `app.ister.core.eventdata.MovieFoundData` → `MovieFoundData`.
pub fn simple_type_name(type_id: Option<&str>) -> &str {
    type_id.map_or("unknown", |id| id.rsplit('.').next().unwrap_or(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_periodic_message_is_dropped() {
        assert!(is_repeated_anyway(Some("app.ister.core.eventdata.PreTranscodeRecentlyWatchedData")));
        assert!(!is_repeated_anyway(Some("app.ister.core.eventdata.MovieFoundData")));
        assert!(!is_repeated_anyway(None));
        assert_eq!(simple_type_name(Some("app.ister.core.eventdata.MovieFoundData")), "MovieFoundData");
        assert_eq!(simple_type_name(None), "unknown");
    }
}
