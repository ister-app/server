//! The configuration the stores are built from, under the keys the YAML files and the
//! environment of a deployment already use.

use std::time::Duration;

use ister_config::{Config, ConfigError};

use crate::path_strings::is_blank;

/// Named S3 connections (`app.ister.s3.connections[n]`). A directory refers to one by name
/// (`app.ister.disk.directories[n].s3-connection`); every node that attaches to that directory
/// needs an entry with that name, pointing at the same bucket. Credentials live only here
/// (config/env), never in the database.
#[derive(Debug, Clone)]
pub struct S3Properties {
    pub connections: Vec<S3Connection>,
    /// Hand ffmpeg a presigned S3 URL instead of the node's own proxy endpoint. Off by default:
    /// the proxy keeps S3 unreachable from the transcoding hosts and reuses the node-token auth
    /// path.
    pub ffmpeg_direct: bool,
    /// Lifetime of presigned URLs; must exceed the longest transcode pass.
    pub presign_ttl: Duration,
    /// Scratch directory for objects that must be read as a local file (epub/cbz/pdf).
    pub local_copy_dir: Option<String>,
    /// Size cap of that scratch directory; the least recently used copies go first.
    pub local_copy_max_bytes: u64,
    /// How long the sweep of the scratch directory rests between two runs.
    pub local_copy_sweep_interval: Duration,
}

impl Default for S3Properties {
    fn default() -> Self {
        Self {
            connections: Vec::new(),
            ffmpeg_direct: false,
            presign_ttl: Duration::from_secs(2 * 60 * 60),
            local_copy_dir: None,
            local_copy_max_bytes: 2 * 1024 * 1024 * 1024,
            local_copy_sweep_interval: Duration::from_secs(10 * 60),
        }
    }
}

impl S3Properties {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let defaults = Self::default();
        let connections = config
            .list("app.ister.s3.connections")
            .iter()
            .map(|entry| {
                Ok(S3Connection {
                    name: entry.get("name")?,
                    endpoint: entry.get("endpoint")?,
                    region: entry.get("region")?.unwrap_or_else(|| S3Connection::DEFAULT_REGION.to_string()),
                    bucket: entry.get("bucket")?,
                    path_style: entry.bool_or("path-style", true)?,
                    access_key: entry.get("access-key")?,
                    secret_key: entry.get("secret-key")?,
                })
            })
            .collect::<Result<Vec<_>, ConfigError>>()?;
        let millisecond = Duration::from_millis(1);
        // A plain number of bytes: this key is not a data size with a unit.
        let max_bytes: i64 =
            config.parse_or("app.ister.s3.local-copy-max-bytes", "number", defaults.local_copy_max_bytes as i64)?;
        Ok(Self {
            connections,
            ffmpeg_direct: config.bool_or("app.ister.s3.ffmpeg-direct", defaults.ffmpeg_direct)?,
            presign_ttl: config.duration_or("app.ister.s3.presign-ttl", millisecond, defaults.presign_ttl)?,
            local_copy_dir: config.get("app.ister.s3.local-copy-dir")?,
            local_copy_max_bytes: max_bytes.max(0) as u64,
            local_copy_sweep_interval: config.duration_or(
                "app.ister.s3.local-copy-sweep-interval",
                millisecond,
                defaults.local_copy_sweep_interval,
            )?,
        })
    }

    pub fn connection(&self, name: &str) -> Option<&S3Connection> {
        self.connections.iter().find(|c| c.name.as_deref() == Some(name))
    }
}

#[derive(Clone)]
pub struct S3Connection {
    pub name: Option<String>,
    /// Empty = AWS (region-based endpoint); otherwise e.g. `http://garage:3900`.
    pub endpoint: Option<String>,
    pub region: String,
    pub bucket: Option<String>,
    /// Path-style addressing (`host/bucket/key`); required by most self-hosted S3 servers.
    pub path_style: bool,
    pub access_key: Option<String>,
    pub secret_key: Option<String>,
}

impl S3Connection {
    pub const DEFAULT_REGION: &'static str = "us-east-1";

    pub fn is_aws(&self) -> bool {
        self.endpoint.as_deref().is_none_or(is_blank)
    }
}

impl Default for S3Connection {
    fn default() -> Self {
        Self {
            name: None,
            endpoint: None,
            region: Self::DEFAULT_REGION.to_string(),
            bucket: None,
            path_style: true,
            access_key: None,
            secret_key: None,
        }
    }
}

