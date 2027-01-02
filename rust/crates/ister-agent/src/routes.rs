//! What a cluster answers about the computers that joined it.
//!
//! Two kinds of caller. People, signed in as anywhere else, add a computer and see the ones
//! that are there (`/computers`). The computers themselves come for work (`/agent/`): they
//! present the token they were given when they were added, and never a login.

use std::collections::BTreeSet;
use std::io::SeekFrom;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use futures_util::StreamExt;
use ister_web::Principal;
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use crate::computers::{self, Computer};
use crate::hub::Hub;

/// The header a computer presents its token in. Not `Authorization`: what is presented there
/// is a login, and the door of the server turns away one it cannot verify.
pub const TOKEN_HEADER: &str = "x-ister-computer";

/// The longest a computer may ask the node to hold its request for work.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

pub struct Agents {
    pub pool: PgPool,
    pub hub: Arc<Hub>,
}

pub fn routes(agents: Arc<Agents>) -> Router {
    Router::new()
        .route("/computers", get(list).post(add))
        .route("/computers/{id}/approve", post(approve))
        .route("/computers/{id}/delete", post(remove))
        .route("/agent/work", post(work))
        .route("/agent/runs/{run}/input/{index}", get(input))
        // A segment is as large as the video makes it.
        .route("/agent/runs/{run}/files/{name}", put(file).layer(DefaultBodyLimit::disable()))
        .route("/agent/runs/{run}/heard", post(heard))
        .route("/agent/runs/{run}/ended", post(ended))
        .with_state(agents)
}

fn problem(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"message": message}))).into_response()
}

fn failed(what: &str, error: impl std::fmt::Display) -> Response {
    tracing::error!("{what}: {error}");
    problem(StatusCode::INTERNAL_SERVER_ERROR, "The server could not do that")
}

