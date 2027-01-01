//! What clients talk to: GraphQL (queries, mutations, websocket subscriptions) and REST.

pub mod app;
pub mod error;
pub mod gql;
pub mod media_access;
pub mod resolvers;
pub mod rest;
pub mod seams;
pub mod time;

pub use error::{ApiError, ApiResult};

/// The schema every client is written against.
pub const SCHEMA_SDL: &str = include_str!("../../../../api/src/main/resources/graphql/schema.graphqls");

use std::sync::Arc;

/// The schema with every resolver this server has.
pub fn engine(app: Arc<app::App>) -> anyhow::Result<gql::Engine> {
    gql::build(SCHEMA_SDL, resolvers::all(), app)
}
