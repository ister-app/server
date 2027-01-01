//! What a handler is, and how often it is tried.

use std::time::Duration;

use async_trait::async_trait;
use ister_config::{Config, ConfigError};
use ister_wire::{EventType, WireMessage};

use crate::HandlerError;

/// The consumer of one kind of event.
///
/// Returning `Ok` acknowledges the message. Returning an error has it tried again and, once the
/// attempts are used up, moved to the dead-letter queue. A failure that no retry or replay can
/// cure must be handled in here instead.
#[async_trait]
pub trait Handler: Send + Sync + 'static {
    type Message: WireMessage + Clone + Send + Sync + 'static;

    /// The event this handler is for; a message that carries another type is refused.
    fn handles(&self) -> EventType;

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError>;
}

/// `spring.rabbitmq.listener.simple.retry.*`.
#[derive(Debug, Clone, PartialEq)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub initial_interval: Duration,
    pub multiplier: f64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self { max_attempts: 3, initial_interval: Duration::from_secs(2), multiplier: 2.0 }
    }
}

impl RetryPolicy {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let prefix = "spring.rabbitmq.listener.simple.retry";
        if !config.bool_or(&format!("{prefix}.enabled"), false)? {
            return Ok(Self { max_attempts: 1, ..Self::default() });
        }
        Ok(Self {
            max_attempts: config.parse_or(&format!("{prefix}.max-attempts"), "number", 3)?,
            initial_interval: config.duration_or(
                &format!("{prefix}.initial-interval"),
                Duration::from_millis(1),
                Duration::from_secs(1),
            )?,
            multiplier: config.parse_or(&format!("{prefix}.multiplier"), "number", 1.0)?,
        })
    }

    /// The pause before attempt `next_attempt` (2 is the first retry).
    pub fn backoff(&self, next_attempt: u32) -> Duration {
        let exponent = next_attempt.saturating_sub(2) as i32;
        self.initial_interval.mul_f64(self.multiplier.powi(exponent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_attempts_in_about_six_seconds() {
        let policy = RetryPolicy::from_config(&Config::with_defaults([]).unwrap()).unwrap();
        assert_eq!(policy, RetryPolicy::default());
        assert_eq!(policy.backoff(2), Duration::from_secs(2));
        assert_eq!(policy.backoff(3), Duration::from_secs(4));
    }
}
