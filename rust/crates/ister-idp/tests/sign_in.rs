//! The server's own sign-in from the outside: the requests a player and a person make, and
//! that the rest of the server accepts the tokens. Needs the test database
//! (`rust/dev/test-services.sh`); skipped without it.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ister_db::testing::TestDb;
use ister_idp::{Idp, SigningKeys};
use ister_web::middleware::AuthState;
use ister_web::server::{ServerSettings, assemble};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

const ISSUER: &str = "http://127.0.0.1:8080/idp";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const REDIRECT: &str = "http://127.0.0.1:43123/";

struct Server {
    app: Router,
    idp: Arc<Idp>,
    db: TestDb,
}

/// The sign-in behind the same door as every other path of the server.
async fn server(secret: Option<&str>) -> Option<Server> {
    let db = TestDb::create().await?;
    let idp = Arc::new(Idp::new(
        db.pool.clone(),
        SigningKeys::from_seed(&[3; 32]),
        ISSUER,
        "",
        "Home",
        secret.map(str::to_string),
        Vec::new(),
    ));
    let auth = AuthState { jwt: Arc::new(idp.verifier(None)), pool: db.pool.clone(), media_access: None };
    let settings =
        ServerSettings { address: None, management_address: None, port: 0, context_path: String::new(), management_port: 0 };
    let app = assemble(ister_idp::routes(idp.clone()), auth, &settings);
    Some(Server { app, idp, db })
}

struct Answer {
    status: StatusCode,
    location: Option<String>,
    body: String,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("not JSON: {}", self.body))
    }
}

fn form(fields: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new()).extend_pairs(fields).finish()
}

impl Server {
    async fn send(&self, request: Request<Body>) -> Answer {
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let location =
            response.headers().get(header::LOCATION).map(|value| value.to_str().unwrap().to_string());
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        Answer { status, location, body: String::from_utf8_lossy(&bytes).into_owned() }
    }

    async fn get(&self, path: &str, bearer: Option<&str>) -> Answer {
        let mut request = Request::get(path).header(header::HOST, "192.168.1.5:8080");
        if let Some(bearer) = bearer {
            request = request.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }
        self.send(request.body(Body::empty()).unwrap()).await
    }

    async fn post_form(&self, path: &str, fields: &[(&str, &str)]) -> Answer {
        let request = Request::post(path)
            .header(header::HOST, "192.168.1.5:8080")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form(fields)))
            .unwrap();
        self.send(request).await
    }

    async fn post_json(&self, path: &str, body: Value, bearer: Option<&str>, from: Option<&str>) -> Answer {
        let mut request = Request::post(path).header(header::CONTENT_TYPE, "application/json");
        if let Some(bearer) = bearer {
            request = request.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }
        let mut request = request.body(Body::from(body.to_string())).unwrap();
        if let Some(from) = from {
            request.extensions_mut().insert(ConnectInfo(from.parse::<SocketAddr>().unwrap()));
        }
        self.send(request).await
    }

    /// Sets the server up from the computer it runs on; answers the administrator's tokens.
    async fn set_up(&self) -> Value {
        let body = json!({"username": "Gerda", "password": "correct horse", "name": "Gerda"});
        let answer = self.post_json("/setup", body, None, Some("127.0.0.1:50000")).await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        answer.json()["tokens"].clone()
    }

    fn login_fields<'a>(&self, challenge: &'a str) -> Vec<(&'a str, &'a str)> {
        vec![
            ("response_type", "code"),
            ("client_id", "ister"),
            ("redirect_uri", REDIRECT),
            ("scope", "openid offline_access"),
            ("state", "st&te"),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
        ]
    }
}

fn challenge() -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER.as_bytes()))
}

fn query_of(location: &str) -> std::collections::HashMap<String, String> {
    url::Url::parse(location).unwrap().query_pairs().map(|(name, value)| (name.into_owned(), value.into_owned())).collect()
}

#[tokio::test]
async fn a_player_finds_the_sign_in_at_the_address_it_used() {
    let Some(server) = server(None).await else { return };
    let discovery = server.get("/idp/.well-known/openid-configuration", None).await.json();
    assert_eq!(discovery["issuer"], ISSUER);
    assert_eq!(discovery["authorization_endpoint"], "http://192.168.1.5:8080/idp/authorize");
    assert_eq!(discovery["token_endpoint"], "http://192.168.1.5:8080/idp/token");
    assert_eq!(discovery["device_authorization_endpoint"], "http://192.168.1.5:8080/idp/device");
    assert_eq!(discovery["revocation_endpoint"], "http://192.168.1.5:8080/idp/revoke");
    let keys = server.get("/idp/jwks", None).await.json();
    assert_eq!(keys["keys"][0]["alg"], "EdDSA");
    server.db.close().await;
}

