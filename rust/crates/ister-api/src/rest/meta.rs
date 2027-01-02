//! What a client may ask before it knows anything else.

use std::sync::Arc;

use axum::extract::State;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;

use crate::app::App;

pub fn routes() -> Router<Arc<App>> {
    Router::new().route("/.well-known/ister", get(well_known)).route("/time", get(time))
}

/// Three lines: the name of the cluster, the OIDC discovery url, the url of this server.
async fn well_known(State(app): State<Arc<App>>, headers: axum::http::HeaderMap) -> impl IntoResponse {
    let (url, open_id_url) = app.meta.addresses(crate::app::origin_of(&headers).as_deref());
    let body = format!("{}\n{}\n{}", app.meta.cluster_name, open_id_url, url);
    ([(header::CONTENT_TYPE, "text/plain;charset=UTF-8")], body)
}

/// The clock probe of listen-along sync.
async fn time() -> Json<serde_json::Value> {
    Json(json!({"serverTimeMs": chrono::Utc::now().timestamp_millis()}))
}
