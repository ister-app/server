//! Asks RabbitMQ whether a queue exists.

use async_trait::async_trait;
use ister_core::messaging::Broker;
use lapin::options::QueueDeclareOptions;
use lapin::types::{FieldTable, ShortString};

use crate::hls_service::QueueInspector;

/// The reply code of a broker that does not have what was asked for.
const NOT_FOUND: u16 = 404;

/// The queues of the broker this node is connected to.
#[derive(Clone)]
pub struct BrokerQueues {
    broker: Broker,
}

impl BrokerQueues {
    pub fn new(broker: Broker) -> Self {
        Self { broker }
    }
}

#[async_trait]
impl QueueInspector for BrokerQueues {
    /// A passive declare: it creates nothing, and the broker answers a missing queue by closing
    /// the channel it was asked on. Hence a channel per question.
    async fn queue_exists(&self, queue: &str) -> anyhow::Result<bool> {
        let channel = self.broker.channel().await?;
        let options = QueueDeclareOptions { passive: true, ..QueueDeclareOptions::default() };
        match channel.queue_declare(ShortString::truncated(queue), options, FieldTable::default()).await {
            Ok(_) => {
                // Nothing depends on this channel any more; a close that fails leaves it to the
                // connection to clean up.
                let _ = channel.close(200, ShortString::truncated("OK")).await;
                Ok(true)
            }
            Err(error) if is_not_found(&error) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }
}

fn is_not_found(error: &lapin::Error) -> bool {
    matches!(error.kind(), lapin::ErrorKind::ProtocolError(refusal) if refusal.get_id() == NOT_FOUND)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    #[tokio::test]
    async fn a_queue_exists_once_it_is_declared() {
        let Ok(uri) = std::env::var("ISTER_TEST_AMQP") else { return };
        let broker = Broker::from_uri(&uri);
        let queues = BrokerQueues::new(broker.clone());
        let name = format!("ister-test.queue-inspector.{}", Uuid::new_v4());

        assert!(!queues.queue_exists(&name).await.unwrap());
        // Asking about a missing queue costs a channel, not the connection.
        assert!(!queues.queue_exists(&name).await.unwrap());

        let channel = broker.channel().await.unwrap();
        channel
            .queue_declare(ShortString::truncated(&name), QueueDeclareOptions::durable(), FieldTable::default())
            .await
            .unwrap();
        assert!(queues.queue_exists(&name).await.unwrap());
        assert!(queues.queue_exists(&name).await.unwrap());

        channel.queue_delete(ShortString::truncated(&name), Default::default()).await.unwrap();
        assert!(!queues.queue_exists(&name).await.unwrap());
    }

    #[tokio::test]
    async fn a_broker_that_cannot_be_asked_is_an_error() {
        let queues = BrokerQueues::new(Broker::from_uri("amqp://user:password@127.0.0.1:1/%2F"));

        assert!(queues.queue_exists("app.ister.server.TranscodeRequested.movies").await.is_err());
    }
}
