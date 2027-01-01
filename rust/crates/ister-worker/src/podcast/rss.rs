//! Fetches and parses podcast RSS feeds (RSS 2.0 + the iTunes namespace).
//!
//! Feeds are untrusted input: no DTDs or entities, a cap on the number of items, and tolerant
//! date and duration parsing, because real-world feeds are messy. A conditional GET
//! (ETag/Last-Modified) makes an unchanged feed cost nothing.

use std::borrow::Cow;
use std::collections::HashSet;
use std::time::Duration;

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use reqwest::header::{ETAG, HeaderMap, HeaderName, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED};
use roxmltree::{Document, Node};

use crate::http;

const NS_ITUNES: &str = "http://www.itunes.com/dtds/podcast-1.0.dtd";
/// Cap on parsed items per refresh; some feeds carry their entire multi-year archive.
pub const MAX_ITEMS: usize = 500;
/// What the metadata rows of a podcast name as their origin, followed by the feed URL.
pub const FEED_URI_PREFIX: &str = "feed://";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// The answer to a conditional GET.
#[derive(Debug, Clone, PartialEq)]
pub enum Fetched {
    /// The feed is what it was at the ETag / Last-Modified that were sent along.
    NotModified,
    Feed(Feed),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Feed {
    /// The validators of this answer, for the next conditional GET.
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub channel: Channel,
    /// The playable items, in the order of the feed.
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Channel {
    pub title: Option<String>,
    pub description: Option<String>,
    pub language: Option<String>,
    pub author: Option<String>,
    pub image_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The feed's own identity of the episode; the enclosure URL for a feed that gives none.
    pub guid: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub published_at: Option<DateTime<Utc>>,
    pub enclosure_url: String,
    /// Empty when the enclosure names no type.
    pub enclosure_type: String,
    pub duration_in_milliseconds: i64,
    pub episode_number: Option<i32>,
    pub season_number: Option<i32>,
    pub image_url: Option<String>,
}

impl Item {
    /// The day the episode came out, in UTC.
    pub fn released(&self) -> Option<NaiveDate> {
        self.published_at.map(|at| at.date_naive())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FeedError {
    #[error("{0}")]
    Xml(#[from] roxmltree::Error),
    #[error("feed has no <channel>")]
    NoChannel,
    #[error("feed is not readable as {0}")]
    Encoding(String),
}

#[derive(Debug, Clone)]
pub struct RssFeedParser {
    client: reqwest::Client,
}

impl Default for RssFeedParser {
    fn default() -> Self {
        Self::new()
    }
}

impl RssFeedParser {
    pub fn new() -> Self {
        Self { client: http::client(CONNECT_TIMEOUT, REQUEST_TIMEOUT, None) }
    }

    /// Fetches a feed, conditionally when the validators of the previous answer are given.
    /// `None` when the feed could not be fetched or read: the caller leaves the podcast as it
    /// is, so the next sweep tries again.
    pub async fn fetch(&self, feed_url: &str, etag: Option<&str>, last_modified: Option<&str>) -> Option<Fetched> {
        let mut request = self.client.get(feed_url);
        if let Some(etag) = etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        if let Some(last_modified) = last_modified {
            request = request.header(IF_MODIFIED_SINCE, last_modified);
        }
        let answer = async {
            let response = request.send().await?;
            if response.status().as_u16() == 304 {
                return Ok(None);
            }
            let response = response.error_for_status()?;
            let headers = response.headers().clone();
            Ok::<_, reqwest::Error>(Some((headers, response.bytes().await?)))
        }
        .await;
        let (headers, body) = match answer {
            Ok(None) => return Some(Fetched::NotModified),
            Ok(Some(answer)) => answer,
            Err(error) => {
                tracing::warn!("Could not fetch feed {feed_url}: {error}");
                return None;
            }
        };
        if body.is_empty() {
            return None;
        }
        match parse(&body) {
            Ok(feed) => Some(Fetched::Feed(Feed {
                etag: header(&headers, ETAG),
                last_modified: header(&headers, LAST_MODIFIED),
                ..feed
            })),
            Err(error) => {
                tracing::warn!("Could not parse feed {feed_url}: {error}");
                None
            }
        }
    }
}

/// A header value exactly as it has to be sent back, also when it is not ASCII.
fn header(headers: &HeaderMap, name: HeaderName) -> Option<String> {
    headers.get(name).map(|value| value.as_bytes().iter().map(|byte| *byte as char).collect())
}

/// Reads a feed document. The validators of the result are empty: they belong to an answer.
pub fn parse(xml: &[u8]) -> Result<Feed, FeedError> {
    let text = decode(xml)?;
    // A document type declaration is refused: it is how a feed would define entities.
    let document = Document::parse(&text)?;
    let channel_element = first_element(document.root_element(), "channel").ok_or(FeedError::NoChannel)?;
    let channel = Channel {
        title: direct_child_text(channel_element, "title"),
        description: direct_child_text(channel_element, "description").or_else(|| itunes_text(channel_element, "summary")),
        language: direct_child_text(channel_element, "language"),
        author: itunes_text(channel_element, "author").or_else(|| direct_child_text(channel_element, "author")),
        image_url: channel_image_url(channel_element),
    };

    let mut items = Vec::new();
    let mut item_count = 0usize;
    // Every <item> below the channel, however deep, in document order.
    for item in channel_element.descendants().filter(|node| *node != channel_element && is_unprefixed(*node, "item")) {
        item_count += 1;
        if items.len() >= MAX_ITEMS {
            continue;
        }
        let Some(enclosure) = first_element(item, "enclosure") else {
            continue;
        };
        let enclosure_url = enclosure.attribute("url").unwrap_or_default();
        if is_blank(enclosure_url) {
            continue; // not a playable episode (e.g. a news item)
        }
        items.push(Item {
            guid: direct_child_text(item, "guid").unwrap_or_else(|| enclosure_url.to_string()),
            title: direct_child_text(item, "title"),
            description: direct_child_text(item, "description").or_else(|| itunes_text(item, "summary")),
            published_at: parse_pub_date(direct_child_text(item, "pubDate").as_deref()),
            enclosure_url: enclosure_url.to_string(),
            enclosure_type: enclosure.attribute("type").unwrap_or_default().to_string(),
            duration_in_milliseconds: parse_itunes_duration(itunes_text(item, "duration").as_deref()),
            episode_number: parse_integer(itunes_text(item, "episode").as_deref()),
            season_number: parse_integer(itunes_text(item, "season").as_deref()),
            image_url: itunes_image_href(item),
        });
    }
    if item_count > MAX_ITEMS {
        tracing::info!("Feed has {item_count} items; only the newest {MAX_ITEMS} are processed");
    }
    Ok(Feed { etag: None, last_modified: None, channel, items })
}

/// itunes:image has an href attribute; plain `<image><url>` is the RSS 2.0 fallback.
fn channel_image_url(channel: Node) -> Option<String> {
    itunes_image_href(channel).or_else(|| first_element(channel, "image").and_then(|image| direct_child_text(image, "url")))
}

fn itunes_image_href(parent: Node) -> Option<String> {
    let image = parent.children().find(|node| is_itunes(*node, "image"))?;
    image.attribute("href").filter(|href| !is_blank(href)).map(str::to_string)
}

/// Text of a direct child element without a namespace, so channel fields don't match item
/// fields. Only the first such child counts, also when it is empty.
fn direct_child_text(parent: Node, local_name: &str) -> Option<String> {
    let element = parent
        .children()
        .find(|node| node.is_element() && node.tag_name().name() == local_name && node.tag_name().namespace().is_none())?;
    text_content(element)
}

fn itunes_text(parent: Node, local_name: &str) -> Option<String> {
    text_content(parent.children().find(|node| is_itunes(*node, local_name))?)
}

fn is_itunes(node: Node, local_name: &str) -> bool {
    node.is_element() && node.tag_name().name() == local_name && node.tag_name().namespace() == Some(NS_ITUNES)
}

/// The first child element with this local name, whatever its namespace.
fn first_element<'a, 'input>(parent: Node<'a, 'input>, local_name: &str) -> Option<Node<'a, 'input>> {
    parent.children().find(|node| node.is_element() && node.tag_name().name() == local_name)
}

/// Whether an element is written as exactly `<name`, without a prefix. A default namespace
/// does not matter here, a prefix does.
fn is_unprefixed(node: Node, name: &str) -> bool {
    if !node.is_element() || node.tag_name().name() != name {
        return false;
    }
    let source = &node.document().input_text()[node.range()];
    source
        .strip_prefix('<')
        .and_then(|tag| tag.strip_prefix(name))
        .is_some_and(|rest| rest.starts_with(|c: char| c == '>' || c == '/' || c.is_ascii_whitespace()))
}

/// All text below an element, stripped; `None` when nothing but whitespace is left.
fn text_content(element: Node) -> Option<String> {
    let text: String = element.descendants().filter(Node::is_text).filter_map(|node| node.text()).collect();
    let stripped = strip(&text);
    (!stripped.is_empty()).then(|| stripped.to_string())
}

/// The document as text. XML says how it is encoded in its first bytes; UTF-8 unless it says
/// otherwise.
fn decode(xml: &[u8]) -> Result<Cow<'_, str>, FeedError> {
    let utf8 = |bytes| std::str::from_utf8(bytes).map(Cow::Borrowed).map_err(|_| FeedError::Encoding("UTF-8".into()));
    if let Some(rest) = xml.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return utf8(rest);
    }
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes.chunks_exact(2).map(|pair| unit([pair[0], pair[1]])).collect();
        String::from_utf16(&units).map(Cow::Owned).map_err(|_| FeedError::Encoding("UTF-16".into()))
    };
    if let Some(rest) = xml.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, u16::from_be_bytes);
    }
    if let Some(rest) = xml.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, u16::from_le_bytes);
    }
    match declared_encoding(xml).as_deref() {
        None | Some("utf-8" | "utf8") => utf8(xml),
        Some("us-ascii" | "ascii") if xml.is_ascii() => utf8(xml),
        Some("iso-8859-1" | "iso8859-1" | "latin1" | "iso_8859-1") => Ok(Cow::Owned(xml.iter().map(|byte| *byte as char).collect())),
        Some("windows-1252" | "cp1252") => Ok(Cow::Owned(xml.iter().map(|byte| windows_1252(*byte)).collect())),
        Some(other) => Err(FeedError::Encoding(other.to_string())),
    }
}