#[tokio::test]
async fn a_server_is_set_up_once_from_its_own_computer() {
    let Some(server) = server(Some("s3cret")).await else { return };
    assert_eq!(server.get("/setup", None).await.json(), json!({"needed": true, "secretRequired": true}));

    let body = |secret: &str| json!({"username": "gerda", "password": "correct horse", "secret": secret});
    // From elsewhere, through a proxy, without the secret, with a password that is none.
    assert_eq!(server.post_json("/setup", body("s3cret"), None, Some("192.168.1.9:50000")).await.status, StatusCode::FORBIDDEN);
    assert_eq!(server.post_json("/setup", body("s3cret"), None, None).await.status, StatusCode::FORBIDDEN);
    assert_eq!(server.post_json("/setup", body("wrong"), None, Some("127.0.0.1:50000")).await.status, StatusCode::FORBIDDEN);
    let short = json!({"username": "gerda", "password": "short", "secret": "s3cret"});
    let refused = server.post_json("/setup", short, None, Some("127.0.0.1:50000")).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert!(refused.json()["message"].as_str().unwrap().contains("at least 8"));
    assert_eq!(server.get("/setup", None).await.json()["needed"], true);

    let done = server.post_json("/setup", body("s3cret"), None, Some("[::1]:50000")).await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.body);
    let done = done.json();
    assert_eq!(done["account"]["username"], "gerda");
    assert_eq!(done["account"]["admin"], true);
    assert!(done["account"].get("passwordHash").is_none());
    assert_eq!(done["tokens"]["token_type"], "Bearer");

    // The token is one the server takes, and it says who and what they are.
    let token = done["tokens"]["access_token"].as_str().unwrap();
    let principal = server.idp.verifier(None).verify(token).await.unwrap();
    assert_eq!(principal.subject, done["account"]["id"].as_str().unwrap());
    assert!(principal.is_admin());

    assert_eq!(server.get("/setup", None).await.json()["needed"], false);
    let again = json!({"username": "other", "password": "correct horse", "secret": "s3cret"});
    assert_eq!(server.post_json("/setup", again, None, Some("127.0.0.1:50000")).await.status, StatusCode::CONFLICT);
    server.db.close().await;
}

#[tokio::test]
async fn a_player_with_a_browser_signs_in_and_stays_signed_in() {
    let Some(server) = server(None).await else { return };
    server.set_up().await;
    let challenge = challenge();
    let fields = server.login_fields(&challenge);

    // The page the browser shows carries the player's request along.
    let page = server.get(&format!("/idp/authorize?{}", form(&fields)), None).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("name=\"code_challenge\""));
    assert!(page.body.contains("value=\"st&amp;te\""));

    // A login that would end somewhere else is not shown at all.
    let mut elsewhere = fields.clone();
    elsewhere[2] = ("redirect_uri", "https://evil.example.test/");
    assert_eq!(server.get(&format!("/idp/authorize?{}", form(&elsewhere)), None).await.status, StatusCode::BAD_REQUEST);

    let mut wrong = fields.clone();
    wrong.extend([("username", "gerda"), ("password", "wrong horse")]);
    let refused = server.post_form("/idp/authorize", &wrong).await;
    assert_eq!(refused.status, StatusCode::OK);
    assert!(refused.location.is_none());
    assert!(refused.body.contains("do not match"));

    let mut right = fields.clone();
    right.extend([("username", " GERDA "), ("password", "correct horse")]);
    let signed_in = server.post_form("/idp/authorize", &right).await;
    assert_eq!(signed_in.status, StatusCode::SEE_OTHER);
    let location = signed_in.location.unwrap();
    assert!(location.starts_with(REDIRECT));
    let answer = query_of(&location);
    assert_eq!(answer["state"], "st&te");
    let code = answer["code"].clone();

    let exchange = |verifier: &'static str, code: String| {
        let server = &server;
        async move {
            server
                .post_form(
                    "/idp/token",
                    &[
                        ("grant_type", "authorization_code"),
                        ("client_id", "ister"),
                        ("code", &code),
                        ("redirect_uri", REDIRECT),
                        ("code_verifier", verifier),
                    ],
                )
                .await
        }
    };
    let tokens = exchange(VERIFIER, code.clone()).await;
    assert_eq!(tokens.status, StatusCode::OK, "{}", tokens.body);
    let tokens = tokens.json();
    let access = tokens["access_token"].as_str().unwrap().to_string();
    let refresh = tokens["refresh_token"].as_str().unwrap().to_string();
    assert!(server.idp.verifier(None).verify(&access).await.unwrap().is_admin());
    // A code is good for one try.
    assert_eq!(exchange(VERIFIER, code).await.json()["error"], "invalid_grant");

    // Without the verifier somebody who saw the code go by has nothing.
    let stolen = server.post_form("/idp/authorize", &right).await.location.unwrap();
    assert_eq!(exchange("someone-else", query_of(&stolen)["code"].clone()).await.json()["error"], "invalid_grant");

    let refresh_fields = [("grant_type", "refresh_token"), ("client_id", "ister"), ("refresh_token", refresh.as_str())];
    let refreshed = server.post_form("/idp/token", &refresh_fields).await;
    assert_eq!(refreshed.status, StatusCode::OK, "{}", refreshed.body);
    assert_eq!(refreshed.json()["refresh_token"], refresh.as_str());

    // Signed out is signed out.
    assert_eq!(server.post_form("/idp/revoke", &[("token", &refresh)]).await.status, StatusCode::OK);
    assert_eq!(server.post_form("/idp/token", &refresh_fields).await.json()["error"], "invalid_grant");
    server.db.close().await;
}

