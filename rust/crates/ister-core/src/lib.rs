//! What every part of the server shares: the handler contract and its failure rules, the
//! RabbitMQ runtime, the database pool and the node's identity.

pub mod activity;
pub mod db;
pub mod error;
pub mod ffmpeg;
pub mod messaging;
pub mod metrics;
pub mod patience;
pub mod queues;
pub mod schedule;
pub mod status;

pub use error::HandlerError;
