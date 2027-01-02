//! Joining a cluster from the outside: what a person and a computer ask of a node. Needs the
//! test database (`rust/dev/test-services.sh`); skipped without it.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::{Extension, Router};
use ister_agent::{Agents, Hub, RemoteFirst};
use ister_db::testing::TestDb;
use ister_transcoder::transcode_service::{FfmpegRun, FfmpegRunner};
use ister_web::{Principal, Role};
use serde_json::{Value, json};
use tower::ServiceExt;

/// An FFmpeg of the node itself that must not be needed.
struct NeverHere;

impl FfmpegRunner for NeverHere {
    fn major_version(&self) -> i32 {
        9
    }
    fn has_filter(&self, _: &str) -> bool {
        true
    }
    fn start(&self, _: bool, _: &[String]) -> std::io::Result<Box<dyn FfmpegRun>> {
        Err(std::io::Error::other("FFmpeg was started on the node"))
    }
}

struct Node {
    routes: Router,
    hub: Arc<Hub>,
    db: TestDb,
}

async fn node() -> Option<Node> {
    let db = TestDb::create().await?;
    let hub = Hub::new();
    let routes = ister_agent::routes(Arc::new(Agents { pool: db.pool.clone(), hub: hub.clone() }));
    Some(Node { routes, hub, db })
}

fn person(subject: &str, roles: &[Role]) -> Principal {
    Principal {
        subject: subject.into(),
        roles: roles.iter().copied().collect(),
        bearer: true,
        name: Some(format!("{subject} the person")),
        email: None,
    }
}

impl Node {
    /// A request of somebody who is signed in.
    async fn as_person(&self, who: &Principal, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let request = Request::builder().method(method).uri(path).header("content-type", "application/json");
        let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        answer(self.routes.clone().layer(Extension(who.clone())), request.body(body).unwrap()).await
    }

    /// A request of a computer, with its token.
    async fn as_computer(&self, token: &str, method: &str, path: &str, body: Body) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header(ister_agent::routes::TOKEN_HEADER, token);
        answer(self.routes.clone(), request.body(body).unwrap()).await
    }
}

async fn answer(routes: Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = routes.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned())))
}

fn ask(wait: u64) -> Body {
    Body::from(json!({"encoders": ["libx264"], "free": 1, "wait": wait}).to_string())
}

