//! Where PC games keep their saves, from the community-maintained
//! [Ludusavi manifest](https://github.com/mtkennerly/ludusavi-manifest) (compiled from
//! PCGamingWiki). The ~10 MB YAML is downloaded at most once per refresh interval, kept in the
//! cache store under `ludusavi/manifest.yaml`, and reduced to two small in-memory indexes
//! (Steam app id → entry, normalized title → entry); the full document is dropped after
//! parsing.
//!
//! Matching is strict on purpose: a Steam app id, or an exact match on the normalized title.
//! Fuzzy matching would snapshot the wrong folders, which is worse than no snapshot: the admin
//! can always set the paths by hand.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::config::LudusaviConfig;
use crate::game::save_paths::SavePath;
use crate::http;

/// The key of the manifest in the cache store.
pub const CACHE_KEY: &str = "ludusavi/manifest.yaml";
/// The content type the manifest is stored with.
pub const CONTENT_TYPE: &str = "application/x-yaml";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// ~10 MB on a slow link.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const ACCEPT: &str = "text/plain, application/x-yaml, */*";
/// How long an unavailable manifest is not asked for again.
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(15 * 60);
const OS_VALUES: [&str; 3] = ["windows", "linux", "mac"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MatchedBy {
    SteamId,
    Title,
    None,
}

impl MatchedBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SteamId => "STEAM_ID",
            Self::Title => "TITLE",
            Self::None => "NONE",
        }
    }
}

/// One manifest entry, reduced to what the save sync needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub save_paths: Vec<SavePath>,
    pub steam_cloud: bool,
    pub steam_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub entry: Option<Arc<Entry>>,
    pub matched_by: MatchedBy,
}

impl Match {
    pub const NONE: Match = Match { entry: None, matched_by: MatchedBy::None };
}

#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("Ludusavi manifest is not a mapping")]
    NotAMapping,
    #[error("Ludusavi manifest is not readable YAML: {0}")]
    Yaml(#[from] serde_yaml_ng::Error),
}

/// The two lookups the manifest is reduced to.
#[derive(Debug, Clone)]
pub struct Index {
    pub by_steam_id: HashMap<i64, Arc<Entry>>,
    pub by_title: HashMap<String, Arc<Entry>>,
    loaded_at: SystemTime,
}

impl Index {
    fn empty(loaded_at: SystemTime) -> Self {
        Self { by_steam_id: HashMap::new(), by_title: HashMap::new(), loaded_at }
    }

    fn find(&self, steam_app_id: Option<i64>, title: Option<&str>) -> Match {
        if let Some(entry) = steam_app_id.and_then(|id| self.by_steam_id.get(&id)) {
            return Match { entry: Some(entry.clone()), matched_by: MatchedBy::SteamId };
        }
        if let Some(entry) = title.and_then(|title| self.by_title.get(&normalize(title))) {
            return Match { entry: Some(entry.clone()), matched_by: MatchedBy::Title };
        }
        Match::NONE
    }
}

/// What the stored copy of the manifest is known by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredManifest {
    /// When it was written; a store that cannot tell makes the copy count as stale.
    pub last_modified: Option<SystemTime>,
}

/// Where the downloaded manifest is kept between restarts and shared between nodes: the cache
/// store, under [`CACHE_KEY`].
#[async_trait]
pub trait ManifestStore: Send + Sync {
    /// `None` when no manifest is stored.
    async fn stat(&self) -> anyhow::Result<Option<StoredManifest>>;
    async fn read(&self) -> anyhow::Result<Vec<u8>>;
    /// Replaces the stored manifest; content type [`CONTENT_TYPE`].
    async fn write(&self, manifest: &[u8]) -> anyhow::Result<()>;
}

/// The manifest as a file under a directory on this machine.
#[derive(Debug, Clone)]
pub struct DirectoryManifestStore {
    root: PathBuf,
}

impl DirectoryManifestStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn path(&self) -> PathBuf {
        self.root.join(CACHE_KEY)
    }
}

