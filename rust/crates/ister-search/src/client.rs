//! The requests Typesense is sent.
//!
//! Document and search requests name the alias; Typesense resolves it. Every answer of 400 and
//! up is an error, so a handler that meets one has its message tried again and, in the end,
//! dead-lettered; the two places where a 404 is an answer and not a failure say so.

use std::time::Duration;

use reqwest::header::CONTENT_TYPE;
use reqwest::{Method, StatusCode};
use serde_json::Value;
use uuid::Uuid;

use crate::config::{Languages, TypesenseProperties};
use crate::document::SearchDocument;

const API_KEY_HEADER: &str = "X-TYPESENSE-API-KEY";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Bounds one whole request. An import of a page of documents is the slowest of them.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The fields every document has, whatever its languages.
const BASE_FIELDS: &str = concat!(
    "{\"name\": \"type\",         \"type\": \"string\", \"facet\": true},\n",
    "{\"name\": \"title\",        \"type\": \"string\", \"sort\": true},\n",
    "{\"name\": \"context\",      \"type\": \"string\", \"optional\": true},\n",
    "{\"name\": \"year\",         \"type\": \"int32\",  \"optional\": true},\n",
    "{\"name\": \"number\",       \"type\": \"int32\",  \"optional\": true},\n",
    "{\"name\": \"seasonNumber\", \"type\": \"int32\",  \"optional\": true},\n",
    "{\"name\": \"libraryId\",    \"type\": \"string\", \"optional\": true, \"facet\": true}",
);

#[derive(Debug, thiserror::Error)]
pub enum TypesenseError {
    #[error("Typesense answered {status} to {method} {url}: {body}")]
    Status { method: Method, url: String, status: StatusCode, body: String },
    #[error("Typesense could not be asked {method} {url}: {source}")]
    Transport {
        method: Method,
        url: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("the answer of Typesense to {method} {url} is not JSON: {source}")]
    Parse {
        method: Method,
        url: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("a search hit that is no document of ours: {0}")]
    Hit(String),
}

impl TypesenseError {
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Status { status, .. } if *status == StatusCode::NOT_FOUND)
    }
}

#[derive(Debug, Clone)]
pub struct TypesenseClient {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
    languages: Languages,
}

