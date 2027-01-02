//! The paths of the server's own sign-in.
//!
//! `/idp/…` is what a player talks to and is open to everybody, as a provider's is. `/setup`
//! makes the first account. `/local-accounts` is for who is signed in.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ister_web::Principal;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::accounts::{self, AccountError, NewAccount};
use crate::pages::{self, Language, Text};
use crate::{Code, DEVICE_INTERVAL, DEVICE_LIFETIME, Device, Idp, SignInRefusal};

type Fields = HashMap<String, String>;

pub fn routes(idp: Arc<Idp>) -> Router {
    Router::new()
        .route("/idp/.well-known/openid-configuration", get(discovery))
        .route("/idp/jwks", get(jwks))
        .route("/idp/authorize", get(authorize_page).post(authorize))
        .route("/idp/token", post(token))
        .route("/idp/device", post(device))
        .route("/idp/activate", get(activate_page).post(activate))
        .route("/idp/revoke", post(revoke))
        .route("/setup", get(setup_needed).post(setup))
        .route("/local-accounts", get(list_accounts).post(create_account))
        .route("/local-accounts/me/password", post(change_own_password))
        .route("/local-accounts/{id}/password", post(set_password))
        .route("/local-accounts/{id}/delete", post(delete_account))
        .with_state(idp)
}

/// The address the caller reached the server at: what the addresses in an answer start with.
/// The issuer has one fixed name, but a television in the house reaches the server at another
/// address than the computer it runs on.
fn origin(headers: &HeaderMap) -> String {
    let first = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(',').next())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let scheme = first("x-forwarded-proto").filter(|scheme| scheme == "https" || scheme == "http");
    let host = first("x-forwarded-host").or_else(|| first("host")).unwrap_or_else(|| "localhost".into());
    format!("{}://{host}", scheme.as_deref().unwrap_or("http"))
}

fn language(headers: &HeaderMap) -> Language {
    Language::of(headers.get(header::ACCEPT_LANGUAGE).and_then(|value| value.to_str().ok()))
}

fn field<'a>(fields: &'a Fields, name: &str) -> &'a str {
    fields.get(name).map_or("", |value| value.trim())
}

/// An answer in the words of OAuth: what went wrong, for the player to act on.
fn refuse(status: StatusCode, error: &str, description: &str) -> Response {
    let body = Json(json!({"error": error, "error_description": description}));
    (status, [(header::CACHE_CONTROL, "no-store")], body).into_response()
}

fn internal(error: &AccountError) -> Response {
    tracing::error!("The server's own sign-in failed: {error}");
    refuse(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "The server could not do this right now")
}

fn no_store(body: serde_json::Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

async fn discovery(State(idp): State<Arc<Idp>>, headers: HeaderMap) -> Json<serde_json::Value> {
    let base = format!("{}{}/idp", origin(&headers), idp.context_path);
    Json(json!({
        "issuer": idp.issuer,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "device_authorization_endpoint": format!("{base}/device"),
        "revocation_endpoint": format!("{base}/revoke"),
        "jwks_uri": format!("{base}/jwks"),
        "response_types_supported": ["code"],
        "grant_types_supported": [
            "authorization_code", "refresh_token", "urn:ietf:params:oauth:grant-type:device_code"
        ],
        "code_challenge_methods_supported": ["S256"],
        "scopes_supported": ["openid", "offline_access", "profile", "email"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["EdDSA"],
        "token_endpoint_auth_methods_supported": ["none"],
        "claims_supported": ["sub", "iss", "aud", "exp", "iat", "roles", "name", "email", "preferred_username"],
    }))
}

async fn jwks(State(idp): State<Arc<Idp>>) -> Json<serde_json::Value> {
    Json(idp.keys.jwks())
}

/// The fields of a login request that come back with the form.
const KEPT: &[&str] = &["response_type", "client_id", "redirect_uri", "scope", "state", "code_challenge", "code_challenge_method"];

/// What is wrong with a login request, when something is. A request from a player that is not
/// allowed is never sent back to where it asks to go.
fn check_login_request(idp: &Idp, fields: &Fields, own_origin: &str) -> Result<(), Text> {
    let allowed = idp.redirect_allowed(field(fields, "redirect_uri"), own_origin)
        && !field(fields, "client_id").is_empty()
        && field(fields, "response_type") == "code"
        && field(fields, "code_challenge_method") == "S256"
        && !field(fields, "code_challenge").is_empty();
    if allowed { Ok(()) } else { Err(Text::NotAllowed) }
}

fn sign_in_page(idp: &Idp, headers: &HeaderMap, fields: &Fields, username: &str, problem: Option<Text>) -> Response {
    let kept: Vec<(&str, &str)> =
        KEPT.iter().filter_map(|name| fields.get(*name).map(|value| (*name, value.as_str()))).collect();
    page(pages::sign_in(language(headers), &idp.cluster_name, &kept, username, problem))
}

/// A page of the sign-in: never kept, never shown inside another site.
fn page(html: String) -> Response {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'; form-action 'self' http: https:; frame-ancestors 'none'"),
        ],
        Html(html),
    )
        .into_response()
}

