//! The computer that joined a cluster: it asks a node for FFmpeg runs, does them, and sends
//! back what FFmpeg wrote. It needs no database and no broker, and nothing reaches it: every
//! request is its own.

use std::collections::{BTreeSet, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use ister_config::Config;
use ister_core::ffmpeg::{BackgroundFfmpeg, Ffmpeg};
use ister_transcoder::transcode_service::{FfmpegRunner, ProcessFfmpeg};
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{watch, Notify};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::hub::{SERVER, WORK};

/// The address of the cluster, as the user of the computer signs in to it.
pub const SERVER_URL: &str = "app.ister.agent.server";
/// The token the computer was given when it was added.
pub const TOKEN: &str = "app.ister.agent.token";
/// Where FFmpeg writes before its files are sent.
pub const WORK_DIR: &str = "app.ister.agent.work-dir";
/// How many runs at once.
pub const RUNS: &str = "app.ister.agent.runs";
/// A file the computer keeps its state in, for the app that started it.
pub const STATE_FILE: &str = "app.ister.agent.state-file";
/// Stop when standard input ends: the app that started the computer's helper has gone.
pub const STOP_WITH_STDIN: &str = "app.ister.agent.stop-with-stdin";

/// How long the node may hold a request for work.
const WAIT: Duration = Duration::from_secs(25);
/// How long to leave a node alone that did not answer, or that has not let the computer in.
const PAUSE: Duration = Duration::from_secs(5);
/// How often the work directory is looked at for files FFmpeg finished.
const LOOK: Duration = Duration::from_millis(250);
/// How often the node hears that a run is still going.
const SIGN_OF_LIFE: Duration = Duration::from_secs(2);

/// Where the computer stands, for the app that shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// An administrator has not let it in yet.
    Waiting,
    /// Let in, and asking for work.
    Ready,
    /// The node does not answer.
    Unreachable,
    /// Removed from the cluster: it stops.
    Removed,
}

impl Standing {
    fn name(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Ready => "ready",
            Self::Unreachable => "unreachable",
            Self::Removed => "removed",
        }
    }
}

struct Computer {
    http: reqwest::Client,
    server: String,
    token: String,
    ffmpeg: ProcessFfmpeg,
    encoders: BTreeSet<String>,
    work_dir: PathBuf,
    runs: usize,
    running: AtomicUsize,
    /// Told whenever a run ended, and room for another came free.
    finished: Notify,
    state_file: Option<PathBuf>,
    standing: watch::Sender<Standing>,
}

#[derive(Deserialize)]
struct Job {
    run: Uuid,
    arguments: Vec<String>,
}

/// The encoders `ffmpeg -encoders` lists: the second word of every line below the rule.
fn parse_encoders(listing: &str) -> BTreeSet<String> {
    listing
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("------"))
        .skip(1)
        .filter_map(|line| line.split_whitespace().nth(1))
        .map(str::to_string)
        .collect()
}

/// The arguments of a run with the places of this computer filled in. FFmpeg takes forward
/// slashes on every system, and a backslash means something else inside its patterns.
fn fill_in(arguments: &[String], server: &str, work_dir: &Path) -> Vec<String> {
    let work = work_dir.to_string_lossy().replace('\\', "/");
    arguments
        .iter()
        .map(|argument| match argument.strip_prefix(WORK) {
            // What follows is a path inside the directory, written by the node in its own way.
            Some(inside) => format!("{work}{}", inside.replace('\\', "/")),
            None => argument.replace(SERVER, server),
        })
        .collect()
}

