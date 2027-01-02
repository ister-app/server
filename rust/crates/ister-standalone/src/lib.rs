//! A server that runs alone on one computer (`app.ister.mode=standalone`): it starts its own
//! PostgreSQL, migrates the schema itself and keeps its files in one data directory. Nothing
//! has to be installed or configured beside it.

pub mod migrate;
pub mod postgres;
pub mod settings;

use std::path::PathBuf;

use anyhow::Context;
use ister_config::Config;

use crate::postgres::{DATABASE, Postgres, Programs, USER};
use crate::settings::Settings;

pub const MODE: &str = "app.ister.mode";
pub const DATA_DIR: &str = "app.ister.standalone.data-dir";
pub const POSTGRES_DIR: &str = "app.ister.standalone.postgres-dir";
/// Stops the server when its standard input ends: an app that started the server keeps that
/// pipe open, so the server never outlives it, however the app ended.
pub const STOP_WITH_STDIN: &str = "app.ister.standalone.stop-with-stdin";

const IDP_ENABLED: &str = "app.ister.idp.enabled";
const IDP_KEY_FILE: &str = "app.ister.idp.key-file";

/// Whether this server is to run alone rather than as a node of a cluster.
pub fn is_enabled(config: &Config) -> anyhow::Result<bool> {
    match config.string_or(MODE, "cluster")?.trim().to_ascii_lowercase().as_str() {
        "standalone" => Ok(true),
        // A computer that joined a cluster is neither: it has no database at all.
        "cluster" | "agent" | "" => Ok(false),
        other => anyhow::bail!("{MODE} is {other:?}; it is cluster, standalone or agent"),
    }
}

/// What a server that runs alone keeps running beside itself.
pub struct Standalone {
    postgres: Postgres,
    pub data_dir: PathBuf,
}

impl Standalone {
    /// Starts PostgreSQL in the data directory.
    pub async fn start(config: &Config) -> anyhow::Result<Self> {
        let data_dir = match config.non_empty(DATA_DIR)? {
            Some(directory) => PathBuf::from(directory),
            None => default_data_dir()
                .ok_or_else(|| anyhow::anyhow!("{DATA_DIR} is not set and this system has no usual place for it"))?,
        };
        tracing::info!("Running alone, with everything in {}", data_dir.display());
        std::fs::create_dir_all(&data_dir)?;
        let programs = Programs::find(config.non_empty(POSTGRES_DIR)?.map(PathBuf::from));
        let postgres = Postgres::start(programs, &data_dir.join("postgres")).await?;
        Ok(Self { postgres, data_dir })
    }

    /// Points the configuration at the database and the data directory, and puts the
    /// settings that were chosen in the app on top. What the environment or a configuration
    /// file sets stays as it is set.
    pub fn configure(&self, config: &mut Config) -> anyhow::Result<()> {
        let (postgres, data_dir) = (&self.postgres, &self.data_dir);
        config.set("spring.datasource.url", format!("jdbc:postgresql://127.0.0.1:{}/{DATABASE}", postgres.port));
        config.set("spring.datasource.username", USER);
        config.set("spring.datasource.password", postgres.password.clone());

        for (key, directory) in [("app.ister.server.cache-dir", "cache"), ("app.ister.server.tmp-dir", "tmp")] {
            if config.is_default(key) {
                // With the separator at the end, as the defaults have it: other keys append to it.
                let path = data_dir.join(directory).join("");
                // A cluster is given these directories; here nobody made them, and a tool
                // that is told to write a file into one does not make it either.
                std::fs::create_dir_all(&path).with_context(|| format!("making {}", path.display()))?;
                config.set(key, path.display().to_string());
            }
        }
        // Reachable from this computer only, until whoever set it up says otherwise.
        if config.is_default("server.address") {
            config.set("server.address", "127.0.0.1");
        }
        if config.is_default("app.ister.server.url") {
            let port: u16 = config.parse_or("server.port", "port", 8080)?;
            let path = config.string_or("server.servlet.context-path", "")?;
            config.set("app.ister.server.url", format!("http://127.0.0.1:{port}{}", path.trim_end_matches('/')));
        }
        // The name of the node never changes: its directories are its own by that name.
        if config.is_default("app.ister.server.name") {
            config.set("app.ister.server.name", "local");
            config.set("app.ister.cluster.name", "Ister");
        }
        // Nobody who installs Ister on their own computer has an OIDC provider beside it.
        if config.is_default(IDP_ENABLED) {
            config.set(IDP_ENABLED, "true");
        }
        if config.is_default(IDP_KEY_FILE) {
            config.set(IDP_KEY_FILE, data_dir.join("idp").join("signing-key").display().to_string());
        }
        Settings::load(&self.settings_file())?.apply(config)
    }

    /// Where the choices made in the app are kept.
    pub fn settings_file(&self) -> PathBuf {
        self.data_dir.join("settings.json")
    }

    /// Where the messages that were waiting when the server stopped are kept.
    pub fn queue_file(&self) -> PathBuf {
        self.data_dir.join("queues.json")
    }

    pub async fn stop(self) {
        self.postgres.stop().await;
    }
}

/// Where the user's programs keep their data on this system.
fn default_data_dir() -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("Ister").join("server"))
    } else if cfg!(target_os = "macos") {
        home().map(|home| home.join("Library").join("Application Support").join("Ister").join("server"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| home().map(|home| home.join(".local").join("share")))
            .map(|base| base.join("ister-server"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(env: &[(&str, &str)]) -> Config {
        Config::with_defaults(env.iter().map(|(name, value)| (name.to_string(), value.to_string()))).unwrap()
    }

    #[test]
    fn a_server_is_a_node_of_a_cluster_unless_told_otherwise() {
        assert!(!is_enabled(&config(&[])).unwrap());
        assert!(is_enabled(&config(&[("APP_ISTER_MODE", "standalone")])).unwrap());
        assert!(is_enabled(&config(&[("APP_ISTER_MODE", "Standalone ")])).unwrap());
        assert!(is_enabled(&config(&[("APP_ISTER_MODE", "alone")])).is_err());
    }
}
