//! The server's configuration, read the way the Java server reads it.
//!
//! The keys, the defaults and the environment variables are an interface: the Helm chart,
//! docker-compose and every operator's deployment set them. So this crate reads the very same
//! YAML files (`core.yaml`, `disk.yaml`, `transcoder.yaml`, `search.yaml`, `application.yaml`),
//! then the files of `SPRING_CONFIG_ADDITIONAL_LOCATION`, then the environment, and resolves
//! `${NAME:default}` placeholders as Spring does.
//!
//! Names are compared in Spring's relaxed way: `app.ister.server.cache-dir`,
//! `APP_ISTER_SERVER_CACHEDIR` and `app.ister.server.cacheDir` are one key.

mod units;

use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

pub use units::{parse_bytes, parse_duration};

/// The defaults that ship with the server, lowest precedence first.
const EMBEDDED_NAMES: &[&str] = &["application.yaml", "core.yaml", "disk.yaml", "transcoder.yaml", "search.yaml"];
const EMBEDDED: &[&str] = &[
    include_str!("../../../../server/src/main/resources/application.yaml"),
    include_str!("../../../../core/src/main/resources/core.yaml"),
    include_str!("../../../../disk/src/main/resources/disk.yaml"),
    include_str!("../../../../transcoder/src/main/resources/transcoder.yaml"),
    include_str!("../../../../search/src/main/resources/search.yaml"),
];

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("configuration key {0} is not set")]
    Missing(String),
    #[error("configuration key {key}: {value:?} is not a valid {expected}")]
    Invalid { key: String, value: String, expected: &'static str },
    #[error("configuration key {0}: placeholder {1} cannot be resolved")]
    Placeholder(String, String),
    #[error("configuration file {0}: {1}")]
    File(String, String),
}

pub type Result<T> = std::result::Result<T, ConfigError>;

/// All properties, by relaxed name, with their placeholders still in them.
#[derive(Debug, Clone, Default)]
pub struct Config {
    properties: BTreeMap<String, String>,
    /// The environment by its exact names: what a placeholder such as `${CACHE_DIR}` names.
    env: BTreeMap<String, String>,
    /// Per relaxed name: the key as a file writes it, and the source whose value won.
    written: BTreeMap<String, String>,
    sources: BTreeMap<String, String>,
    /// The source being read.
    reading: String,
}

/// One key of the configuration as the process runs with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective {
    /// The key as the YAML files write it, or the environment variable that set it.
    pub name: String,
    /// The resolved value, or why it does not resolve.
    pub value: String,
    /// Where the value comes from.
    pub source: String,
}

/// Where the server keeps its temporary files when nothing says where, with the separator at
/// the end as the shipped default has it: other keys append to it.
#[cfg(not(windows))]
pub fn default_tmp_dir() -> String {
    "/tmp/ister/".to_string()
}

/// Where the server keeps its temporary files when nothing says where, with the separator at
/// the end as the shipped default has it: other keys append to it. There is no `/tmp` here;
/// the system's own folder for temporary files, which is the user's, is the nearest thing.
#[cfg(windows)]
pub fn default_tmp_dir() -> String {
    std::env::temp_dir().join("ister").join("").display().to_string()
}

/// The source name of the process environment.
pub const ENVIRONMENT: &str = "systemEnvironment";

impl Config {
    /// The embedded defaults, the additional location and the process environment.
    pub fn load() -> Result<Self> {
        let mut config = Self::default();
        config.add_embedded()?;
        if let Ok(locations) = std::env::var("SPRING_CONFIG_ADDITIONAL_LOCATION") {
            for location in locations.split(',').map(str::trim).filter(|l| !l.is_empty()) {
                config.add_location(location)?;
            }
        }
        config.add_env(std::env::vars());
        Ok(config)
    }