async fn authorize_page(State(idp): State<Arc<Idp>>, headers: HeaderMap, Query(fields): Query<Fields>) -> Response {
    match check_login_request(&idp, &fields, &origin(&headers)) {
        Ok(()) => sign_in_page(&idp, &headers, &fields, "", None),
        Err(problem) => {
            (StatusCode::BAD_REQUEST, page(pages::refusal(language(&headers), &idp.cluster_name, problem))).into_response()
        }
    }
}

async fn authorize(State(idp): State<Arc<Idp>>, headers: HeaderMap, Form(fields): Form<Fields>) -> Response {
    if let Err(problem) = check_login_request(&idp, &fields, &origin(&headers)) {
        return (StatusCode::BAD_REQUEST, page(pages::refusal(language(&headers), &idp.cluster_name, problem)))
            .into_response();
    }
    let username = field(&fields, "username");
    let password = fields.get("password").map_or("", String::as_str);
    let account = match idp.sign_in(username, password).await {
        Ok(Some(account)) => account,
        Ok(None) => return sign_in_page(&idp, &headers, &fields, username, Some(Text::Wrong)),
        Err(SignInRefusal::Wait) => return sign_in_page(&idp, &headers, &fields, username, Some(Text::Wait)),
        Err(SignInRefusal::Failed(error)) => {
            tracing::error!("The server's own sign-in failed: {error}");
            return sign_in_page(&idp, &headers, &fields, username, Some(Text::Failed));
        }
    };
    let code = match accounts::random_token() {
        Ok(code) => code,
        Err(error) => return internal(&error),
    };
    let redirect_uri = field(&fields, "redirect_uri").to_string();
    idp.codes().insert(
        code.clone(),
        Code {
            account: account.id,
            client_id: field(&fields, "client_id").to_string(),
            redirect_uri: redirect_uri.clone(),
            challenge: field(&fields, "code_challenge").to_string(),
            expires: Instant::now() + crate::CODE_LIFETIME,
        },
    );
    // Checked above, so it parses.
    let Ok(mut target) = url::Url::parse(&redirect_uri) else {
        return refuse(StatusCode::BAD_REQUEST, "invalid_request", "redirect_uri is not an address");
    };
    {
        let mut query = target.query_pairs_mut();
        query.append_pair("code", &code);
        if let Some(state) = fields.get("state") {
            query.append_pair("state", state);
        }
        query.append_pair("iss", &idp.issuer);
    }
    Redirect::to(target.as_str()).into_response()
}

/// PKCE: the verifier is what the challenge was made of.
fn verifier_matches(verifier: &str, challenge: &str) -> bool {
    !verifier.is_empty() && URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())) == challenge
}

