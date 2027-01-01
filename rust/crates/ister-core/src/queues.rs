//! The directory-scoped queue names (`<base>.<directoryName>`) a node consumes.
//!
//! Two shapes exist. A plain disk event is consumed for the node's own directories plus its
//! cache directory: those always run on the owner, because they need the file on local disk.
//! A heavy job family ([`HelperJob`]) is consumed for the same set, minus the own directories
//! when the owner offloads that job, plus every helper disk configured for it: a helper node
//! reads the source over HTTP, so it can serve directories it does not own. The cache directory
//! is always included, offloaded or not: podcast downloads live there and no other node declares
//! that name, so nobody else could pick those messages up.

use std::collections::BTreeSet;

use ister_config::{Config, ConfigError};
use ister_wire::EventType;

/// A family of heavy work a helper node can take over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HelperJob {
    Transcode,
    DetectSegments,
    Subtitles,
}

impl HelperJob {
    pub const ALL: [HelperJob; 3] = [HelperJob::Transcode, HelperJob::DetectSegments, HelperJob::Subtitles];

    pub fn name(self) -> &'static str {
        match self {
            HelperJob::Transcode => "TRANSCODE",
            HelperJob::DetectSegments => "DETECT_SEGMENTS",
            HelperJob::Subtitles => "SUBTITLES",
        }
    }

    /// Spring's relaxed enum binding: case and `-`/`_` do not matter.
    pub fn parse(text: &str) -> Option<Self> {
        let wanted = ister_config::relaxed(text);
        Self::ALL.into_iter().find(|job| ister_config::relaxed(job.name()) == wanted)
    }

    /// The events of this family.
    pub fn events(self) -> &'static [EventType] {
        match self {
            HelperJob::Transcode => &[EventType::TranscodeRequested, EventType::TranscodePassRequested],
            HelperJob::DetectSegments => &[EventType::DetectSegments],
            HelperJob::Subtitles => &[EventType::SubtitleExtractRequested],
        }
    }
}

/// `app.ister.helper.*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperProperties {
    /// Directories (by `directory_entity.name`) owned by other nodes that this node helps with,
    /// each with its own job set (empty = the node-wide default).
    pub disks: Vec<(String, BTreeSet<HelperJob>)>,
    /// Default job families for every helper disk without its own.
    pub jobs: BTreeSet<HelperJob>,
    /// Job families this node does not run for its own directories.
    pub offload_jobs: BTreeSet<HelperJob>,
}

impl Default for HelperProperties {
    fn default() -> Self {
        Self { disks: Vec::new(), jobs: HelperJob::ALL.into_iter().collect(), offload_jobs: BTreeSet::new() }
    }
}

impl HelperProperties {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let mut properties = Self::default();
        for disk in config.list("app.ister.helper.disks") {
            properties.disks.push((disk.string("name")?, jobs(config, &disk.key("jobs"))?));
        }
        if config.non_empty("app.ister.helper.jobs")?.is_some() || config.has_any("app.ister.helper.jobs[") {
            properties.jobs = jobs(config, "app.ister.helper.jobs")?;
        }
        properties.offload_jobs = jobs(config, "app.ister.helper.offload-jobs")?;
        Ok(properties)
    }

    /// Effective job set of a helper disk: its own list, or the node-wide default when empty.
    fn jobs_for<'a>(&'a self, own: &'a BTreeSet<HelperJob>) -> &'a BTreeSet<HelperJob> {
        if own.is_empty() { &self.jobs } else { own }
    }

    pub fn offloads(&self, job: HelperJob) -> bool {
        self.offload_jobs.contains(&job)
    }
}