    /// For tests and tools: only what is given, later sources winning.
    pub fn from_sources<'a>(
        yamls: impl IntoIterator<Item = &'a str>,
        env: impl IntoIterator<Item = (String, String)>,
    ) -> Result<Self> {
        let mut config = Self::default();
        for yaml in yamls {
            config.add_yaml(yaml).map_err(|e| ConfigError::File("given".into(), e))?;
        }
        config.add_env(env);
        Ok(config)
    }

    /// The defaults that ship with the server plus the given environment.
    pub fn with_defaults(env: impl IntoIterator<Item = (String, String)>) -> Result<Self> {
        let mut config = Self::default();
        config.add_embedded()?;
        config.add_env(env);
        Ok(config)
    }

    fn add_embedded(&mut self) -> Result<()> {
        for (name, yaml) in EMBEDDED_NAMES.iter().zip(EMBEDDED) {
            self.reading = format!("default ({name})");
            self.add_yaml(yaml).map_err(|e| ConfigError::File("embedded".into(), e))?;
        }
        // The shipped files name a folder that is only a place for temporary files where
        // paths begin with a slash. It stays a default: `TMP_DIR` and whoever asks
        // `is_default` see it as one.
        #[cfg(windows)]
        {
            let key = relaxed("app.ister.server.tmp-dir");
            self.sources.insert(key.clone(), "default (this system)".to_string());
            self.properties.insert(key, format!("${{TMP_DIR:{}}}", default_tmp_dir()));
        }
        self.reading.clear();
        Ok(())
    }

    /// Every `prefix` key any source defines, plus those of `also` that are set, sorted by
    /// name; and every environment variable that starts with `env_prefix` under its own name.
    pub fn effective(&self, prefix: &str, env_prefix: &str, also: &[&str]) -> Vec<Effective> {
        let mut names: std::collections::BTreeSet<String> =
            self.written.values().filter(|name| name.starts_with(prefix)).cloned().collect();
        names.extend(self.env.keys().filter(|name| name.starts_with(env_prefix)).cloned());
        names.extend(also.iter().filter(|key| self.properties.contains_key(&relaxed(key))).map(|key| (*key).to_string()));
        names
            .into_iter()
            .filter_map(|name| {
                let key = relaxed(&name);
                let value = match self.get(&name) {
                    Ok(value) => value?,
                    Err(error) => format!("unresolvable: {error}"),
                };
                let source = self.sources.get(&key).cloned().unwrap_or_default();
                Some(Effective { name, value, source })
            })
            .collect()
    }

    /// One more YAML document, taking precedence over what is there.
    pub fn add_yaml(&mut self, yaml: &str) -> std::result::Result<(), String> {
        for document in serde_yaml_ng::Deserializer::from_str(yaml) {
            let value: serde_yaml_ng::Value =
                serde::Deserialize::deserialize(document).map_err(|e| e.to_string())?;
            self.flatten("", &value);
        }
        Ok(())
    }

    fn add_location(&mut self, location: &str) -> Result<()> {
        let location = location.trim_start_matches("optional:").trim_start_matches("file:");
        let path = Path::new(location);
        let files: Vec<std::path::PathBuf> = if location.ends_with('/') || path.is_dir() {
            ["application.yaml", "application.yml"].iter().map(|name| path.join(name)).collect()
        } else {
            vec![path.to_path_buf()]
        };
        for file in files {
            self.reading = file.display().to_string();
            match std::fs::read_to_string(&file) {
                Ok(text) => self
                    .add_yaml(&text)
                    .map_err(|e| ConfigError::File(file.display().to_string(), e))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(ConfigError::File(file.display().to_string(), e.to_string())),
            }
        }
        Ok(())
    }

    fn add_env(&mut self, env: impl IntoIterator<Item = (String, String)>) {
        for (name, value) in env {
            self.properties.insert(relaxed(&name), value.clone());
            self.sources.insert(relaxed(&name), ENVIRONMENT.to_string());
            self.env.insert(name, value);
        }
    }

    /// Sets one property, taking precedence over what is there.
    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        self.properties.insert(relaxed(key), value.into());
        self.written.entry(relaxed(key)).or_insert_with(|| key.to_string());
        self.sources.insert(relaxed(key), "override".to_string());
    }

    /// Whether the key has the value the server ships with: no configuration file, environment
    /// variable or override set it, neither directly nor through the placeholders in it.
    pub fn is_default(&self, key: &str) -> bool {
        let shipped = self.sources.get(&relaxed(key)).is_none_or(|source| source.starts_with("default ("));
        shipped && self.properties.get(&relaxed(key)).is_none_or(|raw| !self.names_the_environment(raw))
    }

    /// Whether a placeholder in `raw` names an environment variable that is set.
    fn names_the_environment(&self, raw: &str) -> bool {
        raw.split("${").skip(1).any(|rest| {
            let name = rest.split([':', '}']).next().unwrap_or_default();
            self.env.contains_key(name)
        })
    }

    fn flatten(&mut self, prefix: &str, value: &serde_yaml_ng::Value) {
        use serde_yaml_ng::Value;
        match value {
            Value::Mapping(map) => {
                for (key, child) in map {
                    let key = match key {
                        Value::String(s) => s.clone(),
                        other => scalar(other).unwrap_or_default(),
                    };
                    let path = if prefix.is_empty() { key } else { format!("{prefix}.{key}") };
                    self.flatten(&path, child);
                }
            }
            Value::Sequence(items) => {
                // A list replaces a list of lower precedence as a whole, as Spring does.
                self.remove_list(prefix);
                for (index, child) in items.iter().enumerate() {
                    self.flatten(&format!("{prefix}[{index}]"), child);
                }
            }
            Value::Tagged(tagged) => self.flatten(prefix, &tagged.value),
            Value::Null => {}
            other => {
                if let Some(text) = scalar(other) {
                    let source = if self.reading.is_empty() { "given".to_string() } else { self.reading.clone() };
                    self.written.entry(relaxed(prefix)).or_insert_with(|| prefix.to_string());
                    self.sources.insert(relaxed(prefix), source);
                    self.properties.insert(relaxed(prefix), text);
                }
            }
        }
    }

    fn remove_list(&mut self, prefix: &str) {
        let prefix = relaxed(prefix);
        self.properties.retain(|key, _| !is_list_item(key, &prefix));
    }

    /// The resolved value, `None` when the key is not set anywhere.
    pub fn get(&self, key: &str) -> Result<Option<String>> {
        match self.properties.get(&relaxed(key)) {
            Some(raw) => self.resolve(key, raw, 0).map(Some),
            None => Ok(None),
        }
    }

    /// The resolved value; an empty one counts as not set.
    pub fn non_empty(&self, key: &str) -> Result<Option<String>> {
        Ok(self.get(key)?.filter(|value| !value.trim().is_empty()))
    }

    pub fn string(&self, key: &str) -> Result<String> {
        self.get(key)?.ok_or_else(|| ConfigError::Missing(key.to_string()))
    }

    pub fn string_or(&self, key: &str, default: &str) -> Result<String> {
        Ok(self.get(key)?.unwrap_or_else(|| default.to_string()))
    }

    pub fn parse<T: FromStr>(&self, key: &str, expected: &'static str) -> Result<T> {
        let value = self.string(key)?;
        value.trim().parse().map_err(|_| ConfigError::Invalid { key: key.to_string(), value, expected })
    }

    pub fn parse_or<T: FromStr>(&self, key: &str, expected: &'static str, default: T) -> Result<T> {
        match self.non_empty(key)? {
            Some(value) => {
                value.trim().parse().map_err(|_| ConfigError::Invalid { key: key.to_string(), value, expected })
            }
            None => Ok(default),
        }
    }

    pub fn bool(&self, key: &str) -> Result<bool> {
        let value = self.string(key)?;
        parse_bool(&value).ok_or(ConfigError::Invalid { key: key.to_string(), value, expected: "boolean" })
    }

    pub fn bool_or(&self, key: &str, default: bool) -> Result<bool> {
        match self.non_empty(key)? {
            Some(value) => {
                parse_bool(&value).ok_or(ConfigError::Invalid { key: key.to_string(), value, expected: "boolean" })
            }
            None => Ok(default),
        }
    }

    /// A duration as Spring reads it: `30s`, `24h`, `30d`, `PT1H`, or a bare number in `unit`.
    pub fn duration(&self, key: &str, unit: Duration) -> Result<Duration> {
        let value = self.string(key)?;
        parse_duration(&value, unit).ok_or(ConfigError::Invalid { key: key.to_string(), value, expected: "duration" })
    }

    pub fn duration_or(&self, key: &str, unit: Duration, default: Duration) -> Result<Duration> {
        match self.non_empty(key)? {
            Some(value) => parse_duration(&value, unit)
                .ok_or(ConfigError::Invalid { key: key.to_string(), value, expected: "duration" }),
            None => Ok(default),
        }
    }

    /// A size as Spring reads it: `16MB`, `5GB`, or a bare number of bytes.
    pub fn bytes(&self, key: &str) -> Result<u64> {
        let value = self.string(key)?;
        parse_bytes(&value).ok_or(ConfigError::Invalid { key: key.to_string(), value, expected: "data size" })
    }

    /// A list of scalars: `key[0]`, `key[1]`, … or one comma-separated value.
    pub fn strings(&self, key: &str) -> Result<Vec<String>> {
        let indexed = self.list_len(key);
        if indexed > 0 {
            return (0..indexed).map(|i| self.string(&format!("{key}[{i}]"))).collect();
        }
        Ok(self
            .get(key)?
            .map(|value| {
                value.split(',').map(str::trim).filter(|item| !item.is_empty()).map(str::to_string).collect()
            })
            .unwrap_or_default())
    }

    /// The entries of a list of objects: `key[0].name`, `key[1].name`, …
    pub fn list(&self, key: &str) -> Vec<Section<'_>> {
        (0..self.list_len(key)).map(|i| Section { config: self, prefix: format!("{key}[{i}]") }).collect()
    }

    pub fn section(&self, prefix: &str) -> Section<'_> {
        Section { config: self, prefix: prefix.to_string() }
    }

    /// Whether any key lies under `prefix`.
    pub fn has_any(&self, prefix: &str) -> bool {
        let prefix = relaxed(prefix);
        self.properties.range(prefix.clone()..).next().is_some_and(|(key, _)| key.starts_with(&prefix))
    }

    fn list_len(&self, key: &str) -> usize {
        let prefix = relaxed(key);
        let mut len = 0;
        while self.properties.keys().any(|k| is_item(k, &prefix, len)) {
            len += 1;
        }
        len
    }

    fn resolve(&self, key: &str, raw: &str, depth: usize) -> Result<String> {
        if depth > 32 {
            return Err(ConfigError::Placeholder(key.to_string(), raw.to_string()));
        }
        let mut out = String::with_capacity(raw.len());
        let mut rest = raw;
        while let Some(start) = rest.find("${") {
            out.push_str(&rest[..start]);
            let body_start = start + 2;
            let Some(end) = matching_brace(&rest[body_start..]) else {
                out.push_str(&rest[start..]);
                return Ok(out);
            };
            let body = &rest[body_start..body_start + end];
            let (name, default) = split_default(body);
            let name = self.resolve(key, name, depth + 1)?;
            // A dotted name is a property; any other is an environment variable by its exact
            // name, so that `key: "${APP_KEY:}"` is not a reference to itself.
            let found = if name.contains('.') { self.properties.get(&relaxed(&name)) } else { self.env.get(&name) };
            let value = match found {
                Some(found) => self.resolve(key, found, depth + 1)?,
                None => match default {
                    Some(default) => self.resolve(key, default, depth + 1)?,
                    None => return Err(ConfigError::Placeholder(key.to_string(), name)),
                },
            };
            out.push_str(&value);
            rest = &rest[body_start + end + 1..];
        }
        out.push_str(rest);
        Ok(out)
    }
}

