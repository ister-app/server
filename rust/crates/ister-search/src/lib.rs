//! Full-text search in Typesense.
//!
//! One collection holds a document per searchable row (movie, show, episode, person, album,
//! track, book, podcast, game). PostgreSQL stays the owner of the data: the index only answers
//! "which rows, in which order", and whoever asked reads the rows themselves.
//!
//! The collection is reached through an alias (`app.ister.typesense.collection`); the physical
//! collections are `<alias>_v<epoch millis>`, so a rebuild fills a fresh one and swaps the alias
//! while searches keep being answered from the old one.

pub mod client;
pub mod config;
pub mod document;
pub mod handlers;
pub mod index;
pub mod query;
pub mod source;

pub use client::{TypesenseClient, TypesenseError};
pub use config::{Languages, TypesenseProperties};
pub use document::SearchDocument;
pub use handlers::{SearchIndexRequestedHandler, SearchReindexRequestedHandler, listeners};
pub use index::{SearchError, SearchIndexService};
pub use query::{SearchHit, SearchQueryService};