/// The `encoding` of the XML declaration, lowercased.
fn declared_encoding(xml: &[u8]) -> Option<String> {
    let head = xml.strip_prefix(b"<?xml")?;
    let end = head.iter().position(|byte| *byte == b'>')?;
    let declaration = std::str::from_utf8(&head[..end]).ok()?;
    let value = declaration[declaration.find("encoding")? + "encoding".len()..].trim_start().strip_prefix('=')?.trim_start();
    let quote = value.chars().next().filter(|quote| matches!(quote, '"' | '\''))?;
    let value = &value[1..];
    Some(value[..value.find(quote)?].to_ascii_lowercase())
}

fn windows_1252(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}', '\u{90}', '‘', '’',
        '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž', 'Ÿ',
    ];
    match byte {
        0x80..=0x9F => HIGH[usize::from(byte - 0x80)],
        byte => byte as char,
    }
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
const WEEKDAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/// RFC 1123 pubDates, with ISO 8601 instants (some feeds emit those) as a second chance.
/// `None` for anything else: an episode without a date is better than no episode.
pub fn parse_pub_date(value: Option<&str>) -> Option<DateTime<Utc>> {
    let value = strip(value?);
    if value.is_empty() {
        return None;
    }
    parse_rfc_1123(value).or_else(|| parse_iso_instant(value))
}

