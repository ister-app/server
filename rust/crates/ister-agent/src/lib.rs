//! Computers that help a cluster transcode.
//!
//! Somebody who is signed in to a cluster adds their computer to it; an administrator lets it
//! in. From then on the computer asks a node for FFmpeg runs and does them: the node keeps the
//! whole transcode and hands over only the process. The computer reads the source from the
//! node and sends back what FFmpeg wrote, all through requests of its own, so it needs no
//! address anybody can reach, no database and no broker.
//!
//! - [`hub`]: the node's side, where runs are offered and come back
//! - [`routes`]: what the node answers to people and to computers
//! - [`worker`]: the computer's side (`app.ister.mode=agent`)

use ister_config::{Config, ConfigError};

pub mod computers;
pub mod hub;
pub mod routes;
pub mod worker;

pub use hub::{Hub, RemoteFirst};
pub use routes::{routes, Agents};

/// `app.ister.mode=agent`: this process is a computer that joined a cluster, not a node.
pub fn is_agent(config: &Config) -> Result<bool, ConfigError> {
    Ok(config.non_empty("app.ister.mode")?.is_some_and(|mode| mode.eq_ignore_ascii_case("agent")))
}
