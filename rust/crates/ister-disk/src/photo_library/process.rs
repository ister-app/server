//! Running an outside tool (exiftool, vipsthumbnail, ffmpeg) and handing back what it wrote.
//!
//! The photo formats are decoded out of process on purpose: HEIC, RAW and EXIF are the business
//! of tools that know every dialect, and a decoder that crashes on a broken file takes only
//! itself down.

use std::ffi::OsStr;
use std::process::Stdio;
use std::time::Duration;

/// The longest error text of a tool that is kept; the rest says nothing new.
const MAX_ERROR_CHARS: usize = 500;

/// Why a tool gave no result.
#[derive(Debug, thiserror::Error)]
pub enum ProcessError {
    /// The binary is not there or may not be run: the installation's fault, not the file's.
    #[error("Cannot run program \"{program}\": {source}")]
    NotStarted {
        program: String,
        #[source]
        source: std::io::Error,
    },
    /// It ran and said no; `stderr` is what it wrote about that, trimmed and cut off.
    #[error("{program} exited with {code}{}", detail(.stderr))]
    Exited { program: String, code: i32, stderr: String },
    #[error("{program} did not finish within {timeout:?}")]
    TimedOut { program: String, timeout: Duration },
    #[error("{program} could not be waited for: {source}")]
    Wait {
        program: String,
        #[source]
        source: std::io::Error,
    },
}

fn detail(stderr: &str) -> String {
    if stderr.is_empty() { String::new() } else { format!(": {stderr}") }
}

impl ProcessError {
    /// Whether the tool could not be started at all.
    pub fn not_started(&self) -> bool {
        matches!(self, Self::NotStarted { .. })
    }
}

/// Runs `program` with `arguments` and returns its stdout, read as UTF-8. Fails when the tool
/// cannot be started, exits non-zero or outlives `timeout`; a tool that is still running when
/// this future is dropped, or when the timeout passes, is killed.
///
/// Never call this inside a database transaction.
pub async fn run<I, S>(program: impl AsRef<OsStr>, arguments: I, timeout: Duration) -> Result<String, ProcessError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let name = program.as_ref().to_string_lossy().into_owned();
    let child = tokio::process::Command::new(program.as_ref())
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|source| ProcessError::NotStarted { program: name.clone(), source })?;
    // Both pipes are drained while waiting: a tool that fills one while the other is read hangs.
    let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(source)) => return Err(ProcessError::Wait { program: name, source }),
        Err(_) => return Err(ProcessError::TimedOut { program: name, timeout }),
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        // A tool that was killed has no exit code; a shell reports it as 128 + the signal.
        let code = output.status.code().or_else(|| killed_by(&output.status).map(|signal| 128 + signal)).unwrap_or(-1);
        return Err(ProcessError::Exited {
            program: name,
            code,
            stderr: stderr.trim().chars().take(MAX_ERROR_CHARS).collect(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The signal that ended the tool, where processes are ended by signals.
#[cfg(unix)]
fn killed_by(status: &std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(not(unix))]
fn killed_by(_status: &std::process::ExitStatus) -> Option<i32> {
    None
}