/// `[Fri, ]10 Jul 2026 06:00[:00] GMT|+0200`. Names in any case, numbers with or without
/// leading zeros; a weekday that is not the date's makes the whole date untrustworthy.
fn parse_rfc_1123(value: &str) -> Option<DateTime<Utc>> {
    let mut cursor = Cursor { rest: value };
    let weekday = cursor.clone().weekday_and_comma().map(|(weekday, after)| {
        cursor = after;
        weekday
    });
    let day = cursor.number()?;
    cursor.literal(" ")?;
    let month = cursor.name(&MONTHS)? + 1;
    cursor.literal(" ")?;
    let year = cursor.number()?;
    cursor.literal(" ")?;
    let hour = cursor.number()?;
    cursor.literal(":")?;
    let minute = cursor.number()?;
    let mut second = 0;
    let mut with_seconds = cursor.clone();
    if let Some(parsed) = with_seconds.literal(":").and_then(|()| with_seconds.number()) {
        second = parsed;
        cursor = with_seconds;
    }
    cursor.literal(" ")?;
    let offset_seconds = parse_offset(cursor.rest)?;

    if !(1..=31).contains(&day) {
        return None;
    }
    let year = i32::try_from(year).ok()?;
    // A day past the end of a month is that month's last day.
    let last_day = NaiveDate::from_ymd_opt(year, month, 1)?.checked_add_months(chrono::Months::new(1))?.pred_opt()?.day();
    let date = NaiveDate::from_ymd_opt(year, month, day.min(last_day))?;
    if weekday.is_some_and(|weekday| weekday != date.weekday().num_days_from_monday()) {
        return None;
    }
    let local = date.and_hms_opt(hour, minute, second)?;
    Some(local.checked_sub_signed(chrono::Duration::seconds(offset_seconds))?.and_utc())
}

/// `GMT`, or a sign with `HH`, `HHMM` or `HHMMSS`, up to eighteen hours either way.
fn parse_offset(value: &str) -> Option<i64> {
    if value.eq_ignore_ascii_case("gmt") {
        return Some(0);
    }
    let sign = match value.chars().next()? {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let digits = &value[1..];
    if !matches!(digits.len(), 2 | 4 | 6) || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let part = |index: usize| digits.get(index * 2..index * 2 + 2).map_or(Some(0), |part| part.parse::<i64>().ok());
    let (hours, minutes, seconds) = (part(0)?, part(1)?, part(2)?);
    let total = hours * 3600 + minutes * 60 + seconds;
    (hours <= 23 && minutes <= 59 && seconds <= 59 && total <= 18 * 3600).then_some(sign * total)
}

/// `2026-07-10T06:00:00Z`, with a fraction and with an offset as well.
fn parse_iso_instant(value: &str) -> Option<DateTime<Utc>> {
    // The date and the time are joined by a T, nothing else.
    if !matches!(value.as_bytes().get(10), Some(b'T' | b't')) {
        return None;
    }
    DateTime::parse_from_rfc3339(value).ok().map(|instant| instant.with_timezone(&Utc))
}

#[derive(Clone)]
struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn literal(&mut self, literal: &str) -> Option<()> {
        self.rest = self.rest.strip_prefix(literal)?;
        Some(())
    }

    /// One to nine digits, as many as there are.
    fn number(&mut self) -> Option<u32> {
        let length = self.rest.bytes().take(9).take_while(u8::is_ascii_digit).count();
        let (digits, rest) = self.rest.split_at(length);
        let number = digits.parse().ok()?;
        self.rest = rest;
        Some(number)
    }

    /// A three-letter name in any case; its place in `names`.
    fn name(&mut self, names: &[&str]) -> Option<u32> {
        let candidate = self.rest.get(..3)?;
        let index = names.iter().position(|name| name.eq_ignore_ascii_case(candidate))?;
        self.rest = &self.rest[3..];
        u32::try_from(index).ok()
    }

    fn weekday_and_comma(mut self) -> Option<(u32, Cursor<'a>)> {
        let weekday = self.name(&WEEKDAYS)?;
        self.literal(", ")?;
        Some((weekday, self))
    }
}

/// itunes:duration: "HH:MM:SS", "MM:SS" or plain seconds, in milliseconds. Zero for anything
/// unreadable: the real duration comes from the audio file once it is downloaded.
pub fn parse_itunes_duration(value: Option<&str>) -> i64 {
    let Some(value) = value.map(strip).filter(|value| !value.is_empty()) else {
        return 0;
    };
    let mut parts: Vec<&str> = value.split(':').collect();
    while parts.last().is_some_and(|part| part.is_empty()) {
        parts.pop();
    }
    let mut seconds: i64 = 0;
    for part in parts {
        let Some(number) = parse_decimal(part) else {
            return 0;
        };
        // A fraction of a second is cut off; nonsense as large as it likes must not panic.
        seconds = seconds.wrapping_mul(60).wrapping_add(number as i64);
    }
    seconds.wrapping_mul(1000)
}

