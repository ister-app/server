//! Health and metrics, on a port of their own so they are not exposed along with the API.

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use ister_core::messaging::Broker;
use sqlx::PgPool;

#[derive(Clone)]
pub struct Health {
    pub pool: PgPool,
    pub broker: Broker,
}

impl Health {
    /// Up when both the database and the broker answer.
    pub async fn is_up(&self) -> bool {
        let database = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            sqlx::query_scalar::<_, i32>("select 1").fetch_one(&self.pool),
        )
        .await;
        if !matches!(database, Ok(Ok(1))) {
            return false;
        }
        matches!(
            tokio::time::timeout(std::time::Duration::from_secs(5), self.broker.connection()).await,
            Ok(Ok(connection)) if connection.status().connected()
        )
    }
}

pub fn routes(health: Health) -> Router {
    Router::new()
        .route("/actuator/health", get(overall))
        // The process answers, which is all "alive" means; whether it can do its work is readiness.
        .route("/actuator/health/liveness", get(|| async { status(true) }))
        .route("/actuator/health/readiness", get(overall))
        .route("/actuator/prometheus", get(prometheus))
        .with_state(health)
}

async fn overall(State(health): State<Health>) -> Response {
    status(health.is_up().await)
}

fn status(up: bool) -> Response {
    let (code, body) = if up {
        (StatusCode::OK, r#"{"status":"UP"}"#)
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, r#"{"status":"DOWN"}"#)
    };
    (code, [(header::CONTENT_TYPE, "application/vnd.spring-boot.actuator.v3+json")], body).into_response()
}

async fn prometheus() -> Response {
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")], ister_core::metrics::render()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use ister_db::testing::TestDb;
    use tower::ServiceExt;

    async fn get_status(app: &Router, path: &str) -> (StatusCode, String) {
        let request = axum::http::Request::get(path).body(Body::empty()).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn up_with_database_and_broker_down_without() {
        let (Some(db), Ok(amqp)) = (TestDb::create().await, std::env::var("ISTER_TEST_AMQP")) else { return };
        let up = routes(Health { pool: db.pool.clone(), broker: Broker::from_uri(&amqp) });
        assert_eq!(get_status(&up, "/actuator/health").await, (StatusCode::OK, r#"{"status":"UP"}"#.to_string()));
        assert_eq!(get_status(&up, "/actuator/health/readiness").await.0, StatusCode::OK);
        ister_core::metrics::increment("test_management_total", &[]);
        assert!(get_status(&up, "/actuator/prometheus").await.1.contains("test_management_total 1"));

        let no_broker = routes(Health { pool: db.pool.clone(), broker: Broker::from_uri("amqp://127.0.0.1:1/%2F") });
        assert_eq!(
            get_status(&no_broker, "/actuator/health").await,
            (StatusCode::SERVICE_UNAVAILABLE, r#"{"status":"DOWN"}"#.to_string())
        );
        assert_eq!(get_status(&no_broker, "/actuator/health/liveness").await.0, StatusCode::OK);
        db.close().await;
    }
}