/// A part of the configuration, addressed relative to its prefix.
#[derive(Debug, Clone)]
pub struct Section<'a> {
    config: &'a Config,
    prefix: String,
}

impl<'a> Section<'a> {
    pub fn key(&self, name: &str) -> String {
        format!("{}.{}", self.prefix, name)
    }

    pub fn config(&self) -> &'a Config {
        self.config
    }

    pub fn get(&self, name: &str) -> Result<Option<String>> {
        self.config.get(&self.key(name))
    }

    pub fn non_empty(&self, name: &str) -> Result<Option<String>> {
        self.config.non_empty(&self.key(name))
    }

    pub fn string(&self, name: &str) -> Result<String> {
        self.config.string(&self.key(name))
    }

    pub fn strings(&self, name: &str) -> Result<Vec<String>> {
        self.config.strings(&self.key(name))
    }

    pub fn bool_or(&self, name: &str, default: bool) -> Result<bool> {
        self.config.bool_or(&self.key(name), default)
    }

    pub fn list(&self, name: &str) -> Vec<Section<'a>> {
        self.config.list(&self.key(name))
    }
}

/// Spring's "uniform" form of a name: letters and digits only, lower case.
pub fn relaxed(name: &str) -> String {
    name.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect()
}

fn is_item(key: &str, list: &str, index: usize) -> bool {
    key.strip_prefix(list)
        .and_then(|rest| rest.strip_prefix(&index.to_string()))
        .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_digit()))
}