/// A decimal number as feeds write it: digits with an optional fraction and exponent, spaces
/// around it tolerated. Stricter than the standard library's parser, which also reads `inf`
/// and `nan` in any spelling.
fn parse_decimal(part: &str) -> Option<f64> {
    let part = part.trim_matches(|c: char| c <= ' ');
    let unsigned = part.strip_prefix(['+', '-']).unwrap_or(part);
    let sign = if part.starts_with('-') { -1.0 } else { 1.0 };
    match unsigned {
        "NaN" => return Some(f64::NAN),
        "Infinity" => return Some(sign * f64::INFINITY),
        _ => {}
    }
    let unsigned = unsigned.strip_suffix(['f', 'F', 'd', 'D']).unwrap_or(unsigned);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (unsigned, None),
    };
    let all_digits = |digits: &str| digits.bytes().all(|byte| byte.is_ascii_digit());
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if !all_digits(whole) || !all_digits(fraction) || (whole.is_empty() && fraction.is_empty()) {
        return None;
    }
    if let Some(exponent) = exponent {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        if exponent.is_empty() || !all_digits(exponent) {
            return None;
        }
    }
    unsigned.parse::<f64>().ok().map(|number| sign * number)
}

fn parse_integer(value: Option<&str>) -> Option<i32> {
    strip(value?).parse().ok()
}

/// The three-letter code of a feed's `<language>` (`nld` for `nl` and `nl-NL`), as the
/// `language` columns hold it; `None` for no language and for one that does not exist.
pub fn iso3_language(language_tag: Option<&str>) -> Option<String> {
    let tag = strip(language_tag?);
    crate::language::iso3(tag)
}

/// What the metadata rows of a podcast and its episodes name as their origin.
pub fn feed_source_uri(feed_url: &str) -> String {
    format!("{FEED_URI_PREFIX}{feed_url}")
}

/// The items of a feed that are not episodes yet: those whose guid is not among the known
/// ones, each guid once (a feed that repeats one gets the first item with it).
pub fn new_items<'a>(items: &'a [Item], known_guids: &HashSet<String>) -> Vec<&'a Item> {
    let mut seen: HashSet<&str> = HashSet::new();
    items.iter().filter(|item| !known_guids.contains(&item.guid) && seen.insert(&item.guid)).collect()
}

/// Whether a podcast is due for a refresh: never refreshed, or longer ago than the minimum
/// interval. The cron may fire more often than a feed should be fetched.
pub fn refresh_due(last_refreshed_at: Option<DateTime<Utc>>, now: DateTime<Utc>, min_interval: Duration) -> bool {
    let Some(last_refreshed_at) = last_refreshed_at else {
        return true;
    };
    match chrono::Duration::from_std(min_interval).ok().and_then(|interval| now.checked_sub_signed(interval)) {
        Some(threshold) => last_refreshed_at < threshold,
        None => false,
    }
}

fn is_blank(value: &str) -> bool {
    strip(value).is_empty()
}

