//! The FFmpeg runs of this node that a joined computer may take.
//!
//! The node keeps everything it knows about a transcode: what to make, where the segments go,
//! who is watching. Only the FFmpeg process itself moves. A run is offered here with its
//! arguments rewritten so that they hold on another machine: a source on this node's disk
//! becomes an address to read it from, and the work directory becomes a place the computer
//! fills in. What FFmpeg writes there comes back file by file into the real work directory,
//! where the pass finds it as if FFmpeg had run beside it.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use ister_transcoder::transcode_service::{FfmpegRun, FfmpegRunner};
use serde::Serialize;
use tokio::sync::Notify;
use tokio::time::Instant;
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Stands in the arguments for the directory the computer lets FFmpeg write to.
pub const WORK: &str = "{work}";
/// Stands in the arguments for the address the computer reaches this node at. The computer
/// knows that better than the node does: it is the address it was given to join.
pub const SERVER: &str = "{server}";

/// The file in a work directory that says FFmpeg is writing elsewhere.
pub const WRITING_MARK: &str = ".writing-elsewhere";

/// How long a run waits for a computer to take it before FFmpeg is started here after all. A
/// computer that is free asks without pause, so this only passes when none is.
const PICKUP_WAIT: Duration = Duration::from_secs(2);
/// How long a computer may be silent about a run it took before the run counts as lost.
const SILENCE: Duration = Duration::from_secs(15);
/// How long a computer counts as there after it last asked for work, beyond the wait it
/// announced: the time between two of its requests.
const PRESENCE_GRACE: Duration = Duration::from_secs(5);

/// What the node asks of the computer that runs FFmpeg for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Wish {
    /// Carry on.
    Run,
    /// Ask FFmpeg to stop, and send what it finished.
    Stop,
    /// End FFmpeg; what it wrote is of no use any more.
    Kill,
}

/// A run as the computer gets it.
#[derive(Debug, Clone, Serialize)]
pub struct Job {
    pub run: Uuid,
    /// The arguments of FFmpeg, with [`WORK`] and [`SERVER`] for the computer to fill in.
    pub arguments: Vec<String>,
}

#[derive(Debug)]
struct Progress {
    taken_by: Option<Uuid>,
    heard: Instant,
    wish: Wish,
    /// How many files came back. A run that failed before the first has left nothing behind,
    /// and can be done again here.
    files: usize,
    /// Whether the computer said FFmpeg is writing.
    writing: bool,
    ended: Option<Result<(), String>>,
}

/// One FFmpeg run that is offered or under way.
#[derive(Debug)]
pub struct Run {
    pub id: Uuid,
    /// What the address of an input must carry: FFmpeg reads it, and sends no login.
    key: String,
    arguments: Vec<String>,
    inputs: Vec<PathBuf>,
    work_dir: PathBuf,
    needs: BTreeSet<String>,
    offered: Instant,
    progress: Mutex<Progress>,
    changed: Notify,
}

impl Run {
    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn job(&self) -> Job {
        Job { run: self.id, arguments: self.arguments.clone() }
    }

    /// The file behind input `index`, for whoever presents the key of the run.
    pub fn input(&self, index: usize, key: &str) -> Option<&Path> {
        // Compared in full, so that the time it takes says nothing about where they differ.
        let same = key.len() == self.key.len()
            && key.bytes().zip(self.key.bytes()).fold(0u8, |differing, (a, b)| differing | (a ^ b)) == 0;
        same.then(|| self.inputs.get(index).map(PathBuf::as_path)).flatten()
    }

    pub fn is_taken_by(&self, computer: Uuid) -> bool {
        self.progress().taken_by == Some(computer)
    }

    /// Where a file of this run that came back is to be put, `None` for a name that is no
    /// plain file name. Also counts as a sign of life.
    pub fn place_for(&self, name: &str) -> Option<PathBuf> {
        let plain = !name.is_empty()
            && name.len() <= 128
            && !name.starts_with('.')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        if !plain {
            return None;
        }
        self.progress().heard = Instant::now();
        Some(self.work_dir.join(name))
    }