async fn token(State(idp): State<Arc<Idp>>, Form(fields): Form<Fields>) -> Response {
    let invalid_grant = |description: &str| refuse(StatusCode::BAD_REQUEST, "invalid_grant", description);
    let (account, client_id, refresh_token) = match field(&fields, "grant_type") {
        "authorization_code" => {
            // Taken out whatever comes of it: a code is good for one try.
            let Some(code) = idp.codes().remove(field(&fields, "code")) else {
                return invalid_grant("The code is not known, was used or is too old");
            };
            if code.redirect_uri != field(&fields, "redirect_uri")
                || (!field(&fields, "client_id").is_empty() && code.client_id != field(&fields, "client_id"))
                || !verifier_matches(field(&fields, "code_verifier"), &code.challenge)
            {
                return invalid_grant("The code was not given to this player");
            }
            (code.account, code.client_id, None)
        }
        "refresh_token" => {
            let refresh = field(&fields, "refresh_token").to_string();
            return match accounts::use_session(&idp.pool, &refresh).await {
                Ok(Some(account)) => {
                    let client_id = Some(field(&fields, "client_id")).filter(|id| !id.is_empty()).unwrap_or("ister");
                    match idp.tokens(&account, client_id, Some(refresh)).await {
                        Ok(tokens) => no_store(tokens),
                        Err(error) => internal(&error),
                    }
                }
                Ok(None) => invalid_grant("This device is no longer signed in"),
                Err(error) => internal(&error),
            };
        }
        "urn:ietf:params:oauth:grant-type:device_code" => {
            let mut devices = idp.devices();
            let Some(device) = devices.get_mut(field(&fields, "device_code")) else {
                return refuse(StatusCode::BAD_REQUEST, "expired_token", "The device waited too long; start again");
            };
            let now = Instant::now();
            let too_soon = device.last_asked.is_some_and(|last| now.duration_since(last) < DEVICE_INTERVAL / 2);
            device.last_asked = Some(now);
            let Some(account) = device.approved else {
                let error = if too_soon { "slow_down" } else { "authorization_pending" };
                return refuse(StatusCode::BAD_REQUEST, error, "Nobody approved the device yet");
            };
            if let Some(challenge) = &device.challenge
                && !verifier_matches(field(&fields, "code_verifier"), challenge)
            {
                return invalid_grant("The code was not given to this player");
            }
            let client_id = device.client_id.clone();
            devices.remove(field(&fields, "device_code"));
            (account, client_id, None)
        }
        _ => return refuse(StatusCode::BAD_REQUEST, "unsupported_grant_type", "This server does not know that grant type"),
    };
    let account = match accounts::find(&idp.pool, account).await {
        Ok(Some(account)) => account,
        Ok(None) => return invalid_grant("The account is gone"),
        Err(error) => return internal(&error),
    };
    match idp.tokens(&account, &client_id, refresh_token).await {
        Ok(tokens) => no_store(tokens),
        Err(error) => internal(&error),
    }
}

/// Letters that are not mistaken for one another, and make no words.
const USER_CODE_LETTERS: &[u8] = b"BCDFGHJKLMNPQRSTVWXZ";

fn new_user_code() -> Result<String, AccountError> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|error| AccountError::Internal(format!("no random numbers: {error}")))?;
    let letters: String =
        bytes.iter().map(|byte| USER_CODE_LETTERS[usize::from(*byte) % USER_CODE_LETTERS.len()] as char).collect();
    Ok(format!("{}-{}", &letters[..4], &letters[4..]))
}

/// `bcdf ghjk` → `BCDF-GHJK`: as somebody types it from a screen across the room.
fn normalize_user_code(typed: &str) -> String {
    let letters: String = typed.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect();
    if letters.len() == 8 { format!("{}-{}", &letters[..4], &letters[4..]) } else { letters }
}

async fn device(State(idp): State<Arc<Idp>>, headers: HeaderMap, Form(fields): Form<Fields>) -> Response {
    if field(&fields, "client_id").is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "invalid_request", "client_id is missing");
    }
    let challenge = Some(field(&fields, "code_challenge").to_string()).filter(|challenge| !challenge.is_empty());
    if challenge.is_some() && field(&fields, "code_challenge_method") != "S256" {
        return refuse(StatusCode::BAD_REQUEST, "invalid_request", "Only S256 challenges are understood");
    }
    let (device_code, user_code) = match (accounts::random_token(), new_user_code()) {
        (Ok(device_code), Ok(user_code)) => (device_code, user_code),
        (Err(error), _) | (_, Err(error)) => return internal(&error),
    };
    let mut devices = idp.devices();
    if devices.len() >= 1_000 {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable", "Too many devices are waiting");
    }
    devices.insert(
        device_code.clone(),
        Device {
            user_code: user_code.clone(),
            client_id: field(&fields, "client_id").to_string(),
            challenge,
            expires: Instant::now() + DEVICE_LIFETIME,
            approved: None,
            last_asked: None,
        },
    );
    drop(devices);
    let activate = format!("{}{}/idp/activate", origin(&headers), idp.context_path);
    no_store(json!({
        "device_code": device_code,
        "user_code": user_code,
        "verification_uri": activate,
        "verification_uri_complete": format!("{activate}?user_code={user_code}"),
        "expires_in": DEVICE_LIFETIME.as_secs(),
        "interval": DEVICE_INTERVAL.as_secs(),
    }))
}

async fn activate_page(State(idp): State<Arc<Idp>>, headers: HeaderMap, Query(fields): Query<Fields>) -> Response {
    let code = normalize_user_code(field(&fields, "user_code"));
    page(pages::device(language(&headers), &idp.cluster_name, &code, "", None))
}