/// A person who signed in themselves: a stream token is not enough to change the cluster.
fn person(principal: &Principal) -> Result<(), Response> {
    if principal.bearer && !principal.is_node() {
        Ok(())
    } else {
        Err(problem(StatusCode::FORBIDDEN, "Sign in to do this"))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Add {
    name: String,
    platform: Option<String>,
}

/// Adds the computer of whoever asks. An administrator's own computer is in at once; that of
/// anybody else waits for an administrator.
async fn add(
    State(agents): State<Arc<Agents>>,
    Extension(principal): Extension<Principal>,
    Json(wanted): Json<Add>,
) -> Response {
    if let Err(refusal) = person(&principal) {
        return refusal;
    }
    let added = computers::add(
        &agents.pool,
        &wanted.name,
        wanted.platform.as_deref(),
        &principal.subject,
        principal.name.as_deref(),
        principal.is_admin(),
    )
    .await;
    match added {
        Ok((computer, token)) => {
            tracing::info!(
                "{} added the computer {} ({})",
                principal.subject,
                computer.name,
                if computer.approved { "let in" } else { "waiting for an administrator" }
            );
            Json(json!({"computer": shown(&agents.hub, computer), "token": token})).into_response()
        }
        Err(error) => failed("Could not add a computer", error),
    }
}

/// A computer with whether it is asking for work at this node right now.
fn shown(hub: &Hub, computer: Computer) -> serde_json::Value {
    let connected = hub.computers_present().contains(&computer.id);
    let mut shown = serde_json::to_value(&computer).unwrap_or_default();
    if let Some(fields) = shown.as_object_mut() {
        fields.insert("connected".to_string(), json!(connected));
    }
    shown
}

/// Every computer for an administrator, one's own for anybody else.
async fn list(State(agents): State<Arc<Agents>>, Extension(principal): Extension<Principal>) -> Response {
    if let Err(refusal) = person(&principal) {
        return refusal;
    }
    let of = (!principal.is_admin()).then_some(principal.subject.as_str());
    match computers::list(&agents.pool, of).await {
        Ok(all) => Json(all.into_iter().map(|computer| shown(&agents.hub, computer)).collect::<Vec<_>>()).into_response(),
        Err(error) => failed("Could not list the computers", error),
    }
}

async fn approve(
    State(agents): State<Arc<Agents>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<Uuid>,
) -> Response {
    if !(principal.bearer && principal.is_admin()) {
        return problem(StatusCode::FORBIDDEN, "Only an administrator may do this");
    }
    match computers::approve(&agents.pool, id).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => problem(StatusCode::NOT_FOUND, "There is no such computer"),
        Err(error) => failed("Could not let a computer in", error),
    }
}

/// Removes a computer: an administrator any, somebody else the ones they added.
async fn remove(
    State(agents): State<Arc<Agents>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<Uuid>,
) -> Response {
    if let Err(refusal) = person(&principal) {
        return refusal;
    }
    let computer = match computers::find(&agents.pool, id).await {
        Ok(Some(computer)) => computer,
        Ok(None) => return problem(StatusCode::NOT_FOUND, "There is no such computer"),
        Err(error) => return failed("Could not find a computer", error),
    };
    if !principal.is_admin() && computer.added_by != principal.subject {
        return problem(StatusCode::FORBIDDEN, "This computer was added by somebody else");
    }
    match computers::remove(&agents.pool, id).await {
        Ok(_) => {
            agents.hub.forget(id);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(error) => failed("Could not remove a computer", error),
    }
}

/// The computer behind the token of a request, which must have been let in.
async fn computer(agents: &Agents, headers: &HeaderMap) -> Result<Computer, Response> {
    let token = headers
        .get(TOKEN_HEADER)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| problem(StatusCode::UNAUTHORIZED, "A computer presents its token"))?;
    match computers::by_token(&agents.pool, token).await {
        Ok(Some(computer)) if computer.approved => Ok(computer),
        Ok(Some(_)) => Err(problem(StatusCode::FORBIDDEN, "An administrator has not let this computer in yet")),
        // Removed, or never added: it can stop asking.
        Ok(None) => Err(problem(StatusCode::UNAUTHORIZED, "This computer is not part of the cluster")),
        Err(error) => Err(failed("Could not look a computer up", error)),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ask {
    /// The encoders of the computer's FFmpeg.
    #[serde(default)]
    encoders: BTreeSet<String>,
    /// How many more runs it takes now.
    #[serde(default)]
    free: usize,
    /// How many seconds the node may hold the request when there is nothing.
    #[serde(default)]
    wait: u64,
}

/// The next run for the computer that asks: 204 when none came while it waited.
async fn work(State(agents): State<Arc<Agents>>, headers: HeaderMap, Json(ask): Json<Ask>) -> Response {
    let computer = match computer(&agents, &headers).await {
        Ok(computer) => computer,
        Err(refusal) => return refusal,
    };
    let wait = Duration::from_secs(ask.wait).min(LONGEST_WAIT);
    match agents.hub.take(computer.id, ask.encoders, ask.free, wait).await {
        Some(job) => {
            tracing::info!("The computer {} runs FFmpeg for this node (run {})", computer.name, job.run);
            Json(job).into_response()
        }
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

#[derive(Deserialize)]
struct Key {
    key: String,
}

/// One range of bytes, as `Range: bytes=a-b` names it; `None` for the whole file or for what
/// is not understood, which is answered with the whole file.
fn range(headers: &HeaderMap, length: u64) -> Option<(u64, u64)> {
    let wanted = headers.get(RANGE)?.to_str().ok()?.strip_prefix("bytes=")?;
    let (first, last) = wanted.split_once('-')?;
    let (first, last) = match (first.trim().parse::<u64>().ok(), last.trim().parse::<u64>().ok()) {
        (Some(first), Some(last)) => (first, last.min(length.saturating_sub(1))),
        (Some(first), None) => (first, length.saturating_sub(1)),
        // The last so many bytes.
        (None, Some(count)) => (length.saturating_sub(count), length.saturating_sub(1)),
        (None, None) => return None,
    };
    (first <= last && first < length).then_some((first, last))
}

/// An input of a run, for the FFmpeg that does it. Seeking reads ranges, so they are answered.
async fn input(
    State(agents): State<Arc<Agents>>,
    Path((run, index)): Path<(Uuid, usize)>,
    Query(key): Query<Key>,
    headers: HeaderMap,
) -> Response {
    let Some(run) = agents.hub.run(run) else {
        return problem(StatusCode::NOT_FOUND, "There is no such run");
    };
    let Some(path) = run.input(index, &key.key) else {
        return problem(StatusCode::NOT_FOUND, "There is no such input");
    };
    let mut file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(error) => return failed("Could not open the input of a run", error),
    };
    let length = match file.metadata().await {
        Ok(metadata) => metadata.len(),
        Err(error) => return failed("Could not measure the input of a run", error),
    };
    let wanted = range(&headers, length);
    let (first, last) = wanted.unwrap_or((0, length.saturating_sub(1)));
    if first > 0 {
        if let Err(error) = file.seek(SeekFrom::Start(first)).await {
            return failed("Could not seek in the input of a run", error);
        }
    }
    let count = if length == 0 { 0 } else { last - first + 1 };
    let body = Body::from_stream(ReaderStream::new(file.take(count)));
    let mut response = Response::builder()
        .status(if wanted.is_some() { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK })
        .header(CONTENT_TYPE, "application/octet-stream")
        .header(ACCEPT_RANGES, "bytes")
        .header(CONTENT_LENGTH, count);
    if wanted.is_some() {
        response = response.header(CONTENT_RANGE, format!("bytes {first}-{last}/{length}"));
    }
    response.body(body).unwrap_or_else(|error| failed("Could not answer with the input of a run", error))
}

/// The run a computer speaks of, which must be the one that took it.
async fn own_run(agents: &Agents, headers: &HeaderMap, run: Uuid) -> Result<Arc<crate::hub::Run>, Response> {
    let computer = computer(agents, headers).await?;
    match agents.hub.run(run) {
        Some(run) if run.is_taken_by(computer.id) => Ok(run),
        // Let go of by the node, or never this computer's: it is to end FFmpeg.
        _ => Err(problem(StatusCode::GONE, "This run is over")),
    }
}

/// A file FFmpeg finished on the computer. It appears in the work directory of the pass under
/// its own name only when it is whole.
async fn file(
    State(agents): State<Arc<Agents>>,
    Path((run, name)): Path<(Uuid, String)>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let run = match own_run(&agents, &headers, run).await {
        Ok(run) => run,
        Err(refusal) => return refusal,
    };
    let Some(place) = run.place_for(&name) else {
        return problem(StatusCode::BAD_REQUEST, "That is no name of a file of a run");
    };
    // Beside where it goes, under a name the pass does not take for a segment.
    let arriving = place.with_file_name(format!(".{name}.arriving"));
    let written = async {
        let mut target = tokio::fs::File::create(&arriving).await?;
        let mut body = body.into_data_stream();
        while let Some(part) = body.next().await {
            target.write_all(&part.map_err(std::io::Error::other)?).await?;
        }
        target.flush().await?;
        drop(target);
        tokio::fs::rename(&arriving, &place).await
    }
    .await;
    match written {
        Ok(()) => {
            run.file_arrived();
            StatusCode::NO_CONTENT.into_response()
        }
        Err(error) => {
            let _ = tokio::fs::remove_file(&arriving).await;
            // The work directory is gone when the pass was given up meanwhile.
            tracing::debug!("Could not keep {name} of run {}: {error}", run.id);
            problem(StatusCode::GONE, "This run is over")
        }
    }
}

#[derive(Deserialize)]
struct Said {
    /// Whether FFmpeg has written anything on the computer yet.
    #[serde(default)]
    writing: bool,
}

/// The computer is still at a run; answers what the node wishes of it.
async fn heard(
    State(agents): State<Arc<Agents>>,
    Path(run): Path<Uuid>,
    Query(said): Query<Said>,
    headers: HeaderMap,
) -> Response {
    match own_run(&agents, &headers, run).await {
        Ok(run) => Json(json!({"wish": run.heard(said.writing)})).into_response(),
        Err(refusal) => refusal,
    }
}

#[derive(Deserialize)]
struct Ended {
    /// What FFmpeg said when it failed; nothing when it ended well.
    error: Option<String>,
}

async fn ended(
    State(agents): State<Arc<Agents>>,
    Path(run): Path<Uuid>,
    headers: HeaderMap,
    Json(ended): Json<Ended>,
) -> Response {
    match own_run(&agents, &headers, run).await {
        Ok(run) => {
            run.end(ended.error.map_or(Ok(()), Err));
            StatusCode::NO_CONTENT.into_response()
        }
        Err(refusal) => refusal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(range: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(RANGE, range.parse().unwrap());
        headers
    }

    #[test]
    fn ranges_are_read_as_ffmpeg_asks_them() {
        assert_eq!(range(&HeaderMap::new(), 100), None);
        assert_eq!(range(&asked("bytes=0-"), 100), Some((0, 99)));
        assert_eq!(range(&asked("bytes=10-19"), 100), Some((10, 19)));
        assert_eq!(range(&asked("bytes=90-500"), 100), Some((90, 99)));
        assert_eq!(range(&asked("bytes=-10"), 100), Some((90, 99)));
        // Beyond the end, or no range at all: the whole file.
        assert_eq!(range(&asked("bytes=100-"), 100), None);
        assert_eq!(range(&asked("lines=1-2"), 100), None);
        assert_eq!(range(&asked("bytes=0-"), 0), None);
    }
}
