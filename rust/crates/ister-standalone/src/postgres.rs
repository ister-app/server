//! The PostgreSQL of a server that runs alone: started with the server, in the server's own
//! data directory, listening on this computer only, and stopped with it.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::Context;
use sqlx::postgres::PgConnectOptions;
use sqlx::{AssertSqlSafe, Connection, Executor, PgConnection};
use tokio::process::{Child, Command};

pub const USER: &str = "ister";
pub const DATABASE: &str = "ister";

/// A running PostgreSQL and how to reach it.
pub struct Postgres {
    held: Held,
    programs: Programs,
    data: PathBuf,
    pub port: u16,
    pub password: String,
}

/// How the server holds the PostgreSQL it started.
enum Held {
    /// As its own child, which ends with it whatever happens.
    Child(Child),
    /// Started by `pg_ctl` and on its own since: the way on Windows, where PostgreSQL refuses
    /// to run with the rights of an administrator and only `pg_ctl` starts it without them.
    /// One that outlives a server that was killed is stopped by the next start.
    Apart,
}

/// Where `postgres`, `initdb` and `pg_ctl` are.
#[derive(Debug, Clone)]
pub struct Programs {
    directory: Option<PathBuf>,
}

impl Programs {
    /// In `directory` when one is given; else in `postgres/bin` next to the server, which is
    /// where an app that ships the server puts them; else wherever the `PATH` has them.
    pub fn find(directory: Option<PathBuf>) -> Self {
        let directory = directory.or_else(|| {
            let beside = std::env::current_exe().ok()?.parent()?.join("postgres").join("bin");
            beside.join(executable("postgres")).is_file().then_some(beside)
        });
        Self { directory }
    }

    fn path(&self, name: &str) -> PathBuf {
        match &self.directory {
            Some(directory) => directory.join(executable(name)),
            None => PathBuf::from(executable(name)),
        }
    }

    fn command(&self, name: &str) -> Command {
        let mut command = Command::new(self.path(name));
        // Messages in the log in one language, whatever the user's is.
        command.env("LC_MESSAGES", "C").stdin(Stdio::null());
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        command
    }
}

