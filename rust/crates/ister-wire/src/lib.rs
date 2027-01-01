//! The messages Ister nodes exchange over RabbitMQ: the work queues and the status exchange.
//!
//! A message is the JSON of its class in the Java server's `app.ister.core.eventdata`, with the
//! class name in the `__TypeId__` header. `null` fields are written and unknown fields are
//! ignored when read, so nodes of different versions, and of different implementations, can
//! share a cluster. `contract/golden/wire/` is the reference; `tests/golden.rs` holds this crate
//! against it.

pub mod enums;
pub mod messages;
mod queues;

pub use enums::EventType;

/// The header that names the class of a message.
pub const TYPE_ID_HEADER: &str = "__TypeId__";
pub const CONTENT_TYPE: &str = "application/json";
pub const CONTENT_ENCODING: &str = "UTF-8";

/// A type that travels as the body of a message.
pub trait WireMessage: serde::Serialize + serde::de::DeserializeOwned {
    /// The value of [`TYPE_ID_HEADER`].
    const TYPE_ID: &'static str;

    fn to_body(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("a message is always serializable")
    }

    fn from_body(body: &[u8]) -> serde_json::Result<Self> {
        serde_json::from_slice(body)
    }
}
