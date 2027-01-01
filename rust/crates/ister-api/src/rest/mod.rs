//! The REST side of the API.

use std::sync::Arc;

use axum::Router;

use crate::app::App;

pub mod admin;
pub mod meta;
pub mod reading_progress;

pub fn routes() -> Router<Arc<App>> {
    Router::new().merge(meta::routes()).merge(admin::routes()).merge(reading_progress::routes())
}
