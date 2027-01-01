//! The HTTP clients the metadata providers are asked through, and the pacing of their requests.
//!
//! The timeouts are the point: a provider that accepts the connection and then never answers
//! would otherwise hold a handler, and the message it is working on, for ever. The User-Agent
//! is equally load-bearing: Wikimedia hosts answer an anonymous client with 403.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use reqwest::header::{ACCEPT, HeaderMap, HeaderValue, USER_AGENT as USER_AGENT_HEADER};
use serde_json::Value;

use crate::error::ProviderError;

pub const USER_AGENT: &str = "IsterServer/1.0 (info@ister.app)";
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub const READ_TIMEOUT: Duration = Duration::from_secs(15);

/// The client for the JSON APIs (MusicBrainz, Open Library, Wikidata, Wikipedia).
pub fn json_client() -> reqwest::Client {
    client(CONNECT_TIMEOUT, READ_TIMEOUT, Some("application/json"))
}

/// A client with the server's User-Agent that follows redirects; `timeout` bounds one whole
/// request.
pub fn client(connect_timeout: Duration, timeout: Duration, accept: Option<&'static str>) -> reqwest::Client {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT_HEADER, HeaderValue::from_static(USER_AGENT));
    if let Some(accept) = accept {
        headers.insert(ACCEPT, HeaderValue::from_static(accept));
    }
    reqwest::Client::builder()
        .default_headers(headers)
        .connect_timeout(connect_timeout)
        .timeout(timeout)
        .build()
        // Only a TLS backend that cannot be initialised makes this fail, and then no provider
        // can be asked anything at all.
        .expect("the HTTP client can be built: the TLS backend is compiled in")
}

/// A value for a place in a URL (a path segment, a query value), with everything but
/// `A-Z a-z 0-9 - . _ ~` percent-encoded: a `/`, `&` or `+` in a title must not change what
/// the URL means.
pub fn encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Fills the `{placeholders}` of a URL template in the order they appear, each value encoded.
/// The names are documentation only; a placeholder without a value is left out.
pub fn expand(template: &str, values: &[&str]) -> String {
    let mut url = String::with_capacity(template.len());
    let mut rest = template;
    let mut values = values.iter();
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}') else { break };
        url.push_str(&rest[..open]);
        if let Some(value) = values.next() {
            url.push_str(&encode(value));
        }
        rest = &rest[open + close + 1..];
    }
    url.push_str(rest);
    url
}

/// GETs a JSON document. `None` for a success without a body; a status of 400 and up is
/// [`ProviderError::Status`], a body that is not JSON [`ProviderError::Parse`].
pub async fn get_json(client: &reqwest::Client, url: &str) -> Result<Option<Value>, ProviderError> {
    let response = client.get(url).send().await.map_err(|source| transport(url, source))?;
    let status = response.status();
    if status.is_client_error() || status.is_server_error() {
        return Err(ProviderError::Status { status: status.as_u16(), url: url.to_string() });
    }
    let body = response.bytes().await.map_err(|source| transport(url, source))?;
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| ProviderError::Parse { url: url.to_string(), message: e.to_string() })
}

pub(crate) fn transport(url: &str, source: reqwest::Error) -> ProviderError {
    // The URL is in the message already; without_url keeps it from being printed twice.
    ProviderError::Transport { url: url.to_string(), source: source.without_url() }
}

/// Enforces a minimum interval between outbound requests across all tasks, for providers whose
/// rate limit applies per client address (MusicBrainz allows one request per second). Callers
/// each get a slot in arrival order and sleep outside the lock until their slot starts, so a
/// burst from concurrent handlers is serialized instead of tripping the provider's limiter.
#[derive(Debug)]
pub struct RequestPacer {
    min_interval: Duration,
    next_slot_at: Mutex<Option<Instant>>,
}

impl RequestPacer {
    pub fn new(min_interval: Duration) -> Self {
        Self { min_interval, next_slot_at: Mutex::new(None) }
    }

    pub fn from_millis(min_interval_millis: u64) -> Self {
        Self::new(Duration::from_millis(min_interval_millis))
    }