async fn activate(State(idp): State<Arc<Idp>>, headers: HeaderMap, Form(fields): Form<Fields>) -> Response {
    let language = language(&headers);
    let code = normalize_user_code(field(&fields, "user_code"));
    let username = field(&fields, "username");
    let again = |problem: Text| page(pages::device(language, &idp.cluster_name, &code, username, Some(problem)));
    let password = fields.get("password").map_or("", String::as_str);
    // The password first: who does not know one learns nothing about the codes that wait.
    let account = match idp.sign_in(username, password).await {
        Ok(Some(account)) => account,
        Ok(None) => return again(Text::Wrong),
        Err(SignInRefusal::Wait) => return again(Text::Wait),
        Err(SignInRefusal::Failed(error)) => {
            tracing::error!("The server's own sign-in failed: {error}");
            return again(Text::Failed);
        }
    };
    let mut devices = idp.devices();
    match devices.values_mut().find(|device| device.user_code == code && device.approved.is_none()) {
        Some(device) => device.approved = Some(account.id),
        None => return again(Text::UnknownCode),
    }
    drop(devices);
    page(pages::device_approved(language, &idp.cluster_name))
}

/// Signs a device out. Always fine: whether the token existed is nobody's business.
async fn revoke(State(idp): State<Arc<Idp>>, Form(fields): Form<Fields>) -> Response {
    match accounts::close_session(&idp.pool, field(&fields, "token")).await {
        Ok(()) => StatusCode::OK.into_response(),
        Err(error) => internal(&error),
    }
}

/// An answer of the server's own paths, in the shape its other REST answers have.
fn problem(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"message": message}))).into_response()
}

fn account_problem(error: &AccountError) -> Response {
    match error {
        AccountError::Invalid(message) => problem(StatusCode::BAD_REQUEST, message),
        other => {
            tracing::error!("The server's own sign-in failed: {other}");
            problem(StatusCode::INTERNAL_SERVER_ERROR, "The server could not do this right now")
        }
    }
}