// The keys stay out of whatever a connection is printed into.
impl std::fmt::Debug for S3Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Connection")
            .field("name", &self.name)
            .field("endpoint", &self.endpoint)
            .field("region", &self.region)
            .field("bucket", &self.bucket)
            .field("path_style", &self.path_style)
            .finish_non_exhaustive()
    }
}

/// Optional cluster-shared cache and HLS tmp storage on S3 (`app.ister.server.cache-s3-*`,
/// `app.ister.server.tmp-s3-*`). When a connection name is set, that store replaces the
/// node-local directory for *everything* on this node, derived files of local-disk libraries
/// included, so every node that configures the same connection serves the same cache and the
/// same transcoded segments. Unset = the node-local directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedStorageProperties {
    pub cache_s3_connection: Option<String>,
    pub cache_s3_prefix: String,
    pub tmp_s3_connection: Option<String>,
    pub tmp_s3_prefix: String,
}

impl Default for SharedStorageProperties {
    fn default() -> Self {
        Self {
            cache_s3_connection: None,
            cache_s3_prefix: "cache".to_string(),
            tmp_s3_connection: None,
            tmp_s3_prefix: "tmp".to_string(),
        }
    }
}

impl SharedStorageProperties {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let defaults = Self::default();
        Ok(Self {
            cache_s3_connection: config.get("app.ister.server.cache-s3-connection")?,
            cache_s3_prefix: config.get("app.ister.server.cache-s3-prefix")?.unwrap_or(defaults.cache_s3_prefix),
            tmp_s3_connection: config.get("app.ister.server.tmp-s3-connection")?,
            tmp_s3_prefix: config.get("app.ister.server.tmp-s3-prefix")?.unwrap_or(defaults.tmp_s3_prefix),
        })
    }

    pub fn is_shared_cache(&self) -> bool {
        self.cache_s3_connection.as_deref().is_some_and(|name| !is_blank(name))
    }

    pub fn is_shared_tmp(&self) -> bool {
        self.tmp_s3_connection.as_deref().is_some_and(|name| !is_blank(name))
    }
}

/// The directories this node owns (`app.ister.disk.directories[n]`): a path for a local one,
/// the name of a connection plus an optional key prefix for one in S3.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OwnDirectoriesProperties {
    pub directories: Vec<DirectoryEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DirectoryEntry {
    pub name: Option<String>,
    pub path: Option<String>,
    pub library: Option<String>,
    pub s3_connection: Option<String>,
    pub prefix: Option<String>,
}