#[tokio::test]
async fn an_administrator_lets_in_the_computer_somebody_added() {
    let Some(node) = node().await else { return };
    let admin = person("ada", &[Role::User, Role::Admin]);
    let user = person("bob", &[Role::User]);

    let (status, added) = node.as_person(&user, "POST", "/computers", Some(json!({"name": " Bob's PC ", "platform": "linux"}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(added["computer"]["name"], "Bob's PC");
    assert_eq!(added["computer"]["approved"], false);
    assert_eq!(added["computer"]["addedByName"], "bob the person");
    let token = added["token"].as_str().unwrap().to_string();
    let id = added["computer"]["id"].as_str().unwrap().to_string();

    // Not let in yet: it is told to wait, and is not given work.
    let (status, told) = node.as_computer(&token, "POST", "/agent/work", ask(0)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(told["message"].as_str().unwrap().contains("administrator"));
    assert_eq!(node.as_computer("not a token", "POST", "/agent/work", ask(0)).await.0, StatusCode::UNAUTHORIZED);

    // Only an administrator lets it in, and sees the computers of everybody.
    assert_eq!(node.as_person(&user, "POST", &format!("/computers/{id}/approve"), None).await.0, StatusCode::FORBIDDEN);
    let other = person("eve", &[Role::User]);
    assert_eq!(node.as_person(&other, "GET", "/computers", None).await.1, json!([]));
    assert_eq!(node.as_person(&other, "POST", &format!("/computers/{id}/delete"), None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(node.as_person(&admin, "GET", "/computers", None).await.1.as_array().unwrap().len(), 1);
    assert_eq!(node.as_person(&admin, "POST", &format!("/computers/{id}/approve"), None).await.0, StatusCode::NO_CONTENT);

    assert_eq!(node.as_computer(&token, "POST", "/agent/work", ask(0)).await.0, StatusCode::NO_CONTENT);
    let (_, seen) = node.as_person(&user, "GET", "/computers", None).await;
    assert_eq!(seen[0]["approved"], true);
    assert_eq!(seen[0]["connected"], true);
    assert!(seen[0]["lastSeenAt"].is_string());
    // The token is told once, and never again.
    assert!(seen[0].get("token").is_none() && seen[0].get("tokenHash").is_none());

    // Who added it takes it out again; its token is worth nothing from then on.
    assert_eq!(node.as_person(&user, "POST", &format!("/computers/{id}/delete"), None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(node.as_computer(&token, "POST", "/agent/work", ask(0)).await.0, StatusCode::UNAUTHORIZED);
    assert!(node.hub.computers_present().is_empty());
    node.db.close().await;
}

#[tokio::test]
async fn a_computer_does_a_run_and_its_files_land_in_the_work_directory() {
    let Some(node) = node().await else { return };
    let admin = person("ada", &[Role::User, Role::Admin]);
    // An administrator's own computer is in at once.
    let (_, added) = node.as_person(&admin, "POST", "/computers", Some(json!({"name": "Desk"}))).await;
    assert_eq!(added["computer"]["approved"], true);
    let token = added["token"].as_str().unwrap().to_string();
    let (_, stranger) = node.as_person(&admin, "POST", "/computers", Some(json!({"name": "Other"}))).await;
    let stranger = stranger["token"].as_str().unwrap().to_string();

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("film.mkv");
    std::fs::write(&source, b"0123456789").unwrap();
    let work = dir.path().join("tmp").join("7").join(".pass-1");
    std::fs::create_dir_all(&work).unwrap();
    let arguments: Vec<String> =
        ["-i", &source.to_string_lossy(), "-y", "-c:v", "libx264", "-f", "segment", &work.join("v0_%05d.ts").to_string_lossy()]
            .iter()
            .map(|argument| argument.to_string())
            .collect();

    // The computer is asking when the pass starts FFmpeg.
    let asking = tokio::spawn({
        let (routes, token) = (node.routes.clone(), token.clone());
        async move {
            let request = Request::builder()
                .method("POST")
                .uri("/agent/work")
                .header("content-type", "application/json")
                .header(ister_agent::routes::TOKEN_HEADER, token);
            answer(routes, request.body(ask(20)).unwrap()).await
        }
    });
    while node.hub.computers_present().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let runner = RemoteFirst::new(Arc::new(NeverHere), node.hub.clone());
    let mut pass = runner.start(false, &arguments).unwrap();
    let (status, job) = asking.await.unwrap();
    assert_eq!(status, StatusCode::OK);
    let run = job["run"].as_str().unwrap().to_string();
    let given: Vec<&str> = job["arguments"].as_array().unwrap().iter().map(|argument| argument.as_str().unwrap()).collect();
    assert_eq!(*given.last().unwrap(), format!("{{work}}{}v0_%05d.ts", std::path::MAIN_SEPARATOR));

    // The source is read with the address in the arguments, in ranges, and not without its key.
    let address = given.iter().find(|argument| argument.contains("/input/0")).unwrap().replace("{server}", "");
    let read = |range: Option<&'static str>, address: String| {
        let routes = node.routes.clone();
        async move {
            let mut request = Request::builder().uri(address);
            if let Some(range) = range {
                request = request.header("range", range);
            }
            let response = routes.oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
            let status = response.status();
            let range = response.headers().get("content-range").map(|value| value.to_str().unwrap().to_string());
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            (status, range, String::from_utf8_lossy(&bytes).into_owned())
        }
    };
    assert_eq!(read(None, address.clone()).await, (StatusCode::OK, None, "0123456789".into()));
    assert_eq!(
        read(Some("bytes=3-5"), address.clone()).await,
        (StatusCode::PARTIAL_CONTENT, Some("bytes 3-5/10".into()), "345".into())
    );
    assert_eq!(read(Some("bytes=8-"), address.clone()).await.2, "89");
    assert_eq!(read(None, format!("/agent/runs/{run}/input/0?key=wrong")).await.0, StatusCode::NOT_FOUND);

    // A file arrives whole under its name; another computer cannot write into the run.
    let file = format!("/agent/runs/{run}/files/v0_00000.ts");
    assert_eq!(node.as_computer(&stranger, "PUT", &file, Body::from("segment")).await.0, StatusCode::GONE);
    assert_eq!(node.as_computer(&token, "PUT", &file, Body::from("segment")).await.0, StatusCode::NO_CONTENT);
    assert_eq!(std::fs::read(work.join("v0_00000.ts")).unwrap(), b"segment");
    assert_eq!(std::fs::read_dir(&work).unwrap().count(), 1);
    let outside = format!("/agent/runs/{run}/files/..%2Fv0_00000.ts");
    assert_eq!(node.as_computer(&token, "PUT", &outside, Body::from("x")).await.0, StatusCode::BAD_REQUEST);

    // The pass asks FFmpeg to stop; the computer hears it, and says when it has.
    let heard = format!("/agent/runs/{run}/heard");
    assert_eq!(node.as_computer(&token, "POST", &heard, Body::empty()).await.1, json!({"wish": "run"}));
    pass.stop().await;
    assert_eq!(node.as_computer(&token, "POST", &heard, Body::empty()).await.1, json!({"wish": "stop"}));
    let ended = format!("/agent/runs/{run}/ended");
    assert_eq!(node.as_computer(&token, "POST", &ended, Body::from(json!({"error": null}).to_string())).await.0, StatusCode::NO_CONTENT);
    pass.wait().await.unwrap();

    // Once the pass lets go of the run, the computer is told it is over.
    drop(pass);
    assert_eq!(node.as_computer(&token, "POST", &heard, Body::empty()).await.0, StatusCode::GONE);
    node.db.close().await;
}

#[tokio::test]
async fn a_computer_gets_through_the_door_of_the_server_without_a_login() {
    let Some(node) = node().await else { return };
    let admin = person("ada", &[Role::User, Role::Admin]);
    let (_, added) = node.as_person(&admin, "POST", "/computers", Some(json!({"name": "Desk"}))).await;
    let token = added["token"].as_str().unwrap().to_string();

    // Behind the door every path of the server is behind, which knows no login at all here.
    let keys = serde_json::from_str(r#"{"keys":[]}"#).unwrap();
    let auth = ister_web::middleware::AuthState {
        jwt: Arc::new(ister_web::jwt::JwtVerifier::with_keys("http://issuer", None, keys)),
        pool: node.db.pool.clone(),
        media_access: None,
    };
    let settings = ister_web::server::ServerSettings {
        address: None,
        management_address: None,
        port: 0,
        context_path: String::new(),
        management_port: 0,
    };
    let behind = Node { routes: ister_web::server::assemble(node.routes.clone(), auth, &settings), hub: node.hub.clone(), db: node.db };
    assert_eq!(behind.as_computer(&token, "POST", "/agent/work", ask(0)).await.0, StatusCode::NO_CONTENT);
    let (status, told) = behind.as_computer("not a token", "POST", "/agent/work", ask(0)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(told["message"].as_str().unwrap().contains("not part of the cluster"));
    // What people do there still takes a login.
    let nobody = Request::builder().uri("/computers").body(Body::empty()).unwrap();
    assert_eq!(answer(behind.routes.clone(), nobody).await.0, StatusCode::UNAUTHORIZED);
    behind.db.close().await;
}
