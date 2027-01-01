//! A still of a video, for an episode or movie that has no artwork.

use std::path::Path;

use ister_core::ffmpeg::Ffmpeg;

use super::tools;

/// Writes the frame at `at_milliseconds` to `to_path` as a JPEG, in the shape the picture is
/// shown in (square pixels).
pub async fn create_background(
    ffmpeg: &Ffmpeg,
    to_path: &Path,
    input: &str,
    at_milliseconds: i64,
) -> anyhow::Result<()> {
    let mut arguments = vec!["-loglevel".to_string(), "level+error".to_string()];
    arguments.extend(tools::input_at(input, at_milliseconds));
    arguments.extend(
        ["-y", "-vf", "scale='trunc(ih*dar):ih',setsar=1/1", "-frames:v", "1", "-q:v", "2"].map(str::to_string),
    );
    arguments.push(to_path.to_string_lossy().into_owned());
    tools::ffmpeg(ffmpeg, &arguments, input).await?;
    Ok(())
}