impl OwnDirectoriesProperties {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let directories = config
            .list("app.ister.disk.directories")
            .iter()
            .map(|entry| {
                Ok(DirectoryEntry {
                    name: entry.get("name")?,
                    // As it is stored and compared from here on, however it was typed.
                    path: entry.get("path")?.map(|path| crate::path_strings::portable(&path).into_owned()),
                    library: entry.get("library")?,
                    s3_connection: entry.get("s3-connection")?,
                    prefix: entry.get("prefix")?,
                })
            })
            .collect::<Result<Vec<_>, ConfigError>>()?;
        Ok(Self { directories })
    }

    pub fn names(&self) -> Vec<&str> {
        self.directories.iter().filter_map(|d| d.name.as_deref()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults(env: &[(&str, &str)]) -> Config {
        Config::with_defaults(env.iter().map(|(k, v)| (k.to_string(), v.to_string()))).unwrap()
    }

    #[test]
    fn the_defaults_are_those_of_the_shipped_configuration() {
        let config = defaults(&[]);
        let s3 = S3Properties::from_config(&config).unwrap();
        assert!(s3.connections.is_empty());
        assert!(!s3.ffmpeg_direct);
        assert_eq!(s3.presign_ttl, Duration::from_secs(7200));
        let scratch = format!("{}s3-scratch/", ister_config::default_tmp_dir());
        assert_eq!(s3.local_copy_dir.as_deref(), Some(scratch.as_str()));
        assert_eq!(s3.local_copy_max_bytes, 2_147_483_648);
        assert_eq!(s3.local_copy_sweep_interval, Duration::from_secs(600));

        let shared = SharedStorageProperties::from_config(&config).unwrap();
        assert_eq!(shared, SharedStorageProperties::default());
        assert!(!shared.is_shared_cache());
        assert!(!shared.is_shared_tmp());

        assert!(OwnDirectoriesProperties::from_config(&config).unwrap().directories.is_empty());
    }

    #[test]
    fn the_environment_names_are_understood() {
        let config = defaults(&[
            ("S3_FFMPEG_DIRECT", "true"),
            ("S3_PRESIGN_TTL", "30m"),
            ("S3_LOCAL_COPY_DIR", "/scratch"),
            ("S3_LOCAL_COPY_MAX_BYTES", "1000"),
            ("TMP_DIR", "/var/tmp/ister/"),
        ]);
        let s3 = S3Properties::from_config(&config).unwrap();
        assert!(s3.ffmpeg_direct);
        assert_eq!(s3.presign_ttl, Duration::from_secs(1800));
        assert_eq!(s3.local_copy_dir.as_deref(), Some("/scratch"));
        assert_eq!(s3.local_copy_max_bytes, 1000);
    }

    #[test]
    fn connections_and_directories_are_read_as_lists() {
        let mut config = defaults(&[("S3_SECRET", "s3cr3t")]);
        config
            .add_yaml(
                r#"
app:
  ister:
    s3:
      connections:
        - name: garage
          endpoint: http://garage:3900
          bucket: media
          access-key: GK1
          secret-key: "${S3_SECRET:}"
        - name: aws
          region: eu-west-1
          bucket: backups
          path-style: false
    server:
      cache-s3-connection: garage
      cache-s3-prefix: derived
      tmp-s3-connection: garage
    disk:
      directories:
        - name: disk1
          path: /disk1
          library: shows
        - name: shows-s3
          s3-connection: garage
          prefix: media/shows
          library: shows
"#,
            )
            .unwrap();
        let s3 = S3Properties::from_config(&config).unwrap();
        assert_eq!(s3.connections.len(), 2);
        let garage = s3.connection("garage").unwrap();
        assert_eq!(garage.endpoint.as_deref(), Some("http://garage:3900"));
        assert_eq!(garage.region, "us-east-1");
        assert_eq!(garage.bucket.as_deref(), Some("media"));
        assert!(garage.path_style);
        assert_eq!(garage.access_key.as_deref(), Some("GK1"));
        assert_eq!(garage.secret_key.as_deref(), Some("s3cr3t"));
        assert!(!garage.is_aws());
        let aws = s3.connection("aws").unwrap();
        assert!(aws.is_aws());
        assert_eq!(aws.region, "eu-west-1");
        assert!(!aws.path_style);
        assert!(s3.connection("other").is_none());
        // the keys are not part of what a connection prints as
        assert!(!format!("{garage:?}").contains("s3cr3t"));
        assert!(!format!("{garage:?}").contains("GK1"));

        let shared = SharedStorageProperties::from_config(&config).unwrap();
        assert!(shared.is_shared_cache());
        assert!(shared.is_shared_tmp());
        assert_eq!(shared.cache_s3_prefix, "derived");
        assert_eq!(shared.tmp_s3_prefix, "tmp");

        let own = OwnDirectoriesProperties::from_config(&config).unwrap();
        assert_eq!(own.names(), vec!["disk1", "shows-s3"]);
        assert_eq!(own.directories[0].path.as_deref(), Some("/disk1"));
        assert_eq!(own.directories[1].s3_connection.as_deref(), Some("garage"));
        assert_eq!(own.directories[1].prefix.as_deref(), Some("media/shows"));
        assert_eq!(own.directories[1].path, None);
    }

    #[test]
    fn the_environment_of_a_deployment_builds_the_lists() {
        let config = defaults(&[
            ("APP_ISTER_S3_CONNECTIONS_0_NAME", "garage"),
            ("APP_ISTER_S3_CONNECTIONS_0_BUCKET", "media"),
            ("APP_ISTER_S3_CONNECTIONS_0_ENDPOINT", "http://garage:3900"),
            ("APP_ISTER_SERVER_CACHE_S3_CONNECTION", "garage"),
            ("APP_ISTER_DISK_DIRECTORIES_0_NAME", "shows-s3"),
            ("APP_ISTER_DISK_DIRECTORIES_0_S3_CONNECTION", "garage"),
        ]);
        let s3 = S3Properties::from_config(&config).unwrap();
        assert_eq!(s3.connection("garage").unwrap().bucket.as_deref(), Some("media"));
        assert!(SharedStorageProperties::from_config(&config).unwrap().is_shared_cache());
        let own = OwnDirectoriesProperties::from_config(&config).unwrap();
        assert_eq!(own.directories[0].s3_connection.as_deref(), Some("garage"));
    }
}
