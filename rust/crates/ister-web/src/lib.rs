//! The HTTP side every part of the server shares: who is asking, what they may ask, and the
//! server the routes of the other crates are mounted on.

pub mod access;
pub mod jwt;
pub mod middleware;
pub mod principal;
pub mod server;
pub mod stream_token;

pub use principal::{Principal, Role};