fn executable(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

impl Postgres {
    /// Starts PostgreSQL on the cluster in `directory`, which is made when it is not there
    /// yet, and waits until it answers.
    pub async fn start(programs: Programs, directory: &Path) -> anyhow::Result<Self> {
        let data = directory.join("data");
        tokio::fs::create_dir_all(directory).await?;
        let password = password(&directory.join("password")).await?;
        if !data.join("PG_VERSION").is_file() {
            initialize(&programs, directory, &data).await?;
        }
        if data.join("postmaster.pid").is_file() {
            // Left running by a server that was killed: two on one directory cannot be.
            tracing::warn!("PostgreSQL of an earlier run is still there; stopping it first");
            stop(&programs, &data).await;
        }

        let port = free_port().await?;
        let log_file = directory.join("postgres.log");
        let held = if cfg!(windows) {
            start_apart(&programs, &data, &log_file, port).await?
        } else {
            Held::Child(start_child(&programs, &data, &log_file, port)?)
        };
        let mut postgres = Self { held, programs, data, port, password };
        if let Err(error) = postgres.wait_until_ready().await {
            postgres.stop().await;
            return Err(error.context(format!("see {}", directory.join("postgres.log").display())));
        }
        tracing::info!("PostgreSQL runs on 127.0.0.1:{port} with its data in {}", postgres.data.display());
        Ok(postgres)
    }

    fn options(&self, database: &str) -> PgConnectOptions {
        PgConnectOptions::new()
            .host("127.0.0.1")
            .port(self.port)
            .username(USER)
            .password(&self.password)
            .database(database)
    }

    async fn wait_until_ready(&mut self) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut connection = loop {
            if let Held::Child(child) = &mut self.held
                && let Some(status) = child.try_wait()?
            {
                anyhow::bail!("PostgreSQL stopped while starting ({status})");
            }
            match PgConnection::connect_with(&self.options("postgres")).await {
                Ok(connection) => break connection,
                Err(error) if Instant::now() > deadline => {
                    return Err(anyhow::Error::from(error).context("PostgreSQL does not answer"));
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        };
        let exists: Option<i32> = sqlx::query_scalar("select 1 from pg_database where datname = $1")
            .bind(DATABASE)
            .fetch_optional(&mut connection)
            .await?;
        if exists.is_none() {
            connection.execute(AssertSqlSafe(format!("create database {DATABASE}"))).await?;
        }
        connection.close().await?;
        Ok(())
    }

    /// Lets PostgreSQL finish what it is doing and stop.
    pub async fn stop(mut self) {
        stop(&self.programs, &self.data).await;
        let Held::Child(child) = &mut self.held else { return };
        match tokio::time::timeout(Duration::from_secs(30), child.wait()).await {
            Ok(_) => {}
            Err(_) => {
                tracing::warn!("PostgreSQL did not stop in time; ending it");
                let _ = child.kill().await;
            }
        }
    }
}

/// What PostgreSQL is told at its start, whoever starts it.
fn settings(port: u16) -> Vec<String> {
    let mut settings: Vec<String> =
        ["-p", &port.to_string(), "-c", "listen_addresses=127.0.0.1", "-c", "max_connections=100"]
            .map(String::from)
            .into();
    // No socket in /tmp for other users of this computer to find. Where sockets are not
    // files PostgreSQL makes none unless told to, and an older one does not know the setting.
    if cfg!(unix) {
        settings.extend(["-c", "unix_socket_directories="].map(String::from));
    }
    settings
}

fn start_child(programs: &Programs, data: &Path, log_file: &Path, port: u16) -> anyhow::Result<Child> {
    let log = std::fs::OpenOptions::new().create(true).append(true).open(log_file)?;
    let mut command = programs.command("postgres");
    command
        .arg("-D")
        .arg(data)
        .args(settings(port))
        .stdout(log.try_clone()?)
        .stderr(log)
        // The last resort, should the server end without stopping it properly.
        .kill_on_drop(true);
    command.spawn().with_context(|| format!("starting {}", programs.path("postgres").display()))
}

async fn start_apart(programs: &Programs, data: &Path, log_file: &Path, port: u16) -> anyhow::Result<Held> {
    // Nothing of pg_ctl is read through a pipe: PostgreSQL inherits what pg_ctl writes to and
    // keeps it open for as long as it runs, so reading it to the end would never end. What
    // went wrong is in the log.
    let status = programs
        .command("pg_ctl")
        .arg("start")
        .arg("-D")
        .arg(data)
        .arg("-l")
        .arg(log_file)
        // None of the settings has a space in it, so they go as one argument as they are.
        .arg("-o")
        .arg(settings(port).join(" "))
        .args(["-w", "-t", "120"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .with_context(|| format!("starting {}", programs.path("pg_ctl").display()))?;
    if !status.success() {
        anyhow::bail!("see {}: pg_ctl could not start PostgreSQL ({status})", log_file.display());
    }
    Ok(Held::Apart)
}

/// A "fast" shutdown: sessions are ended and what was committed is on disk.
async fn stop(programs: &Programs, data: &Path) {
    let stopping = programs
        .command("pg_ctl")
        .arg("stop")
        .arg("-D")
        .arg(data)
        .args(["-m", "fast", "-w", "-t", "30"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
    if let Err(error) = stopping {
        tracing::warn!("Could not ask PostgreSQL to stop: {error}");
    }
}

async fn initialize(programs: &Programs, directory: &Path, data: &Path) -> anyhow::Result<()> {
    tracing::info!("Making the database in {}", data.display());
    // What a run that was interrupted left behind is of no use.
    let _ = tokio::fs::remove_dir_all(data).await;
    let output = programs
        .command("initdb")
        .arg("-D")
        .arg(data)
        .args(["-U", USER, "--auth=scram-sha-256", "-E", "UTF8", "--locale=C"])
        .arg(format!("--pwfile={}", directory.join("password").display()))
        .output()
        .await
        .with_context(|| format!("starting {}", programs.path("initdb").display()))?;
    if !output.status.success() {
        let _ = tokio::fs::remove_dir_all(data).await;
        anyhow::bail!(
            "initdb failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// The password of the database, made once and kept beside it. Nobody has to know it: the
/// file is for this server and readable by its user only.
async fn password(file: &Path) -> anyhow::Result<String> {
    if let Ok(text) = tokio::fs::read_to_string(file).await
        && !text.trim().is_empty()
    {
        return Ok(text.trim().to_string());
    }
    let password = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    use tokio::io::AsyncWriteExt;
    let mut written = options.open(file).await?;
    written.write_all(password.as_bytes()).await?;
    written.flush().await?;
    Ok(password)
}

/// A port nobody listens on now. Another program can take it before PostgreSQL does; then
/// PostgreSQL does not start and says so.
async fn free_port() -> std::io::Result<u16> {
    Ok(tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?.local_addr()?.port())
}
