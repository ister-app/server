//! The HLS endpoints: `GET /hls/{mediaFileId}/{file}`, where the file name says what is asked
//! for — the master playlist, the playlist of a rendition, a segment, a subtitle.
//!
//! Whoever mounts these routes has authenticated the caller and checked that they may see the
//! media file; nothing here depends on who asks.
//!
//! Segments and subtitles are answered as files with `Accept-Ranges: bytes`. FFmpeg treats a
//! segment connection as non-seekable unless it sees that header (a known length is not enough):
//! after a network error halfway a segment it then reconnects at offset 0 instead of where it
//! was and feeds those bytes to the demuxer a second time. The picture jumps back a few seconds
//! and replays while the audio rendition, on its own connection, runs on undisturbed.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::header::{ACCEPT_RANGES, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use ister_wire::enums::SubtitleFormat;
use regex::{Captures, Regex};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;
use tracing::{error, warn};
use uuid::Uuid;

use crate::MasterRequest;
use crate::hls_service::{HlsError, HlsService};
use crate::playlist::{FMP4_INIT, FMP4_INIT_SUFFIX, FMP4_LABEL};
use crate::wiring::TranscoderDeps;

// RFC 8216 §4: the registered HLS type. FFmpeg's demuxer warns on anything else ("mime type is
// not rfc8216 compliant"); hls.js and AVPlayer accept both.
const M3U8_CONTENT_TYPE: &str = "application/vnd.apple.mpegurl";
const TS_CONTENT_TYPE: &str = "video/MP2T";
const FMP4_CONTENT_TYPE: &str = "video/iso.segment";
const VTT_CONTENT_TYPE: &str = "text/vtt;charset=utf-8";
const CACHE_CONTROL_2H: &str = "public, max-age=7200";

const MASTER_PLAYLIST: &str = "master.m3u8";
const SEG_VIDEO_PREFIX: &str = "seg_video_";
const SEG_AUDIO_PREFIX: &str = "seg_audio_";
/// More ranges than this in one request are refused.
const MAX_RANGES: usize = 100;

/// What the endpoints ask of the HLS service.
#[async_trait]
pub trait HlsEndpoints: Send + Sync + 'static {
    async fn master_playlist(&self, media_file_id: Uuid, wanted: &MasterRequest) -> Result<String, HlsError>;
    async fn stream_playlist(&self, media_file_id: Uuid, stream_filename: &str) -> Result<String, HlsError>;
    async fn video_segment(&self, media_file_id: Uuid, segment_filename: &str) -> Result<PathBuf, HlsError>;
    async fn audio_segment(&self, media_file_id: Uuid, segment_filename: &str) -> Result<PathBuf, HlsError>;
    async fn fmp4_init(&self, media_file_id: Uuid) -> Result<PathBuf, HlsError>;
    async fn fmp4_audio_init(&self, media_file_id: Uuid, stream_index: i32) -> Result<PathBuf, HlsError>;
    async fn subtitle_segment(&self, media_file_id: Uuid, segment_filename: &str) -> Result<String, HlsError>;
    async fn srt_subtitle(&self, media_file_id: Uuid, filename: &str) -> Result<PathBuf, HlsError>;
    async fn bitmap_subtitle_file(&self, media_file_id: Uuid, filename: &str) -> Result<PathBuf, HlsError>;
}

#[async_trait]
impl HlsEndpoints for HlsService {
    async fn master_playlist(&self, media_file_id: Uuid, wanted: &MasterRequest) -> Result<String, HlsError> {
        self.get_master_playlist(media_file_id, wanted).await
    }

    async fn stream_playlist(&self, media_file_id: Uuid, stream_filename: &str) -> Result<String, HlsError> {
        self.get_stream_playlist(media_file_id, stream_filename).await
    }

    async fn video_segment(&self, media_file_id: Uuid, segment_filename: &str) -> Result<PathBuf, HlsError> {
        self.get_video_segment(media_file_id, segment_filename).await
    }

    async fn audio_segment(&self, media_file_id: Uuid, segment_filename: &str) -> Result<PathBuf, HlsError> {
        self.get_audio_segment(media_file_id, segment_filename).await
    }

    async fn fmp4_init(&self, media_file_id: Uuid) -> Result<PathBuf, HlsError> {
        self.get_fmp4_init(media_file_id).await
    }

    async fn fmp4_audio_init(&self, media_file_id: Uuid, stream_index: i32) -> Result<PathBuf, HlsError> {
        self.get_fmp4_audio_init(media_file_id, stream_index).await
    }

    async fn subtitle_segment(&self, media_file_id: Uuid, segment_filename: &str) -> Result<String, HlsError> {
        self.get_subtitle_segment(media_file_id, segment_filename).await
    }

    async fn srt_subtitle(&self, media_file_id: Uuid, filename: &str) -> Result<PathBuf, HlsError> {
        self.get_srt_subtitle(media_file_id, filename).await
    }

    async fn bitmap_subtitle_file(&self, media_file_id: Uuid, filename: &str) -> Result<PathBuf, HlsError> {
        self.get_bitmap_subtitle_file(media_file_id, filename).await
    }
}

/// The HLS routes of this node.
pub fn routes(deps: Arc<TranscoderDeps>) -> Router {
    router(deps.hls.clone())
}

/// The HLS routes over any implementation of the service.
pub fn router(hls: Arc<dyn HlsEndpoints>) -> Router {
    Router::new().route("/hls/{mediaFileId}/{file}", get(hls_file)).with_state(hls)
}

/// What a file name asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target<'a> {
    Master,
    StreamPlaylist,
    /// The initialization segment the playlist of the copied video in fragmented MP4 names in
    /// its `EXT-X-MAP`.
    Fmp4Init,
    /// The same for an audio stream; the digits of its stream index.
    Fmp4AudioInit(&'a str),
    Fmp4Segment,
    TsSegment,
    VttSegment,
    Srt,
    /// The cue index `bsub_{streamId}.json` of a bitmap subtitle, or a sprite sheet it names.
    BitmapSubtitle,
}