#[tokio::test]
async fn a_player_without_a_browser_waits_for_somebody_to_type_its_code() {
    let Some(server) = server(None).await else { return };
    server.set_up().await;
    let challenge = challenge();
    let started = server
        .post_form(
            "/idp/device",
            &[("client_id", "ister"), ("scope", "openid"), ("code_challenge", &challenge), ("code_challenge_method", "S256")],
        )
        .await;
    assert_eq!(started.status, StatusCode::OK, "{}", started.body);
    let started = started.json();
    let device_code = started["device_code"].as_str().unwrap().to_string();
    let user_code = started["user_code"].as_str().unwrap().to_string();
    assert_eq!(started["verification_uri"], "http://192.168.1.5:8080/idp/activate");
    assert_eq!(
        started["verification_uri_complete"].as_str().unwrap(),
        format!("http://192.168.1.5:8080/idp/activate?user_code={user_code}")
    );

    let poll = |verifier: &'static str| {
        let (server, device_code) = (&server, device_code.clone());
        async move {
            server
                .post_form(
                    "/idp/token",
                    &[
                        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                        ("client_id", "ister"),
                        ("device_code", &device_code),
                        ("code_verifier", verifier),
                    ],
                )
                .await
        }
    };
    let waiting = poll(VERIFIER).await;
    assert_eq!(waiting.status, StatusCode::BAD_REQUEST);
    assert_eq!(waiting.json()["error"], "authorization_pending");
    assert_eq!(poll(VERIFIER).await.json()["error"], "slow_down");

    let page = server.get(&format!("/idp/activate?user_code={user_code}"), None).await;
    assert!(page.body.contains(&format!("value=\"{user_code}\"")));

    let no_such = server
        .post_form("/idp/activate", &[("user_code", "BBBB-BBBB"), ("username", "gerda"), ("password", "correct horse")])
        .await;
    assert!(no_such.body.contains("No device shows that code"));
    let wrong = server
        .post_form("/idp/activate", &[("user_code", &user_code), ("username", "gerda"), ("password", "wrong horse")])
        .await;
    assert!(wrong.body.contains("do not match"));
    assert_ne!(poll(VERIFIER).await.status, StatusCode::OK);

    let typed = user_code.to_lowercase().replace('-', " ");
    let approved = server
        .post_form("/idp/activate", &[("user_code", &typed), ("username", "gerda"), ("password", "correct horse")])
        .await;
    assert!(approved.body.contains("The device is signed in"), "{}", approved.body);

    assert_eq!(poll("someone-else").await.json()["error"], "invalid_grant");
    let tokens = poll(VERIFIER).await;
    assert_eq!(tokens.status, StatusCode::OK, "{}", tokens.body);
    assert!(tokens.json()["refresh_token"].is_string());
    // The device is signed in once.
    assert_eq!(poll(VERIFIER).await.json()["error"], "expired_token");
    server.db.close().await;
}

