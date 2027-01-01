//! Log lines on standard output, levels from the configuration.

use ister_config::Config;
use tracing_subscriber::EnvFilter;

/// `logging.level.root` sets the level of everything; `RUST_LOG` overrides it with the
/// filter syntax of the tracing crates (`info,ister_transcoder=debug`).
pub fn init(config: &Config) {
    let root = config.string_or("logging.level.root", "info").unwrap_or_else(|_| "info".to_string());
    let filter = std::env::var("RUST_LOG")
        .ok()
        .and_then(|directives| EnvFilter::try_new(directives).ok())
        .unwrap_or_else(|| EnvFilter::new(level(&root)));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).with_target(true).try_init();
}

fn level(configured: &str) -> &'static str {
    match configured.trim().to_ascii_lowercase().as_str() {
        "trace" => "trace",
        "debug" => "debug",
        "warn" | "warning" => "warn",
        "error" | "fatal" => "error",
        "off" => "off",
        _ => "info",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_of_the_configuration() {
        assert_eq!(level("DEBUG"), "debug");
        assert_eq!(level("WARN"), "warn");
        assert_eq!(level("FATAL"), "error");
        assert_eq!(level("nonsense"), "info");
    }
}
