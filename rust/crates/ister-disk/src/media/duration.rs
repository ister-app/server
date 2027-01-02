//! How long a media file plays.

use ister_core::ffmpeg::{Ffmpeg, NULL_OUTPUT};
use serde_json::Value;

use super::streams;
use super::tools;

/// The duration in milliseconds: what the streams say, and when they say nothing what reading
/// the whole file gives, which takes longer.
pub async fn duration(ffmpeg: &Ffmpeg, input: &str) -> anyhow::Result<i64> {
    let document = tools::probe(ffmpeg, &["-show_streams"], input).await?;
    match duration_from_streams(&document) {
        0 => duration_by_decoding(ffmpeg, input).await,
        duration => Ok(duration),
    }
}

/// The longest of the streams' own durations (in whole seconds) and their duration tags; 0
/// when no stream says.
pub fn duration_from_streams(document: &Value) -> i64 {
    let mut durations = Vec::new();
    for stream in document.get("streams").and_then(Value::as_array).into_iter().flatten() {
        if let Some(seconds) = tools::text(stream, "duration").and_then(|text| text.trim().parse::<f32>().ok()) {
            durations.push(seconds as i64 * 1000);
        }
        durations.extend(streams::tag_durations(stream));
    }
    durations.into_iter().max().unwrap_or(0)
}

/// Reads the file to its end and returns where the clock stood: for a container that does not
/// say how long it is.
pub async fn duration_by_decoding(ffmpeg: &Ffmpeg, input: &str) -> anyhow::Result<i64> {
    let mut arguments = vec!["-loglevel".to_string(), "level+info".to_string()];
    arguments.extend(ister_node::ffmpeg_input_arguments(input).into_iter().map(str::to_string));
    arguments.extend(
        ["-i", input, "-n", "-nostats", "-progress", "pipe:1", "-f", "null", "-c", "copy", NULL_OUTPUT]
            .map(str::to_string),
    );
    let printed = tools::ffmpeg(ffmpeg, &arguments, input).await?;
    Ok(last_progress_milliseconds(&printed.stdout))
}

/// The last position in what `-progress` printed; 0 when it never named one.
pub fn last_progress_milliseconds(progress: &str) -> i64 {
    progress
        .lines()
        .filter_map(|line| line.trim().strip_prefix("out_time_us="))
        .filter_map(|microseconds| microseconds.trim().parse::<i64>().ok())
        .next_back()
        .map_or(0, |microseconds| microseconds / 1000)
}
