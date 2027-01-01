//! The outside world of the server: the metadata providers it asks and what it understands of
//! their answers, and the handlers and schedules that turn those answers into rows.
//!
//! The provider modules touch no database. [`handlers`] map their results to rows, [`wiring`]
//! puts the handlers on their queues, and [`WorkerDeps`] is all a server has to build for that.

pub mod comic_series;
pub mod config;
pub mod deps;
pub mod error;
pub mod events;
pub mod game;
pub mod handlers;
pub mod http;
pub mod image_download;
pub mod images;
pub mod language;
pub mod metadata_source;
pub mod musicbrainz;
pub mod openlibrary;
pub mod outbox;
pub mod photoplace;
pub mod podcast;
pub mod store;
#[cfg(test)]
pub(crate) mod testing;
pub mod tmdb;
pub mod wikidata_book_series;
pub mod wikipedia;
pub mod wiring;

pub use config::WorkerConfig;
pub use deps::WorkerDeps;
pub use error::ProviderError;
pub use metadata_source::MetadataSource;
pub use outbox::Events;
pub use wiring::{at_startup, listeners, schedule};