    pub fn file_arrived(&self) {
        let mut progress = self.progress();
        progress.files += 1;
        progress.heard = Instant::now();
    }

    /// The computer says it is still at it, and whether FFmpeg has written anything there;
    /// answers what the node wishes of it.
    pub fn heard(&self, writing: bool) -> Wish {
        let mut progress = self.progress();
        progress.heard = Instant::now();
        let first_sign = writing && !std::mem::replace(&mut progress.writing, true);
        let wish = progress.wish;
        drop(progress);
        if first_sign {
            // A file of FFmpeg comes back only when it is finished, which for a long segment
            // is late. The pass takes a work directory without anything in it for an FFmpeg
            // that hangs, so it is shown that this one does not. No segment has this name.
            if let Err(error) = std::fs::write(self.work_dir.join(WRITING_MARK), b"1") {
                debug!("Could not mark {} as being written: {error}", self.work_dir.display());
            }
        }
        wish
    }

    /// FFmpeg ended on the computer, and everything it wrote has come back.
    pub fn end(&self, result: Result<(), String>) {
        let mut progress = self.progress();
        if progress.ended.is_none() {
            progress.ended = Some(result);
        }
        drop(progress);
        self.changed.notify_waiters();
    }
}

#[derive(Debug)]
struct Presence {
    until: Instant,
    encoders: BTreeSet<String>,
    free: usize,
}

#[derive(Debug, Default)]
struct State {
    queue: VecDeque<Uuid>,
    runs: HashMap<Uuid, Arc<Run>>,
    present: HashMap<Uuid, Presence>,
}

/// The runs of this node that are offered to computers, and the computers that are asking.
#[derive(Debug, Default)]
pub struct Hub {
    state: Mutex<State>,
    offered: Notify,
}

