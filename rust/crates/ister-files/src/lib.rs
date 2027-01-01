//! The files of the libraries over HTTP: what the Java server had as REST controllers in its
//! `disk` module, with the services behind them.
//!
//! Every family is a module that gives its routes for a [`FilesDeps`]; [`routes`] is all of them.
//! The routes expect the authentication and media-access middleware of `ister-web` around them:
//! a handler reads the caller from `Extension<Principal>`.

pub mod artwork;
pub mod deps;
pub mod diagnostics;
pub mod download;
pub mod error;
pub mod games;
pub mod images;
pub mod photos;
pub mod range;
pub mod readers;
pub mod upload;

use std::sync::Arc;

pub use deps::FilesDeps;
pub use error::{FilesError, FilesResult};

/// Every route of this crate.
pub fn routes(deps: Arc<FilesDeps>) -> axum::Router {
    axum::Router::new()
        .merge(download::routes(deps.clone()))
        .merge(images::routes(deps.clone()))
        .merge(readers::routes(deps.clone()))
        .merge(games::routes(deps.clone()))
        .merge(photos::routes(deps.clone()))
        .merge(upload::routes(deps.clone()))
        .merge(artwork::routes(deps.clone()))
        .merge(diagnostics::routes(deps))
}