/// Whether `text` is one or more characters, none of them a line terminator.
fn some_text(text: &str) -> bool {
    !text.is_empty() && !text.contains(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'])
}

/// A name with at least one character before `extension`.
fn has_extension(file: &str, extension: &str) -> bool {
    file.strip_suffix(extension).is_some_and(some_text)
}

impl<'a> Target<'a> {
    /// `None` for a name no endpoint answers to. A name never fits two kinds but for the two
    /// fixed names, which go first.
    fn of(file: &'a str) -> Option<Self> {
        if file == MASTER_PLAYLIST {
            return Some(Self::Master);
        }
        if file == FMP4_INIT {
            return Some(Self::Fmp4Init);
        }
        let audio_init = file
            .strip_prefix(SEG_AUDIO_PREFIX)
            .and_then(|rest| rest.strip_suffix(FMP4_INIT_SUFFIX))
            .and_then(|rest| rest.strip_suffix('_'))
            .and_then(|rest| rest.strip_suffix(FMP4_LABEL))
            .and_then(|rest| rest.strip_suffix('_'));
        if let Some(digits) = audio_init
            && !digits.is_empty()
            && digits.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Some(Self::Fmp4AudioInit(digits));
        }
        let fmp4_segment = file
            .strip_prefix(SEG_VIDEO_PREFIX)
            .or_else(|| file.strip_prefix(SEG_AUDIO_PREFIX))
            .is_some_and(|rest| has_extension(rest, ".m4s"));
        if fmp4_segment {
            return Some(Self::Fmp4Segment);
        }
        let bitmap = file
            .strip_prefix("bsub_")
            .is_some_and(|rest| has_extension(rest, ".json") || has_extension(rest, ".png"));
        if bitmap {
            return Some(Self::BitmapSubtitle);
        }
        [
            (".m3u8", Self::StreamPlaylist),
            (".ts", Self::TsSegment),
            (".vtt", Self::VttSegment),
            (".srt", Self::Srt),
        ]
        .into_iter()
        .find_map(|(extension, target)| has_extension(file, extension).then_some(target))
    }
}

/// An RFC 9457 problem document.
fn problem(status: StatusCode, detail: &str) -> Response {
    let body = serde_json::json!({
        "type": "about:blank",
        "title": status.canonical_reason().unwrap_or(""),
        "status": status.as_u16(),
        "detail": detail,
    });
    let mut response = (status, body.to_string()).into_response();
    response.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("application/problem+json"));
    response
}

fn bad_request(detail: String) -> Response {
    problem(StatusCode::BAD_REQUEST, &detail)
}

