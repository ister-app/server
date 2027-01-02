//! Where FFmpeg and ffprobe are, which FFmpeg it is, and how background work runs them.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;

use ister_config::{Config, ConfigError};
use tokio::process::Command;

/// The oldest FFmpeg release the transcoder's arguments were established on.
pub const MIN_MAJOR_VERSION: i32 = 9;
/// Name of the wrapper directory inside the tmp dir; the cache cleanup skips it by this name.
pub const WRAPPER_DIR_NAME: &str = "ffmpeg-nice";

/// What FFmpeg is given as its output when only what it prints matters.
#[cfg(not(windows))]
pub const NULL_OUTPUT: &str = "/dev/null";
#[cfg(windows)]
pub const NULL_OUTPUT: &str = "NUL";

/// The FFmpeg installation of this node (`app.ister.server.ffmpeg-dir`).
#[derive(Debug)]
pub struct Ffmpeg {
    dir: PathBuf,
    major_version: OnceLock<i32>,
    filters: OnceLock<BTreeSet<String>>,
}

impl Ffmpeg {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), major_version: OnceLock::new(), filters: OnceLock::new() }
    }

    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        Ok(Self::new(config.string("app.ister.server.ffmpeg-dir")?))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn ffmpeg_path(&self) -> PathBuf {
        self.dir.join(executable("ffmpeg"))
    }

    pub fn ffprobe_path(&self) -> PathBuf {
        self.dir.join(executable("ffprobe"))
    }

    pub fn ffmpeg(&self) -> Command {
        Command::new(self.ffmpeg_path())
    }

    pub fn ffprobe(&self) -> Command {
        Command::new(self.ffprobe_path())
    }

    /// The major version (`9` for `ffmpeg version 9.0.2`), or -1 when it cannot be told: no
    /// binary, or a build that reports a git revision instead of a release. Asked once; the
    /// binary does not change under a running server.
    pub fn major_version(&self) -> i32 {
        *self.major_version.get_or_init(|| {
            output_lines(&self.ffmpeg_path(), &["-version"])
                .and_then(|lines| lines.first().map(|line| parse_major_version(line)))
                .unwrap_or(-1)
        })
    }

    /// Whether this FFmpeg has the filter (`subtitles` is only there in a build with libass).
    /// Asked once; false when the binary cannot be asked.
    pub fn has_filter(&self, name: &str) -> bool {
        self.filters
            .get_or_init(|| {
                output_lines(&self.ffmpeg_path(), &["-hide_banner", "-filters"])
                    .map(|lines| parse_filters(&lines))
                    .unwrap_or_default()
            })
            .contains(name)
    }

    /// Refuses an FFmpeg the server was not built for (`app.ister.server.ffmpeg-version-check`).
    ///
    /// Transcode passes that begin halfway a file rest on how FFmpeg 9 numbers its timestamps;
    /// an older release produces segments that do not line up with the ones another pass wrote.
    /// Rather than quietly running in a slower mode nobody asked for, a node with the wrong
    /// FFmpeg does not come up at all, and says why.
    pub fn check_version(&self, config: &Config) -> anyhow::Result<()> {
        if !config.bool_or("app.ister.server.ffmpeg-version-check", true)? {
            return Ok(());
        }
        match problem_with(self.major_version(), &self.dir.to_string_lossy()) {
            Some(problem) => Err(anyhow::anyhow!(problem)),
            None => Ok(()),
        }
    }
}

