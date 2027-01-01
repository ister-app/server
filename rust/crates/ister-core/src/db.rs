//! The connection pool, from the same keys the Java server reads (`spring.datasource.*`).

use std::time::Duration;

use ister_config::{Config, ConfigError};
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};

#[derive(Debug, Clone, PartialEq)]
pub struct DatabaseSettings {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub password: String,
    pub max_connections: u32,
    pub acquire_timeout: Duration,
}

impl DatabaseSettings {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let url = config.string("spring.datasource.url")?;
        let (host, port, database) = parse_jdbc_url(&url).ok_or(ConfigError::Invalid {
            key: "spring.datasource.url".into(),
            value: url,
            expected: "jdbc:postgresql://host[:port]/database",
        })?;
        Ok(Self {
            host,
            port,
            database,
            username: config.string("spring.datasource.username")?,
            password: config.string("spring.datasource.password")?,
            max_connections: config.parse_or("spring.datasource.hikari.maximum-pool-size", "number", 10)?,
            acquire_timeout: config.duration_or(
                "spring.datasource.hikari.connection-timeout",
                Duration::from_millis(1),
                Duration::from_secs(30),
            )?,
        })
    }

    /// A pool that connects when a connection is first asked for, so a database that is not
    /// up yet does not keep the server from starting.
    pub fn pool(&self) -> PgPool {
        let options = PgConnectOptions::new()
            .host(&self.host)
            .port(self.port)
            .database(&self.database)
            .username(&self.username)
            .password(&self.password)
            .application_name("ister");
        PgPoolOptions::new()
            .max_connections(self.max_connections)
            .acquire_timeout(self.acquire_timeout)
            .connect_lazy_with(options)
    }
}

/// `jdbc:postgresql://host:port/database?params` → (host, port, database).
fn parse_jdbc_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("jdbc:postgresql://").or_else(|| url.strip_prefix("postgresql://"))?;
    let (authority, path) = rest.split_once('/')?;
    let database = path.split('?').next()?.to_string();
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (authority, 5432),
    };
    (!host.is_empty() && !database.is_empty()).then(|| (host.to_string(), port, database))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_those_of_the_java_server() {
        let settings = DatabaseSettings::from_config(&Config::with_defaults([]).unwrap()).unwrap();
        assert_eq!(settings.host, "localhost");
        assert_eq!(settings.port, 5432);
        assert_eq!(settings.database, "ister");
        assert_eq!(settings.username, "ister");
        assert_eq!(settings.max_connections, 20);
        assert_eq!(settings.acquire_timeout, Duration::from_secs(10));
    }

    #[test]
    fn the_environment_of_the_chart_is_understood() {
        let env = [("DB_HOST", "db"), ("DB_NAME", "app"), ("DB_USER", "u"), ("DB_PASSWORD", "p"), ("DB_POOL_SIZE", "5")]
            .map(|(k, v)| (k.to_string(), v.to_string()));
        let settings = DatabaseSettings::from_config(&Config::with_defaults(env).unwrap()).unwrap();
        assert_eq!((settings.host.as_str(), settings.database.as_str()), ("db", "app"));
        assert_eq!(settings.max_connections, 5);
    }

    #[test]
    fn jdbc_urls() {
        assert_eq!(parse_jdbc_url("jdbc:postgresql://h/d?ssl=true"), Some(("h".into(), 5432, "d".into())));
        assert_eq!(parse_jdbc_url("jdbc:mysql://h/d"), None);
    }
}