impl Computer {
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.server)
    }

    fn stand(&self, standing: Standing) {
        let changed = self.standing.send_if_modified(|current| std::mem::replace(current, standing) != standing);
        if changed {
            match standing {
                Standing::Waiting => info!("Waiting for an administrator of {} to let this computer in", self.server),
                Standing::Ready => info!("Part of the cluster at {}: asking for work", self.server),
                Standing::Unreachable => warn!("{} does not answer; trying again", self.server),
                Standing::Removed => warn!("This computer was removed from the cluster at {}", self.server),
            }
        }
        self.write_state();
    }

    fn write_state(&self) {
        let Some(file) = &self.state_file else { return };
        let state = json!({
            "state": self.standing.borrow().name(),
            "running": self.running.load(Ordering::Relaxed),
        });
        // Whole or not at all: the app reads it at any moment.
        let beside = file.with_extension("new");
        let written = std::fs::write(&beside, state.to_string()).and_then(|()| std::fs::rename(&beside, file));
        if let Err(error) = written {
            debug!("Could not write {}: {error}", file.display());
        }
    }

    /// Asks for work until the computer is removed from the cluster.
    async fn ask(self: Arc<Self>) {
        loop {
            if *self.standing.borrow() == Standing::Removed {
                return;
            }
            let finished = self.finished.notified();
            tokio::pin!(finished);
            finished.as_mut().enable();
            let free = self.runs.saturating_sub(self.running.load(Ordering::Relaxed));
            if free == 0 {
                // A request that waits at the node would keep saying that nothing more fits
                // here, long after a run has ended.
                finished.await;
                continue;
            }
            // Until the node has answered once, it is asked without waiting: whoever looks
            // at this computer wants to know where it stands.
            let wait = if *self.standing.borrow() == Standing::Ready { WAIT } else { Duration::ZERO };
            let answer = self
                .http
                .post(self.url("/agent/work"))
                .header(crate::routes::TOKEN_HEADER, &self.token)
                .timeout(wait + Duration::from_secs(15))
                .json(&json!({"encoders": self.encoders, "free": free, "wait": wait.as_secs()}))
                .send()
                .await;
            match answer {
                Ok(response) if response.status() == StatusCode::OK => {
                    self.stand(Standing::Ready);
                    match response.json::<Job>().await {
                        Ok(job) => {
                            self.running.fetch_add(1, Ordering::Relaxed);
                            self.write_state();
                            let computer = self.clone();
                            tokio::spawn(async move {
                                info!("Running FFmpeg for the cluster (run {})", job.run);
                                computer.do_run(job).await;
                                computer.running.fetch_sub(1, Ordering::Relaxed);
                                computer.finished.notify_waiters();
                                computer.write_state();
                            });
                        }
                        Err(error) => warn!("Could not read the run the node gave: {error}"),
                    }
                }
                Ok(response) if response.status() == StatusCode::NO_CONTENT => self.stand(Standing::Ready),
                Ok(response) if response.status() == StatusCode::FORBIDDEN => {
                    self.stand(Standing::Waiting);
                    tokio::time::sleep(PAUSE).await;
                }
                Ok(response) if response.status() == StatusCode::UNAUTHORIZED => {
                    self.stand(Standing::Removed);
                    return;
                }
                Ok(response) => {
                    debug!("{} answered {}", self.server, response.status());
                    self.stand(Standing::Unreachable);
                    tokio::time::sleep(PAUSE).await;
                }
                Err(error) => {
                    debug!("{} did not answer: {error}", self.server);
                    self.stand(Standing::Unreachable);
                    tokio::time::sleep(PAUSE).await;
                }
            }
        }
    }

    /// Sends one file of a run. False when the node has let go of the run.
    async fn send(&self, run: Uuid, file: &Path) -> anyhow::Result<bool> {
        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let source = tokio::fs::File::open(file).await?;
        let length = source.metadata().await?.len();
        let response = self
            .http
            .put(self.url(&format!("/agent/runs/{run}/files/{name}")))
            .header(crate::routes::TOKEN_HEADER, &self.token)
            .header("Content-Length", length)
            .body(reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::new(source)))
            .send()
            .await?;
        match response.status() {
            status if status.is_success() => Ok(true),
            StatusCode::GONE | StatusCode::UNAUTHORIZED => Ok(false),
            status => Err(anyhow::anyhow!("the node answered {status} to {name}")),
        }
    }

    /// What the node wishes of a run: to carry on, to stop, or to end it. A node that does
    /// not answer is taken to wish what it wished before.
    async fn wish(&self, run: Uuid, writing: bool) -> Option<String> {
        let response =
            self.http.post(self.url(&format!("/agent/runs/{run}/heard?writing={writing}"))).header(crate::routes::TOKEN_HEADER, &self.token).send().await.ok()?;
        if matches!(response.status(), StatusCode::GONE | StatusCode::UNAUTHORIZED) {
            return Some("kill".to_string());
        }
        #[derive(Deserialize)]
        struct Heard {
            wish: String,
        }
        response.json::<Heard>().await.ok().map(|heard| heard.wish)
    }

    async fn do_run(&self, job: Job) {
        let dir = self.work_dir.join(job.run.to_string());
        let result = self.ffmpeg_in(&dir, &job).await;
        if let Err(error) = tokio::fs::remove_dir_all(&dir).await {
            debug!("Could not remove {}: {error}", dir.display());
        }
        let error = match result {
            // Let go of by the node: nobody is waiting to hear how it ended.
            Ok(None) => return,
            Ok(Some(ended)) => ended.err(),
            Err(error) => Some(format!("{error:#}")),
        };
        if let Some(error) = &error {
            warn!("FFmpeg run {} failed: {error}", job.run);
        }
        let told = self
            .http
            .post(self.url(&format!("/agent/runs/{}/ended", job.run)))
            .header(crate::routes::TOKEN_HEADER, &self.token)
            .json(&json!({"error": error}))
            .send()
            .await;
        if let Err(error) = told {
            debug!("Could not tell the node that run {} ended: {error}", job.run);
        }
    }

    /// Runs FFmpeg in `dir` and sends its files as they are finished. `None` when the node let
    /// go of the run, else how FFmpeg ended.
    async fn ffmpeg_in(&self, dir: &Path, job: &Job) -> anyhow::Result<Option<Result<(), String>>> {
        tokio::fs::create_dir_all(dir).await.with_context(|| format!("could not make {}", dir.display()))?;
        let arguments = fill_in(&job.arguments, &self.server, dir);
        // Under `nice` where that is set up: the computer is somebody's desktop.
        let mut ffmpeg = self.ffmpeg.start(true, &arguments).context("could not start FFmpeg")?;
        let mut sent = HashSet::new();
        let mut look = tokio::time::interval(LOOK);
        let mut last_sign = tokio::time::Instant::now();
        let mut asked_to_stop = false;
        let ended = loop {
            tokio::select! {
                ended = ffmpeg.wait() => break ended,
                _ = look.tick() => {}
            }
            // FFmpeg writes one file at a time: every file but the newest is finished.
            let mut written = files_of(dir).await?;
            let writing = !written.is_empty();
            written.pop();
            for file in written {
                if sent.insert(file.clone()) && !self.send(job.run, &file).await? {
                    ffmpeg.kill().await;
                    return Ok(None);
                }
            }
            if last_sign.elapsed() >= SIGN_OF_LIFE {
                last_sign = tokio::time::Instant::now();
                match self.wish(job.run, writing).await.as_deref() {
                    Some("kill") => {
                        ffmpeg.kill().await;
                        return Ok(None);
                    }
                    Some("stop") if !asked_to_stop => {
                        asked_to_stop = true;
                        ffmpeg.stop().await;
                    }
                    _ => {}
                }
            }
        };
        // What it closed last, and anything written since the last look.
        for file in files_of(dir).await? {
            if sent.insert(file.clone()) && !self.send(job.run, &file).await? {
                return Ok(None);
            }
        }
        Ok(Some(ended))
    }
}

