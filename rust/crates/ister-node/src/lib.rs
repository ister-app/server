//! Node to node: where the bytes of a media file are read from on this node, the tokens nodes
//! use with each other, and the transfers between them.

mod client;
mod input;
mod tokens;

pub use client::{RemoteNodeClient, TransferError};
pub use input::{MediaFileInputResolver, ffmpeg_input_arguments, is_url, strip_token};
pub use tokens::{NodeTokenManager, REFRESH_INTERVAL};