    /// Returns when this caller's slot starts.
    pub async fn acquire(&self) {
        let now = Instant::now();
        let slot = {
            // A poisoned lock only means another caller panicked between two assignments of a
            // plain instant; the value is still usable.
            let mut next = self.next_slot_at.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let slot = next.map_or(now, |at| at.max(now));
            *next = Some(slot + self.min_interval);
            slot
        };
        let wait = slot.saturating_duration_since(now);
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn spaces_concurrent_acquires_by_the_minimum_interval() {
        let pacer = Arc::new(RequestPacer::from_millis(100));
        let start = Instant::now();
        let mut tasks = Vec::new();
        for _ in 0..4 {
            let pacer = pacer.clone();
            tasks.push(tokio::spawn(async move {
                pacer.acquire().await;
                start.elapsed().as_millis() as i64
            }));
        }
        let mut timestamps = Vec::new();
        for task in tasks {
            timestamps.push(task.await.unwrap());
        }
        assert_eq!(timestamps.len(), 4);
        timestamps.sort();
        for i in 1..timestamps.len() {
            let gap = timestamps[i] - timestamps[i - 1];
            assert!(gap >= 80, "acquires {} and {} only {gap}ms apart", i - 1, i);
        }
    }

    #[tokio::test]
    async fn zero_interval_does_not_block() {
        let pacer = RequestPacer::from_millis(0);
        let start = Instant::now();
        for _ in 0..10 {
            pacer.acquire().await;
        }
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    /// A value may hold anything; only the unreserved characters stay as they are.
    #[test]
    fn encodes_everything_that_could_change_the_meaning_of_a_url() {
        assert_eq!(encode("Dit zijn de namen"), "Dit%20zijn%20de%20namen");
        assert_eq!(encode("\"The \\\"Best\\\" Band\""), "%22The%20%5C%22Best%5C%22%20Band%22");
        assert_eq!(encode("AC/DC & co+"), "AC%2FDC%20%26%20co%2B");
        assert_eq!(encode("Radiohead_(band)-1.0~"), "Radiohead_%28band%29-1.0~");
        assert_eq!(encode("Tolstoï"), "Tolsto%C3%AF");
    }

    #[test]
    fn fills_placeholders_in_order_of_appearance() {
        assert_eq!(
            expand("https://{lang}.wikipedia.org/api/rest_v1/page/summary/{title}", &["nl", "Tommy Wieringa"]),
            "https://nl.wikipedia.org/api/rest_v1/page/summary/Tommy%20Wieringa"
        );
        assert_eq!(expand("http://x/{a}?q=isbn:{b}&limit=1", &["p/q", "9"]), "http://x/p%2Fq?q=isbn:9&limit=1");
        assert_eq!(expand("http://x/plain", &["unused"]), "http://x/plain");
    }

    /// A client without timeouts parks a handler for ever on a provider that accepts the
    /// connection and never answers.
    #[tokio::test]
    async fn the_json_client_sends_the_user_agent_and_gives_up_on_a_silent_provider() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/ok"))
            .and(header("User-Agent", USER_AGENT))
            .and(header("Accept", "application/json"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{\"a\":1}"))
            .mount(&server)
            .await;
        Mock::given(path("/empty")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
        Mock::given(path("/broken")).respond_with(ResponseTemplate::new(200).set_body_string("<html>")).mount(&server).await;
        Mock::given(path("/moved"))
            .respond_with(ResponseTemplate::new(302).insert_header("Location", "/ok"))
            .mount(&server)
            .await;
        Mock::given(path("/slow"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(5)))
            .mount(&server)
            .await;

        let client = json_client();
        let ok = get_json(&client, &format!("{}/ok", server.uri())).await.unwrap();
        assert_eq!(ok, Some(serde_json::json!({"a": 1})));
        assert_eq!(get_json(&client, &format!("{}/empty", server.uri())).await.unwrap(), None);
        assert_eq!(get_json(&client, &format!("{}/moved", server.uri())).await.unwrap(), Some(serde_json::json!({"a": 1})));
        assert!(matches!(
            get_json(&client, &format!("{}/broken", server.uri())).await,
            Err(ProviderError::Parse { .. })
        ));
        assert!(get_json(&client, &format!("{}/missing", server.uri())).await.unwrap_err().is_not_found());

        let impatient = super::client(CONNECT_TIMEOUT, Duration::from_millis(200), None);
        assert!(matches!(
            get_json(&impatient, &format!("{}/slow", server.uri())).await,
            Err(ProviderError::Transport { .. })
        ));
    }
}
