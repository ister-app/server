//! Asks a Photon-compatible geocoder (komoot's Photon, as a HomeMaps server exposes under
//! `/geocode`) what is at a coordinate: `GET <url>/reverse?lat=&lon=`, GeoJSON back.
//!
//! Entirely optional: without a geocoder URL nothing is ever asked, and photos simply keep
//! their coordinates.

use std::time::Duration;

use serde_json::Value;

use crate::config::GeocoderConfig;
use crate::error::ProviderError;
use crate::http;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// The widths of the columns a place is stored in, in UTF-16 units.
const NAME_LIMIT: usize = 255;
const COUNTRY_CODE_LIMIT: usize = 8;

/// A locality as the geocoder names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub name: String,
    pub state: Option<String>,
    pub country: Option<String>,
    /// In upper case.
    pub country_code: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PhotonReverseGeocoder {
    client: reqwest::Client,
    url: String,
    language: Option<String>,
}

impl PhotonReverseGeocoder {
    /// `None` when no geocoder is configured.
    pub fn new(config: &GeocoderConfig) -> Option<Self> {
        let url = config.url.as_deref().map(strip).filter(|url| !url.is_empty())?;
        Some(Self {
            client: http::client(CONNECT_TIMEOUT, REQUEST_TIMEOUT, Some("application/json")),
            url: url.to_string(),
            language: config.language.clone(),
        })
    }

    /// The locality at the point; `None` when the geocoder knows nothing there (open sea).
    /// An error when the geocoder cannot be reached or answers with anything but 200: the
    /// caller then leaves the photo for a later attempt.
    pub async fn reverse(&self, latitude: f64, longitude: f64) -> Result<Option<Place>, ProviderError> {
        let url = reverse_url(&self.url, self.language.as_deref(), latitude, longitude);
        let response = self.client.get(&url).send().await.map_err(|source| http::transport(&url, source))?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(ProviderError::Status { status, url });
        }
        let body = response.bytes().await.map_err(|source| http::transport(&url, source))?;
        Ok(parse(&String::from_utf8_lossy(&body)))
    }
}

/// The request for a point: six decimals (a decimetre), one answer, the language of the names
/// when one is configured.
pub fn reverse_url(base: &str, language: Option<&str>, latitude: f64, longitude: f64) -> String {
    let base = strip(base);
    let base = base.strip_suffix('/').unwrap_or(base);
    let mut url = format!("{base}/reverse?lat={latitude:.6}&lon={longitude:.6}&limit=1");
    if let Some(language) = language.map(strip).filter(|language| !language.is_empty()) {
        url.push_str("&lang=");
        url.push_str(&form_encode(language));
    }
    url
}

/// Reads a GeoJSON answer. An unreadable one, one without a feature and a feature without any
/// name are all "nothing there".
pub fn parse(body: &str) -> Option<Place> {
    // Only the first JSON value counts; whatever follows it is not looked at.
    let document = match serde_json::Deserializer::from_str(body).into_iter::<Value>().next() {
        Some(Ok(document)) => document,
        Some(Err(error)) => {
            tracing::debug!("Unreadable geocoder answer: {error}");
            return None;
        }
        None => return None,
    };
    let properties = document.get("features")?.as_array()?.first()?.get("properties");
    let text = |field: &str| properties.and_then(|properties| text(properties, field));
    // Photon puts the town in "city" for anything below it (a house, a street, a district)
    // and in "name" when the hit is the town itself.
    let mut name = text("city");
    if name.is_none() && matches!(text("type").as_deref(), Some("city" | "locality" | "district")) {
        name = text("name");
    }
    let name = name.or_else(|| text("county")).or_else(|| text("state")).or_else(|| text("name")).or_else(|| text("country"))?;
    Some(Place {
        name: limit(name, NAME_LIMIT),
        state: text("state").map(|state| limit(state, NAME_LIMIT)),
        country: text("country").map(|country| limit(country, NAME_LIMIT)),
        country_code: text("countrycode").map(|code| limit(code.to_uppercase(), COUNTRY_CODE_LIMIT)),
    })
}

