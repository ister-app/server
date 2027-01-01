//! Running ffmpeg and ffprobe for the analysis of a file: as child processes, at the priority
//! of background work.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use ister_core::ffmpeg::{BackgroundFfmpeg, Ffmpeg};
use serde_json::Value;

use crate::deps::DiskDeps;

/// The ffmpeg and ffprobe analysis runs with: the `nice` wrappers when they can be made
/// (`app.ister.server.background-nice`, `nice-path`), the binaries themselves otherwise. Analysis
/// only gets the CPU that playback and uploads leave unused.
pub fn background(deps: &DiskDeps) -> Arc<Ffmpeg> {
    let settings = || -> Result<(String, String, i32), ister_config::ConfigError> {
        Ok((
            deps.config.string("app.ister.server.tmp-dir")?,
            deps.config.string_or("app.ister.server.nice-path", "/usr/bin/nice")?,
            deps.config.parse_or("app.ister.server.background-nice", "number", 10)?,
        ))
    };
    match settings() {
        Ok((tmp_dir, nice_path, nice)) => {
            let wrappers = BackgroundFfmpeg::set_up(deps.ffmpeg.dir(), Path::new(&tmp_dir), &nice_path, nice);
            Arc::new(Ffmpeg::new(wrappers.dir()))
        }
        Err(error) => {
            tracing::warn!("Could not read the settings of background ffmpeg ({error}); it runs at normal priority");
            deps.ffmpeg.clone()
        }
    }
}

/// Asks ffprobe about `input`. What it says when it fails names the input, which for a file on
/// another node carries that node's token: the error is given without it.
pub async fn probe(ffmpeg: &Ffmpeg, arguments: &[&str], input: &str) -> anyhow::Result<Value> {
    crate::ffprobe::probe(ffmpeg, arguments, input)
        .await
        .map_err(|error| anyhow::anyhow!(format!("{error:#}").replace(input, ister_node::strip_token(input))))
}

/// What a finished ffmpeg run printed.
pub struct Printed {
    pub stdout: String,
    pub stderr: String,
}

/// Runs ffmpeg to its end. A run that exits with an error is an error here, with what it said.
/// Never call this inside a database transaction.
pub async fn ffmpeg(ffmpeg: &Ffmpeg, arguments: &[String], input: &str) -> anyhow::Result<Printed> {
    let output = ffmpeg
        .ffmpeg()
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await?;
    let printed = Printed {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    };
    if !output.status.success() {
        let said = printed.stderr.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("nothing");
        let name = ister_node::strip_token(input);
        anyhow::bail!("ffmpeg failed on {name} ({}): {}", output.status, said.trim().replace(input, name));
    }
    Ok(printed)
}

/// The arguments that open `input` at `at_milliseconds`: what goes before the output options.
pub fn input_at(input: &str, at_milliseconds: i64) -> Vec<String> {
    let mut arguments: Vec<String> =
        ister_node::ffmpeg_input_arguments(input).into_iter().map(str::to_string).collect();
    arguments.extend(["-ss".to_string(), format!("{at_milliseconds}ms"), "-i".to_string(), input.to_string()]);
    arguments
}

/// A number ffprobe wrote as a number or as text.
pub fn integer(object: &Value, key: &str) -> Option<i64> {
    match object.get(key)? {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// A text ffprobe wrote; a number counts as its digits.
pub fn text(object: &Value, key: &str) -> Option<String> {
    match object.get(key)? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// A tag of a stream, by its exact name.
pub fn tag(stream: &Value, name: &str) -> Option<String> {
    text(stream.get("tags")?, name)
}

/// The milliseconds into the day of an `HH:MM[:SS[.fraction]]` time, as Matroska writes the
/// duration of a stream in its tags; `None` for anything else.
pub fn milliseconds_of_day(time: &str) -> Option<i64> {
    let mut parts = time.split(':');
    let two_digits = |part: Option<&str>, limit: i64| -> Option<i64> {
        let part = part?;
        let digits = part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit());
        part.parse::<i64>().ok().filter(|number| digits && *number < limit)
    };
    let hours = two_digits(parts.next(), 24)?;
    let minutes = two_digits(parts.next(), 60)?;
    let (seconds, milliseconds) = match parts.next() {
        None => (0, 0),
        Some(rest) => {
            let (whole, fraction) = rest.split_once('.').unwrap_or((rest, ""));
            if fraction.len() > 9 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let nanoseconds: i64 = format!("{fraction:0<9}").parse().ok()?;
            (two_digits(Some(whole), 60)?, nanoseconds / 1_000_000)
        }
    };
    if parts.next().is_some() {
        return None;
    }
    Some(((hours * 60 + minutes) * 60 + seconds) * 1000 + milliseconds)
}