#[async_trait]
impl ManifestStore for DirectoryManifestStore {
    async fn stat(&self) -> anyhow::Result<Option<StoredManifest>> {
        match tokio::fs::metadata(self.path()).await {
            Ok(metadata) => Ok(Some(StoredManifest { last_modified: metadata.modified().ok() })),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    async fn read(&self) -> anyhow::Result<Vec<u8>> {
        Ok(tokio::fs::read(self.path()).await?)
    }

    async fn write(&self, manifest: &[u8]) -> anyhow::Result<()> {
        let path = self.path();
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        // A reader must never see half a manifest.
        let staged = path.with_extension(format!("yaml.{}.tmp", uuid::Uuid::new_v4()));
        tokio::fs::write(&staged, manifest).await?;
        if let Err(error) = tokio::fs::rename(&staged, &path).await {
            let _ = tokio::fs::remove_file(&staged).await;
            return Err(error.into());
        }
        Ok(())
    }
}

pub struct LudusaviManifest {
    client: reqwest::Client,
    store: Arc<dyn ManifestStore>,
    manifest_url: String,
    refresh_interval: Duration,
    enabled: bool,
    index: Mutex<Option<Arc<Index>>>,
    /// Held by the one caller that loads the manifest.
    loading: tokio::sync::Mutex<()>,
}

impl LudusaviManifest {
    pub fn new(config: &LudusaviConfig, store: Arc<dyn ManifestStore>) -> Self {
        Self {
            client: http::client(CONNECT_TIMEOUT, DOWNLOAD_TIMEOUT, Some(ACCEPT)),
            store,
            manifest_url: config.manifest_url.clone(),
            refresh_interval: config.refresh_interval,
            enabled: config.enabled,
            index: Mutex::new(None),
            loading: tokio::sync::Mutex::new(()),
        }
    }

    /// The manifest entry for a game: by Steam app id when known, else by exact normalized
    /// title. Never fails: an unavailable manifest matches nothing.
    pub async fn find(&self, steam_app_id: Option<i64>, title: Option<&str>) -> Match {
        if !self.enabled {
            return Match::NONE;
        }
        match self.current_index().await {
            Some(index) => index.find(steam_app_id, title),
            None => Match::NONE,
        }
    }

    async fn current_index(&self) -> Option<Arc<Index>> {
        if let Some(index) = self.fresh_index() {
            return Some(index);
        }
        let _loading = self.loading.lock().await;
        if let Some(index) = self.fresh_index() {
            return Some(index);
        }
        // While the manifest loads, other lookups get an empty index instead of queueing up
        // behind a download of minutes. Should this load never finish (its task dropped), the
        // previous index comes back, so the next lookup tries again.
        let mut placeholder = Placeholder { slot: &self.index, previous: Some(self.index_slot().clone()) };
        self.set_index(Index::empty(SystemTime::now()));
        let loaded = self.load().await;
        placeholder.previous = None;
        match loaded {
            Ok(index) => Some(self.set_index(index)),
            Err(error) => {
                tracing::warn!("Ludusavi manifest unavailable: {error:#}");
                // Keep an empty index for a short while so a flapping download does not hammer
                // the source.
                let now = SystemTime::now();
                let loaded_at = now
                    .checked_sub(self.refresh_interval)
                    .and_then(|at| at.checked_add(RETRY_AFTER_FAILURE))
                    .unwrap_or(now);
                self.set_index(Index::empty(loaded_at));
                None
            }
        }
    }

    fn fresh_index(&self) -> Option<Arc<Index>> {
        let index = self.index_slot().clone()?;
        self.is_fresh(index.loaded_at, SystemTime::now()).then_some(index)
    }

    fn is_fresh(&self, since: SystemTime, now: SystemTime) -> bool {
        since.checked_add(self.refresh_interval).is_some_and(|until| until > now)
    }

    fn index_slot(&self) -> std::sync::MutexGuard<'_, Option<Arc<Index>>> {
        // A poisoned lock only means another caller panicked between two assignments of a
        // pointer; the value is still usable.
        self.index.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn set_index(&self, index: Index) -> Arc<Index> {
        let index = Arc::new(index);
        *self.index_slot() = Some(index.clone());
        index
    }

    async fn load(&self) -> anyhow::Result<Index> {
        let cached = self.store.stat().await?;
        let now = SystemTime::now();
        let fresh = cached.and_then(|cached| cached.last_modified).is_some_and(|at| self.is_fresh(at, now));
        if !fresh {
            if let Some(downloaded) = self.download().await {
                self.store.write(&downloaded).await?;
                return parse_off_the_runtime(downloaded).await;
            }
            if cached.is_none() {
                anyhow::bail!("no cached manifest and the download failed");
            }
            tracing::warn!("Using the stale cached Ludusavi manifest");
        }
        parse_off_the_runtime(self.store.read().await?).await
    }

    /// `None` for any failure and for an empty answer.
    async fn download(&self) -> Option<Vec<u8>> {
        tracing::info!("Downloading Ludusavi manifest from {}", self.manifest_url);
        let result = async {
            let response = self.client.get(&self.manifest_url).send().await?.error_for_status()?;
            response.bytes().await
        }
        .await;
        match result {
            Ok(body) if body.is_empty() => None,
            Ok(body) => Some(body.to_vec()),
            Err(error) => {
                tracing::warn!("Ludusavi manifest download failed: {error}");
                None
            }
        }
    }

    #[cfg(test)]
    fn age_index(&self, by: Duration) {
        let mut slot = self.index_slot();
        let current = slot.as_ref().expect("an index is loaded");
        let aged = Index { loaded_at: current.loaded_at - by, ..(**current).clone() };
        *slot = Some(Arc::new(aged));
    }
}

/// Puts the previous index back when a load is abandoned halfway.
struct Placeholder<'a> {
    slot: &'a Mutex<Option<Arc<Index>>>,
    previous: Option<Option<Arc<Index>>>,
}

impl Drop for Placeholder<'_> {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            *self.slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = previous;
        }
    }
}