/// The file name of a program on this system: `ffmpeg.exe` where programs carry an extension.
/// Code that joins a directory and a name has to ask for the whole name; only a bare name is
/// completed by the system when the program is started.
pub fn executable(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn output_lines(binary: &Path, arguments: &[&str]) -> Option<Vec<String>> {
    let output = std::process::Command::new(binary).args(arguments).stdin(Stdio::null()).output().ok()?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Some(text.lines().map(str::to_string).collect())
}

/// `ffmpeg version 9.0.2 Copyright…` and `ffmpeg version n9.1-12-gabc…` → 9; a git build → -1.
pub fn parse_major_version(version_line: &str) -> i32 {
    let Some(rest) = version_line.strip_prefix("ffmpeg version ") else { return -1 };
    let rest = rest.strip_prefix('n').unwrap_or(rest);
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() || !rest[digits.len()..].starts_with('.') {
        return -1;
    }
    digits.parse().unwrap_or(-1)
}

/// ` .. subtitles         V->V       Render text subtitles…` → `subtitles`.
pub fn parse_filters<S: AsRef<str>>(lines: &[S]) -> BTreeSet<String> {
    let mut filters = BTreeSet::new();
    for line in lines {
        // flags, name, inputs->outputs, description
        let columns: Vec<&str> = line.as_ref().split_whitespace().collect();
        if columns.len() > 3
            && (2..=3).contains(&columns[0].len())
            && columns[0].chars().all(|c| c.is_ascii_uppercase() || c == '.' || c == '|')
            && columns[2].contains("->")
        {
            filters.insert(columns[1].to_string());
        }
    }
    filters
}

/// What is wrong with an FFmpeg of that major version, or `None` when it will do.
pub fn problem_with(major_version: i32, ffmpeg_dir: &str) -> Option<String> {
    if major_version >= MIN_MAJOR_VERSION {
        return None;
    }
    let found = if major_version < 0 {
        format!(
            "Could not determine the version of {ffmpeg_dir}/ffmpeg (no such binary, or a build without a release number)"
        )
    } else {
        format!("Found FFmpeg {major_version} in {ffmpeg_dir}")
    };
    Some(format!(
        "{found}, but Ister needs FFmpeg {MIN_MAJOR_VERSION} or newer: transcodes that start halfway a file depend \
         on it. Install FFmpeg {MIN_MAJOR_VERSION}+ (the official images ship it) or point FFMPEG_DIR \
         (app.ister.server.ffmpeg-dir) at the directory that holds it. FFMPEG_VERSION_CHECK=false \
         (app.ister.server.ffmpeg-version-check) starts the server anyway; every transcode then begins at the \
         start of the file."
    ))
}

/// Where background work finds its ffmpeg/ffprobe: a directory with wrapper scripts that start
/// the real binaries under `nice`, so that analysis and background transcodes only get the CPU
/// cycles that playback and uploads leave unused. The scripts shadow the binaries' names.
#[derive(Debug, Clone)]
pub struct BackgroundFfmpeg {
    ffmpeg_dir: PathBuf,
    wrapper_dir: Option<PathBuf>,
}

impl BackgroundFfmpeg {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        Ok(Self::set_up(
            Path::new(&config.string("app.ister.server.ffmpeg-dir")?),
            Path::new(&config.string("app.ister.server.tmp-dir")?),
            &config.string_or("app.ister.server.nice-path", "/usr/bin/nice")?,
            config.parse_or("app.ister.server.background-nice", "number", 10)?,
        ))
    }

    /// Probes `nice` and writes the wrappers. Any failure disables them: the work still runs,
    /// just at normal priority.
    pub fn set_up(ffmpeg_dir: &Path, tmp_dir: &Path, nice_path: &str, background_nice: i32) -> Self {
        let wrapper_dir =
            if background_nice <= 0 { None } else { wrappers(ffmpeg_dir, tmp_dir, nice_path, background_nice) };
        Self { ffmpeg_dir: ffmpeg_dir.to_path_buf(), wrapper_dir }
    }

    /// The wrapper directory, or `None` when background work runs at normal priority.
    pub fn wrapper_dir(&self) -> Option<&Path> {
        self.wrapper_dir.as_deref()
    }

    /// The directory background work takes its `ffmpeg` and `ffprobe` from.
    pub fn dir(&self) -> &Path {
        self.wrapper_dir.as_deref().unwrap_or(&self.ffmpeg_dir)
    }
}

#[cfg(unix)]
fn wrappers(ffmpeg_dir: &Path, tmp_dir: &Path, nice_path: &str, background_nice: i32) -> Option<PathBuf> {
    match create_wrappers(ffmpeg_dir, tmp_dir, nice_path, background_nice) {
        Ok(dir) => {
            tracing::info!("Background ffmpeg/ffprobe run with nice -n {background_nice} via {}", dir.display());
            Some(dir)
        }
        Err(error) => {
            tracing::warn!("Could not set up nice wrappers ({error}); background ffmpeg/ffprobe run at normal priority");
            None
        }
    }
}

/// There is no `nice` and no shell to wrap a binary in here, so background work runs the
/// binaries themselves. Every part of the server that has background work asks; it is said once.
#[cfg(not(unix))]
fn wrappers(_ffmpeg_dir: &Path, _tmp_dir: &Path, _nice_path: &str, _background_nice: i32) -> Option<PathBuf> {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| tracing::info!("Background ffmpeg/ffprobe run at normal priority on this system"));
    None
}