#[tokio::test]
async fn an_administrator_makes_accounts_and_everybody_changes_their_own_password() {
    let Some(server) = server(None).await else { return };
    let admin = server.set_up().await["access_token"].as_str().unwrap().to_string();

    assert_eq!(server.get("/local-accounts", None).await.status, StatusCode::UNAUTHORIZED);
    let new = json!({"username": "Kees", "password": "battery staple", "name": "Kees"});
    let made = server.post_json("/local-accounts", new.clone(), Some(&admin), None).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.body);
    let kees = made.json();
    assert_eq!((kees["username"].as_str(), kees["admin"].as_bool()), (Some("kees"), Some(false)));
    let taken = server.post_json("/local-accounts", new, Some(&admin), None).await;
    assert_eq!(taken.status, StatusCode::BAD_REQUEST);
    assert_eq!(server.get("/local-accounts", Some(&admin)).await.json().as_array().unwrap().len(), 2);

    // Kees signs in; he is no administrator.
    let sign_in = |password: &'static str| {
        let server = &server;
        async move {
            let challenge = challenge();
            let mut fields = server.login_fields(&challenge);
            fields.extend([("username", "kees"), ("password", password)]);
            let Some(location) = server.post_form("/idp/authorize", &fields).await.location else { return None };
            let code = query_of(&location)["code"].clone();
            let tokens = server
                .post_form(
                    "/idp/token",
                    &[
                        ("grant_type", "authorization_code"),
                        ("code", &code),
                        ("redirect_uri", REDIRECT),
                        ("code_verifier", VERIFIER),
                    ],
                )
                .await
                .json();
            Some((tokens["access_token"].as_str()?.to_string(), tokens["refresh_token"].as_str()?.to_string()))
        }
    };
    let (token, refresh) = sign_in("battery staple").await.unwrap();
    assert_eq!(server.get("/local-accounts", Some(&token)).await.status, StatusCode::FORBIDDEN);
    let id = kees["id"].as_str().unwrap();
    let delete_admin = format!("/local-accounts/{}/delete", server.idp.verifier(None).verify(&admin).await.unwrap().subject);
    assert_eq!(server.post_json(&delete_admin, json!({}), Some(&token), None).await.status, StatusCode::FORBIDDEN);

    let change = |current: &'static str| {
        let (server, token) = (&server, token.clone());
        async move {
            let body = json!({"currentPassword": current, "password": "new battery staple"});
            server.post_json("/local-accounts/me/password", body, Some(&token), None).await.status
        }
    };
    assert_eq!(change("not it").await, StatusCode::FORBIDDEN);
    assert_eq!(change("battery staple").await, StatusCode::NO_CONTENT);
    // The new password signed his devices out, and only the new one signs him in.
    let stale = server.post_form("/idp/token", &[("grant_type", "refresh_token"), ("refresh_token", &refresh)]).await;
    assert_eq!(stale.json()["error"], "invalid_grant");
    assert!(sign_in("battery staple").await.is_none());
    assert!(sign_in("new battery staple").await.is_some());

    // The last administrator stays; Kees can go.
    assert_eq!(server.post_json(&delete_admin, json!({}), Some(&admin), None).await.status, StatusCode::BAD_REQUEST);
    let delete_kees = format!("/local-accounts/{id}/delete");
    assert_eq!(server.post_json(&delete_kees, json!({}), Some(&admin), None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(server.post_json(&delete_kees, json!({}), Some(&admin), None).await.status, StatusCode::NOT_FOUND);
    assert!(sign_in("new battery staple").await.is_none());
    server.db.close().await;
}

#[tokio::test]
async fn too_many_wrong_passwords_make_a_name_wait() {
    let Some(server) = server(None).await else { return };
    server.set_up().await;
    let challenge = challenge();
    let attempt = |password: &'static str| {
        let (server, challenge) = (&server, challenge.clone());
        async move {
            let mut fields = server.login_fields(&challenge);
            fields.extend([("username", "gerda"), ("password", password)]);
            server.post_form("/idp/authorize", &fields).await
        }
    };
    for _ in 0..5 {
        assert!(attempt("wrong horse").await.body.contains("do not match"));
    }
    // Even the right one has to wait now.
    let waiting = attempt("correct horse").await;
    assert!(waiting.location.is_none());
    assert!(waiting.body.contains("Too many wrong passwords"));
    server.db.close().await;
}