impl TypesenseClient {
    pub fn new(properties: &TypesenseProperties, languages: Languages) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            // Only a TLS backend that cannot be initialised makes this fail.
            .expect("the HTTP client can be built: the TLS backend is compiled in");
        Self { http, base_url: properties.base_url(), api_key: properties.api_key.clone(), languages }
    }

    pub async fn create_collection(&self, name: &str) -> Result<(), TypesenseError> {
        let url = format!("{}/collections", self.base_url);
        self.send(Method::POST, url, Some(("application/json", self.schema(name)))).await?;
        Ok(())
    }

    /// The schema of a collection: the base fields and, per configured language, a title, a
    /// description and a genre field with that language as `locale`, so each is tokenized the
    /// way its language needs.
    pub fn schema(&self, name: &str) -> String {
        let mut fields = vec![BASE_FIELDS.to_string()];
        for tag in self.languages.tags() {
            for base in ["title", "description", "genre"] {
                fields.push(format!(
                    "{{\"name\": \"{base}_{tag}\", \"type\": \"string\", \"optional\": true, \"locale\": \"{tag}\"}}"
                ));
            }
        }
        format!("{{\"name\": \"{name}\", \"fields\": [{}]}}", fields.join(",\n"))
    }

    /// The collection an alias points at; `None` when there is no such alias.
    pub async fn alias_target(&self, alias: &str) -> Result<Option<String>, TypesenseError> {
        let url = format!("{}/aliases/{}", self.base_url, encode_segment(alias));
        match self.json(Method::GET, url).await {
            Ok(answer) => Ok(answer.map(|alias| text_of(&alias["collection_name"]))),
            Err(error) if error.is_not_found() => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn upsert_alias(&self, alias: &str, collection_name: &str) -> Result<(), TypesenseError> {
        let url = format!("{}/aliases/{}", self.base_url, encode_segment(alias));
        let body = format!("{{\"collection_name\": \"{collection_name}\"}}");
        self.send(Method::PUT, url, Some(("application/json", body))).await?;
        Ok(())
    }

    pub async fn list_collection_names(&self) -> Result<Vec<String>, TypesenseError> {
        let answer = self.json(Method::GET, format!("{}/collections", self.base_url)).await?;
        let collections = answer.as_ref().and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        Ok(collections.iter().map(|collection| text_of(&collection["name"])).collect())
    }

    pub async fn drop_collection(&self, name: &str) -> Result<(), TypesenseError> {
        let url = format!("{}/collections/{}", self.base_url, encode_segment(name));
        self.send(Method::DELETE, url, None).await?;
        Ok(())
    }

    pub async fn upsert_document(&self, collection: &str, document: &SearchDocument) -> Result<(), TypesenseError> {
        let url = format!("{}/collections/{}/documents?action=upsert", self.base_url, encode_segment(collection));
        self.send(Method::POST, url, Some(("application/json", document_json(document)))).await?;
        Ok(())
    }

    /// Sends the documents as JSON lines. Typesense answers 200 with a result per line; a line
    /// that failed is logged and does not fail the import.
    pub async fn import_documents(&self, collection: &str, documents: &[SearchDocument]) -> Result<(), TypesenseError> {
        let url =
            format!("{}/collections/{}/documents/import?action=upsert", self.base_url, encode_segment(collection));
        let lines = documents.iter().map(document_json).collect::<Vec<_>>().join("\n");
        let answer = self.send(Method::POST, url, Some(("text/plain", lines))).await?;
        if answer.contains("\"success\":false") {
            tracing::warn!("Some documents failed to import into collection {collection}: {answer}");
        }
        Ok(())
    }

    /// Deletes a document; one that is not there is as good as deleted.
    pub async fn delete_document(&self, collection: &str, document_id: &str) -> Result<(), TypesenseError> {
        let url = format!(
            "{}/collections/{}/documents/{}",
            self.base_url,
            encode_segment(collection),
            encode_segment(document_id)
        );
        match self.send(Method::DELETE, url, None).await {
            Err(error) if error.is_not_found() => {
                tracing::debug!("Document {document_id} not present in collection {collection}; nothing to delete");
                Ok(())
            }
            other => other.map(|_| ()),
        }
    }

    /// Asks for `per_page` hits. The answer is what Typesense sent, `None` for an empty one.
    ///
    /// A `library_id` restricts the hits to that library (the caller has checked that it may be
    /// seen); otherwise `allowed_library_ids` restricts them to those libraries, and `None`
    /// there means no restriction. A document without a library passes neither filter.
    pub async fn search(
        &self,
        collection: &str,
        term: &str,
        per_page: i32,
        library_id: Option<Uuid>,
        allowed_library_ids: Option<&[Uuid]>,
    ) -> Result<Option<Value>, TypesenseError> {
        let mut url = format!(
            "{}/collections/{}/documents/search?q={}&query_by={}&query_by_weights={}&per_page={per_page}",
            self.base_url,
            encode_segment(collection),
            encode_query_value(term),
            encode_query_value(&self.query_by_fields()),
            encode_query_value(&self.query_by_weights()),
        );
        if let Some(filter) = filter_by(library_id, allowed_library_ids) {
            url.push_str("&filter_by=");
            url.push_str(&encode_query_value(&filter));
        }
        self.json(Method::GET, url).await
    }

    /// `title,context` and the three fields of every configured language.
    fn query_by_fields(&self) -> String {
        let mut fields = vec!["title".to_string(), "context".to_string()];
        for tag in self.languages.tags() {
            fields.extend([format!("title_{tag}"), format!("description_{tag}"), format!("genre_{tag}")]);
        }
        fields.join(",")
    }

    /// The weights of [`Self::query_by_fields`], in its order: a title counts most, a
    /// description and a genre least.
    fn query_by_weights(&self) -> String {
        let mut weights = vec!["8", "4"];
        for _ in self.languages.tags() {
            weights.extend(["5", "1", "1"]);
        }
        weights.join(",")
    }

    async fn json(&self, method: Method, url: String) -> Result<Option<Value>, TypesenseError> {
        let body = self.send(method.clone(), url.clone(), None).await?;
        if body.trim().is_empty() {
            return Ok(None);
        }
        serde_json::from_str(&body).map(Some).map_err(|source| TypesenseError::Parse { method, url, source })
    }

    /// Sends one request and gives the body of a successful answer.
    async fn send(
        &self,
        method: Method,
        url: String,
        body: Option<(&'static str, String)>,
    ) -> Result<String, TypesenseError> {
        let mut request = self.http.request(method.clone(), &url).header(API_KEY_HEADER, &self.api_key);
        if let Some((content_type, body)) = body {
            request = request.header(CONTENT_TYPE, content_type).body(body);
        }
        let transport = |source| TypesenseError::Transport { method: method.clone(), url: url.clone(), source };
        let response = request.send().await.map_err(transport)?;
        let status = response.status();
        let body = response.text().await.map_err(transport)?;
        if status.is_client_error() || status.is_server_error() {
            return Err(TypesenseError::Status { method, url, status, body });
        }
        Ok(body)
    }
}

fn document_json(document: &SearchDocument) -> String {
    // A document is a map of strings and numbers; writing those cannot fail.
    serde_json::to_string(document).unwrap_or_default()
}

fn filter_by(library_id: Option<Uuid>, allowed_library_ids: Option<&[Uuid]>) -> Option<String> {
    if let Some(library_id) = library_id {
        return Some(format!("libraryId:={library_id}"));
    }
    let allowed = allowed_library_ids?;
    let ids = allowed.iter().map(Uuid::to_string).collect::<Vec<_>>().join(",");
    Some(format!("libraryId:=[{ids}]"))
}

/// The text of a JSON value: a string as it is, a number or boolean as it is written, anything
/// else (missing, null, an object) empty.
pub(crate) fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        _ => String::new(),
    }
}