/// Parsing ten megabytes of YAML takes long enough to stall every other task on the thread.
async fn parse_off_the_runtime(manifest: Vec<u8>) -> anyhow::Result<Index> {
    Ok(tokio::task::spawn_blocking(move || parse(&manifest)).await??)
}

/// Lowercase, trademark signs and punctuation gone, "&" as "and", single spaces, no leading
/// article.
pub fn normalize(title: &str) -> String {
    let lowered = title
        .to_lowercase()
        .replace(['™', '®', '©'], "")
        .replace('&', " and ")
        .replace(['\'', '’'], "");
    let mut normalized = String::with_capacity(lowered.len());
    let mut pending_space = false;
    for c in lowered.nfkd().filter(|c| !is_combining_mark(*c)) {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if pending_space && !normalized.is_empty() {
                normalized.push(' ');
            }
            pending_space = false;
            normalized.push(c);
        } else {
            pending_space = true;
        }
    }
    match normalized.strip_prefix("the ") {
        Some(without_article) => without_article.to_string(),
        None => normalized,
    }
}

/// Reduces the manifest to the two lookups. An alias resolves to the entry it names; of two
/// games with the same Steam id or the same normalized title the first one stays.
pub fn parse(yaml: &[u8]) -> Result<Index, ManifestError> {
    let Node::Map(games) = serde_yaml_ng::from_slice::<Node>(yaml)? else {
        return Err(ManifestError::NotAMapping);
    };
    let mut by_steam_id: HashMap<i64, Arc<Entry>> = HashMap::new();
    let mut by_title: HashMap<String, Arc<Entry>> = HashMap::new();
    let mut aliases: Vec<(&str, &str)> = Vec::new();
    for (name, body) in &games {
        let (Node::Str(name), Node::Map(body)) = (name, body) else {
            continue;
        };
        if let Some(Node::Str(target)) = get(body, "alias") {
            aliases.push((name, target));
        } else {
            let entry = Arc::new(to_entry(name, body));
            if let Some(steam_id) = entry.steam_id {
                by_steam_id.entry(steam_id).or_insert_with(|| entry.clone());
            }
            by_title.entry(normalize(name)).or_insert(entry);
        }
    }
    for (name, target) in aliases {
        if let Some(entry) = by_title.get(&normalize(target)).cloned() {
            by_title.entry(normalize(name)).or_insert(entry);
        }
    }
    tracing::info!("Ludusavi manifest indexed: {} games, {} with a Steam id", by_title.len(), by_steam_id.len());
    Ok(Index { by_steam_id, by_title, loaded_at: SystemTime::now() })
}

fn to_entry(name: &str, body: &[(Node, Node)]) -> Entry {
    let mut save_paths = Vec::new();
    if let Some(Node::Map(files)) = get(body, "files") {
        for (path, constraints) in files {
            if let Node::Str(path) = path {
                save_paths.extend(paths_of(path, constraints));
            }
        }
    }
    let steam_id = match get(body, "steam") {
        Some(Node::Map(steam)) => match get(steam, "id") {
            Some(Node::Int(id)) => Some(*id),
            Some(Node::Float(id)) => Some(*id as i64),
            _ => None,
        },
        _ => None,
    };
    let steam_cloud = matches!(get(body, "cloud"), Some(Node::Map(cloud)) if matches!(get(cloud, "steam"), Some(Node::Bool(true))));
    Entry { name: name.to_string(), save_paths, steam_cloud, steam_id }
}

