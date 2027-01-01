//! What the server knows and decides about its data: the services every other part calls.
//!
//! Each module holds its own SQL. A function takes the executor it runs on (`&PgPool`, or a
//! connection: one of the pool, or a transaction the caller opened) so that the caller decides
//! what belongs to one transaction. A function that raises events adds them to an
//! [`events::Outbox`], which the caller publishes after its commit.

pub mod book_progress;
pub mod book_series;
pub mod consistency;
pub mod continue_watching;
pub mod devices;
pub mod enums;
pub mod error;
pub mod events;
pub mod jobs;
pub mod library_access;
pub mod maintenance;
pub mod media_files;
pub mod media_library;
pub mod merge;
pub mod nodes;
pub mod orphans;
pub mod pre_transcode;
pub mod preferences;
pub mod prefetch;
pub mod ratings;
mod removal;
pub mod saved_views;
pub mod scanner;
pub mod settings;
mod text;
pub mod tokens;
pub mod users;
pub mod watch_status;

pub use error::{DomainError, Result};
pub use text::normalize_person_name;