/// A path segment, with everything but `A-Z a-z 0-9 - . _ ~` percent-encoded.
fn encode_segment(value: &str) -> String {
    percent_encode(value, |byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'))
}

/// The value of a query parameter. What may stand in a query without changing its meaning is
/// left alone (`,` `:` `*` and `+` among them); `=`, `&`, a space, brackets and everything
/// outside ASCII are percent-encoded.
fn encode_query_value(value: &str) -> String {
    percent_encode(value, |byte| {
        byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'.' | b'_' | b'~' | b'!' | b'$' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b':'
                    | b'@' | b'/' | b'?'
            )
    })
}

fn percent_encode(value: &str, keep: impl Fn(u8) -> bool) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if keep(byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(tags: &[&str]) -> TypesenseClient {
        let properties = TypesenseProperties {
            enabled: true,
            host: "localhost".into(),
            port: 8108,
            protocol: "http".into(),
            api_key: "test-key".into(),
            collection: "media".into(),
        };
        TypesenseClient::new(&properties, Languages::new(tags.iter().copied()))
    }

    #[test]
    fn the_schema_is_the_base_fields_and_three_fields_per_language() {
        let expected = r#"{"name": "media_v1", "fields": [{"name": "type",         "type": "string", "facet": true},
{"name": "title",        "type": "string", "sort": true},
{"name": "context",      "type": "string", "optional": true},
{"name": "year",         "type": "int32",  "optional": true},
{"name": "number",       "type": "int32",  "optional": true},
{"name": "seasonNumber", "type": "int32",  "optional": true},
{"name": "libraryId",    "type": "string", "optional": true, "facet": true},
{"name": "title_en", "type": "string", "optional": true, "locale": "en"},
{"name": "description_en", "type": "string", "optional": true, "locale": "en"},
{"name": "genre_en", "type": "string", "optional": true, "locale": "en"},
{"name": "title_nl", "type": "string", "optional": true, "locale": "nl"},
{"name": "description_nl", "type": "string", "optional": true, "locale": "nl"},
{"name": "genre_nl", "type": "string", "optional": true, "locale": "nl"}]}"#;
        let schema = client(&["en", "nl"]).schema("media_v1");
        assert_eq!(schema, expected);
        assert!(serde_json::from_str::<Value>(&schema).is_ok());
    }

    #[test]
    fn the_query_fields_and_their_weights_follow_the_languages() {
        let subject = client(&["en", "nl"]);
        assert_eq!(
            subject.query_by_fields(),
            "title,context,title_en,description_en,genre_en,title_nl,description_nl,genre_nl"
        );
        assert_eq!(subject.query_by_weights(), "8,4,5,1,1,5,1,1");
        assert_eq!(client(&["de"]).query_by_fields(), "title,context,title_de,description_de,genre_de");
        assert_eq!(client(&["de"]).query_by_weights(), "8,4,5,1,1");
    }

    #[test]
    fn a_library_wins_over_the_allowed_set() {
        let one = Uuid::from_u128(1);
        let two = Uuid::from_u128(2);
        assert_eq!(filter_by(None, None), None);
        assert_eq!(filter_by(Some(one), Some(&[two])), Some(format!("libraryId:={one}")));
        assert_eq!(filter_by(None, Some(&[one, two])), Some(format!("libraryId:=[{one},{two}]")));
        assert_eq!(filter_by(None, Some(&[])), Some("libraryId:=[]".to_string()));
    }

    #[test]
    fn a_query_value_keeps_what_a_query_may_hold() {
        assert_eq!(encode_query_value("title,context"), "title,context");
        assert_eq!(encode_query_value("libraryId:=[a,b]"), "libraryId:%3D%5Ba,b%5D");
        assert_eq!(encode_query_value("tom & jerry"), "tom%20%26%20jerry");
        assert_eq!(encode_query_value("c++ 100%"), "c++%20100%25");
        assert_eq!(encode_query_value("amélie"), "am%C3%A9lie");
        assert_eq!(encode_segment("media v1/x"), "media%20v1%2Fx");
    }

    #[test]
    fn the_text_of_a_value() {
        assert_eq!(text_of(&serde_json::json!("media_v1")), "media_v1");
        assert_eq!(text_of(&serde_json::json!(7)), "7");
        assert_eq!(text_of(&Value::Null), "");
        assert_eq!(text_of(&serde_json::json!({})["missing"]), "");
    }
}
