//! Asking ffprobe about a file, as a child process.

use std::process::Stdio;

use ister_core::ffmpeg::Ffmpeg;
use serde_json::Value;

/// Runs ffprobe with `arguments` on `input` (a path or a URL) and returns its JSON document.
/// Never call this inside a database transaction: a slow source holds the connection meanwhile.
pub async fn probe(ffmpeg: &Ffmpeg, arguments: &[&str], input: &str) -> anyhow::Result<Value> {
    let output = tokio::process::Command::new(ffmpeg.ffprobe_path())
        .args(["-v", "error", "-print_format", "json"])
        .args(arguments)
        .args(ister_node::ffmpeg_input_arguments(input))
        .arg("-i")
        .arg(input)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        // ffprobe names its input in what it says: the token of a node must not land in the logs.
        let name = ister_node::strip_token(input);
        anyhow::bail!("ffprobe failed on {name}: {}", stderr.trim().replace(input, name));
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

/// A tag of the container (`format.tags`), by its exact name.
pub fn format_tag<'a>(document: &'a Value, name: &str) -> Option<&'a str> {
    document.get("format")?.get("tags")?.get(name)?.as_str()
}