/// Owner-only, in the server's own tmp dir, not the world-writable system one.
#[cfg(unix)]
fn create_wrappers(ffmpeg_dir: &Path, tmp_dir: &Path, nice_path: &str, nice: i32) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    let mut probe = std::process::Command::new(nice_path)
        .args(["-n", &nice.to_string(), "true"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = probe.try_wait()? {
            break status;
        }
        if std::time::Instant::now() > deadline {
            let _ = probe.kill();
            return Err(std::io::Error::other(format!("'{nice_path} -n {nice}' did not return")));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if !status.success() {
        return Err(std::io::Error::other(format!("'{nice_path} -n {nice}' probe failed")));
    }
    let dir = tmp_dir.join(WRAPPER_DIR_NAME);
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    for binary in ["ffmpeg", "ffprobe"] {
        let script = dir.join(binary);
        let real = ffmpeg_dir.join(binary);
        std::fs::write(&script, format!("#!/bin/sh\nexec {nice_path} -n {nice} {} \"$@\"\n", real.display()))?;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn major_versions() {
        assert_eq!(parse_major_version("ffmpeg version 9.0.2 Copyright (c) 2000-2026 the FFmpeg developers"), 9);
        assert_eq!(parse_major_version("ffmpeg version n9.1-12-gabcdef Copyright"), 9);
        assert_eq!(parse_major_version("ffmpeg version 10.0 Copyright"), 10);
        assert_eq!(parse_major_version("ffmpeg version N-112345-gabcdef Copyright"), -1);
        assert_eq!(parse_major_version("something else"), -1);
    }

    #[test]
    fn filters() {
        let lines = [
            "Filters:",
            "  T.. = Timeline support",
            " ... subtitles         V->V       Render text subtitles onto input video using the libass library.",
            " TSC overlay           VV->V      Overlay a video source on top of the input.",
            " .S. aresample         A->A       Resample audio data.",
        ];
        let found = parse_filters(&lines);
        assert_eq!(found.into_iter().collect::<Vec<_>>(), ["aresample", "overlay", "subtitles"]);
    }

    #[test]
    fn the_guard_names_the_version_and_the_way_out() {
        assert_eq!(problem_with(9, "/usr/bin"), None);
        assert_eq!(problem_with(10, "/usr/bin"), None);
        let old = problem_with(7, "/usr/bin").unwrap();
        assert!(old.starts_with("Found FFmpeg 7 in /usr/bin, but Ister needs FFmpeg 9 or newer"));
        assert!(old.contains("FFMPEG_VERSION_CHECK=false"));
        let unknown = problem_with(-1, "/opt/ffmpeg").unwrap();
        assert!(unknown.starts_with("Could not determine the version of /opt/ffmpeg/ffmpeg"));
    }

    #[test]
    fn a_missing_binary_has_no_version_and_no_filters() {
        let ffmpeg = Ffmpeg::new("/nonexistent/dir");
        assert_eq!(ffmpeg.major_version(), -1);
        assert!(!ffmpeg.has_filter("subtitles"));
    }

    #[cfg(unix)]
    #[test]
    fn the_wrappers_run_the_real_binaries_under_nice() {
        use std::os::unix::fs::PermissionsExt;

        if !Path::new("/usr/bin/nice").exists() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("ister-nice-{}", uuid::Uuid::new_v4()));
        let background = BackgroundFfmpeg::set_up(Path::new("/usr/bin"), &tmp, "/usr/bin/nice", 10);
        let dir = background.wrapper_dir().expect("nice is there");
        assert_eq!(background.dir(), dir);
        let script = std::fs::read_to_string(dir.join("ffprobe")).unwrap();
        assert_eq!(script, "#!/bin/sh\nexec /usr/bin/nice -n 10 /usr/bin/ffprobe \"$@\"\n");
        assert_eq!(std::fs::metadata(dir.join("ffmpeg")).unwrap().permissions().mode() & 0o777, 0o700);
        std::fs::remove_dir_all(&tmp).unwrap();

        let disabled = BackgroundFfmpeg::set_up(Path::new("/usr/bin"), &tmp, "/usr/bin/nice", 0);
        assert_eq!(disabled.wrapper_dir(), None);
        assert_eq!(disabled.dir(), Path::new("/usr/bin"));
        let broken = BackgroundFfmpeg::set_up(Path::new("/usr/bin"), &tmp, "/nonexistent/nice", 10);
        assert_eq!(broken.wrapper_dir(), None);
    }
}