fn jobs(config: &Config, key: &str) -> Result<BTreeSet<HelperJob>, ConfigError> {
    config
        .strings(key)?
        .into_iter()
        .map(|name| {
            HelperJob::parse(&name).ok_or(ConfigError::Invalid { key: key.to_string(), value: name, expected: "helper job" })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryQueueNames {
    own_directories: Vec<String>,
    helper: HelperProperties,
    /// The deprecated `app.ister.transcoder.disks`.
    legacy_transcoder_disks: Vec<String>,
    shared_cache: bool,
    node_name: String,
    cluster_name: String,
}

impl DirectoryQueueNames {
    pub fn new(
        own_directories: Vec<String>,
        helper: HelperProperties,
        legacy_transcoder_disks: Vec<String>,
        shared_cache: bool,
        node_name: impl Into<String>,
        cluster_name: impl Into<String>,
    ) -> Self {
        Self {
            own_directories,
            helper,
            legacy_transcoder_disks,
            shared_cache,
            node_name: node_name.into(),
            cluster_name: cluster_name.into(),
        }
    }

    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let names = |key: &str| -> Result<Vec<String>, ConfigError> {
            config.list(key).iter().map(|entry| entry.string("name")).collect()
        };
        let this = Self::new(
            names("app.ister.disk.directories")?,
            HelperProperties::from_config(config)?,
            names("app.ister.transcoder.disks")?,
            config.non_empty("app.ister.server.cache-s3-connection")?.is_some(),
            config.string("app.ister.server.name")?,
            config.string("app.ister.cluster.name")?,
        );
        this.log_configuration();
        Ok(this)
    }

    fn log_configuration(&self) {
        if self.uses_legacy_transcoder_disks() {
            tracing::warn!(
                "app.ister.transcoder.disks is deprecated; use app.ister.helper.disks[n].name with \
                 app.ister.helper.jobs=TRANSCODE instead. Treating {:?} as helper disks for TRANSCODE only.",
                self.legacy_transcoder_disks
            );
        }
        for job in HelperJob::ALL {
            let names = self.helper_directory_names(job);
            if !names.is_empty() {
                tracing::info!("This node helps other nodes with {}: {names:?}", job.name());
            }
        }
        if !self.helper.offload_jobs.is_empty() {
            tracing::info!(
                "This node offloads {:?} for its own directories {:?}; those queues are only consumed by helpers",
                self.helper.offload_jobs,
                self.own_directories
            );
        }
    }

    /// Media files without a library directory (podcast downloads) live in this node's cache
    /// directory, so events for them are routed to a cache-directory-scoped queue. With the
    /// cluster-shared S3 cache that is one name for every node configured with it.
    pub fn cache_dir_name(&self) -> String {
        if self.shared_cache { format!("{}-s3-cache", self.cluster_name) } else { self.local_cache_dir_name() }
    }

    /// This node's own cache directory name, shared cache or not.
    pub fn local_cache_dir_name(&self) -> String {
        format!("{}-cache-directory", self.node_name)
    }

    pub fn node_name(&self) -> &str {
        &self.node_name
    }

    pub fn own_directory_names(&self) -> &[String] {
        &self.own_directories
    }

    pub fn helper_properties(&self) -> &HelperProperties {
        &self.helper
    }

    /// Directories owned by other nodes that this node helps with for `job`.
    pub fn helper_directory_names(&self, job: HelperJob) -> Vec<String> {
        let mut names = Vec::new();
        for (name, own) in &self.helper.disks {
            if self.helper.jobs_for(own).contains(&job) {
                push_unique(&mut names, name);
            }
        }
        if job == HelperJob::Transcode {
            for name in &self.legacy_transcoder_disks {
                push_unique(&mut names, name);
            }
        }
        names
    }

    /// All helper disk names regardless of job, for startup validation.
    pub fn all_helper_directory_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for job in HelperJob::ALL {
            for name in self.helper_directory_names(job) {
                push_unique(&mut names, &name);
            }
        }
        names
    }

    /// Directory suffixes this node consumes for `job`: own directories (unless the job is
    /// offloaded, or the legacy transcoder disks list is set, which used to replace the own
    /// directories), the helper disks for the job, and always the cache directory.
    pub fn names_for(&self, job: HelperJob) -> Vec<String> {
        let mut names = Vec::new();
        let legacy_replaces_own = job == HelperJob::Transcode && self.uses_legacy_transcoder_disks();
        if !self.helper.offloads(job) && !legacy_replaces_own {
            for name in &self.own_directories {
                push_unique(&mut names, name);
            }
        }
        for name in self.helper_directory_names(job) {
            push_unique(&mut names, &name);
        }
        push_unique(&mut names, &self.cache_dir_name());
        names
    }

    /// Queue names for a plain (owner-only) directory-scoped event: own directories + cache dir.
    pub fn queues(&self, base: &str) -> Vec<String> {
        let mut names = Vec::new();
        for name in &self.own_directories {
            push_unique(&mut names, name);
        }
        push_unique(&mut names, &self.cache_dir_name());
        names.iter().map(|name| format!("{base}.{name}")).collect()
    }

    /// Queue names for a helper-capable event family.
    pub fn queues_for(&self, base: &str, job: HelperJob) -> Vec<String> {
        self.names_for(job).iter().map(|name| format!("{base}.{name}")).collect()
    }

    fn uses_legacy_transcoder_disks(&self) -> bool {
        !self.legacy_transcoder_disks.is_empty()
    }
}

fn push_unique(names: &mut Vec<String>, name: &str) {
    if !names.iter().any(|existing| existing == name) {
        names.push(name.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NODE: &str = "test-node";
    const CACHE: &str = "test-node-cache-directory";
    const BASE: &str = "app.ister.server.DetectSegments";

    fn names(own: &[&str], helper: HelperProperties, legacy: &[&str]) -> DirectoryQueueNames {
        DirectoryQueueNames::new(
            own.iter().map(|s| s.to_string()).collect(),
            helper,
            legacy.iter().map(|s| s.to_string()).collect(),
            false,
            NODE,
            NODE,
        )
    }

    fn set(jobs: &[HelperJob]) -> BTreeSet<HelperJob> {
        jobs.iter().copied().collect()
    }

    fn scoped(suffixes: &[&str]) -> Vec<String> {
        suffixes.iter().map(|s| format!("{BASE}.{s}")).collect()
    }

    #[test]
    fn plain_queues_are_own_directories_plus_cache_directory() {
        let names = names(&["movies", "tv"], HelperProperties::default(), &[]);
        assert_eq!(names.queues(BASE), scoped(&["movies", "tv", CACHE]));
    }

    #[test]
    fn helper_capable_queues_equal_plain_queues_without_helper_config() {
        let names = names(&["movies"], HelperProperties::default(), &[]);
        assert_eq!(names.queues_for(BASE, HelperJob::DetectSegments), scoped(&["movies", CACHE]));
    }

    #[test]
    fn helper_disks_are_added_for_their_jobs_only() {
        let helper = HelperProperties {
            disks: vec![("other-tv".into(), set(&[HelperJob::DetectSegments])), ("other-movies".into(), set(&[]))],
            ..HelperProperties::default()
        };
        let names = names(&["movies"], helper, &[]);
        assert_eq!(names.names_for(HelperJob::DetectSegments), ["movies", "other-tv", "other-movies", CACHE]);
        assert_eq!(names.names_for(HelperJob::Subtitles), ["movies", "other-movies", CACHE]);
        assert_eq!(names.helper_directory_names(HelperJob::Transcode), ["other-movies"]);
        let mut all = names.all_helper_directory_names();
        all.sort();
        assert_eq!(all, ["other-movies", "other-tv"]);
    }

    #[test]
    fn node_wide_jobs_default_applies_to_disks_without_own_jobs() {
        let helper = HelperProperties {
            disks: vec![("other".into(), set(&[]))],
            jobs: set(&[HelperJob::Transcode]),
            ..HelperProperties::default()
        };
        let names = names(&[], helper, &[]);
        assert_eq!(names.helper_directory_names(HelperJob::Transcode), ["other"]);
        assert!(names.helper_directory_names(HelperJob::Subtitles).is_empty());
    }

    /// An offloaded job drops the own directories but never the cache directory (podcasts).
    #[test]
    fn offload_drops_own_directories_but_keeps_cache_directory() {
        let helper = HelperProperties { offload_jobs: set(&[HelperJob::DetectSegments]), ..HelperProperties::default() };
        let names = names(&["movies"], helper, &[]);
        assert_eq!(names.queues_for(BASE, HelperJob::DetectSegments), scoped(&[CACHE]));
        assert_eq!(names.queues_for(BASE, HelperJob::Subtitles), scoped(&["movies", CACHE]));
        // Plain events are unaffected by offloading.
        assert_eq!(names.queues(BASE), scoped(&["movies", CACHE]));
    }

    /// The deprecated transcoder disks list keeps its old meaning: replace the own directories, TRANSCODE only.
    #[test]
    fn legacy_transcoder_disks_map_to_transcode_only_and_replace_own_directories() {
        let names = names(&["movies"], HelperProperties::default(), &["disk1"]);
        assert_eq!(names.names_for(HelperJob::Transcode), ["disk1", CACHE]);
        assert_eq!(names.names_for(HelperJob::DetectSegments), ["movies", CACHE]);
    }

    #[test]
    fn duplicate_names_collapse() {
        let helper =
            HelperProperties { disks: vec![("movies".into(), set(&HelperJob::ALL))], ..HelperProperties::default() };
        let names = names(&["movies"], helper, &[]);
        assert_eq!(names.queues_for(BASE, HelperJob::Transcode), scoped(&["movies", CACHE]));
    }

    #[test]
    fn the_configuration_of_a_helper_node_is_read() {
        let env = [
            ("APP_ISTER_SERVER_NAME", "cyanea"),
            ("APP_ISTER_CLUSTER_NAME", "home"),
            ("APP_ISTER_HELPER_DISKS_0_NAME", "disk1-tv"),
            ("APP_ISTER_HELPER_DISKS_1_NAME", "disk2-films"),
            ("APP_ISTER_HELPER_DISKS_1_JOBS", "transcode"),
            ("APP_ISTER_HELPER_JOBS", "DETECT_SEGMENTS,SUBTITLES"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()));
        let names = DirectoryQueueNames::from_config(&Config::with_defaults(env).unwrap()).unwrap();
        assert_eq!(names.names_for(HelperJob::Transcode), ["disk2-films", "cyanea-cache-directory"]);
        assert_eq!(names.names_for(HelperJob::Subtitles), ["disk1-tv", "cyanea-cache-directory"]);
        assert_eq!(names.cache_dir_name(), "cyanea-cache-directory");
    }

    #[test]
    fn the_shared_cache_has_one_name_for_the_cluster() {
        let env = [
            ("APP_ISTER_SERVER_NAME", "a"),
            ("APP_ISTER_CLUSTER_NAME", "home"),
            ("APP_ISTER_SERVER_CACHES3CONNECTION", "main"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()));
        let names = DirectoryQueueNames::from_config(&Config::with_defaults(env).unwrap()).unwrap();
        assert_eq!(names.cache_dir_name(), "home-s3-cache");
        assert_eq!(names.local_cache_dir_name(), "a-cache-directory");
    }
}