/// Trims what counts as whitespace in a feed. A non-breaking space is not part of it: a title
/// that is only that stays what it is.
fn strip(value: &str) -> &str {
    value.trim_matches(|c: char| {
        matches!(c, '\u{1C}'..='\u{1F}')
            || (c.is_whitespace() && !matches!(c, '\u{85}' | '\u{A0}' | '\u{2007}' | '\u{202F}'))
    })
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    const FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd">
  <channel>
    <title>Test Cast</title>
    <description>A show about testing.</description>
    <language>nl</language>
    <itunes:author>Ister FM</itunes:author>
    <itunes:image href="https://example.org/cover.jpg"/>
    <item>
      <title>Episode two</title>
      <guid>guid-2</guid>
      <description>Second.</description>
      <pubDate>Fri, 10 Jul 2026 06:00:00 GMT</pubDate>
      <enclosure url="https://cdn.example.org/2.mp3" type="audio/mpeg" length="123"/>
      <itunes:duration>1:02:03</itunes:duration>
      <itunes:episode>2</itunes:episode>
      <itunes:season>1</itunes:season>
    </item>
    <item>
      <title>Episode one — no guid</title>
      <pubDate>Wed, 01 Jul 2026 06:00:00 GMT</pubDate>
      <enclosure url="https://cdn.example.org/1.mp3" type="audio/mpeg" length="123"/>
      <itunes:duration>1800</itunes:duration>
    </item>
    <item>
      <title>Not an episode (no enclosure)</title>
      <guid>guid-news</guid>
    </item>
  </channel>
</rss>
"#;

    fn instant(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    fn feed_of(fetched: Option<Fetched>) -> Feed {
        match fetched {
            Some(Fetched::Feed(feed)) => feed,
            other => panic!("expected a feed, got {other:?}"),
        }
    }

    async fn serving(answer: ResponseTemplate) -> (MockServer, String) {
        let server = MockServer::start().await;
        Mock::given(method("GET")).and(path("/feed.xml")).respond_with(answer).mount(&server).await;
        let url = format!("{}/feed.xml", server.uri());
        (server, url)
    }

    fn rss(body: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_raw(body.as_bytes().to_vec(), "application/rss+xml")
    }

    #[test]
    fn parses_channel_and_items() {
        let feed = parse(FEED.as_bytes()).unwrap();

        assert_eq!(feed.channel.title.as_deref(), Some("Test Cast"));
        assert_eq!(feed.channel.description.as_deref(), Some("A show about testing."));
        assert_eq!(feed.channel.language.as_deref(), Some("nl"));
        assert_eq!(feed.channel.author.as_deref(), Some("Ister FM"));
        assert_eq!(feed.channel.image_url.as_deref(), Some("https://example.org/cover.jpg"));

        assert_eq!(feed.items.len(), 2, "the item without an enclosure is skipped");
        let episode_two = &feed.items[0];
        assert_eq!(episode_two.guid, "guid-2");
        assert_eq!(episode_two.title.as_deref(), Some("Episode two"));
        assert_eq!(episode_two.enclosure_url, "https://cdn.example.org/2.mp3");
        assert_eq!(episode_two.enclosure_type, "audio/mpeg");
        assert_eq!(episode_two.published_at, Some(instant("2026-07-10T06:00:00Z")));
        assert_eq!(episode_two.duration_in_milliseconds, (3600 + 2 * 60 + 3) * 1000);
        assert_eq!(episode_two.episode_number, Some(2));
        assert_eq!(episode_two.season_number, Some(1));
    }

    #[test]
    fn guid_falls_back_to_enclosure_url() {
        let feed = parse(FEED.as_bytes()).unwrap();
        assert_eq!(feed.items[1].guid, "https://cdn.example.org/1.mp3");
        assert_eq!(feed.items[1].duration_in_milliseconds, 1800 * 1000);
        assert_eq!(feed.items[1].episode_number, None);
    }

    #[tokio::test]
    async fn fetch_returns_parsed_feed_with_caching_headers() {
        let (server, url) = serving(
            rss(FEED).insert_header("ETag", "\"v1\"").insert_header("Last-Modified", "Fri, 10 Jul 2026 06:00:00 GMT"),
        )
        .await;

        let feed = feed_of(RssFeedParser::new().fetch(&url, None, None).await);

        assert_eq!(feed.etag.as_deref(), Some("\"v1\""));
        assert_eq!(feed.last_modified.as_deref(), Some("Fri, 10 Jul 2026 06:00:00 GMT"));
        assert_eq!(feed.items.len(), 2);
        let request = &server.received_requests().await.unwrap()[0];
        assert_eq!(request.headers.get("User-Agent").unwrap(), http::USER_AGENT);
        assert!(request.headers.get("If-None-Match").is_none());
        assert!(request.headers.get("If-Modified-Since").is_none());
    }

    #[tokio::test]
    async fn conditional_get_returns_not_modified() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/feed.xml"))
            .and(header("If-None-Match", "\"v1\""))
            .respond_with(ResponseTemplate::new(304))
            .mount(&server)
            .await;
        let url = format!("{}/feed.xml", server.uri());

        let fetched = RssFeedParser::new().fetch(&url, Some("\"v1\""), None).await;

        assert_eq!(fetched, Some(Fetched::NotModified));
        assert!(server.received_requests().await.unwrap()[0].headers.get("If-Modified-Since").is_none());
    }

    #[tokio::test]
    async fn the_conditional_get_carries_both_validators() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/feed.xml"))
            .and(header("If-None-Match", "\"v1\""))
            .respond_with(rss(FEED).insert_header("ETag", "\"v2\""))
            .mount(&server)
            .await;
        let url = format!("{}/feed.xml", server.uri());

        let feed = feed_of(RssFeedParser::new().fetch(&url, Some("\"v1\""), Some("Fri, 10 Jul 2026 06:00:00 GMT")).await);

        assert_eq!(feed.etag.as_deref(), Some("\"v2\""));
        assert_eq!(feed.last_modified, None);
        let request = &server.received_requests().await.unwrap()[0];
        assert_eq!(request.headers.get("If-Modified-Since").unwrap(), "Fri, 10 Jul 2026 06:00:00 GMT");
    }

    #[tokio::test]
    async fn broken_xml_returns_empty() {
        let (_server, url) = serving(rss("<rss><channel>")).await;
        assert_eq!(RssFeedParser::new().fetch(&url, None, None).await, None);
    }

    #[tokio::test]
    async fn doctype_is_rejected() {
        let evil = "<?xml version=\"1.0\"?><!DOCTYPE rss [<!ENTITY x SYSTEM \"file:///etc/passwd\">]><rss><channel><title>&x;</title></channel></rss>";
        let (_server, url) = serving(rss(evil)).await;

        assert_eq!(RssFeedParser::new().fetch(&url, None, None).await, None);
        assert!(matches!(parse(evil.as_bytes()), Err(FeedError::Xml(_))));
        let harmless = "<?xml version=\"1.0\"?><!DOCTYPE rss><rss><channel><title>x</title></channel></rss>";
        assert!(matches!(parse(harmless.as_bytes()), Err(FeedError::Xml(_))), "any document type declaration is refused");
    }

    #[tokio::test]
    async fn an_error_an_empty_answer_and_a_silent_host_return_empty() {
        let (_gone, gone) = serving(ResponseTemplate::new(404)).await;
        assert_eq!(RssFeedParser::new().fetch(&gone, None, None).await, None);
        let (_busy, busy) = serving(ResponseTemplate::new(503)).await;
        assert_eq!(RssFeedParser::new().fetch(&busy, None, None).await, None);
        let (_empty, empty) = serving(ResponseTemplate::new(200)).await;
        assert_eq!(RssFeedParser::new().fetch(&empty, None, None).await, None);
        let (_no_channel, no_channel) = serving(rss("<rss/>")).await;
        assert_eq!(RssFeedParser::new().fetch(&no_channel, None, None).await, None);
        assert_eq!(RssFeedParser::new().fetch("http://127.0.0.1:1/feed.xml", None, None).await, None);
    }

    #[tokio::test]
    async fn a_moved_feed_is_followed() {
        let server = MockServer::start().await;
        Mock::given(path("/old.xml"))
            .respond_with(ResponseTemplate::new(301).insert_header("Location", "/feed.xml"))
            .mount(&server)
            .await;
        Mock::given(path("/feed.xml")).respond_with(rss(FEED)).mount(&server).await;

        let feed = feed_of(RssFeedParser::new().fetch(&format!("{}/old.xml", server.uri()), None, None).await);

        assert_eq!(feed.channel.title.as_deref(), Some("Test Cast"));
    }

    #[test]
    fn parses_date_and_duration_edge_cases() {
        assert_eq!(parse_pub_date(Some("not a date")), None);
        assert_eq!(parse_pub_date(Some("2026-07-10T06:00:00Z")), Some(instant("2026-07-10T06:00:00Z")));
        assert_eq!(parse_itunes_duration(Some("abc")), 0);
        assert_eq!(parse_itunes_duration(Some("1:30")), 90_000);
        assert_eq!(parse_itunes_duration(None), 0);
    }

    #[test]
    fn reads_the_dates_feeds_really_write() {
        let expected = Some(instant("2026-07-10T06:00:00Z"));
        assert_eq!(parse_pub_date(Some("  Fri, 10 Jul 2026 06:00:00 GMT\n")), expected);
        assert_eq!(parse_pub_date(Some("Fri, 10 Jul 2026 08:00:00 +0200")), expected);
        assert_eq!(parse_pub_date(Some("Thu, 09 Jul 2026 23:00:00 -0700")), expected);
        assert_eq!(parse_pub_date(Some("10 Jul 2026 06:00 GMT")), expected, "no weekday, no seconds");
        assert_eq!(parse_pub_date(Some("fri, 10 JUL 2026 6:00:00 gmt")), expected, "any case, no leading zero");
        assert_eq!(parse_pub_date(Some("Fri, 10 Jul 2026 08:00:00 +02")), expected);
        assert_eq!(parse_pub_date(Some("Wed, 1 Jul 2026 06:00:00 GMT")), Some(instant("2026-07-01T06:00:00Z")));
        assert_eq!(parse_pub_date(Some("31 Apr 2026 06:00:00 GMT")), Some(instant("2026-04-30T06:00:00Z")));
        assert_eq!(parse_pub_date(Some("2026-07-10T08:00:00.250+02:00")), Some(instant("2026-07-10T06:00:00.250Z")));
        assert_eq!(
            parse_pub_date(Some("10 Jul 26 06:00:00 GMT")),
            Some(Utc.with_ymd_and_hms(26, 7, 10, 6, 0, 0).unwrap()),
            "a year is taken as written"
        );
    }

    #[test]
    fn refuses_the_dates_that_only_look_like_one() {
        for value in [
            "",
            "   ",
            "Mon, 10 Jul 2026 06:00:00 GMT", // that day is a Friday
            "Fri, 10 Jul 2026 06:00:00 EST",
            "Fri, 10 Jul 2026 06:00:00 UT",
            "Fri, 10 Jul 2026 06:00:00 Z",
            "Fri, 10 Jul 2026 06:00:00 +02:00",
            "Fri, 10 Jul 2026 06:00:00 +200",
            "Fri, 10 Jul 2026 06:00:00 +1900",
            "Fri, 10 Jul 2026 06:00:00",
            "Fri, 10 Jul 2026 06:00:00 GMT+2",
            "Fri,10 Jul 2026 06:00:00 GMT",
            "Friday, 10 Jul 2026 06:00:00 GMT",
            "Fri, 10 July 2026 06:00:00 GMT",
            "Fri, 10  Jul 2026 06:00:00 GMT",
            "32 Jul 2026 06:00:00 GMT",
            "0 Jul 2026 06:00:00 GMT",
            "10 Jul 2026 24:00:00 GMT",
            "10 Jul 2026 06:60:00 GMT",
            "10 Jul 2026 06:00:60 GMT",
            "10 Jul 2026 06:00: GMT",
            "2026-07-10 06:00:00Z",
            "2026-07-10",
            "2026-07-10T06:00:00",
        ] {
            assert_eq!(parse_pub_date(Some(value)), None, "{value:?}");
        }
        assert_eq!(parse_pub_date(None), None);
    }

    #[test]
    fn reads_durations_however_they_are_written() {
        assert_eq!(parse_itunes_duration(Some("1:02:03")), 3_723_000);
        assert_eq!(parse_itunes_duration(Some(" 1800 ")), 1_800_000);
        assert_eq!(parse_itunes_duration(Some("1800.9")), 1_800_000, "a fraction is cut off");
        assert_eq!(parse_itunes_duration(Some("01:30.5")), 90_000);
        assert_eq!(parse_itunes_duration(Some("1: 30")), 90_000);
        assert_eq!(parse_itunes_duration(Some("1:30:")), 90_000);
        assert_eq!(parse_itunes_duration(Some("1e2")), 100_000);
        assert_eq!(parse_itunes_duration(Some("1:02:03:04")), ((60 + 2) * 60 + 3) * 60_000 + 4_000);
        assert_eq!(parse_itunes_duration(Some("-5")), -5_000);
        assert_eq!(parse_itunes_duration(Some("NaN")), 0);
        for unreadable in ["", "  ", ":", ":30", "1::30", "1h30", "inf", "nan", "infinity", "1,5", "--1", "1e", "."] {
            assert_eq!(parse_itunes_duration(Some(unreadable)), 0, "{unreadable:?}");
        }
    }

    #[test]
    fn reads_episode_numbers_or_nothing() {
        assert_eq!(parse_integer(Some(" 12 ")), Some(12));
        assert_eq!(parse_integer(Some("+3")), Some(3));
        assert_eq!(parse_integer(Some("-1")), Some(-1));
        for unreadable in ["", " ", "1.0", "twelve", "99999999999"] {
            assert_eq!(parse_integer(Some(unreadable)), None, "{unreadable:?}");
        }
        assert_eq!(parse_integer(None), None);
    }

    /// Channel fields must not be taken from an item, nor item fields from another namespace.
    #[test]
    fn only_direct_children_without_a_namespace_are_fields() {
        let feed = parse(
            br#"<rss xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd" xmlns:atom="http://www.w3.org/2005/Atom"
                     xmlns:media="http://search.yahoo.com/mrss/">
              <channel>
                <atom:title>Atom title</atom:title>
                <itunes:summary>  Channel summary  </itunes:summary>
                <author>Plain author</author>
                <image><title>ignored</title><url> https://example.org/plain.png </url></image>
                <item>
                  <media:title>Media title</media:title>
                  <title><![CDATA[ Real <b>title</b> ]]></title>
                  <description>   </description>
                  <itunes:summary>Item summary</itunes:summary>
                  <enclosure url="https://cdn.example.org/a.mp3"/>
                  <itunes:image href="https://example.org/item.jpg"/>
                  <itunes:episode>seven</itunes:episode>
                  <guid>  g-1  </guid>
                </item>
              </channel>
            </rss>"#,
        )
        .unwrap();

        assert_eq!(feed.channel.title, None, "the title of the first item is not the channel's");
        assert_eq!(feed.channel.description.as_deref(), Some("Channel summary"));
        assert_eq!(feed.channel.author.as_deref(), Some("Plain author"));
        assert_eq!(feed.channel.language, None);
        assert_eq!(feed.channel.image_url.as_deref(), Some("https://example.org/plain.png"));
        let item = &feed.items[0];
        assert_eq!(item.title.as_deref(), Some("Real <b>title</b>"));
        assert_eq!(item.description.as_deref(), Some("Item summary"), "an empty description is no description");
        assert_eq!(item.guid, "g-1");
        assert_eq!(item.enclosure_type, "", "an enclosure without a type has an empty one");
        assert_eq!(item.image_url.as_deref(), Some("https://example.org/item.jpg"));
        assert_eq!(item.episode_number, None);
        assert_eq!(item.published_at, None);
        assert_eq!(item.duration_in_milliseconds, 0);
    }

    #[test]
    fn items_are_found_at_any_depth_but_not_under_a_prefix() {
        let feed = parse(
            br#"<rss xmlns:x="urn:x"><channel>
                <x:item><enclosure url="https://cdn.example.org/prefixed.mp3"/></x:item>
                <items:item xmlns:items="urn:y"><enclosure url="https://cdn.example.org/prefixed-too.mp3"/></items:item>
                <item:item xmlns:item="urn:z"><enclosure url="https://cdn.example.org/prefixed-as-well.mp3"/></item:item>
                <group><item><enclosure url="https://cdn.example.org/nested.mp3"/></item></group>
                <item xmlns="urn:other"><enclosure url="https://cdn.example.org/default-ns.mp3"/><guid>not seen</guid></item>
                <item><enclosure url="   "/><guid>blank</guid></item>
                <item><x:enclosure url="https://cdn.example.org/any-ns.mp3"/></item>
                <items><enclosure url="https://cdn.example.org/items.mp3"/></items>
            </channel></rss>"#,
        )
        .unwrap();

        let urls: Vec<&str> = feed.items.iter().map(|item| item.enclosure_url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://cdn.example.org/nested.mp3",
                "https://cdn.example.org/default-ns.mp3",
                "https://cdn.example.org/any-ns.mp3"
            ]
        );
        assert_eq!(feed.items[1].guid, "https://cdn.example.org/default-ns.mp3", "its guid is in another namespace");
    }

    #[test]
    fn a_feed_in_a_default_namespace_or_without_a_channel_has_no_fields() {
        let feed = parse(b"<rss xmlns=\"urn:other\"><channel><title>x</title></channel></rss>").unwrap();
        assert_eq!(feed.channel, Channel::default());
        assert!(matches!(parse(b"<rss><title>x</title></rss>"), Err(FeedError::NoChannel)));
        assert!(matches!(parse(b"<rss><channel>"), Err(FeedError::Xml(_))));
    }

    #[test]
    fn stops_at_the_cap_of_playable_items() {
        let mut xml = String::from("<rss><channel>");
        for n in 0..MAX_ITEMS + 20 {
            if n % 100 == 0 {
                xml.push_str("<item><title>news</title></item>");
            }
            xml.push_str(&format!("<item><guid>g{n}</guid><enclosure url=\"https://cdn.example.org/{n}.mp3\"/></item>"));
        }
        xml.push_str("</channel></rss>");

        let feed = parse(xml.as_bytes()).unwrap();

        assert_eq!(feed.items.len(), MAX_ITEMS);
        assert_eq!(feed.items[0].guid, "g0");
        assert_eq!(feed.items[MAX_ITEMS - 1].guid, format!("g{}", MAX_ITEMS - 1));
    }

    #[test]
    fn reads_a_feed_in_the_encoding_it_declares() {
        let latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><rss><channel><title>Caf\xE9</title></channel></rss>";
        assert_eq!(parse(latin1).unwrap().channel.title.as_deref(), Some("Café"));
        let windows = b"<?xml version='1.0' encoding='windows-1252'?><rss><channel><title>\x93Caf\xE9\x94</title></channel></rss>";
        assert_eq!(parse(windows).unwrap().channel.title.as_deref(), Some("“Café”"));
        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice("<rss><channel><title>Café</title></channel></rss>".as_bytes());
        assert_eq!(parse(&with_bom).unwrap().channel.title.as_deref(), Some("Café"));
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend("<rss><channel><title>Café</title></channel></rss>".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(parse(&utf16).unwrap().channel.title.as_deref(), Some("Café"));
        assert!(matches!(parse(b"<rss><channel><title>Caf\xE9</title></channel></rss>"), Err(FeedError::Encoding(_))));
        assert!(matches!(
            parse(b"<?xml version=\"1.0\" encoding=\"Shift_JIS\"?><rss><channel/></rss>"),
            Err(FeedError::Encoding(_))
        ));
    }

    /// The feed the black-box suite's fake outside world serves.
    #[test]
    fn reads_the_feed_of_the_contract_suite() {
        let base = "http://stub:8000/feed";
        let items: String = [4, 3, 2, 1]
            .iter()
            .map(|n| {
                let weekday = ["Mon", "Tue", "Wed", "Thu"][n - 1];
                format!(
                    "<item><title>Episode {n}</title><guid>contract-{n}</guid><description>The tone of {n}.</description>
        <pubDate>{weekday}, 0{n} Jan 2024 08:00:00 GMT</pubDate><itunes:duration>5</itunes:duration>
        <itunes:season>1</itunes:season><itunes:episode>{n}</itunes:episode>
        <enclosure url=\"{base}/episode_{n}.mp3\" type=\"audio/mpeg\" length=\"8123\"/></item>"
                )
            })
            .collect();
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<rss version=\"2.0\" xmlns:itunes=\"http://www.itunes.com/dtds/podcast-1.0.dtd\"><channel><title>Contract Cast</title>
<link>{base}/</link><description>A feed that never changes.</description><language>en</language>
<itunes:author>The Suite</itunes:author><itunes:image href=\"{base}/cover.jpg\"/>{items}</channel></rss>"
        );

        let feed = parse(xml.as_bytes()).unwrap();

        assert_eq!(
            feed.channel,
            Channel {
                title: Some("Contract Cast".into()),
                description: Some("A feed that never changes.".into()),
                language: Some("en".into()),
                author: Some("The Suite".into()),
                image_url: Some("http://stub:8000/feed/cover.jpg".into()),
            }
        );
        assert_eq!(iso3_language(feed.channel.language.as_deref()).as_deref(), Some("eng"));
        assert_eq!(feed.items.iter().map(|item| item.guid.as_str()).collect::<Vec<_>>(), [
            "contract-4",
            "contract-3",
            "contract-2",
            "contract-1"
        ]);
        assert_eq!(
            feed.items[0],
            Item {
                guid: "contract-4".into(),
                title: Some("Episode 4".into()),
                description: Some("The tone of 4.".into()),
                published_at: Some(instant("2024-01-04T08:00:00Z")),
                enclosure_url: "http://stub:8000/feed/episode_4.mp3".into(),
                enclosure_type: "audio/mpeg".into(),
                duration_in_milliseconds: 5000,
                episode_number: Some(4),
                season_number: Some(1),
                image_url: None,
            }
        );
        assert_eq!(feed.items[3].published_at, Some(instant("2024-01-01T08:00:00Z")));
        assert_eq!(feed.items[3].released(), NaiveDate::from_ymd_opt(2024, 1, 1));
    }

    fn item(guid: &str, published_at: Option<&str>) -> Item {
        Item {
            guid: guid.into(),
            title: None,
            description: None,
            published_at: published_at.map(instant),
            enclosure_url: format!("https://cdn.example.org/{guid}.mp3"),
            enclosure_type: String::new(),
            duration_in_milliseconds: 0,
            episode_number: None,
            season_number: None,
            image_url: None,
        }
    }

    #[test]
    fn only_items_with_an_unknown_guid_become_episodes_and_each_guid_once() {
        let items = vec![item("a", None), item("b", None), item("a", Some("2026-07-10T06:00:00Z")), item("c", None)];
        let known = HashSet::from(["b".to_string()]);

        let new = new_items(&items, &known);

        assert_eq!(new.iter().map(|item| item.guid.as_str()).collect::<Vec<_>>(), ["a", "c"]);
        assert_eq!(new[0].published_at, None, "the first item with a guid is the episode");
        assert!(new_items(&items, &HashSet::from(["a".to_string(), "b".to_string(), "c".to_string()])).is_empty());
    }

    #[test]
    fn an_episode_is_released_on_its_utc_day() {
        assert_eq!(item("a", Some("2026-07-10T23:30:00-02:00")).released(), NaiveDate::from_ymd_opt(2026, 7, 11));
        assert_eq!(item("a", None).released(), None);
    }

    #[test]
    fn a_podcast_is_due_when_it_was_never_refreshed_or_long_enough_ago() {
        let now = instant("2026-07-10T06:00:00Z");
        let half_an_hour = Duration::from_secs(30 * 60);
        assert!(refresh_due(None, now, half_an_hour));
        assert!(refresh_due(Some(instant("2026-07-10T05:29:59Z")), now, half_an_hour));
        assert!(!refresh_due(Some(instant("2026-07-10T05:30:00Z")), now, half_an_hour), "exactly the interval is not yet due");
        assert!(!refresh_due(Some(instant("2026-07-10T05:45:00Z")), now, half_an_hour));
    }

    #[test]
    fn names_the_feed_as_the_origin_and_its_language_by_three_letters() {
        assert_eq!(feed_source_uri("https://example.org/feed.xml"), "feed://https://example.org/feed.xml");
        assert_eq!(iso3_language(Some(" nl-NL ")).as_deref(), Some("nld"));
        assert_eq!(iso3_language(Some("en")).as_deref(), Some("eng"));
        assert_eq!(iso3_language(Some("xx")), None);
        assert_eq!(iso3_language(Some("  ")), None);
        assert_eq!(iso3_language(None), None);
    }
}