fn is_list_item(key: &str, list: &str) -> bool {
    key.strip_prefix(list).is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

fn scalar(value: &serde_yaml_ng::Value) -> Option<String> {
    use serde_yaml_ng::Value;
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Some(true),
        "false" | "off" | "no" | "0" => Some(false),
        _ => None,
    }
}

/// The index of the `}` that closes a placeholder whose body starts at 0.
fn matching_brace(body: &str) -> Option<usize> {
    let bytes = body.as_bytes();
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && bytes.get(i + 1) == Some(&b'{') {
            depth += 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'}' {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        }
        i += 1;
    }
    None
}

/// `NAME:default` → (`NAME`, `default`), the colon being the first one outside a nested placeholder.
fn split_default(body: &str) -> (&str, Option<&str>) {
    let bytes = body.as_bytes();
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && bytes.get(i + 1) == Some(&b'{') {
            depth += 1;
            i += 2;
            continue;
        }
        match bytes[i] {
            b'}' if depth > 0 => depth -= 1,
            b':' if depth == 0 => return (&body[..i], Some(&body[i + 1..])),
            _ => {}
        }
        i += 1;
    }
    (body, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn a_default_is_one_that_nothing_set() {
        let shipped = Config::with_defaults(env(&[])).unwrap();
        assert!(shipped.is_default("app.ister.server.cache-dir"));
        assert!(shipped.is_default("app.ister.no.such.key"));
        // Through the placeholder of the shipped value, and directly.
        assert!(!Config::with_defaults(env(&[("CACHE_DIR", "/c/")])).unwrap().is_default("app.ister.server.cache-dir"));
        let direct = Config::with_defaults(env(&[("APP_ISTER_SERVER_CACHEDIR", "/c/")])).unwrap();
        assert!(!direct.is_default("app.ister.server.cache-dir"));
        let mut overridden = shipped.clone();
        overridden.set("app.ister.server.cache-dir", "/c/");
        assert!(!overridden.is_default("app.ister.server.cache-dir"));
    }

    #[test]
    fn the_shipped_defaults_resolve() {
        let config = Config::with_defaults(env(&[])).unwrap();
        assert_eq!(config.string("app.ister.server.cache-dir").unwrap(), "/cache/");
        assert_eq!(config.string("app.ister.cluster.name").unwrap(), "Test server");
        assert_eq!(config.string("spring.datasource.url").unwrap(), "jdbc:postgresql://localhost:5432/ister");
        assert_eq!(config.string("app.ister.server.self-url").unwrap(), "http://127.0.0.1:8080");
        assert_eq!(config.string("app.ister.s3.local-copy-dir").unwrap(), "/tmp/ister/s3-scratch/");
        assert_eq!(config.strings("app.ister.languages").unwrap(), ["en", "nl"]);
        assert_eq!(config.parse::<u32>("app.ister.helper.concurrency", "number").unwrap(), 3);
        assert!(config.strings("app.ister.events.disabled").unwrap().is_empty());
        assert!(config.bool("app.ister.server.cache-cleanup.dry-run").unwrap());
        assert_eq!(config.bytes("app.ister.upload.chunk-size").unwrap(), 16 * 1024 * 1024);
        assert_eq!(
            config.duration("app.ister.upload.cleanup-interval", Duration::from_millis(1)).unwrap(),
            Duration::from_secs(3600)
        );
    }

    #[test]
    fn the_environment_wins_by_placeholder_and_by_relaxed_name() {
        let config = Config::with_defaults(env(&[
            ("CACHE_DIR", "/mnt/cache/"),
            ("APP_ISTER_SERVER_NAME", "cyanea"),
            ("SERVER_PORT", "8085"),
            ("SERVER_SERVLET_CONTEXT_PATH", "/api"),
            ("APP_ISTER_HELPER_DISKS_0_NAME", "disk1"),
            ("APP_ISTER_HELPER_DISKS_0_JOBS", "TRANSCODE,SUBTITLES"),
            ("APP_ISTER_HELPER_DISKS_1_NAME", "disk2"),
            ("APP_ISTER_HELPER_OFFLOADJOBS", "DETECT_SEGMENTS"),
        ]))
        .unwrap();
        assert_eq!(config.string("app.ister.server.cache-dir").unwrap(), "/mnt/cache/");
        assert_eq!(config.string("app.ister.cluster.name").unwrap(), "cyanea");
        assert_eq!(config.string("app.ister.server.self-url").unwrap(), "http://127.0.0.1:8085/api");
        let disks = config.list("app.ister.helper.disks");
        assert_eq!(disks.len(), 2);
        assert_eq!(disks[0].string("name").unwrap(), "disk1");
        assert_eq!(disks[0].strings("jobs").unwrap(), ["TRANSCODE", "SUBTITLES"]);
        assert!(disks[1].strings("jobs").unwrap().is_empty());
        assert_eq!(config.strings("app.ister.helper.offload-jobs").unwrap(), ["DETECT_SEGMENTS"]);
    }

    #[test]
    fn a_later_file_replaces_a_list_as_a_whole() {
        let config = Config::from_sources(
            ["a:\n  list:\n    - name: one\n    - name: two\n", "a:\n  list:\n    - name: three\n"],
            env(&[]),
        )
        .unwrap();
        let list = config.list("a.list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].string("name").unwrap(), "three");
    }

    #[test]
    fn more_than_ten_items_are_counted() {
        let yaml: String = "l:\n".to_string() + &(0..12).map(|i| format!("  - n: v{i}\n")).collect::<String>();
        let config = Config::from_sources([yaml.as_str()], env(&[])).unwrap();
        let list = config.list("l");
        assert_eq!(list.len(), 12);
        assert_eq!(list[1].string("n").unwrap(), "v1");
        assert_eq!(list[11].string("n").unwrap(), "v11");
    }

    #[test]
    fn a_placeholder_without_value_or_default_is_an_error() {
        let config = Config::from_sources(["a: \"${NOPE}\"\nb: \"${NOPE:}\"\n"], env(&[])).unwrap();
        assert!(matches!(config.get("a"), Err(ConfigError::Placeholder(_, _))));
        assert_eq!(config.get("b").unwrap().as_deref(), Some(""));
        assert_eq!(config.non_empty("b").unwrap(), None);
        assert_eq!(config.get("c").unwrap(), None);
    }
}

#[cfg(test)]
mod effective_tests {
    use super::*;

    #[test]
    fn a_key_names_the_source_whose_value_won() {
        let env = [("APP_ISTER_SERVER_NAME".to_string(), "node-b".to_string()), ("HOME".to_string(), "/h".to_string())];
        let config = Config::with_defaults(env).unwrap();
        let all = config.effective("app.ister.", "APP_ISTER_", &["spring.datasource.url", "no.such.key"]);
        let find = |name: &str| all.iter().find(|entry| entry.name == name).cloned();

        let name = find("app.ister.server.name").unwrap();
        assert_eq!((name.value.as_str(), name.source.as_str()), ("node-b", ENVIRONMENT));
        assert_eq!(find("APP_ISTER_SERVER_NAME").unwrap().value, "node-b");
        assert_eq!(find("app.ister.cluster.name").unwrap().source, "default (core.yaml)");
        assert!(find("spring.datasource.url").is_some());
        assert!(find("no.such.key").is_none());
        assert!(find("HOME").is_none());
        assert!(all.windows(2).all(|pair| pair[0].name < pair[1].name));
    }
}