/// One [`SavePath`] per OS a save-tagged manifest path applies to; nothing for config-only
/// paths.
fn paths_of(path: &str, constraints: &Node) -> Vec<SavePath> {
    let constraints: &[(Node, Node)] = match constraints {
        Node::Map(constraints) => constraints,
        _ => &[],
    };
    if !is_save(constraints) {
        return Vec::new();
    }
    os_values(constraints).into_iter().map(|os| SavePath::new(path, os)).collect()
}

/// Entries tagged `save` (or untagged: Ludusavi backs those up too); config-only ones are
/// skipped.
fn is_save(constraints: &[(Node, Node)]) -> bool {
    match get(constraints, "tags") {
        Some(Node::Seq(tags)) if !tags.is_empty() => {
            tags.iter().any(|tag| matches!(tag, Node::Str(tag) if tag.eq_ignore_ascii_case("save")))
        }
        _ => true,
    }
}

/// The operating systems a path applies to: one per `when` clause naming an OS, a single
/// `None` (any) when no clause constrains the OS. Clauses that only name a store are "any OS".
fn os_values(constraints: &[(Node, Node)]) -> Vec<Option<&'static str>> {
    let clauses = match get(constraints, "when") {
        Some(Node::Seq(clauses)) if !clauses.is_empty() => clauses,
        _ => return vec![None],
    };
    let mut result = Vec::new();
    for clause in clauses {
        let Some(os) = clause_os(clause) else {
            return vec![None]; // one unconstrained clause makes the path "any OS"
        };
        if !result.contains(&Some(os)) {
            result.push(Some(os));
        }
    }
    result
}

/// The known OS a `when` clause names, or `None` when it names none (or an unknown one).
fn clause_os(clause: &Node) -> Option<&'static str> {
    let Node::Map(clause) = clause else { return None };
    let Some(Node::Str(value)) = get(clause, "os") else { return None };
    let os = value.to_lowercase();
    OS_VALUES.into_iter().find(|known| *known == os)
}

fn get<'a>(map: &'a [(Node, Node)], key: &str) -> Option<&'a Node> {
    map.iter().find(|(candidate, _)| matches!(candidate, Node::Str(candidate) if candidate == key)).map(|(_, value)| value)
}

/// A YAML document as far as the manifest needs it. A mapping keeps the order of the document;
/// a text key that occurs twice keeps its first place and gets the last value.
#[derive(Debug)]
enum Node {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Seq(Vec<Node>),
    Map(Vec<(Node, Node)>),
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(NodeVisitor)
    }
}

struct NodeVisitor;