async fn setup_needed(State(idp): State<Arc<Idp>>) -> Response {
    match accounts::count(&idp.pool).await {
        Ok(count) => Json(json!({"needed": count == 0, "secretRequired": idp.setup_secret.is_some()})).into_response(),
        Err(error) => account_problem(&error),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Setup {
    username: String,
    password: String,
    name: Option<String>,
    email: Option<String>,
    secret: Option<String>,
    client_id: Option<String>,
}

/// Compared in the same time whatever the difference is.
fn same_secret(given: &str, expected: &str) -> bool {
    let (given, expected) = (Sha256::digest(given.as_bytes()), Sha256::digest(expected.as_bytes()));
    given.iter().zip(expected.iter()).fold(0u8, |difference, (a, b)| difference | (a ^ b)) == 0
}

/// Makes the administrator of a server that has no account yet, and signs them in. Only
/// from this computer itself, and with the secret when whoever started the server set one:
/// until there is an account, whoever comes first would own the server.
async fn setup(
    State(idp): State<Arc<Idp>>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Json(setup): Json<Setup>,
) -> Response {
    // A proxy in front makes everybody look local, so what came through one is not.
    let forwarded = headers.contains_key("x-forwarded-for") || headers.contains_key("forwarded");
    let local = peer.is_some_and(|Extension(ConnectInfo(address))| address.ip().to_canonical().is_loopback());
    if !local || forwarded {
        return problem(StatusCode::FORBIDDEN, "A server is set up from the computer it runs on");
    }
    if let Some(expected) = &idp.setup_secret
        && !same_secret(setup.secret.as_deref().unwrap_or_default(), expected)
    {
        return problem(StatusCode::FORBIDDEN, "A server is set up by the app that started it");
    }
    let new = NewAccount { username: setup.username, password: setup.password, name: setup.name, email: setup.email, admin: true };
    let account = match accounts::create_first(&idp.pool, new).await {
        Ok(Some(account)) => account,
        Ok(None) => return problem(StatusCode::CONFLICT, "This server is set up already"),
        Err(error) => return account_problem(&error),
    };
    tracing::info!("The server is set up; its administrator is {}", account.username);
    let client_id = setup.client_id.as_deref().map(str::trim).filter(|id| !id.is_empty()).unwrap_or("ister");
    match idp.tokens(&account, client_id, None).await {
        Ok(tokens) => no_store(json!({"account": account, "tokens": tokens})),
        Err(error) => account_problem(&error),
    }
}

fn require_admin(principal: &Principal) -> Result<(), Response> {
    if principal.bearer && principal.is_admin() {
        Ok(())
    } else {
        Err(problem(StatusCode::FORBIDDEN, "Only an administrator may do this"))
    }
}

async fn list_accounts(State(idp): State<Arc<Idp>>, Extension(principal): Extension<Principal>) -> Response {
    if let Err(refusal) = require_admin(&principal) {
        return refusal;
    }
    match accounts::all(&idp.pool).await {
        Ok(all) => Json(all).into_response(),
        Err(error) => account_problem(&error),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Create {
    username: String,
    password: String,
    name: Option<String>,
    email: Option<String>,
    #[serde(default)]
    admin: bool,
}

async fn create_account(
    State(idp): State<Arc<Idp>>,
    Extension(principal): Extension<Principal>,
    Json(create): Json<Create>,
) -> Response {
    if let Err(refusal) = require_admin(&principal) {
        return refusal;
    }
    let new = NewAccount {
        username: create.username,
        password: create.password,
        name: create.name,
        email: create.email,
        admin: create.admin,
    };
    match accounts::create(&idp.pool, new).await {
        Ok(account) => Json(account).into_response(),
        Err(error) => account_problem(&error),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewPassword {
    password: String,
    /// Asked of somebody who changes their own.
    current_password: Option<String>,
}

async fn set_password(
    State(idp): State<Arc<Idp>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<Uuid>,
    Json(new): Json<NewPassword>,
) -> Response {
    if let Err(refusal) = require_admin(&principal) {
        return refusal;
    }
    match accounts::set_password(&idp.pool, id, &new.password).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => problem(StatusCode::NOT_FOUND, "No such account"),
        Err(error) => account_problem(&error),
    }
}

/// Everybody may change their own password, knowing the one they have. Every device of the
/// account is signed out by it, this one included.
async fn change_own_password(
    State(idp): State<Arc<Idp>>,
    Extension(principal): Extension<Principal>,
    Json(new): Json<NewPassword>,
) -> Response {
    let Some(account) = principal.subject.parse::<Uuid>().ok().filter(|_| principal.bearer) else {
        return problem(StatusCode::FORBIDDEN, "Only somebody who is signed in has a password to change");
    };
    let account = match accounts::find(&idp.pool, account).await {
        Ok(Some(account)) => account,
        Ok(None) => return problem(StatusCode::NOT_FOUND, "No such account"),
        Err(error) => return account_problem(&error),
    };
    match idp.sign_in(&account.username, new.current_password.as_deref().unwrap_or_default()).await {
        Ok(Some(_)) => {}
        Ok(None) => return problem(StatusCode::FORBIDDEN, "That is not the current password"),
        Err(SignInRefusal::Wait) => return problem(StatusCode::TOO_MANY_REQUESTS, "Too many wrong passwords; wait a moment"),
        Err(SignInRefusal::Failed(error)) => return account_problem(&error),
    }
    match accounts::set_password(&idp.pool, account.id, &new.password).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => account_problem(&error),
    }
}

async fn delete_account(
    State(idp): State<Arc<Idp>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<Uuid>,
) -> Response {
    if let Err(refusal) = require_admin(&principal) {
        return refusal;
    }
    match accounts::delete(&idp.pool, id).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => problem(StatusCode::NOT_FOUND, "No such account"),
        Err(error) => account_problem(&error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_is_the_one_the_caller_used() {
        let mut headers = HeaderMap::new();
        assert_eq!(origin(&headers), "http://localhost");
        headers.insert("host", "192.168.1.5:8080".parse().unwrap());
        assert_eq!(origin(&headers), "http://192.168.1.5:8080");
        headers.insert("x-forwarded-proto", "https".parse().unwrap());
        headers.insert("x-forwarded-host", "media.example.test, inner".parse().unwrap());
        assert_eq!(origin(&headers), "https://media.example.test");
    }

    #[test]
    fn a_code_is_read_as_it_is_typed() {
        assert_eq!(normalize_user_code(" bcdf ghjk "), "BCDF-GHJK");
        assert_eq!(normalize_user_code("BCDF-GHJK"), "BCDF-GHJK");
        assert_eq!(normalize_user_code("bcd"), "BCD");
        let code = new_user_code().unwrap();
        assert_eq!(normalize_user_code(&code), code);
    }

    #[test]
    fn the_verifier_is_what_the_challenge_was_made_of() {
        // The example of RFC 7636.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert!(verifier_matches(verifier, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"));
        assert!(!verifier_matches("other", "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"));
        assert!(!verifier_matches("", ""));
    }

    #[test]
    fn secrets_are_the_same_or_not() {
        assert!(same_secret("abc", "abc"));
        assert!(!same_secret("abc", "abd"));
        assert!(!same_secret("", "abc"));
    }
}
