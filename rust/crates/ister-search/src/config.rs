//! `app.ister.typesense.*` and the languages the index is kept in.

use ister_config::{Config, ConfigError};

/// `app.ister.typesense.*`.
///
/// `enabled` is looked at by the handlers each time a message arrives, not when the listeners
/// are set up: the queues exist either way, and a node without Typesense empties them so no
/// backlog builds up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypesenseProperties {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub protocol: String,
    pub api_key: String,
    /// The alias; the physical collections are `<collection>_v<epoch millis>`.
    pub collection: String,
}

impl TypesenseProperties {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let prefix = "app.ister.typesense";
        Ok(Self {
            enabled: config.bool_or(&format!("{prefix}.enabled"), false)?,
            host: config.string_or(&format!("{prefix}.host"), "localhost")?,
            port: config.parse_or(&format!("{prefix}.port"), "port number", 8108)?,
            protocol: config.string_or(&format!("{prefix}.protocol"), "http")?,
            api_key: config.string_or(&format!("{prefix}.api-key"), "")?,
            collection: config.string_or(&format!("{prefix}.collection"), "media")?,
        })
    }

    pub fn base_url(&self) -> String {
        format!("{}://{}:{}", self.protocol, self.host, self.port)
    }
}

/// `app.ister.languages`: ISO 639-1 / BCP 47 tags, the first is the primary one.
///
/// Two code systems meet here: the tag (`en`) is the suffix of the localized fields and their
/// Typesense `locale`; the `language` column of `metadata_entity` holds ISO 639-3 (`eng`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Languages {
    tags: Vec<String>,
}

impl Languages {
    /// An empty list becomes `en`, `nl`, the default of the key.
    pub fn new<T: Into<String>>(tags: impl IntoIterator<Item = T>) -> Self {
        let tags: Vec<String> = tags.into_iter().map(Into::into).collect();
        if tags.is_empty() { Self { tags: vec!["en".into(), "nl".into()] } } else { Self { tags } }
    }

    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        Ok(Self::new(config.strings("app.ister.languages")?))
    }

    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    pub fn primary_tag(&self) -> &str {
        // `new` never leaves the list empty.
        self.tags.first().map_or("en", String::as_str)
    }

    /// The ISO 639-3 code a tag's metadata is stored under; `None` for a tag that names no
    /// language.
    pub fn iso3(&self, tag: &str) -> Option<String> {
        ister_worker::language::iso3(tag)
    }
}

impl Default for Languages {
    fn default() -> Self {
        Self::new::<String>([])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_those_of_the_yaml_file() {
        let config = Config::with_defaults([]).unwrap();
        let properties = TypesenseProperties::from_config(&config).unwrap();
        assert_eq!(
            properties,
            TypesenseProperties {
                enabled: false,
                host: "localhost".into(),
                port: 8108,
                protocol: "http".into(),
                api_key: String::new(),
                collection: "media".into(),
            }
        );
        assert_eq!(properties.base_url(), "http://localhost:8108");
        assert_eq!(Languages::from_config(&config).unwrap().tags(), ["en", "nl"]);
    }

    #[test]
    fn the_environment_variables_are_read() {
        let env = [
            ("TYPESENSE_ENABLED", "true"),
            ("TYPESENSE_HOST", "typesense"),
            ("TYPESENSE_PORT", "443"),
            ("TYPESENSE_PROTOCOL", "https"),
            ("TYPESENSE_API_KEY", "secret"),
            ("TYPESENSE_COLLECTION", "ister"),
            ("ISTER_LANGUAGES", "de,fr"),
        ]
        .map(|(key, value)| (key.to_string(), value.to_string()));
        let config = Config::with_defaults(env).unwrap();
        let properties = TypesenseProperties::from_config(&config).unwrap();
        assert!(properties.enabled);
        assert_eq!(properties.base_url(), "https://typesense:443");
        assert_eq!(properties.api_key, "secret");
        assert_eq!(properties.collection, "ister");
        let languages = Languages::from_config(&config).unwrap();
        assert_eq!(languages.tags(), ["de", "fr"]);
        assert_eq!(languages.primary_tag(), "de");
    }

    #[test]
    fn a_key_set_directly_wins() {
        let mut config = Config::with_defaults([]).unwrap();
        config.set("app.ister.typesense.enabled", "true");
        config.set("app.ister.typesense.collection", "other");
        let properties = TypesenseProperties::from_config(&config).unwrap();
        assert!(properties.enabled);
        assert_eq!(properties.collection, "other");
    }

    #[test]
    fn a_tag_is_bridged_to_the_stored_code() {
        let languages = Languages::new(["en", "nl-NL"]);
        assert_eq!(languages.iso3("en").as_deref(), Some("eng"));
        assert_eq!(languages.iso3("nl-NL").as_deref(), Some("nld"));
        assert_eq!(languages.iso3("xx"), None);
        assert_eq!(Languages::default().tags(), ["en", "nl"]);
    }
}
