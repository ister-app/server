//! The connection to RabbitMQ, opened when first needed and again after it was lost; or the
//! queues inside this process, for a server that runs alone.

use std::sync::Arc;

use ister_config::{Config, ConfigError};
use lapin::options::QueueDeclareOptions;
use lapin::types::{FieldTable, ShortString};
use lapin::{Connection, ConnectionProperties};
use tokio::sync::Mutex;

use super::LocalBroker;

#[derive(Debug, Clone, PartialEq)]
pub struct BrokerSettings {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub virtual_host: String,
}

impl BrokerSettings {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        Ok(Self {
            host: config.string("spring.rabbitmq.host")?,
            port: config.parse_or("spring.rabbitmq.port", "port", 5672)?,
            username: config.string("spring.rabbitmq.username")?,
            password: config.string("spring.rabbitmq.password")?,
            virtual_host: config.string_or("spring.rabbitmq.virtual-host", "/")?,
        })
    }

    pub fn uri(&self) -> String {
        format!(
            "amqp://{}:{}@{}:{}/{}",
            percent_encode(&self.username),
            percent_encode(&self.password),
            self.host,
            self.port,
            percent_encode(&self.virtual_host)
        )
    }
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

/// One connection, shared by the sender and the consumers; or, for a server that runs alone,
/// the queues inside this process.
#[derive(Clone)]
pub struct Broker {
    uri: Arc<str>,
    connection: Arc<Mutex<Option<Arc<Connection>>>>,
    local: Option<Arc<LocalBroker>>,
}

impl Broker {
    pub fn new(settings: &BrokerSettings) -> Self {
        Self::from_uri(&settings.uri())
    }

    pub fn from_uri(uri: &str) -> Self {
        Self { uri: uri.into(), connection: Arc::new(Mutex::new(None)), local: None }
    }

    /// Queues inside this process instead of RabbitMQ.
    pub fn local() -> Self {
        Self { uri: "".into(), connection: Arc::new(Mutex::new(None)), local: Some(Arc::default()) }
    }

    /// The queues inside this process, when that is what this broker is.
    pub fn as_local(&self) -> Option<&Arc<LocalBroker>> {
        self.local.as_ref()
    }

    /// Whether messages can be sent and received now.
    pub async fn is_up(&self) -> bool {
        if self.local.is_some() {
            return true;
        }
        matches!(self.connection().await, Ok(connection) if connection.status().connected())
    }

    /// How many messages wait in a queue and how many consumers it has; `None` for a queue
    /// that does not exist. A passive declare: it creates nothing, and RabbitMQ answers a
    /// missing queue by closing the channel it was asked on, hence a channel per question.
    pub async fn queue_info(&self, queue: &str) -> lapin::Result<Option<(u32, u32)>> {
        if let Some(local) = &self.local {
            return Ok(local.info(queue));
        }
        let channel = self.channel().await?;
        let options = QueueDeclareOptions { passive: true, durable: true, ..QueueDeclareOptions::default() };
        match channel.queue_declare(ShortString::truncated(queue), options, FieldTable::default()).await {
            Ok(info) => {
                // Nothing depends on this channel any more; a close that fails leaves it to
                // the connection to clean up.
                let _ = channel.close(200, ShortString::truncated("OK")).await;
                Ok(Some((info.message_count(), info.consumer_count())))
            }
            Err(error) if is_not_found(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The live connection, opening one when there is none or the last one was lost.
    pub async fn connection(&self) -> lapin::Result<Arc<Connection>> {
        if self.local.is_some() {
            return Err(std::io::Error::other("this server keeps its queues in the process; there is no RabbitMQ connection").into());
        }
        let mut guard = self.connection.lock().await;
        if let Some(connection) = guard.as_ref()
            && connection.status().connected()
        {
            return Ok(connection.clone());
        }
        let properties = ConnectionProperties::default().with_connection_name("ister".into());
        let connection = Arc::new(Connection::connect(&self.uri, properties).await?);
        *guard = Some(connection.clone());
        Ok(connection)
    }

    pub async fn channel(&self) -> lapin::Result<lapin::Channel> {
        self.connection().await?.create_channel().await
    }
}

/// The reply code of a broker that does not have what was asked for.
fn is_not_found(error: &lapin::Error) -> bool {
    matches!(error.kind(), lapin::ErrorKind::ProtocolError(refusal) if refusal.get_id() == 404)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_those_of_the_java_server() {
        let settings = BrokerSettings::from_config(&Config::with_defaults([]).unwrap()).unwrap();
        assert_eq!(settings.uri(), "amqp://user:password@localhost:5672/%2F");
    }

    #[test]
    fn spring_rabbitmq_environment_is_understood() {
        let env = [("SPRING_RABBITMQ_HOST", "mq"), ("SPRING_RABBITMQ_PASSWORD", "p@ss/word")]
            .map(|(k, v)| (k.to_string(), v.to_string()));
        let settings = BrokerSettings::from_config(&Config::with_defaults(env).unwrap()).unwrap();
        assert_eq!(settings.uri(), "amqp://user:p%40ss%2Fword@mq:5672/%2F");
    }
}