impl<'de> Visitor<'de> for NodeVisitor {
    type Value = Node;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a YAML value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Node, E> {
        Ok(Node::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Node, E> {
        Ok(Node::Int(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Node, E> {
        Ok(i64::try_from(value).map_or(Node::Float(value as f64), Node::Int))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Node, E> {
        Ok(Node::Float(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<Node, E> {
        Ok(Node::Str(value.to_string()))
    }

    fn visit_string<E>(self, value: String) -> Result<Node, E> {
        Ok(Node::Str(value))
    }

    fn visit_unit<E>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }

    fn visit_none<E>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Node, D::Error> {
        Node::deserialize(deserializer)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(Node::Seq(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
        let mut entries: Vec<(Node, Node)> = Vec::new();
        let mut places: HashMap<String, usize> = HashMap::new();
        while let Some((key, value)) = map.next_entry::<Node, Node>()? {
            if let Node::Str(text) = &key {
                if let Some(place) = places.get(text) {
                    entries[*place].1 = value;
                    continue;
                }
                places.insert(text.clone(), entries.len());
            }
            entries.push((key, value));
        }
        Ok(Node::Map(entries))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::game::save_paths;

    const MANIFEST: &str = "\
Stardew Valley:
  files:
    <winAppData>/StardewValley/Saves:
      tags: [save]
      when:
        - os: windows
    <xdgConfig>/StardewValley/Saves:
      tags: [save]
      when:
        - os: linux
    <winAppData>/StardewValley/startup_preferences:
      tags: [config]
  steam:
    id: 413150
  cloud:
    steam: true
Celeste™:
  files:
    <base>/Saves:
      tags: [save]
  steam:
    id: 504230
Celeste Classic:
  alias: Celeste™
The Witness:
  files:
    <winAppData>/The Witness:
      when:
        - store: steam
";

    const HOUR: Duration = Duration::from_secs(3600);
    const DAY: Duration = Duration::from_secs(24 * 3600);

    struct Fixture {
        server: MockServer,
        cache_root: tempfile::TempDir,
    }

    impl Fixture {
        async fn new() -> Self {
            Self { server: MockServer::start().await, cache_root: tempfile::tempdir().unwrap() }
        }

        /// A service that asks the mock server instead of GitHub.
        fn service(&self, refresh_hours: u32, enabled: bool) -> LudusaviManifest {
            LudusaviManifest::new(
                &LudusaviConfig {
                    manifest_url: format!("{}/manifest.yaml", self.server.uri()),
                    refresh_interval: refresh_hours * HOUR,
                    enabled,
                },
                Arc::new(DirectoryManifestStore::new(self.cache_root.path())),
            )
        }

        /// Any request beyond the one expected here fails the test when the server is verified.
        async fn expect_download(&self, answer: ResponseTemplate) {
            Mock::given(method("GET")).and(path("/manifest.yaml")).respond_with(answer).expect(1).mount(&self.server).await;
        }

        fn cached_manifest(&self) -> PathBuf {
            self.cache_root.path().join(CACHE_KEY)
        }

        fn cache(&self, manifest: &str, age: Duration) {
            let path = self.cached_manifest();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, manifest).unwrap();
            set_age(&path, age);
        }

        async fn requests(&self) -> usize {
            self.server.received_requests().await.unwrap().len()
        }
    }

    fn set_age(path: &Path, age: Duration) {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    }

    fn ok(body: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_raw(body.as_bytes().to_vec(), "text/plain")
    }

    // ---- parse: the index ----

    #[test]
    fn indexes_by_steam_id_and_normalized_title() {
        let index = parse(MANIFEST.as_bytes()).unwrap();
        let stardew = &index.by_steam_id[&413150];
        assert_eq!(stardew.name, "Stardew Valley");
        assert!(stardew.steam_cloud);
        assert_eq!(
            stardew.save_paths,
            vec![
                SavePath::new("<winAppData>/StardewValley/Saves", Some("windows")),
                SavePath::new("<xdgConfig>/StardewValley/Saves", Some("linux")),
            ],
            "config-only entries are skipped"
        );
        assert_eq!(Some(stardew), index.by_title.get("stardew valley"));
    }

    #[test]
    fn trademark_signs_articles_and_aliases_normalize() {
        let index = parse(MANIFEST.as_bytes()).unwrap();
        assert_eq!(index.by_title["celeste"].name, "Celeste™");
        assert_eq!(index.by_title[&normalize("Celeste Classic")].name, "Celeste™", "alias");
        let witness = &index.by_title[&normalize("The Witness")];
        assert_eq!(witness.name, "The Witness");
        assert_eq!(witness.save_paths.len(), 1);
        assert_eq!(witness.save_paths[0].os, None, "a store-only constraint is any OS");
        assert_eq!(normalize("The Witness"), "witness");
        assert_eq!(normalize("Tomb Raider & Co. 2™"), "tomb raider and co 2");
    }

    #[test]
    fn normalize_strips_accents_apostrophes_and_copyright() {
        assert_eq!(normalize("Pokémon© Rouge"), "pokemon rouge");
        assert_eq!(normalize("Demon's Souls"), "demons souls");
        assert_eq!(normalize("Demon’s   Souls"), "demons souls");
        assert_eq!(normalize("™"), "");
        assert_eq!(normalize("Theatre"), "theatre", "only a whole 'the ' article is dropped");
    }

    #[test]
    fn parse_rejects_anything_but_a_mapping() {
        assert!(matches!(parse(b"- a\n- b\n"), Err(ManifestError::NotAMapping)));
        assert!(matches!(parse(b""), Err(ManifestError::NotAMapping)));
        assert!(matches!(parse(b"a: [unclosed"), Err(ManifestError::Yaml(_))));
    }

    #[test]
    fn parse_skips_malformed_entries_and_dangling_aliases() {
        let yaml = "\
Scalar Game: just a string
12345:
  files:
    <base>/x: {}
Ghost Alias:
  alias: Does Not Exist
Real Game:
  files:
    <base>/saves: {}
  steam:
    id: \"not-a-number\"
  cloud:
    steam: false
Same Steam Id Twice:
  files:
    <base>/a: {}
  steam:
    id: 77
Same Steam Id Again:
  steam:
    id: 77
";
        let index = parse(yaml.as_bytes()).unwrap();
        assert!(!index.by_title.contains_key("scalar game"));
        assert!(!index.by_title.contains_key("12345"), "non-string keys are ignored");
        assert!(!index.by_title.contains_key("ghost alias"));
        let real = &index.by_title["real game"];
        assert_eq!(real.steam_id, None, "a non-numeric steam id is ignored");
        assert!(!real.steam_cloud);
        assert_eq!(real.save_paths, vec![SavePath::new("<base>/saves", None)], "untagged paths count as saves");
        assert_eq!(index.by_steam_id[&77].name, "Same Steam Id Twice", "first entry wins on a duplicate steam id");
        assert_eq!(index.by_steam_id.len(), 1);
    }

    #[test]
    fn parse_expands_os_constraints_per_clause() {
        let yaml = "\
Multi OS:
  files:
    <home>/saves:
      tags: [save, config]
      when:
        - os: windows
        - os: Mac
        - os: windows
    <home>/weird:
      when:
        - os: amiga
    <home>/mixed:
      when:
        - os: linux
        - store: gog
    <home>/empty-when:
      when: []
    <home>/not-a-map: 42
";
        let index = parse(yaml.as_bytes()).unwrap();
        let paths = &index.by_title["multi os"].save_paths;
        let of = |path: &str| paths.iter().filter(|p| p.path == path).cloned().collect::<Vec<_>>();
        assert!(paths.contains(&SavePath::new("<home>/saves", Some("windows"))));
        assert!(paths.contains(&SavePath::new("<home>/saves", Some("mac"))), "os values are lowercased");
        assert_eq!(of("<home>/saves").len(), 2, "duplicate os deduplicated");
        assert!(paths.contains(&SavePath::new("<home>/weird", None)), "an unknown os is 'any'");
        assert_eq!(of("<home>/mixed"), vec![SavePath::new("<home>/mixed", None)], "one unconstrained clause makes the path any-OS");
        assert!(paths.contains(&SavePath::new("<home>/empty-when", None)));
        assert!(paths.contains(&SavePath::new("<home>/not-a-map", None)), "non-map constraints are treated as unconstrained");
    }

    /// A key written twice is not a reason to lose the whole manifest.
    #[test]
    fn a_duplicate_key_keeps_its_place_and_takes_the_last_value() {
        let yaml = "\
Twice:
  steam:
    id: 1
Other:
  steam:
    id: 3
Twice:
  files:
    <base>/second: {}
  steam:
    id: 2
";
        let index = parse(yaml.as_bytes()).unwrap();
        assert_eq!(index.by_title["twice"].steam_id, Some(2));
        assert_eq!(index.by_title["twice"].save_paths, vec![SavePath::new("<base>/second", None)]);
        assert!(!index.by_steam_id.contains_key(&1));
        assert_eq!(index.by_title.len(), 2);
    }

    /// The manifest the black-box suite's fake outside world serves.
    #[test]
    fn reads_the_manifest_of_the_contract_suite() {
        let index = parse(b"Portable:\n  files:\n    <winAppData>/Portable/saves:\n      tags: [save]\n").unwrap();
        let portable = &index.by_title["portable"];
        assert_eq!(portable.name, "Portable");
        assert_eq!(portable.save_paths, vec![SavePath::new("<winAppData>/Portable/saves", None)]);
        assert_eq!(portable.steam_id, None);
        assert!(!portable.steam_cloud);
        assert_eq!(save_paths::to_json(&portable.save_paths), r#"[{"path":"<winAppData>/Portable/saves","os":null}]"#);
    }

    // ---- find: download, cache, refresh, failures ----

    #[tokio::test]
    async fn disabled_never_downloads_or_reads() {
        let fixture = Fixture::new().await;
        fixture.cache(MANIFEST, Duration::ZERO);
        let subject = fixture.service(168, false);

        assert_eq!(subject.find(Some(413150), Some("Stardew Valley")).await, Match::NONE);

        assert_eq!(fixture.requests().await, 0);
        assert!(subject.index_slot().is_none(), "the stored manifest was not read either");
    }

    #[tokio::test]
    async fn downloads_once_caches_under_ludusavi_and_matches_by_steam_id_first() {
        let fixture = Fixture::new().await;
        let subject = fixture.service(168, true);
        fixture.expect_download(ok(MANIFEST)).await;

        let by_steam = subject.find(Some(413150), Some("Some Other Title")).await;
        let by_title = subject.find(None, Some("The Celeste Classic")).await;
        let wrong_steam_falls_back_to_title = subject.find(Some(999), Some("stardew  valley™")).await;
        let none = subject.find(Some(999), Some("Nothing Here")).await;
        let no_title = subject.find(None, None).await;

        assert_eq!(by_steam.matched_by, MatchedBy::SteamId);
        assert_eq!(by_steam.entry.unwrap().name, "Stardew Valley");
        assert_eq!(by_title.matched_by, MatchedBy::Title);
        assert_eq!(by_title.entry.unwrap().name, "Celeste™", "alias resolves to its target");
        assert_eq!(wrong_steam_falls_back_to_title.matched_by, MatchedBy::Title);
        assert_eq!(wrong_steam_falls_back_to_title.entry.unwrap().name, "Stardew Valley");
        assert_eq!(none, Match::NONE);
        assert_eq!(no_title, Match::NONE);
        fixture.server.verify().await;
        assert_eq!(
            fs::read_to_string(fixture.cached_manifest()).unwrap(),
            MANIFEST,
            "cached in the cache store under ludusavi/"
        );
        assert!(fixture.cached_manifest().ends_with("ludusavi/manifest.yaml"));
        assert_eq!(fs::read_dir(fixture.cached_manifest().parent().unwrap()).unwrap().count(), 1, "nothing staged is left");
    }

    #[tokio::test]
    async fn the_download_names_the_server_and_what_it_accepts() {
        let fixture = Fixture::new().await;
        let subject = fixture.service(168, true);
        Mock::given(method("GET"))
            .and(path("/manifest.yaml"))
            .and(header("User-Agent", http::USER_AGENT))
            .respond_with(ok(MANIFEST))
            .expect(1)
            .mount(&fixture.server)
            .await;

        assert_eq!(subject.find(Some(504230), None).await.matched_by, MatchedBy::SteamId);
        fixture.server.verify().await;
        let request = &fixture.server.received_requests().await.unwrap()[0];
        assert_eq!(request.headers.get("Accept").unwrap(), "text/plain, application/x-yaml, */*");
    }

    #[tokio::test]
    async fn fresh_cached_manifest_is_read_without_downloading() {
        let fixture = Fixture::new().await;
        fixture.cache(MANIFEST, Duration::ZERO);
        let subject = fixture.service(168, true);

        let found = subject.find(Some(504230), None).await;

        assert_eq!(found.matched_by, MatchedBy::SteamId);
        assert_eq!(found.entry.unwrap().name, "Celeste™");
        assert_eq!(fixture.requests().await, 0);
    }

    #[tokio::test]
    async fn stale_cached_manifest_is_refreshed_and_overwritten() {
        let fixture = Fixture::new().await;
        fixture.cache("Old Game:\n  files:\n    <base>/old: {}\n", 30 * DAY);
        let subject = fixture.service(24, true);
        fixture.expect_download(ok(MANIFEST)).await;

        assert_eq!(subject.find(None, Some("Old Game")).await, Match::NONE);
        assert_eq!(subject.find(Some(413150), None).await.matched_by, MatchedBy::SteamId);
        fixture.server.verify().await;
        assert_eq!(fs::read_to_string(fixture.cached_manifest()).unwrap(), MANIFEST);
    }

    #[tokio::test]
    async fn stale_cache_is_used_when_the_download_fails() {
        let fixture = Fixture::new().await;
        fixture.cache(MANIFEST, 30 * DAY);
        let subject = fixture.service(24, true);
        fixture.expect_download(ResponseTemplate::new(503)).await;

        let found = subject.find(Some(413150), None).await;

        assert_eq!(found.matched_by, MatchedBy::SteamId);
        assert_eq!(found.entry.unwrap().name, "Stardew Valley");
        fixture.server.verify().await;
    }

    #[tokio::test]
    async fn no_cache_and_failed_download_gives_none_and_does_not_hammer_the_source() {
        let fixture = Fixture::new().await;
        let subject = fixture.service(168, true);
        fixture.expect_download(ResponseTemplate::new(404)).await;

        assert_eq!(subject.find(Some(413150), Some("Stardew Valley")).await, Match::NONE);
        // The empty index is kept for a while: a second lookup must not download again.
        assert_eq!(subject.find(Some(413150), Some("Stardew Valley")).await, Match::NONE);

        fixture.server.verify().await;
        assert!(!fixture.cached_manifest().exists());
    }

    /// After a failure the source is asked again a quarter of an hour later, not a whole
    /// refresh interval later.
    #[tokio::test]
    async fn an_unavailable_manifest_is_tried_again_after_a_quarter_of_an_hour() {
        let fixture = Fixture::new().await;
        let subject = fixture.service(168, true);
        Mock::given(path("/manifest.yaml"))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .expect(1)
            .mount(&fixture.server)
            .await;
        assert_eq!(subject.find(Some(413150), None).await, Match::NONE);

        subject.age_index(Duration::from_secs(14 * 60));
        assert_eq!(subject.find(Some(413150), None).await, Match::NONE);
        assert_eq!(fixture.requests().await, 1);

        Mock::given(path("/manifest.yaml")).respond_with(ok(MANIFEST)).expect(1).mount(&fixture.server).await;
        subject.age_index(Duration::from_secs(2 * 60));
        assert_eq!(subject.find(Some(413150), None).await.matched_by, MatchedBy::SteamId);
        fixture.server.verify().await;
    }

    #[tokio::test]
    async fn empty_download_body_counts_as_failure() {
        let fixture = Fixture::new().await;
        let subject = fixture.service(168, true);
        fixture.expect_download(ResponseTemplate::new(200)).await;

        assert_eq!(subject.find(Some(413150), None).await, Match::NONE);

        fixture.server.verify().await;
        assert!(!fixture.cached_manifest().exists());
    }

    #[tokio::test]
    async fn unparseable_download_gives_none_without_failing() {
        let fixture = Fixture::new().await;
        let subject = fixture.service(168, true);
        fixture.expect_download(ok("- not\n- a mapping\n")).await;

        assert_eq!(subject.find(None, Some("Stardew Valley")).await, Match::NONE);

        fixture.server.verify().await;
        assert!(fixture.cached_manifest().exists(), "the bytes were cached before parsing failed");
    }

    #[tokio::test]
    async fn expired_in_memory_index_is_reloaded() {
        let fixture = Fixture::new().await;
        let subject = fixture.service(1, true);
        Mock::given(path("/manifest.yaml"))
            .respond_with(ok(MANIFEST))
            .up_to_n_times(1)
            .expect(1)
            .mount(&fixture.server)
            .await;
        assert_eq!(subject.find(Some(413150), None).await.matched_by, MatchedBy::SteamId);
        assert_eq!(subject.index_slot().as_ref().unwrap().by_steam_id.len(), 2);

        // Age the in-memory index past the refresh interval and the cached file along with it.
        subject.age_index(3 * HOUR);
        set_age(&fixture.cached_manifest(), 3 * HOUR);
        fixture.expect_download(ok("New Game:\n  files:\n    <base>/new: {}\n  steam:\n    id: 1\n")).await;

        let found = subject.find(Some(1), None).await;

        assert_eq!(found.entry.unwrap().name, "New Game");
        assert_eq!(subject.find(Some(413150), None).await, Match::NONE, "the old entries are gone");
        fixture.server.verify().await;
    }

    /// A lookup that arrives while the manifest loads is not kept waiting for it.
    #[tokio::test]
    async fn a_lookup_during_the_load_matches_nothing_and_an_abandoned_load_is_started_again() {
        let fixture = Fixture::new().await;
        let subject = Arc::new(fixture.service(168, true));
        Mock::given(path("/manifest.yaml"))
            .respond_with(ok(MANIFEST).set_delay(Duration::from_secs(30)))
            .up_to_n_times(1)
            .mount(&fixture.server)
            .await;
        let loading = tokio::spawn({
            let subject = subject.clone();
            async move { subject.find(Some(413150), None).await }
        });
        while fixture.requests().await == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        assert_eq!(subject.find(Some(413150), None).await, Match::NONE);

        loading.abort();
        assert!(loading.await.unwrap_err().is_cancelled());
        fixture.expect_download(ok(MANIFEST)).await;
        assert_eq!(subject.find(Some(413150), None).await.matched_by, MatchedBy::SteamId);
    }

    #[test]
    fn save_paths_of_a_match_serialize_with_placeholders_intact() {
        let index = parse(MANIFEST.as_bytes()).unwrap();
        let stardew = &index.by_steam_id[&413150];
        let json = save_paths::to_json(&stardew.save_paths);
        assert!(json.contains("<winAppData>/StardewValley/Saves"));
        assert_eq!(save_paths::from_json(Some(&json)), stardew.save_paths);
    }

    #[tokio::test]
    async fn the_directory_store_tells_a_missing_manifest_from_a_stored_one() {
        let root = tempfile::tempdir().unwrap();
        let store = DirectoryManifestStore::new(root.path());
        assert_eq!(store.stat().await.unwrap(), None);

        store.write(b"a: {}\n").await.unwrap();

        let stored = store.stat().await.unwrap().unwrap();
        assert!(stored.last_modified.unwrap().elapsed().unwrap() < Duration::from_secs(60));
        assert_eq!(store.read().await.unwrap(), b"a: {}\n");
        assert_eq!(store.path(), root.path().join("ludusavi/manifest.yaml"));
    }
}
