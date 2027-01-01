//! Where each episode starts inside a file that holds several (`s04e06-e07.mkv`).
//!
//! The chapter markers of the file are preferred; when those do not line up with the number of
//! episodes the file is split into equal parts.

use ister_core::ffmpeg::Ffmpeg;
use serde_json::Value;

use super::tools;

/// A boundary picked from scene-marker chapters may not shrink an episode below this fraction of
/// the expected (equal-split) episode length.
const MIN_SEGMENT_FRACTION: f64 = 0.2;

/// Start time in milliseconds of every episode in the file, in order. The first element is
/// always 0 and there are exactly `episode_count` of them.
pub async fn boundary_starts(ffmpeg: &Ffmpeg, input: &str, duration_ms: i64, episode_count: usize) -> Vec<i64> {
    let chapter_starts = match tools::probe(ffmpeg, &["-show_chapters"], input).await {
        Ok(document) => chapter_starts(&document),
        Err(error) => {
            tracing::warn!("Could not read chapters of {}, splitting equally: {error}", ister_node::strip_token(input));
            Vec::new()
        }
    };
    boundaries_from_chapters(&chapter_starts, duration_ms, episode_count)
}

/// The start of every chapter of an ffprobe document in milliseconds, in order of time.
pub fn chapter_starts(document: &Value) -> Vec<i64> {
    let mut starts: Vec<i64> = document
        .get("chapters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|chapter| {
            let seconds = tools::text(chapter, "start_time").and_then(|text| text.trim().parse::<f64>().ok());
            seconds.map_or(0, |seconds| (seconds * 1000.0 + 0.5).floor() as i64)
        })
        .collect();
    starts.sort_unstable();
    starts
}

/// From chapter starts to episode starts.
pub fn boundaries_from_chapters(chapter_starts: &[i64], duration_ms: i64, episode_count: usize) -> Vec<i64> {
    if episode_count > 0 && chapter_starts.len() == episode_count {
        // One chapter per episode: use them directly, normalized to start at 0.
        let mut starts = chapter_starts.to_vec();
        starts[0] = 0;
        return starts;
    }
    if chapter_starts.len() > episode_count
        && let Some(starts) = pick_nearest_chapters(chapter_starts, duration_ms, episode_count)
    {
        // Scene markers: for every boundary the chapter closest to the equal-split point.
        return starts;
    }
    equal_split(duration_ms, episode_count)
}

/// `None` when the nearest chapters do not keep the boundaries increasing or would make an
/// episode implausibly short.
fn pick_nearest_chapters(chapter_starts: &[i64], duration_ms: i64, episode_count: usize) -> Option<Vec<i64>> {
    let count = i64::try_from(episode_count).ok().filter(|count| *count > 0)?;
    let shortest = MIN_SEGMENT_FRACTION * (duration_ms / count) as f64;
    let mut starts = vec![0];
    for boundary in 1..count {
        let target = duration_ms * boundary / count;
        let nearest = chapter_starts.iter().copied().min_by_key(|start| (start - target).abs()).unwrap_or(target);
        let previous = starts.last().copied().unwrap_or(0);
        if ((nearest - previous) as f64) < shortest || ((duration_ms - nearest) as f64) < shortest {
            return None;
        }
        starts.push(nearest);
    }
    Some(starts)
}

fn equal_split(duration_ms: i64, episode_count: usize) -> Vec<i64> {
    let count = i64::try_from(episode_count).unwrap_or(i64::MAX);
    (0..count).map(|boundary| duration_ms * boundary / count).collect()
}