/// What a client is told of a request the service could not answer.
fn failure(failed: HlsError) -> Response {
    let status = StatusCode::from_u16(failed.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    match &failed {
        HlsError::NotFound(_) => problem(status, "Not found"),
        // Not a 503: that says "try again", and a client took it literally, retrying for hours
        // for a file that will never appear. Players already treat a 404 on a segment as the
        // end of the stream.
        HlsError::SegmentUnavailable(message) => {
            warn!("Segment will never be produced: {message}");
            problem(status, "Segment not available")
        }
        HlsError::BadRequest(message) | HlsError::BurnInUnavailable(message) => problem(status, message),
        HlsError::Unavailable(message) => {
            warn!("Request failed with I/O error: {message}");
            unavailable()
        }
        // The cause is logged, never shown.
        HlsError::Internal(message) => {
            error!("Request failed: {message}");
            problem(status, "INTERNAL_ERROR")
        }
    }
}

fn unavailable() -> Response {
    problem(StatusCode::SERVICE_UNAVAILABLE, "Media not available, try again")
}

/// A name that is resolved against a directory on disk: a safe set of characters only (no path
/// separators) and no `..`, so that it can never leave that directory.
fn require_safe_filename(filename: &str) -> Result<&str, Response> {
    let safe = !filename.is_empty()
        && filename.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        && !filename.contains("..");
    if safe { Ok(filename) } else { Err(bad_request(format!("Invalid filename: {filename}"))) }
}

/// Whitespace as every node of a cluster reads it in a playlist line, a token or a parameter:
/// the Unicode space separators but for the non-breaking ones, and the control characters that
/// separate.
fn is_whitespace(character: char) -> bool {
    matches!(character, '\t'..='\r' | '\u{1c}'..='\u{1f}')
        || (character.is_whitespace() && !matches!(character, '\u{85}' | '\u{a0}' | '\u{2007}' | '\u{202f}'))
}

fn is_blank(text: &str) -> bool {
    text.chars().all(is_whitespace)
}

/// Text without the characters up to the space at both ends.
fn trimmed(text: &str) -> &str {
    text.trim_matches(|character: char| character <= ' ')
}

/// The query parameters of a request, in the order they were given.
struct Parameters(Vec<(String, String)>);

impl Parameters {
    fn first(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    /// A text parameter; given more than once, its values joined by commas.
    fn text(&self, name: &str) -> Option<String> {
        let values: Vec<&str> = self.0.iter().filter(|(key, _)| key == name).map(|(_, value)| value.as_str()).collect();
        if values.is_empty() { None } else { Some(values.join(",")) }
    }

    /// `true`/`on`/`yes`/`1` and `false`/`off`/`no`/`0` in any case; the default when the
    /// parameter is missing or empty.
    fn flag(&self, name: &str, default: bool) -> Result<bool, Response> {
        let Some(value) = self.first(name) else { return Ok(default) };
        let text = trimmed(value);
        if text.is_empty() {
            return Ok(default);
        }
        match text.to_lowercase().as_str() {
            "true" | "on" | "yes" | "1" => Ok(true),
            "false" | "off" | "no" | "0" => Ok(false),
            _ => Err(bad_request(format!("Invalid boolean value '{value}'"))),
        }
    }

    fn subtitle_format(&self) -> Result<SubtitleFormat, Response> {
        match self.first("subtitleFormat") {
            None | Some("") => Ok(SubtitleFormat::Webvtt),
            Some(value) => match trimmed(value) {
                "WEBVTT" => Ok(SubtitleFormat::Webvtt),
                "SRT" => Ok(SubtitleFormat::Srt),
                other => {
                    Err(bad_request(format!("No enum constant app.ister.core.enums.SubtitleFormat.{other}")))
                }
            },
        }
    }

    fn integer(&self, name: &str) -> Result<Option<i32>, Response> {
        match self.first(name) {
            None | Some("") => Ok(None),
            Some(value) => {
                let digits: String = value.chars().filter(|character| !is_whitespace(*character)).collect();
                parse_integer(&digits).map(Some)
            }
        }
    }

    fn uuid(&self, name: &str) -> Result<Option<Uuid>, Response> {
        match self.first(name) {
            Some(value) if !is_blank(value) => parse_uuid(trimmed(value)).map(Some),
            _ => Ok(None),
        }
    }
}

/// A decimal number, or a hexadecimal one behind `0x`, `0X` or `#`.
fn parse_integer(text: &str) -> Result<i32, Response> {
    let refused = || bad_request(format!("For input string: \"{text}\""));
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let hex = unsigned.strip_prefix("0x").or_else(|| unsigned.strip_prefix("0X")).or_else(|| unsigned.strip_prefix('#'));
    match hex {
        Some(digits) => {
            if digits.starts_with(['+', '-']) {
                return Err(refused());
            }
            let value = i64::from_str_radix(digits, 16).map_err(|_| refused())?;
            i32::try_from(if negative { -value } else { value }).map_err(|_| refused())
        }
        None => text.parse().map_err(|_| refused()),
    }
}

/// A UUID as five groups of hexadecimal digits between dashes. The groups need not have their
/// full length: `1-2-3-4-5` is an id too, on every node of a cluster.
fn parse_uuid(text: &str) -> Result<Uuid, Response> {
    if text.len() > 36 {
        return Err(bad_request("UUID string too large".to_string()));
    }
    let refused = || bad_request(format!("Invalid UUID string: {text}"));
    let groups: Vec<&str> = text.split('-').collect();
    let [time_low, time_mid, time_high, clock, node] = groups.as_slice() else { return Err(refused()) };
    let group = |digits: &str| -> Result<u64, Response> {
        let valid = !digits.is_empty() && digits.len() <= 16 && digits.bytes().all(|byte| byte.is_ascii_hexdigit());
        if !valid {
            return Err(refused());
        }
        u64::from_str_radix(digits, 16).map_err(|_| refused())
    };
    let most = ((group(time_low)? & 0xffff_ffff) << 32) | ((group(time_mid)? & 0xffff) << 16) | (group(time_high)? & 0xffff);
    let least = ((group(clock)? & 0xffff) << 48) | (group(node)? & 0xffff_ffff_ffff);
    Ok(Uuid::from_u64_pair(most, least))
}

static URI_ATTRIBUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"URI="([^"]+)""#).expect("the URI attribute pattern is a valid expression"));

/// Appends `?token=<token>` to every URI in a playlist: the lines that are a URI (segment and
/// playlist names) and the `URI="..."` attributes inside tags such as `#EXT-X-MEDIA`. The
/// playlist in the cache stays clean; the token is only in what is sent.
///
/// Empty lines at the end of the playlist are not kept.
fn append_token_to_uris(content: String, token: Option<&str>) -> String {
    let Some(token) = token.filter(|token| !is_blank(token)) else { return content };
    let mut lines: Vec<&str> = content.split('\n').collect();
    if !content.is_empty() {
        while lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
    }
    let with_token: Vec<String> = lines
        .into_iter()
        .map(|line| {
            if is_blank(line) {
                line.to_string()
            } else if line.starts_with('#') {
                URI_ATTRIBUTE
                    .replace_all(line, |found: &Captures<'_>| format!("URI=\"{}?token={token}\"", &found[1]))
                    .into_owned()
            } else {
                format!("{line}?token={token}")
            }
        })
        .collect();
    with_token.join("\n")
}

fn text_response(content_type: &'static str, body: String) -> Response {
    let mut response = body.into_response();
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(CACHE_CONTROL_2H));
    response
}

/// The byte ranges a `Range` header asks of a file of `length` bytes, each as its first byte
/// and its number of bytes. `None` for a header that cannot be satisfied: one that is no byte
/// range, that begins past the end, or whose ranges together are the whole file or more.
fn requested_ranges(header: &str, length: u64) -> Option<Vec<(u64, u64)>> {
    if header.is_empty() {
        return Some(Vec::new());
    }
    let length = i64::try_from(length).ok()?;
    let tokens: Vec<&str> =
        header.strip_prefix("bytes=")?.split(',').map(trimmed).filter(|token| !token.is_empty()).collect();
    if tokens.len() > MAX_RANGES {
        return None;
    }
    let mut ranges = Vec::with_capacity(tokens.len());
    for token in &tokens {
        let dash = token.find('-')?;
        let (start, end) = if dash == 0 {
            // The last so many bytes.
            let suffix: i64 = token[1..].parse().ok()?;
            if suffix < 0 {
                return None;
            }
            (if suffix < length { length - suffix } else { 0 }, length - 1)
        } else {
            let first: i64 = token[..dash].parse().ok()?;
            let last: Option<i64> = if dash < token.len() - 1 { Some(token[dash + 1..].parse().ok()?) } else { None };
            if first < 0 || last.is_some_and(|last| last < first) {
                return None;
            }
            (first, last.filter(|last| *last < length).unwrap_or(length - 1))
        };
        if start >= length {
            return None;
        }
        ranges.push((start as u64, (end - start + 1) as u64));
    }
    if ranges.len() > 1 && ranges.iter().map(|(_, count)| count).sum::<u64>() >= length as u64 {
        return None;
    }
    Some(ranges)
}

/// A media type with its type and subtype in lower case, as it is named inside a multipart body.
fn lower_case_type(content_type: &str) -> String {
    match content_type.split_once(';') {
        Some((essence, parameters)) => format!("{};{parameters}", essence.to_lowercase()),
        None => content_type.to_lowercase(),
    }
}

async fn read_range(path: &Path, start: u64, count: u64) -> std::io::Result<Vec<u8>> {
    let mut file = tokio::fs::File::open(path).await?;
    file.seek(std::io::SeekFrom::Start(start)).await?;
    let mut bytes = Vec::new();
    file.take(count).read_to_end(&mut bytes).await?;
    Ok(bytes)
}

/// A file as the body of a response: whole, or the byte ranges the request asks for.
///
/// One range is answered with 206 and a `Content-Range`, several with a `multipart/byteranges`
/// body. A range that cannot be satisfied gets 416 with `Content-Range: bytes */<length>` and
/// the whole file as its body, so that every node of a cluster answers such a request alike.
async fn file_response(path: &Path, content_type: &'static str, request: &HeaderMap) -> Response {
    match serve_file(path, content_type, request).await {
        Ok(response) => response,
        Err(error) => {
            warn!("Request failed with I/O error: {}: {error}", path.display());
            unavailable()
        }
    }
}

async fn serve_file(path: &Path, content_type: &'static str, request: &HeaderMap) -> std::io::Result<Response> {
    let length = tokio::fs::metadata(path).await?.len();
    let mut status = StatusCode::OK;
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(CACHE_CONTROL_2H));
    headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    let mut part = (0, length);
    if let Some(range) = request.get(RANGE) {
        match range.to_str().ok().and_then(|range| requested_ranges(range, length)) {
            Some(ranges) if ranges.len() == 1 => {
                part = ranges[0];
                status = StatusCode::PARTIAL_CONTENT;
                let content_range = format!("bytes {}-{}/{length}", part.0, part.0 + part.1 - 1);
                headers.insert(CONTENT_RANGE, header_value(&content_range));
            }
            Some(ranges) => return multipart(path, content_type, headers, &ranges, length).await,
            None => {
                status = StatusCode::RANGE_NOT_SATISFIABLE;
                headers.insert(CONTENT_RANGE, header_value(&format!("bytes */{length}")));
            }
        }
    }
    let (start, count) = part;
    let mut file = tokio::fs::File::open(path).await?;
    if start > 0 {
        file.seek(std::io::SeekFrom::Start(start)).await?;
    }
    headers.insert(CONTENT_LENGTH, HeaderValue::from(count));
    Ok((status, headers, Body::from_stream(ReaderStream::new(file.take(count)))).into_response())
}

/// Several ranges (or none at all) in one body, each behind a boundary line and its own headers.
async fn multipart(
    path: &Path,
    content_type: &str,
    mut headers: HeaderMap,
    ranges: &[(u64, u64)],
    length: u64,
) -> std::io::Result<Response> {
    let boundary = Uuid::new_v4().simple().to_string();
    let part_type = lower_case_type(content_type);
    let mut body = Vec::new();
    for (start, count) in ranges {
        let head = format!(
            "\r\n--{boundary}\r\nContent-Type: {part_type}\r\nContent-Range: bytes {start}-{}/{length}\r\n\r\n",
            start + count - 1
        );
        body.extend_from_slice(head.as_bytes());
        body.extend(read_range(path, *start, *count).await?);
    }
    body.extend_from_slice(format!("\r\n--{boundary}--").as_bytes());
    headers.insert(CONTENT_TYPE, header_value(&format!("multipart/byteranges; boundary={boundary}")));
    Ok((StatusCode::PARTIAL_CONTENT, headers, body).into_response())
}

/// A header value of digits, letters and punctuation this module put together itself.
fn header_value(text: &str) -> HeaderValue {
    HeaderValue::from_str(text).unwrap_or_else(|_| HeaderValue::from_static(""))
}

async fn hls_file(
    State(hls): State<Arc<dyn HlsEndpoints>>,
    UrlPath((media_file_id, file)): UrlPath<(String, String)>,
    Query(parameters): Query<Vec<(String, String)>>,
    headers: HeaderMap,
) -> Response {
    let Some(target) = Target::of(&file) else { return StatusCode::NOT_FOUND.into_response() };
    let media_file_id = match parse_uuid(trimmed(&media_file_id)) {
        Ok(media_file_id) => media_file_id,
        Err(refused) => return refused,
    };
    let parameters = Parameters(parameters);
    match answer(&*hls, target, media_file_id, &file, &parameters, &headers).await {
        Ok(response) | Err(response) => response,
    }
}

async fn answer(
    hls: &dyn HlsEndpoints,
    target: Target<'_>,
    media_file_id: Uuid,
    file: &str,
    parameters: &Parameters,
    headers: &HeaderMap,
) -> Result<Response, Response> {
    let token = parameters.text("token");
    let playlist = |content: String| text_response(M3U8_CONTENT_TYPE, append_token_to_uris(content, token.as_deref()));
    Ok(match target {
        Target::Master => {
            let wanted = MasterRequest {
                direct: parameters.flag("direct", true)?,
                transcode: parameters.flag("transcode", true)?,
                subtitle_format: parameters.subtitle_format()?,
                copy_audio: parameters.flag("copyAudio", false)?,
                convert_audio: parameters.flag("convertAudio", false)?,
                convert_to_ac3: MasterRequest::is_ac3(parameters.text("convertAudioTo").as_deref()),
                fmp4: parameters.flag("fmp4", false)?,
                fmp4_audio: parameters.flag("fmp4Audio", false)?,
                full_hd: MasterRequest::is_full_hd(parameters.integer("maxHeight")?),
                default_audio: parameters.uuid("defaultAudio")?,
                burn_subtitle: parameters.uuid("burnSubtitle")?,
            };
            playlist(hls.master_playlist(media_file_id, &wanted).await.map_err(failure)?)
        }
        Target::StreamPlaylist => {
            let name = require_safe_filename(file)?;
            playlist(hls.stream_playlist(media_file_id, name).await.map_err(failure)?)
        }
        Target::TsSegment | Target::Fmp4Segment => {
            let name = require_safe_filename(file)?;
            let path = if name.starts_with(SEG_VIDEO_PREFIX) {
                hls.video_segment(media_file_id, name).await
            } else {
                hls.audio_segment(media_file_id, name).await
            }
            .map_err(failure)?;
            let content_type = if target == Target::TsSegment { TS_CONTENT_TYPE } else { FMP4_CONTENT_TYPE };
            file_response(&path, content_type, headers).await
        }
        Target::Fmp4Init => {
            let path = hls.fmp4_init(media_file_id).await.map_err(failure)?;
            file_response(&path, "video/mp4", headers).await
        }
        Target::Fmp4AudioInit(digits) => {
            let stream_index: i32 =
                digits.parse().map_err(|_| bad_request(format!("For input string: \"{digits}\"")))?;
            let path = hls.fmp4_audio_init(media_file_id, stream_index).await.map_err(failure)?;
            file_response(&path, "audio/mp4", headers).await
        }
        Target::VttSegment => {
            let name = require_safe_filename(file)?;
            text_response(VTT_CONTENT_TYPE, hls.subtitle_segment(media_file_id, name).await.map_err(failure)?)
        }
        Target::Srt => {
            let name = require_safe_filename(file)?;
            let path = hls.srt_subtitle(media_file_id, name).await.map_err(failure)?;
            file_response(&path, "application/x-subrip", headers).await
        }
        Target::BitmapSubtitle => {
            let name = require_safe_filename(file)?;
            let path = hls.bitmap_subtitle_file(media_file_id, name).await.map_err(failure)?;
            let content_type = if name.ends_with(".png") { "image/png" } else { "application/json" };
            file_response(&path, content_type, headers).await
        }
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use axum::body::to_bytes;
    use axum::http::{Method, Request};
    use tempfile::TempDir;
    use tower::ServiceExt;

    use super::*;

    /// A service that answers what a test told it, and "not found" for everything else.
    #[derive(Default)]
    struct FakeHls {
        masters: Mutex<Vec<(Uuid, MasterRequest, String)>>,
        texts: Mutex<HashMap<(&'static str, Uuid, String), String>>,
        files: Mutex<HashMap<(&'static str, Uuid, String), PathBuf>>,
        /// Answers the next call, whatever it asks.
        failure: Mutex<Option<HlsError>>,
    }

    impl FakeHls {
        fn master(&self, media_file_id: Uuid, wanted: MasterRequest, content: &str) {
            self.masters.lock().unwrap().push((media_file_id, wanted, content.to_string()));
        }

        fn text(&self, kind: &'static str, media_file_id: Uuid, name: &str, content: &str) {
            self.texts.lock().unwrap().insert((kind, media_file_id, name.to_string()), content.to_string());
        }

        fn file(&self, kind: &'static str, media_file_id: Uuid, name: &str, path: &Path) {
            self.files.lock().unwrap().insert((kind, media_file_id, name.to_string()), path.to_path_buf());
        }

        fn failed(&self) -> Result<(), HlsError> {
            self.failure.lock().unwrap().take().map_or(Ok(()), Err)
        }

        fn text_of(&self, kind: &'static str, media_file_id: Uuid, name: &str) -> Result<String, HlsError> {
            self.failed()?;
            self.texts
                .lock()
                .unwrap()
                .get(&(kind, media_file_id, name.to_string()))
                .cloned()
                .ok_or_else(|| HlsError::NotFound(format!("nobody told of {kind} {name}")))
        }

        fn file_of(&self, kind: &'static str, media_file_id: Uuid, name: &str) -> Result<PathBuf, HlsError> {
            self.failed()?;
            self.files
                .lock()
                .unwrap()
                .get(&(kind, media_file_id, name.to_string()))
                .cloned()
                .ok_or_else(|| HlsError::NotFound(format!("nobody told of {kind} {name}")))
        }
    }

    #[async_trait]
    impl HlsEndpoints for FakeHls {
        async fn master_playlist(&self, media_file_id: Uuid, wanted: &MasterRequest) -> Result<String, HlsError> {
            self.failed()?;
            self.masters
                .lock()
                .unwrap()
                .iter()
                .find(|(id, request, _)| *id == media_file_id && request == wanted)
                .map(|(_, _, content)| content.clone())
                .ok_or_else(|| HlsError::NotFound(format!("nobody told of a master for {wanted:?}")))
        }

        async fn stream_playlist(&self, media_file_id: Uuid, stream_filename: &str) -> Result<String, HlsError> {
            self.text_of("playlist", media_file_id, stream_filename)
        }

        async fn video_segment(&self, media_file_id: Uuid, segment_filename: &str) -> Result<PathBuf, HlsError> {
            self.file_of("video", media_file_id, segment_filename)
        }

        async fn audio_segment(&self, media_file_id: Uuid, segment_filename: &str) -> Result<PathBuf, HlsError> {
            self.file_of("audio", media_file_id, segment_filename)
        }

        async fn fmp4_init(&self, media_file_id: Uuid) -> Result<PathBuf, HlsError> {
            self.file_of("init", media_file_id, "")
        }

        async fn fmp4_audio_init(&self, media_file_id: Uuid, stream_index: i32) -> Result<PathBuf, HlsError> {
            self.file_of("audio-init", media_file_id, &stream_index.to_string())
        }

        async fn subtitle_segment(&self, media_file_id: Uuid, segment_filename: &str) -> Result<String, HlsError> {
            self.text_of("vtt", media_file_id, segment_filename)
        }

        async fn srt_subtitle(&self, media_file_id: Uuid, filename: &str) -> Result<PathBuf, HlsError> {
            self.file_of("srt", media_file_id, filename)
        }

        async fn bitmap_subtitle_file(&self, media_file_id: Uuid, filename: &str) -> Result<PathBuf, HlsError> {
            self.file_of("bitmap", media_file_id, filename)
        }
    }

    struct Answer {
        status: StatusCode,
        headers: HeaderMap,
        body: Vec<u8>,
    }

    impl Answer {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers.get(name).map(|value| value.to_str().unwrap())
        }

        fn text(&self) -> String {
            String::from_utf8(self.body.clone()).unwrap()
        }

        fn detail(&self) -> String {
            let problem: serde_json::Value = serde_json::from_slice(&self.body).unwrap();
            assert_eq!(problem["status"], self.status.as_u16());
            assert_eq!(self.header("content-type"), Some("application/problem+json"));
            problem["detail"].as_str().unwrap().to_string()
        }
    }

    struct Fixture {
        hls: Arc<FakeHls>,
        temp_dir: TempDir,
        media_file_id: Uuid,
    }

    impl Fixture {
        fn new() -> Self {
            Self { hls: Arc::default(), temp_dir: TempDir::new().unwrap(), media_file_id: Uuid::new_v4() }
        }

        fn write(&self, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
            let path = self.temp_dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            path
        }

        async fn send(&self, method: Method, path_and_query: &str, range: Option<&str>) -> Answer {
            let mut request = Request::builder().method(method).uri(path_and_query);
            if let Some(range) = range {
                request = request.header(RANGE, range);
            }
            let response = router(self.hls.clone()).oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
            let (parts, body) = response.into_parts();
            Answer { status: parts.status, headers: parts.headers, body: to_bytes(body, usize::MAX).await.unwrap().to_vec() }
        }

        /// `GET /hls/<this media file>/<file and query>`.
        async fn get(&self, file_and_query: &str) -> Answer {
            self.send(Method::GET, &format!("/hls/{}/{file_and_query}", self.media_file_id), None).await
        }

        async fn get_range(&self, file: &str, range: &str) -> Answer {
            self.send(Method::GET, &format!("/hls/{}/{file}", self.media_file_id), Some(range)).await
        }

        /// The master playlist as it is sent when the service holds `content` for the usual
        /// request, asked for with `query`.
        async fn master(&self, content: &str, query: &str) -> Answer {
            self.hls.master(self.media_file_id, usual(), content);
            self.get(&format!("master.m3u8{query}")).await
        }
    }

    fn usual() -> MasterRequest {
        MasterRequest::new(true, true, SubtitleFormat::Webvtt)
    }

    // ========== the master playlist ==========

    #[tokio::test]
    async fn what_a_television_asks_for_reaches_the_service() {
        let fixture = Fixture::new();
        let track = Uuid::new_v4();
        let asked = MasterRequest {
            convert_audio: true,
            convert_to_ac3: true,
            fmp4_audio: true,
            full_hd: true,
            default_audio: Some(track),
            ..MasterRequest::new(true, false, SubtitleFormat::Srt)
        };
        fixture.hls.master(fixture.media_file_id, asked, "#EXTM3U\n");
        let file = fixture.write("file", "content");
        fixture.hls.file("audio-init", fixture.media_file_id, "3", &file);
        fixture.hls.file("audio", fixture.media_file_id, "seg_audio_3_fmp4_00001.m4s", &file);

        let master = fixture
            .get(&format!(
                "master.m3u8?direct=true&transcode=false&subtitleFormat=SRT&convertAudio=true&convertAudioTo=ac3\
                 &fmp4Audio=true&maxHeight=1080&defaultAudio={track}"
            ))
            .await;
        assert_eq!(master.status, StatusCode::OK);
        for name in ["seg_audio_3_fmp4_init.mp4", "seg_audio_3_fmp4_00001.m4s"] {
            assert_eq!(fixture.get(name).await.status, StatusCode::OK, "{name}");
        }
    }

    #[tokio::test]
    async fn get_master_playlist_returns_m3u8_content_type() {
        let answer = Fixture::new().master("#EXTM3U\nstream_video_copy.m3u8\n", "").await;

        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(answer.header("content-type"), Some("application/vnd.apple.mpegurl"));
        assert_eq!(answer.header("cache-control"), Some("public, max-age=7200"));
    }

    #[tokio::test]
    async fn get_master_playlist_without_token_returns_unchanged_content() {
        let content = "#EXTM3U\nstream_video_copy.m3u8\n";

        assert_eq!(Fixture::new().master(content, "").await.text(), content);
    }

    #[tokio::test]
    async fn get_master_playlist_with_blank_token_returns_unchanged_content() {
        let content = "#EXTM3U\nstream_video_copy.m3u8\n";

        assert_eq!(Fixture::new().master(content, "?token=%20%20%20").await.text(), content);
    }

    #[tokio::test]
    async fn get_master_playlist_with_token_appends_token_to_segment_lines() {
        let content = "#EXTM3U\nstream_video_copy.m3u8\nstream_video_720p.m3u8";

        let body = Fixture::new().master(content, "?token=abc123").await.text();

        assert!(body.contains("stream_video_copy.m3u8?token=abc123"));
        assert!(body.contains("stream_video_720p.m3u8?token=abc123"));
    }

    #[tokio::test]
    async fn get_master_playlist_with_token_appends_token_to_uri_attributes() {
        let content = "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio-copy\",URI=\"stream_audio_1_copy.m3u8\"";

        let body = Fixture::new().master(content, "?token=mytoken").await.text();

        assert!(body.contains("URI=\"stream_audio_1_copy.m3u8?token=mytoken\""));
    }

    #[tokio::test]
    async fn get_master_playlist_does_not_append_token_to_hash_lines() {
        let body = Fixture::new().master("#EXTM3U\n#EXT-X-VERSION:6", "?token=tok").await.text();

        assert!(body.contains("#EXTM3U"));
        assert!(!body.contains("#EXTM3U?token=tok"));
    }

    // ========== the playlist of a rendition ==========

    #[tokio::test]
    async fn get_stream_playlist_returns_m3u8_content_type() {
        let fixture = Fixture::new();
        fixture.hls.text("playlist", fixture.media_file_id, "stream_video_720p.m3u8", "#EXTM3U\nseg_video_720p_00000.ts\n");

        let answer = fixture.get("stream_video_720p.m3u8").await;

        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(answer.header("content-type"), Some("application/vnd.apple.mpegurl"));
        assert_eq!(answer.header("cache-control"), Some("public, max-age=7200"));
    }

    #[tokio::test]
    async fn get_stream_playlist_with_token_appends_to_segments() {
        let fixture = Fixture::new();
        let content = "#EXTM3U\nseg_video_720p_00000.ts\nseg_video_720p_00001.ts";
        fixture.hls.text("playlist", fixture.media_file_id, "stream_video_720p.m3u8", content);

        let body = fixture.get("stream_video_720p.m3u8?token=tok42").await.text();

        assert!(body.contains("seg_video_720p_00000.ts?token=tok42"));
        assert!(body.contains("seg_video_720p_00001.ts?token=tok42"));
    }

    // ========== segments ==========

    #[tokio::test]
    async fn get_ts_segment_video_returns_ts_content_type() {
        let fixture = Fixture::new();
        let segment = fixture.write("seg_video_720p_00000.ts", "fake-ts-data");
        fixture.hls.file("video", fixture.media_file_id, "seg_video_720p_00000.ts", &segment);

        let answer = fixture.get("seg_video_720p_00000.ts").await;

        assert_eq!(answer.header("content-type"), Some("video/MP2T"));
        assert_eq!(answer.header("content-length"), Some("12"));
        assert_eq!(answer.body.len() as u64, std::fs::metadata(&segment).unwrap().len());
    }

    #[tokio::test]
    async fn get_ts_segment_audio_delegates_to_audio_segment() {
        let fixture = Fixture::new();
        let name = "seg_audio_0.000000_60.000000_1_copy.ts";
        let segment = fixture.write(name, "fake-audio-data");
        fixture.hls.file("audio", fixture.media_file_id, name, &segment);

        let answer = fixture.get(name).await;

        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(answer.header("content-type"), Some("video/MP2T"));
    }

    // ========== subtitles ==========

    #[tokio::test]
    async fn get_vtt_segment_returns_vtt_content_type() {
        let fixture = Fixture::new();
        let filename = format!("seg_sub_{}_00000.vtt", Uuid::new_v4());
        let content = "WEBVTT\n\n00:00:01.480 --> 00:00:03.480\nHello\n";
        fixture.hls.text("vtt", fixture.media_file_id, &filename, content);

        let answer = fixture.get(&filename).await;

        assert_eq!(answer.header("content-type"), Some("text/vtt;charset=utf-8"));
        assert_eq!(answer.text(), content);
    }

    #[tokio::test]
    async fn get_srt_subtitle_returns_correct_content_type() {
        let fixture = Fixture::new();
        let filename = format!("sub_{}.srt", Uuid::new_v4());
        let srt = fixture.write(&filename, "1\n00:00:01,000 --> 00:00:03,000\nHello\n\n");
        fixture.hls.file("srt", fixture.media_file_id, &filename, &srt);

        let answer = fixture.get(&filename).await;

        assert_eq!(answer.header("content-type"), Some("application/x-subrip"));
        assert_eq!(answer.body.len() as u64, std::fs::metadata(&srt).unwrap().len());
    }

    #[tokio::test]
    async fn get_bitmap_subtitle_file_serves_index_as_json_and_sheets_as_png() {
        let fixture = Fixture::new();
        let stream = Uuid::new_v4();
        let (index, sheet) = (format!("bsub_{stream}.json"), format!("bsub_{stream}_00.png"));
        fixture.hls.file("bitmap", fixture.media_file_id, &index, &fixture.write(&index, "{}"));
        fixture.hls.file("bitmap", fixture.media_file_id, &sheet, &fixture.write(&sheet, [1u8, 2, 3]));

        assert_eq!(fixture.get(&index).await.header("content-type"), Some("application/json"));
        let png = fixture.get(&sheet).await;
        assert_eq!(png.header("content-type"), Some("image/png"));
        assert_eq!(png.body, [1, 2, 3]);
    }

    // ========== the token in a playlist ==========

    #[tokio::test]
    async fn append_token_to_uris_preserves_empty_lines() {
        let body = Fixture::new().master("#EXTM3U\n\nstream_video_copy.m3u8", "?token=tok").await.text();

        let lines: Vec<&str> = body.split('\n').collect();
        assert_eq!(lines[1], "");
    }

    #[tokio::test]
    async fn append_token_to_uris_handles_multiple_uri_attributes_in_one_line() {
        let content = "#EXT-X-SESSION-DATA:DATA-ID=\"test\",URI=\"test1.m3u8\"";

        let body = Fixture::new().master(content, "?token=tok").await.text();

        assert!(body.contains("URI=\"test1.m3u8?token=tok\""));
    }

    #[test]
    fn a_playlist_with_a_token_loses_its_last_line_break() {
        let with = |content: &str| append_token_to_uris(content.to_string(), Some("t"));

        assert_eq!(with("#EXTM3U\na.ts\n"), "#EXTM3U\na.ts?token=t");
        assert_eq!(with("#EXTM3U\n\na.ts\n\n\n"), "#EXTM3U\n\na.ts?token=t");
        assert_eq!(with(""), "");
        assert_eq!(with("\n\n"), "");
        assert_eq!(with("  \na.ts"), "  \na.ts?token=t");
        assert_eq!(
            with("#EXT-X-MEDIA:URI=\"a.m3u8\",NAME=\"x\",URI=\"b.m3u8\"\n#EXT-X-MAP:URI=\"\""),
            "#EXT-X-MEDIA:URI=\"a.m3u8?token=t\",NAME=\"x\",URI=\"b.m3u8?token=t\"\n#EXT-X-MAP:URI=\"\""
        );
        // A token is put in as it is, whatever is in it.
        assert_eq!(append_token_to_uris("#X:URI=\"a\"".to_string(), Some("$1\\")), "#X:URI=\"a?token=$1\\\"");
        assert_eq!(append_token_to_uris("a.ts\n".to_string(), None), "a.ts\n");
        assert_eq!(append_token_to_uris("a.ts\n".to_string(), Some("\u{2003}\t")), "a.ts\n");
        // A non-breaking space is not blank.
        assert_eq!(append_token_to_uris("a.ts".to_string(), Some("\u{a0}")), "a.ts?token=\u{a0}");
    }

    // ========== ranges ==========

    const SEGMENT_NAME: &str = "seg_video_copy_00000.ts";
    const SEGMENT_BODY: &str = "0123456789abcdef";

    fn with_segment() -> Fixture {
        let fixture = Fixture::new();
        let segment = fixture.write(SEGMENT_NAME, SEGMENT_BODY);
        fixture.hls.file("video", fixture.media_file_id, SEGMENT_NAME, &segment);
        fixture
    }

    #[tokio::test]
    async fn segment_response_advertises_range_support() {
        let answer = with_segment().get(SEGMENT_NAME).await;

        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(answer.header("accept-ranges"), Some("bytes"));
        assert_eq!(answer.header("content-length"), Some("16"));
        assert_eq!(answer.text(), SEGMENT_BODY);
    }

    #[tokio::test]
    async fn segment_serves_the_requested_range() {
        let answer = with_segment().get_range(SEGMENT_NAME, "bytes=6-").await;

        assert_eq!(answer.status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(answer.header("content-range"), Some("bytes 6-15/16"));
        assert_eq!(answer.text(), "6789abcdef");
    }

    #[tokio::test]
    async fn subtitle_response_advertises_range_support() {
        let fixture = Fixture::new();
        let srt = fixture.write("subs.srt", "1\n00:00:00,000 --> 00:00:01,000\nhoi\n");
        fixture.hls.file("srt", fixture.media_file_id, "subs.srt", &srt);

        let answer = fixture.get("subs.srt").await;

        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(answer.header("accept-ranges"), Some("bytes"));
    }

    #[tokio::test]
    async fn a_range_is_the_bytes_it_names() {
        let fixture = with_segment();
        for (range, content_range, body) in [
            ("bytes=0-3", "bytes 0-3/16", "0123"),
            ("bytes=4-4", "bytes 4-4/16", "4"),
            ("bytes=10-99", "bytes 10-15/16", "abcdef"),
            ("bytes=-4", "bytes 12-15/16", "cdef"),
            ("bytes=-99", "bytes 0-15/16", SEGMENT_BODY),
            ("bytes= 2-3 ,", "bytes 2-3/16", "23"),
        ] {
            let answer = fixture.get_range(SEGMENT_NAME, range).await;
            assert_eq!(answer.status, StatusCode::PARTIAL_CONTENT, "{range}");
            assert_eq!(answer.header("content-range"), Some(content_range), "{range}");
            assert_eq!(answer.header("content-length"), Some(body.len().to_string().as_str()), "{range}");
            assert_eq!(answer.header("accept-ranges"), Some("bytes"), "{range}");
            assert_eq!(answer.header("content-type"), Some("video/MP2T"), "{range}");
            assert_eq!(answer.text(), body, "{range}");
        }
    }

    #[tokio::test]
    async fn a_range_that_cannot_be_satisfied_is_answered_416_with_the_length() {
        let fixture = with_segment();
        for range in ["bytes=16-", "bytes=99-100", "bytes=5-2", "bytes=-0", "bytes=a-b", "items=0-3", "bytes=3", "bytes=0-9,5-15"] {
            let answer = fixture.get_range(SEGMENT_NAME, range).await;
            assert_eq!(answer.status, StatusCode::RANGE_NOT_SATISFIABLE, "{range}");
            assert_eq!(answer.header("content-range"), Some("bytes */16"), "{range}");
            assert_eq!(answer.header("accept-ranges"), Some("bytes"), "{range}");
            assert_eq!(answer.text(), SEGMENT_BODY, "{range}");
        }
    }

    #[tokio::test]
    async fn several_ranges_come_as_a_multipart_body() {
        let answer = with_segment().get_range(SEGMENT_NAME, "bytes=0-1, 10-12").await;

        assert_eq!(answer.status, StatusCode::PARTIAL_CONTENT);
        let content_type = answer.header("content-type").unwrap();
        let boundary = content_type.strip_prefix("multipart/byteranges; boundary=").unwrap();
        assert_eq!(
            answer.text(),
            format!(
                "\r\n--{boundary}\r\nContent-Type: video/mp2t\r\nContent-Range: bytes 0-1/16\r\n\r\n01\
                 \r\n--{boundary}\r\nContent-Type: video/mp2t\r\nContent-Range: bytes 10-12/16\r\n\r\nabc\
                 \r\n--{boundary}--"
            )
        );
        assert_eq!(answer.header("content-range"), None);
    }

    #[tokio::test]
    async fn a_head_request_gets_the_headers_without_the_body() {
        let fixture = with_segment();

        let answer = fixture.send(Method::HEAD, &format!("/hls/{}/{SEGMENT_NAME}", fixture.media_file_id), None).await;

        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(answer.header("accept-ranges"), Some("bytes"));
        assert_eq!(answer.header("content-length"), Some("16"));
        assert_eq!(answer.header("content-type"), Some("video/MP2T"));
        assert!(answer.body.is_empty());
        let post = fixture.send(Method::POST, &format!("/hls/{}/{SEGMENT_NAME}", fixture.media_file_id), None).await;
        assert_eq!(post.status, StatusCode::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn a_file_that_is_gone_is_not_available() {
        let fixture = with_segment();
        std::fs::remove_file(fixture.temp_dir.path().join(SEGMENT_NAME)).unwrap();

        let answer = fixture.get(SEGMENT_NAME).await;

        assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(answer.detail(), "Media not available, try again");
    }

    // ========== which endpoint a name reaches ==========

    #[test]
    fn a_file_name_says_what_is_asked_for() {
        assert_eq!(Target::of("master.m3u8"), Some(Target::Master));
        assert_eq!(Target::of("stream_video_720p.m3u8"), Some(Target::StreamPlaylist));
        assert_eq!(Target::of("xmaster.m3u8"), Some(Target::StreamPlaylist));
        assert_eq!(Target::of(".m3u8"), None);
        assert_eq!(Target::of("seg_video_fmp4_init.mp4"), Some(Target::Fmp4Init));
        assert_eq!(Target::of("seg_audio_12_fmp4_init.mp4"), Some(Target::Fmp4AudioInit("12")));
        assert_eq!(Target::of("seg_audio__fmp4_init.mp4"), None);
        assert_eq!(Target::of("seg_audio_x_fmp4_init.mp4"), None);
        assert_eq!(Target::of("other.mp4"), None);
        assert_eq!(Target::of("seg_video_fmp4_00001.m4s"), Some(Target::Fmp4Segment));
        assert_eq!(Target::of("seg_audio_3_fmp4_00001.m4s"), Some(Target::Fmp4Segment));
        assert_eq!(Target::of("seg_video_.m4s"), None);
        assert_eq!(Target::of("seg_sub_1.m4s"), None);
        assert_eq!(Target::of("seg_video_720p_00000.ts"), Some(Target::TsSegment));
        assert_eq!(Target::of("a.ts"), Some(Target::TsSegment));
        assert_eq!(Target::of(".ts"), None);
        assert_eq!(Target::of("a\n.ts"), None);
        assert_eq!(Target::of("seg_sub_x_00000.vtt"), Some(Target::VttSegment));
        assert_eq!(Target::of("sub_x.srt"), Some(Target::Srt));
        assert_eq!(Target::of("bsub_x.json"), Some(Target::BitmapSubtitle));
        assert_eq!(Target::of("bsub_x_00.png"), Some(Target::BitmapSubtitle));
        assert_eq!(Target::of("bsub_.png"), None);
        assert_eq!(Target::of("x.png"), None);
        assert_eq!(Target::of("a.TS"), None);
        assert_eq!(Target::of("segment"), None);
    }

    #[tokio::test]
    async fn a_name_no_endpoint_answers_to_is_not_found() {
        let fixture = Fixture::new();

        assert_eq!(fixture.get("cover.jpg").await.status, StatusCode::NOT_FOUND);
        assert_eq!(fixture.send(Method::GET, "/hls/not-an-id/cover.jpg", None).await.status, StatusCode::NOT_FOUND);
        assert_eq!(fixture.send(Method::GET, "/hls/master.m3u8", None).await.status, StatusCode::NOT_FOUND);
        let deeper = format!("/hls/{}/a/master.m3u8", fixture.media_file_id);
        assert_eq!(fixture.send(Method::GET, &deeper, None).await.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_name_that_could_leave_the_directory_is_refused() {
        let fixture = Fixture::new();
        for name in ["a%20b.ts", "a..b.m3u8", "a%2Fb.srt", "seg_video_%C3%A9.m4s", "bsub_a+b.png", "a%24.vtt"] {
            let answer = fixture.get(name).await;
            assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{name}");
            assert!(answer.detail().starts_with("Invalid filename: "), "{name}");
        }
        assert_eq!(fixture.get("a..b.m3u8").await.detail(), "Invalid filename: a..b.m3u8");
    }

    #[tokio::test]
    async fn a_parameter_that_cannot_be_read_is_a_bad_request() {
        let fixture = Fixture::new();
        fixture.hls.master(fixture.media_file_id, usual(), "#EXTM3U\n");
        for (query, detail) in [
            ("direct=maybe", "Invalid boolean value 'maybe'"),
            ("fmp4=2", "Invalid boolean value '2'"),
            ("subtitleFormat=webvtt", "No enum constant app.ister.core.enums.SubtitleFormat.webvtt"),
            ("maxHeight=tall", "For input string: \"tall\""),
            ("maxHeight=99999999999", "For input string: \"99999999999\""),
            ("defaultAudio=nothing", "Invalid UUID string: nothing"),
            ("burnSubtitle=1-2-3-4-x", "Invalid UUID string: 1-2-3-4-x"),
        ] {
            let answer = fixture.get(&format!("master.m3u8?{query}")).await;
            assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{query}");
            assert_eq!(answer.detail(), detail, "{query}");
        }
        let answer = fixture.send(Method::GET, "/hls/not-an-id/master.m3u8", None).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST);
        assert_eq!(answer.detail(), "Invalid UUID string: not-an-id");
        let index = fixture.get("seg_audio_99999999999_fmp4_init.mp4").await;
        assert_eq!(index.status, StatusCode::BAD_REQUEST);
        assert_eq!(index.detail(), "For input string: \"99999999999\"");
    }

    #[tokio::test]
    async fn parameters_are_read_leniently() {
        let fixture = Fixture::new();
        fixture.hls.master(fixture.media_file_id, usual(), "#EXTM3U\n");
        // Empty values mean the default; flags have more than one spelling.
        for query in [
            "direct=&transcode=%20&subtitleFormat=&maxHeight=&defaultAudio=&burnSubtitle=%20",
            "direct=YES&transcode=on&copyAudio=0&convertAudio=Off&fmp4=no&fmp4Audio=FALSE&direct=false",
            "maxHeight=720&convertAudioTo=aac&subtitleFormat=%20WEBVTT%20&unknown=1",
            "maxHeight=0x2D0",
        ] {
            assert_eq!(fixture.get(&format!("master.m3u8?{query}")).await.status, StatusCode::OK, "{query}");
        }
        let track = Uuid::from_u64_pair(0x0000_0001_0002_0003, 0x0004_0000_0000_0005);
        let with_track = MasterRequest { default_audio: Some(track), full_hd: true, ..usual() };
        fixture.hls.master(fixture.media_file_id, with_track, "#EXTM3U\n");
        assert_eq!(fixture.get("master.m3u8?defaultAudio=1-2-3-4-5&maxHeight=0x438").await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_failure_of_the_service_is_told_with_its_status() {
        let fixture = Fixture::new();
        for (failed, status, detail) in [
            (HlsError::NotFound("No media file x".into()), StatusCode::NOT_FOUND, "Not found"),
            (HlsError::SegmentUnavailable("past the end".into()), StatusCode::NOT_FOUND, "Segment not available"),
            (HlsError::BadRequest("Unknown stream filename: x".into()), StatusCode::BAD_REQUEST, "Unknown stream filename: x"),
            (HlsError::BurnInUnavailable("no libass".into()), StatusCode::CONFLICT, "no libass"),
            (HlsError::Unavailable("timed out".into()), StatusCode::SERVICE_UNAVAILABLE, "Media not available, try again"),
            (HlsError::Internal("password=hunter2".into()), StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR"),
        ] {
            *fixture.hls.failure.lock().unwrap() = Some(failed);
            let answer = fixture.get("seg_video_720p_00000.ts").await;
            assert_eq!(answer.status, status);
            assert_eq!(answer.detail(), detail);
        }
    }
}
