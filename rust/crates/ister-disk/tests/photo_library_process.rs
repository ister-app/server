//! Running an outside tool, against real, tiny shell commands: the pipes and exit codes are
//! what this is about.


mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use ister_disk::photo_library::process::{self, ProcessError};

const PLENTY: Duration = Duration::from_secs(20);

fn has_shell() -> bool {
    Path::new("/bin/sh").is_file()
}

async fn sh(script: &str) -> Result<String, ProcessError> {
    process::run("/bin/sh", ["-c", script], PLENTY).await
}

#[tokio::test]
async fn returns_what_the_tool_wrote_to_stdout() {
    if !has_shell() {
        return;
    }
    assert_eq!(sh("printf 'hello\\nworld'").await.unwrap(), "hello\nworld");
}

#[tokio::test]
async fn stderr_of_a_successful_tool_is_not_part_of_the_result() {
    if !has_shell() {
        return;
    }
    assert_eq!(sh("echo warning >&2; printf result").await.unwrap(), "result");
}

#[tokio::test]
async fn stdout_is_read_as_utf8() {
    if !has_shell() {
        return;
    }
    assert_eq!(sh("printf 'caf\\303\\251'").await.unwrap(), "café");
}

#[tokio::test]
async fn a_non_zero_exit_carries_the_tools_stderr() {
    if !has_shell() {
        return;
    }
    let error = sh("echo output; echo '  no loader for this file  ' >&2; exit 3").await.unwrap_err();
    assert_eq!(error.to_string(), "/bin/sh exited with 3: no loader for this file");
    assert!(!error.not_started());
}

#[tokio::test]
async fn a_non_zero_exit_without_stderr_names_only_the_exit_code() {
    if !has_shell() {
        return;
    }
    assert_eq!(sh("exit 2").await.unwrap_err().to_string(), "/bin/sh exited with 2");
}

#[tokio::test]
async fn a_long_error_is_cut_off_at_500_characters() {
    if !has_shell() {
        return;
    }
    let error = sh("head -c 2000 /dev/zero | tr '\\0' 'e' >&2; exit 1").await.unwrap_err();
    assert_eq!(error.to_string(), format!("/bin/sh exited with 1: {}", "e".repeat(500)));
}

#[tokio::test]
async fn a_tool_that_fills_both_pipes_does_not_hang() {
    if !has_shell() {
        return;
    }
    // Far more than a pipe buffer (64 KiB) on each stream: without concurrent draining this blocks.
    let script = "head -c 300000 /dev/zero | tr '\\0' 'e' >&2; head -c 300000 /dev/zero | tr '\\0' 'o'";
    let out = tokio::time::timeout(Duration::from_secs(30), sh(script)).await.unwrap().unwrap();
    assert_eq!(out.len(), 300_000);
    assert!(out.bytes().all(|byte| byte == b'o'));
}

#[tokio::test]
async fn a_tool_that_outlives_the_timeout_is_killed() {
    let started = Instant::now();
    let error = process::run("sleep", ["20"], Duration::from_millis(300)).await.unwrap_err();
    assert_eq!(error.to_string(), "sleep did not finish within 300ms");
    assert!(matches!(error, ProcessError::TimedOut { .. }));
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn a_tool_that_is_not_installed_fails_with_cannot_run_program() {
    // The photo handler tells "not installed" from "cannot decode this file" by this.
    let error = process::run("/nonexistent/ister-no-such-tool", ["--version"], PLENTY).await.unwrap_err();
    assert!(error.not_started());
    assert!(error.to_string().starts_with("Cannot run program \"/nonexistent/ister-no-such-tool\""), "{error}");
}

#[tokio::test]
async fn a_tool_whose_caller_gave_up_is_killed() {
    if !has_shell() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let script = format!("echo $$ > '{}'; exec sleep 20", pid_file.display());
    let running = tokio::spawn(async move { process::run("/bin/sh", ["-c", &script], PLENTY).await });
    let pid = loop {
        match std::fs::read_to_string(&pid_file) {
            Ok(pid) if pid.ends_with('\n') => break pid.trim().to_string(),
            _ => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    };
    assert!(Path::new(&format!("/proc/{pid}")).exists());

    running.abort();
    assert!(running.await.unwrap_err().is_cancelled());

    let deadline = Instant::now() + Duration::from_secs(10);
    // A killed process stays as a zombie until it is reaped; its state then reads "Z".
    let gone = |pid: &str| match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat.rsplit(')').next().is_some_and(|rest| rest.trim_start().starts_with('Z')),
        Err(_) => true,
    };
    while !gone(&pid) {
        assert!(Instant::now() < deadline, "the tool is still running");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