impl Hub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// How many computers are asking for work at the moment.
    pub fn computers_present(&self) -> Vec<Uuid> {
        let now = Instant::now();
        self.state().present.iter().filter(|(_, presence)| presence.until > now).map(|(id, _)| *id).collect()
    }

    /// Offers a run, when its arguments hold elsewhere and a computer that can do it is free.
    fn offer(&self, arguments: &[String]) -> Option<Arc<Run>> {
        let mut state = self.state();
        let now = Instant::now();
        state.present.retain(|_, presence| presence.until > now);
        if state.present.is_empty() {
            return None;
        }
        let translated = translate(arguments)?;
        let able = state
            .present
            .values()
            .any(|presence| presence.free > 0 && translated.needs.is_subset(&presence.encoders));
        if !able {
            return None;
        }
        let (id, key) = (Uuid::new_v4(), random_key()?);
        let arguments = translated
            .arguments
            .into_iter()
            .map(|argument| match argument {
                Argument::Plain(text) => text,
                Argument::Input(index) => format!("{SERVER}/agent/runs/{id}/input/{index}?key={key}"),
            })
            .collect();
        let run = Arc::new(Run {
            id,
            key,
            arguments,
            inputs: translated.inputs,
            work_dir: translated.work_dir,
            needs: translated.needs,
            offered: now,
            progress: Mutex::new(Progress { taken_by: None, heard: now, wish: Wish::Run, files: 0, writing: false, ended: None }),
            changed: Notify::new(),
        });
        state.runs.insert(run.id, run.clone());
        state.queue.push_back(run.id);
        drop(state);
        self.offered.notify_waiters();
        Some(run)
    }

    /// The next run for `computer`, waiting up to `wait` for one. While it waits, and a little
    /// after, the computer counts as there.
    pub async fn take(&self, computer: Uuid, encoders: BTreeSet<String>, free: usize, wait: Duration) -> Option<Job> {
        let deadline = Instant::now() + wait;
        loop {
            let arrived = self.offered.notified();
            tokio::pin!(arrived);
            // Registered before the queue is looked at, so that a run offered in between is
            // not missed.
            arrived.as_mut().enable();
            {
                let mut state = self.state();
                state.present.insert(
                    computer,
                    Presence { until: deadline + PRESENCE_GRACE, encoders: encoders.clone(), free },
                );
                if free > 0 {
                    let mine = state.queue.iter().position(|id| {
                        state.runs.get(id).is_some_and(|run| run.needs.is_subset(&encoders))
                    });
                    if let Some(run) = mine.and_then(|at| state.queue.remove(at)).and_then(|id| state.runs.get(&id).cloned()) {
                        if let Some(presence) = state.present.get_mut(&computer) {
                            presence.free = free - 1;
                        }
                        let mut progress = run.progress();
                        progress.taken_by = Some(computer);
                        progress.heard = Instant::now();
                        drop(progress);
                        run.changed.notify_waiters();
                        return Some(run.job());
                    }
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || tokio::time::timeout(left, arrived).await.is_err() {
                return None;
            }
        }
    }

    pub fn run(&self, id: Uuid) -> Option<Arc<Run>> {
        self.state().runs.get(&id).cloned()
    }

    /// A computer that was removed from the cluster: it is no longer there, and what it was
    /// doing is lost.
    pub fn forget(&self, computer: Uuid) {
        let mut state = self.state();
        state.present.remove(&computer);
        let lost: Vec<Arc<Run>> = state.runs.values().filter(|run| run.is_taken_by(computer)).cloned().collect();
        drop(state);
        for run in lost {
            run.end(Err("the computer that ran FFmpeg was removed from the cluster".to_string()));
        }
    }

    fn withdraw(&self, id: Uuid) {
        let mut state = self.state();
        state.queue.retain(|queued| *queued != id);
        state.runs.remove(&id);
    }
}

fn random_key() -> Option<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[derive(Debug, PartialEq, Eq)]
enum Argument {
    Plain(String),
    /// The address of the input with this index, which is known once the run has an id.
    Input(usize),
}

#[derive(Debug)]
struct Translated {
    arguments: Vec<Argument>,
    inputs: Vec<PathBuf>,
    work_dir: PathBuf,
    /// The encoders the arguments name.
    needs: BTreeSet<String>,
}

/// What in an argument ties a run to this machine: its devices, and the encoders and filters
/// that read more of this node's disk than the input.
const TIED_TO_THIS_NODE: &[&str] = &["/dev/", "vaapi", "nvenc", "qsv", "cuda", "videotoolbox", "subtitles=", "movie=", "concat:"];

/// The arguments as they hold on another machine, or `None` when they do not: a run that is
/// no pass, that uses the hardware of this node, or that reads files beside its input.
fn translate(arguments: &[String]) -> Option<Translated> {
    let work_dir = work_dir_of(arguments.last()?)?;
    let work = work_dir.to_string_lossy().into_owned();
    // What lies beside the work directory is the cache of the media file, and above that the
    // whole tmp directory: an argument that names either reads or writes there.
    let tmp_dir = work_dir.parent().and_then(Path::parent).map(|dir| dir.to_string_lossy().into_owned());

    let mut translated =
        Translated { arguments: Vec::new(), inputs: Vec::new(), work_dir: work_dir.clone(), needs: BTreeSet::new() };
    let mut at = 0;
    while at < arguments.len() {
        let argument = &arguments[at];
        let value = arguments.get(at + 1);
        if argument == "-i" {
            let input = value?;
            if ister_node::is_url(input) {
                // Read from another node or a bucket already: the computer reads it there too.
                translated.arguments.extend([Argument::Plain("-i".into()), Argument::Plain(input.clone())]);
            } else {
                let file = Path::new(input);
                if !file.is_absolute() || !file.is_file() {
                    return None;
                }
                // Read over the network from here on, with what FFmpeg needs to survive a
                // connection that drops.
                translated.arguments.extend(
                    ister_node::ffmpeg_input_arguments("http://")
                        .into_iter()
                        .map(|option| Argument::Plain(option.to_string())),
                );
                translated.arguments.push(Argument::Plain("-i".into()));
                translated.arguments.push(Argument::Input(translated.inputs.len()));
                translated.inputs.push(file.to_path_buf());
            }
            at += 2;
            continue;
        }
        if is_codec_option(argument) {
            if let Some(codec) = value.filter(|codec| codec.as_str() != "copy") {
                translated.needs.insert(codec.clone());
            }
        }
        let elsewhere = argument.replace(&work, WORK);
        let lower = elsewhere.to_lowercase();
        if TIED_TO_THIS_NODE.iter().any(|tie| lower.contains(tie))
            || tmp_dir.as_deref().is_some_and(|tmp| elsewhere.contains(tmp))
        {
            return None;
        }
        translated.arguments.push(Argument::Plain(elsewhere));
        at += 1;
    }
    Some(translated)
}

fn is_codec_option(argument: &str) -> bool {
    matches!(argument, "-c" | "-codec" | "-vcodec" | "-acodec" | "-scodec")
        || argument.starts_with("-c:")
        || argument.starts_with("-codec:")
}

/// The work directory of the pass that writes `output`: the directory whose name says so.
fn work_dir_of(output: &str) -> Option<PathBuf> {
    let mut dir = PathBuf::new();
    for component in Path::new(output).components() {
        dir.push(component);
        let name = component.as_os_str().to_string_lossy();
        if name.starts_with(ister_transcoder::pass_work_dir::DIR_PREFIX) {
            // The output itself lies inside it, so the directory is not the last component.
            return (dir.as_os_str().len() < output.len()).then_some(dir);
        }
    }
    None
}

/// Runs FFmpeg on a joined computer when one is free, and here otherwise.
pub struct RemoteFirst {
    local: Arc<dyn FfmpegRunner>,
    hub: Arc<Hub>,
}

impl RemoteFirst {
    pub fn new(local: Arc<dyn FfmpegRunner>, hub: Arc<Hub>) -> Self {
        Self { local, hub }
    }
}

impl FfmpegRunner for RemoteFirst {
    fn major_version(&self) -> i32 {
        self.local.major_version()
    }

    fn has_filter(&self, name: &str) -> bool {
        self.local.has_filter(name)
    }

    fn start(&self, background: bool, arguments: &[String]) -> io::Result<Box<dyn FfmpegRun>> {
        match self.hub.offer(arguments) {
            Some(run) => {
                debug!("Offered FFmpeg run {} to the computers that joined", run.id);
                Ok(Box::new(Elsewhere {
                    hub: self.hub.clone(),
                    run,
                    local: self.local.clone(),
                    background,
                    arguments: arguments.to_vec(),
                    here: None,
                }))
            }
            None => self.local.start(background, arguments),
        }
    }
}

/// A run that a computer does, or that is done here after all when none did.
struct Elsewhere {
    hub: Arc<Hub>,
    run: Arc<Run>,
    local: Arc<dyn FfmpegRunner>,
    background: bool,
    arguments: Vec<String>,
    /// FFmpeg on this node, once the run came back to it.
    here: Option<Box<dyn FfmpegRun>>,
}

impl Elsewhere {
    /// Starts FFmpeg here: nothing of the run has arrived, so nothing is done twice.
    fn come_back(&mut self, why: &str) -> Result<(), String> {
        info!("FFmpeg run {} is done on this node after all: {why}", self.run.id);
        self.hub.withdraw(self.run.id);
        let run = self.local.start(self.background, &self.arguments).map_err(|error| error.to_string())?;
        self.here = Some(run);
        Ok(())
    }
}

#[async_trait]
impl FfmpegRun for Elsewhere {
    async fn wait(&mut self) -> Result<(), String> {
        loop {
            if let Some(here) = self.here.as_mut() {
                return here.wait().await;
            }
            // Held on its own, so that the run can be taken back while a change is awaited.
            let run = self.run.clone();
            let changed = run.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let (taken, silent_for, wish, files, ended) = {
                let progress = self.run.progress();
                (progress.taken_by.is_some(), progress.heard.elapsed(), progress.wish, progress.files, progress.ended.clone())
            };
            match ended {
                Some(Ok(())) => return Ok(()),
                // Nothing came back and nobody asked it to end: the computer could not do
                // this run (an encoder it lacks after all, a source it cannot reach).
                Some(Err(error)) if files == 0 && wish == Wish::Run => {
                    warn!("A computer could not do FFmpeg run {}: {error}", self.run.id);
                    self.come_back("the computer failed before it made anything")?;
                    continue;
                }
                Some(Err(error)) => return Err(error),
                None => {}
            }
            if !taken && self.run.offered.elapsed() > PICKUP_WAIT {
                self.come_back("no computer took it")?;
                continue;
            }
            if taken && silent_for > SILENCE {
                if files == 0 && wish == Wish::Run {
                    self.come_back("the computer that took it went silent")?;
                    continue;
                }
                let error = "the computer that ran FFmpeg went silent".to_string();
                self.run.end(Err(error.clone()));
                return Err(error);
            }
            // Woken by what happens to the run, and otherwise often enough to notice a
            // computer that stopped answering.
            let _ = tokio::time::timeout(Duration::from_millis(500), changed).await;
        }
    }

    async fn stop(&mut self) {
        match self.here.as_mut() {
            Some(here) => here.stop().await,
            None => {
                let mut progress = self.run.progress();
                if progress.wish == Wish::Run {
                    progress.wish = Wish::Stop;
                }
                // A run nobody took has nothing to finish.
                if progress.taken_by.is_none() && progress.ended.is_none() {
                    progress.ended = Some(Ok(()));
                }
                drop(progress);
                self.run.changed.notify_waiters();
            }
        }
    }

    async fn kill(&mut self) {
        match self.here.as_mut() {
            Some(here) => here.kill().await,
            None => {
                self.run.progress().wish = Wish::Kill;
                self.run.end(Err("FFmpeg was ended".to_string()));
            }
        }
    }
}

impl Drop for Elsewhere {
    fn drop(&mut self) {
        // As with a process of this node: a run nobody holds any more is ended. The computer
        // learns it the next time it speaks of the run, which is then unknown.
        if self.here.is_none() {
            self.run.progress().wish = Wish::Kill;
            self.hub.withdraw(self.run.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(arguments: &[&str]) -> Vec<String> {
        arguments.iter().map(|argument| argument.to_string()).collect()
    }

    /// A tmp directory with the cache of one media file, a work directory in it, and a source.
    struct Scene {
        _dir: tempfile::TempDir,
        source: String,
        work: PathBuf,
    }

    fn scene() -> Scene {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("film.mkv");
        std::fs::write(&source, b"film").unwrap();
        let work = dir.path().join("tmp").join("7").join(".pass-1");
        std::fs::create_dir_all(&work).unwrap();
        Scene { source: source.to_string_lossy().into_owned(), work, _dir: dir }
    }

    fn pass(scene: &Scene) -> Vec<String> {
        let output = scene.work.join("v0_%05d.ts").to_string_lossy().into_owned();
        strings(&["-loglevel", "level+error", "-ss", "4", "-i", &scene.source, "-y", "-c:v", "libx264", "-c:a", "copy", "-f", "segment", &output])
    }

    fn plain(translated: &Translated) -> Vec<String> {
        translated
            .arguments
            .iter()
            .map(|argument| match argument {
                Argument::Plain(text) => text.clone(),
                Argument::Input(index) => format!("<input {index}>"),
            })
            .collect()
    }

    #[test]
    fn a_pass_is_rewritten_to_hold_on_another_machine() {
        let scene = scene();
        let translated = translate(&pass(&scene)).unwrap();
        assert_eq!(translated.work_dir, scene.work);
        assert_eq!(translated.inputs, [PathBuf::from(&scene.source)]);
        assert_eq!(translated.needs, BTreeSet::from(["libx264".to_string()]));
        let arguments = plain(&translated);
        // The source is read over the network, with the options that takes, before `-i`.
        let input = arguments.iter().position(|argument| argument == "-i").unwrap();
        assert_eq!(arguments[input + 1], "<input 0>");
        assert_eq!(arguments[input - 2..input], ["-reconnect_delay_max", "30"]);
        assert_eq!(arguments[..4], ["-loglevel", "level+error", "-ss", "4"]);
        assert_eq!(arguments.last().unwrap(), &format!("{WORK}{}v0_%05d.ts", std::path::MAIN_SEPARATOR));
        assert!(arguments.iter().all(|argument| !argument.contains(&*scene.work.to_string_lossy())));
    }

    #[test]
    fn a_source_on_another_node_is_read_where_it_is() {
        let scene = scene();
        let mut arguments = pass(&scene);
        arguments[5] = "http://node/mediaFile/1/download?token=t".into();
        let translated = translate(&arguments).unwrap();
        assert!(translated.inputs.is_empty());
        assert!(plain(&translated).contains(&"http://node/mediaFile/1/download?token=t".to_string()));
    }

    #[test]
    fn what_is_tied_to_this_node_stays_here() {
        let scene = scene();
        // No pass: nothing says where the output is to come back to.
        assert!(translate(&strings(&["-i", &scene.source, "-y", "-f", "null", "/dev/null"])).is_none());
        // The hardware of this node.
        let mut hardware = pass(&scene);
        hardware.splice(0..0, strings(&["-vaapi_device", "/dev/dri/renderD128"]));
        assert!(translate(&hardware).is_none());
        let mut encoder = pass(&scene);
        encoder[8] = "h264_nvenc".into();
        assert!(translate(&encoder).is_none());
        // A file beside the input: subtitles burnt in from the cache of the media file.
        let mut burnt = pass(&scene);
        let beside = scene.work.parent().unwrap().join("burn.mkv");
        burnt.splice(7..7, strings(&["-vf", &format!("subtitles=filename={}", beside.display())]));
        assert!(translate(&burnt).is_none());
        // A source that is not there.
        let mut gone = pass(&scene);
        gone[5] = "/nowhere/film.mkv".into();
        assert!(translate(&gone).is_none());
    }

    struct Local {
        started: Mutex<Vec<Vec<String>>>,
    }

    struct Done;

    #[async_trait]
    impl FfmpegRun for Done {
        async fn wait(&mut self) -> Result<(), String> {
            Ok(())
        }
        async fn stop(&mut self) {}
        async fn kill(&mut self) {}
    }

    impl FfmpegRunner for Local {
        fn major_version(&self) -> i32 {
            9
        }
        fn has_filter(&self, _: &str) -> bool {
            true
        }
        fn start(&self, _: bool, arguments: &[String]) -> io::Result<Box<dyn FfmpegRun>> {
            self.started.lock().unwrap().push(arguments.to_vec());
            Ok(Box::new(Done))
        }
    }

    fn runner() -> (Arc<Local>, Arc<Hub>, RemoteFirst) {
        let local = Arc::new(Local { started: Mutex::new(Vec::new()) });
        let hub = Hub::new();
        let runner = RemoteFirst::new(local.clone(), hub.clone());
        (local, hub, runner)
    }

    fn x264() -> BTreeSet<String> {
        BTreeSet::from(["libx264".to_string(), "aac".to_string()])
    }

    #[tokio::test]
    async fn without_a_computer_ffmpeg_runs_here() {
        let scene = scene();
        let (local, _hub, runner) = runner();
        runner.start(false, &pass(&scene)).unwrap().wait().await.unwrap();
        assert_eq!(*local.started.lock().unwrap(), [pass(&scene)]);
    }

    #[tokio::test]
    async fn a_computer_that_is_free_takes_the_run_and_its_files_come_back() {
        let scene = scene();
        let (local, hub, runner) = runner();
        let computer = Uuid::new_v4();
        let asking = tokio::spawn({
            let hub = hub.clone();
            async move { hub.take(computer, x264(), 1, Duration::from_secs(5)).await }
        });
        while hub.computers_present().is_empty() {
            tokio::task::yield_now().await;
        }
        let mut run = runner.start(false, &pass(&scene)).unwrap();
        let job = asking.await.unwrap().unwrap();
        assert!(job.arguments.iter().any(|argument| argument.starts_with(&format!("{SERVER}/agent/runs/{}/input/0?key=", job.run))));

        let taken = hub.run(job.run).unwrap();
        assert!(taken.is_taken_by(computer));
        assert!(!taken.is_taken_by(Uuid::new_v4()));
        // Its input is only for who has the key.
        let key = job.arguments.iter().find_map(|argument| argument.split("key=").nth(1)).unwrap();
        assert_eq!(taken.input(0, key), Some(Path::new(&scene.source)));
        assert_eq!(taken.input(0, "no"), None);
        assert_eq!(taken.input(1, key), None);
        // What FFmpeg wrote lands in the work directory of the pass, and nowhere else.
        assert_eq!(taken.place_for("v0_00004.ts"), Some(scene.work.join("v0_00004.ts")));
        assert_eq!(taken.place_for("../v0_00004.ts"), None);
        assert_eq!(taken.place_for(".hidden"), None);
        taken.file_arrived();
        assert_eq!(taken.heard(false), Wish::Run);
        assert!(!scene.work.join(WRITING_MARK).exists());
        assert_eq!(taken.heard(true), Wish::Run);
        assert!(scene.work.join(WRITING_MARK).exists());

        // Asked to stop, the computer hears it and ends the run.
        run.stop().await;
        assert_eq!(taken.heard(true), Wish::Stop);
        taken.end(Ok(()));
        run.wait().await.unwrap();
        assert!(local.started.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_no_computer_can_do_or_takes_is_done_here() {
        let scene = scene();
        let (local, hub, runner) = runner();
        // One that lacks the encoder: the run is not even offered.
        let without = Uuid::new_v4();
        assert!(hub.take(without, BTreeSet::new(), 1, Duration::ZERO).await.is_none());
        runner.start(false, &pass(&scene)).unwrap().wait().await.unwrap();
        assert_eq!(local.started.lock().unwrap().len(), 1);

        // One that has it but is busy elsewhere, and so does not come for it.
        let busy = Uuid::new_v4();
        assert!(hub.take(busy, x264(), 1, Duration::ZERO).await.is_none());
        let mut run = runner.start(false, &pass(&scene)).unwrap();
        assert_eq!(local.started.lock().unwrap().len(), 1);
        run.wait().await.unwrap();
        assert_eq!(local.started.lock().unwrap().len(), 2);
        assert!(hub.state().runs.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_computer_that_fails_before_its_first_file_is_replaced_by_this_node() {
        let scene = scene();
        let (local, hub, runner) = runner();
        let computer = Uuid::new_v4();
        assert!(hub.take(computer, x264(), 1, Duration::ZERO).await.is_none());
        let mut run = runner.start(false, &pass(&scene)).unwrap();
        let job = hub.take(computer, x264(), 1, Duration::ZERO).await.unwrap();
        hub.run(job.run).unwrap().end(Err("Unknown encoder 'libx264'".into()));
        run.wait().await.unwrap();
        assert_eq!(local.started.lock().unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_computer_that_goes_silent_halfway_fails_the_run() {
        let scene = scene();
        let (local, hub, runner) = runner();
        let computer = Uuid::new_v4();
        assert!(hub.take(computer, x264(), 1, Duration::ZERO).await.is_none());
        let mut run = runner.start(false, &pass(&scene)).unwrap();
        let job = hub.take(computer, x264(), 1, Duration::ZERO).await.unwrap();
        hub.run(job.run).unwrap().file_arrived();
        // Segments of it are in place already, so it is not begun anew here.
        assert!(run.wait().await.unwrap_err().contains("silent"));
        assert!(local.started.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_run_that_is_let_go_of_is_unknown_to_the_computer() {
        let scene = scene();
        let (_local, hub, runner) = runner();
        let computer = Uuid::new_v4();
        assert!(hub.take(computer, x264(), 1, Duration::ZERO).await.is_none());
        let run = runner.start(false, &pass(&scene)).unwrap();
        let job = hub.take(computer, x264(), 1, Duration::ZERO).await.unwrap();
        drop(run);
        assert!(hub.run(job.run).is_none());
    }
}
