//! GraphQL, schema first: the schema is built from the SDL clients are written against, and
//! resolvers are attached to its fields by name. What has no resolver of its own is read from
//! the value its parent resolved to, so most types need none.
//!
//! Values travel as JSON. A resolver returns the JSON of its field; an object may carry more
//! keys than its type has fields (ids a child resolver needs), which no client ever sees. A
//! value of a union or interface says which type it is in `__typename`.

mod batch;
mod engine;
mod resolvers;
pub mod transport;

pub use batch::Batcher;
pub use engine::{Engine, build};
pub use resolvers::{Call, Json, Resolvers, SubscriptionStream};

/// The key of a value of a union or interface that names its concrete type.
pub const TYPENAME: &str = "__typename";