/// A scalar property as text, without the whitespace around it; `None` for a missing, null,
/// blank or structured one.
fn text(properties: &Value, field: &str) -> Option<String> {
    let text = match properties.get(field)? {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Null | Value::Array(_) | Value::Object(_) => return None,
    };
    let stripped = strip(&text);
    (!stripped.is_empty()).then(|| stripped.to_string())
}

/// Cuts a value to what its column holds. The columns count UTF-16 units; a character that
/// would be cut in half is left out whole.
fn limit(value: String, max: usize) -> String {
    if value.encode_utf16().count() <= max {
        return value;
    }
    let mut units = 0;
    value
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= max
        })
        .collect()
}

/// A query value as a form encodes it: a space is a `+`.
fn form_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b' ' => encoded.push('+'),
            byte if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'*' | b'_') => encoded.push(byte as char),
            byte => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// Trims what counts as whitespace in a configured or answered value. A non-breaking space
/// is not part of it.
fn strip(value: &str) -> &str {
    value.trim_matches(|c: char| {
        matches!(c, '\u{1C}'..='\u{1F}')
            || (c.is_whitespace() && !matches!(c, '\u{85}' | '\u{A0}' | '\u{2007}' | '\u{202F}'))
    })
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    fn place(name: &str, state: Option<&str>, country: Option<&str>, country_code: Option<&str>) -> Place {
        Place {
            name: name.into(),
            state: state.map(Into::into),
            country: country.map(Into::into),
            country_code: country_code.map(Into::into),
        }
    }

    #[test]
    fn a_house_is_filed_under_its_town() {
        let found = parse(
            r#"{"type":"FeatureCollection","features":[{"type":"Feature",
                  "geometry":{"type":"Point","coordinates":[5.1214,52.0907]},
                  "properties":{"osm_key":"building","type":"house","housenumber":"1","street":"Domplein",
                    "city":"Utrecht","state":"Utrecht","country":"Nederland","countrycode":"nl","postcode":"3512"}}]}"#,
        );
        assert_eq!(found, Some(place("Utrecht", Some("Utrecht"), Some("Nederland"), Some("NL"))));
    }

    #[test]
    fn a_hit_that_is_the_town_itself_carries_its_name_in_name() {
        let found = parse(
            r#"{"features":[{"properties":{"type":"city","name":"Reykjavík","country":"Ísland","countrycode":"IS"}}]}"#,
        )
        .unwrap();
        assert_eq!(found.name, "Reykjavík");
        assert_eq!(found.country_code.as_deref(), Some("IS"));
    }

    #[test]
    fn the_countryside_falls_back_to_the_county_or_state() {
        let found = parse(
            r#"{"features":[{"properties":{"type":"street","name":"A82","county":"Highland","state":"Scotland","countrycode":"GB"}}]}"#,
        )
        .unwrap();
        assert_eq!(found.name, "Highland");
    }

    #[test]
    fn the_open_sea_is_no_place() {
        assert_eq!(parse(r#"{"type":"FeatureCollection","features":[]}"#), None);
        assert_eq!(parse("{}"), None);
        assert_eq!(parse("<html>502 Bad Gateway</html>"), None);
        assert_eq!(parse(""), None);
        assert_eq!(parse(r#"{"features":[{"properties":{"type":"house","housenumber":"1"}}]}"#), None);
        assert_eq!(parse(r#"{"features":[{}]}"#), None);
    }

    #[test]
    fn blank_null_and_structured_properties_are_no_text() {
        let found = parse(
            r#"{"features":[{"properties":{"city":"  ","type":"street","name":" A82 ","county":null,
                "state":{"a":1},"country":["x"],"countrycode":7}}]}"#,
        )
        .unwrap();
        assert_eq!(found, place("A82", None, None, Some("7")));
    }

    #[test]
    fn values_are_cut_to_their_columns() {
        let long = "é".repeat(300);
        let astral = format!("{}😀", "a".repeat(254));
        let body = serde_json::json!({"features": [{"properties": {
            "city": long, "state": astral, "countrycode": "abcdefghijk"}}]})
        .to_string();
        let found = parse(&body).unwrap();
        assert_eq!(found.name, "é".repeat(255));
        assert_eq!(found.state.as_deref(), Some("a".repeat(254).as_str()), "half a character is no character");
        assert_eq!(found.country_code.as_deref(), Some("ABCDEFGH"));
    }

    #[test]
    fn builds_the_request_for_a_point() {
        assert_eq!(
            reverse_url("http://photon:2322/", None, 52.0907, 5.1214),
            "http://photon:2322/reverse?lat=52.090700&lon=5.121400&limit=1"
        );
        assert_eq!(
            reverse_url(" https://maps.example/geocode ", Some(" nl "), -33.8567844, 151.2152967),
            "https://maps.example/geocode/reverse?lat=-33.856784&lon=151.215297&limit=1&lang=nl"
        );
        assert_eq!(
            reverse_url("http://photon", Some("pt BR&x"), 0.0, 0.0),
            "http://photon/reverse?lat=0.000000&lon=0.000000&limit=1&lang=pt+BR%26x"
        );
        assert_eq!(reverse_url("http://photon", Some("  "), 1.0, 2.0), "http://photon/reverse?lat=1.000000&lon=2.000000&limit=1");
    }

    #[test]
    fn without_a_url_there_is_no_geocoder() {
        assert!(PhotonReverseGeocoder::new(&GeocoderConfig { url: None, language: Some("nl".into()) }).is_none());
        assert!(PhotonReverseGeocoder::new(&GeocoderConfig { url: Some("  ".into()), language: None }).is_none());
    }

    #[tokio::test]
    async fn asks_the_geocoder_and_tells_an_error_from_nothing_there() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/geocode/reverse"))
            .and(query_param("lat", "52.090700"))
            .and(query_param("lon", "5.121400"))
            .and(query_param("limit", "1"))
            .and(query_param("lang", "nl"))
            .and(header("Accept", "application/json"))
            .and(header("User-Agent", http::USER_AGENT))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"features":[{"properties":{"type":"house","city":"Utrecht","country":"Nederland","countrycode":"nl"}}]}"#,
            ))
            .mount(&server)
            .await;
        Mock::given(path("/geocode/reverse"))
            .and(query_param("lat", "0.000000"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"features":[]}"#))
            .mount(&server)
            .await;
        Mock::given(path("/geocode/reverse"))
            .and(query_param("lat", "1.000000"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
            .mount(&server)
            .await;
        Mock::given(path("/geocode/reverse"))
            .and(query_param("lat", "2.000000"))
            .respond_with(ResponseTemplate::new(502))
            .mount(&server)
            .await;
        Mock::given(path("/geocode/reverse"))
            .and(query_param("lat", "3.000000"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        let geocoder = PhotonReverseGeocoder::new(&GeocoderConfig {
            url: Some(format!("{}/geocode/", server.uri())),
            language: Some("nl".into()),
        })
        .unwrap();

        assert_eq!(
            geocoder.reverse(52.0907, 5.1214).await.unwrap(),
            Some(place("Utrecht", None, Some("Nederland"), Some("NL")))
        );
        assert_eq!(geocoder.reverse(0.0, 0.0).await.unwrap(), None);
        assert_eq!(geocoder.reverse(1.0, 0.0).await.unwrap(), None);
        assert_eq!(geocoder.reverse(2.0, 0.0).await.unwrap_err().status(), Some(502));
        assert_eq!(geocoder.reverse(3.0, 0.0).await.unwrap_err().status(), Some(204));
    }
}