/// The files in a work directory, in the order FFmpeg began them.
async fn files_of(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut entries = tokio::fs::read_dir(dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        let metadata = entry.metadata().await?;
        if metadata.is_file() {
            // Where the system does not know when a file was made, the names still count up.
            found.push((metadata.created().or_else(|_| metadata.modified()).ok(), entry.file_name(), entry.path()));
        }
    }
    found.sort();
    Ok(found.into_iter().map(|(_, _, path)| path).collect())
}

/// Runs the computer's side until `stop` resolves, or until it is removed from the cluster.
pub async fn run(config: &Config, stop: impl Future<Output = ()>) -> anyhow::Result<()> {
    let server = config.string(SERVER_URL)?.trim_end_matches('/').to_string();
    let token = config.string(TOKEN)?;
    let work_dir = match config.non_empty(WORK_DIR)? {
        Some(dir) => PathBuf::from(dir),
        None => std::env::temp_dir().join("ister-agent"),
    };
    // Runs of an earlier time that ended with the process: nobody waits for their files.
    if let Err(error) = tokio::fs::remove_dir_all(&work_dir).await {
        debug!("Nothing to clear in {}: {error}", work_dir.display());
    }
    tokio::fs::create_dir_all(&work_dir).await.with_context(|| format!("could not make {}", work_dir.display()))?;

    let ffmpeg = Arc::new(Ffmpeg::from_config(config)?);
    ffmpeg.check_version(config)?;
    let listing = tokio::process::Command::new(ffmpeg.ffmpeg_path())
        .args(["-hide_banner", "-encoders"])
        .output()
        .await
        .with_context(|| format!("could not run {}", ffmpeg.ffmpeg_path().display()))?;
    let encoders = parse_encoders(&String::from_utf8_lossy(&listing.stdout));
    let background = BackgroundFfmpeg::set_up(
        ffmpeg.dir(),
        &work_dir,
        &config.string_or("app.ister.server.nice-path", "/usr/bin/nice")?,
        config.parse_or("app.ister.server.background-nice", "number", 10)?,
    );

    let (standing, mut watched) = watch::channel(Standing::Unreachable);
    let computer = Arc::new(Computer {
        http: reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).build()?,
        server,
        token,
        ffmpeg: ProcessFfmpeg::new(ffmpeg, background),
        encoders,
        work_dir,
        runs: config.parse_or(RUNS, "number", 1usize)?.max(1),
        running: AtomicUsize::new(0),
        finished: Notify::new(),
        state_file: config.non_empty(STATE_FILE)?.map(PathBuf::from),
        standing,
    });
    info!("This computer helps the cluster at {} transcode, with {} encoders", computer.server, computer.encoders.len());
    computer.write_state();

    let asking = tokio::spawn(computer.clone().ask());
    let removed = async {
        while *watched.borrow_and_update() != Standing::Removed {
            if watched.changed().await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        () = stop => info!("Stopping: the runs under way are ended"),
        () = removed => {}
    }
    // Ends the FFmpeg processes with it: each is killed when what holds it is dropped.
    asking.abort();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoders_are_read_from_what_ffmpeg_lists() {
        let listing = "Encoders:\n V..... = Video\n A..... = Audio\n ------\n V....D libx264              H.264\n A....D aac                  AAC (Advanced Audio Coding)\n";
        assert_eq!(parse_encoders(listing), BTreeSet::from(["aac".to_string(), "libx264".to_string()]));
        assert!(parse_encoders("").is_empty());
    }

    #[test]
    fn the_places_of_this_computer_are_filled_in() {
        let arguments = [
            "-i".to_string(),
            format!("{SERVER}/agent/runs/1/input/0?key=k"),
            "-f".to_string(),
            format!("{WORK}/v0_%05d.ts"),
            format!("{WORK}\\a1_%05d.ts"),
        ];
        assert_eq!(
            fill_in(&arguments, "https://media.example.com", Path::new("C:\\Temp\\run")),
            ["-i", "https://media.example.com/agent/runs/1/input/0?key=k", "-f", "C:/Temp/run/v0_%05d.ts", "C:/Temp/run/a1_%05d.ts"]
        );
    }

    #[tokio::test]
    async fn files_come_in_the_order_they_were_begun() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["v0_00009.ts", "v0_00010.ts", "v0_00011.ts"] {
            std::fs::write(dir.path().join(name), name).unwrap();
            // Long enough for the clock of the file system to tell them apart.
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let names: Vec<String> = files_of(dir.path())
            .await
            .unwrap()
            .iter()
            .map(|file| file.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["v0_00009.ts", "v0_00010.ts", "v0_00011.ts"]);
    }
}
