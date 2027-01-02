//! The Cues of a Matroska file: its own index of where the keyframes of the video are.
//!
//! They sit in one place in the file, so reading them takes a fraction of a second where
//! reading every video packet to find the keyframes takes as long as reading the file — nine
//! minutes for a 74 GB film. A muxer need not index every keyframe, so the Cues are a subset of
//! them; what they are worth for a file is for the caller to check.

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;
use tracing::debug;
use uuid::Uuid;

/// The four bytes every EBML file, and so every Matroska and WebM file, begins with.
const EBML_MAGIC: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];

/// `timestamp=00:20:08.600000000 duration=- cluster_position=…`
static CUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^timestamp=([0-9]+):([0-9]{2}):([0-9]{2})\.([0-9]{9})(?-u:\b)").expect("the pattern is a constant")
});

/// The Cues are found through the file's seek head. A file without them makes mkvextract look
/// through all of it, and then the packet scan is no slower.
const TIMEOUT: Duration = Duration::from_secs(20);

/// Whether `path` is a file on this machine that begins as a Matroska file does.
pub fn is_local_matroska(path: Option<&str>) -> bool {
    let Some(path) = path.filter(|path| !path.contains("://")) else { return false };
    let mut begin = Vec::with_capacity(EBML_MAGIC.len());
    match File::open(path).and_then(|file| file.take(EBML_MAGIC.len() as u64).read_to_end(&mut begin)) {
        Ok(_) => begin == EBML_MAGIC,
        Err(_) => false,
    }
}

/// The cue times of one track, in microseconds, ascending and without doubles; empty when the
/// track has none or they could not be read.
///
/// `track` is the track as mkvextract numbers it: from zero, in the order of the file.
pub fn read(mkvextract_path: Option<&str>, file_path: &str, track: i32) -> Vec<i64> {
    let Some(mkvextract_path) = mkvextract_path.filter(|path| !path.trim().is_empty()) else { return Vec::new() };
    let out = std::env::temp_dir().join(format!("ister-cues-{}.txt", Uuid::new_v4()));
    let cues = extract(mkvextract_path, file_path, track, &out).unwrap_or_else(|e| {
        debug!("Could not read the cues of {file_path}: {e}");
        Vec::new()
    });
    // A temp file: what is left of it, the system tidies.
    let _ = std::fs::remove_file(&out);
    cues
}

fn extract(mkvextract_path: &str, file_path: &str, track: i32, out: &Path) -> io::Result<Vec<i64>> {
    // The file mkvextract writes into is for this process alone.
    let mut private = OpenOptions::new();
    private.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        private.mode(0o600);
    }
    private.open(out)?;
    let mut process = Command::new(mkvextract_path)
        .arg(file_path)
        .arg("cues")
        .arg(format!("{track}:{}", out.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(status) = process.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = process.kill();
            let _ = process.wait();
            debug!("mkvextract did not find the cues of {file_path} in {} s", TIMEOUT.as_secs());
            return Ok(Vec::new());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    // mkvextract exits 1 on warnings, which still leaves usable output
    if !matches!(status.code(), Some(0 | 1)) {
        return Ok(Vec::new());
    }
    let text = String::from_utf8_lossy(&std::fs::read(out)?).into_owned();
    Ok(parse(text.lines()))
}

/// The cue times in what mkvextract wrote, line by line.
pub fn parse<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<i64> {
    let mut micros = BTreeSet::new();
    for line in lines {
        let Some(cue) = CUE.captures(line) else { continue };
        let number = |group: usize| cue[group].parse::<i64>().ok();
        let (Some(hours), Some(minutes), Some(seconds), Some(nanos)) = (number(1), number(2), number(3), number(4))
        else {
            continue;
        };
        let Some(whole) = hours.checked_mul(3600).and_then(|h| h.checked_add(minutes * 60 + seconds)) else { continue };
        let Some(time) = whole.checked_mul(1_000_000).and_then(|t| t.checked_add((nanos + 500) / 1000)) else { continue };
        micros.insert(time);
    }
    micros.into_iter().collect()
}

/// The longest stretch between two cues, in microseconds; 0 for fewer than two.
pub fn longest_gap(cues: &[i64]) -> i64 {
    cues.windows(2).map(|pair| pair[1] - pair[0]).fold(0, i64::max)
}

/// What is done with mkvextract's answer, with a script in its place: no Matroska tools needed.
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU32, Ordering};

    static NEXT: AtomicU32 = AtomicU32::new(0);

    /// A stand-in for mkvextract: `$3` is `<track>:<file to write the cues to>`.
    ///
    /// The script is written by a shell and not by this process: a file this process holds open
    /// for writing is inherited by whatever another test forks at that moment, and running the
    /// script while such a child still lives fails with "text file busy".
    fn tool(dir: &Path, body: &str) -> String {
        let script = dir.join(format!("mkvextract-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        let mut writer = Command::new("/bin/sh")
            .arg("-c")
            .arg("umask 077 && cat > \"$0\" && chmod 700 \"$0\"")
            .arg(&script)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = writer.stdin.take().unwrap();
        stdin.write_all(format!("#!/bin/sh\nout=\"${{3#*:}}\"\n{body}\n").as_bytes()).unwrap();
        drop(stdin);
        assert!(writer.wait().unwrap().success());
        script.to_string_lossy().into_owned()
    }

    #[test]
    fn the_cues_of_the_track_come_back_in_order_and_once() {
        let dir = tempfile::tempdir().unwrap();
        let tool = tool(
            dir.path(),
            r#"[ "$2" = cues ] || exit 2
[ "${3%%:*}" = 1 ] || exit 2
printf 'timestamp=00:00:04.000000000 duration=- cluster_position=9 relative_position=1\n' > "$out"
printf 'timestamp=00:00:02.500000000 duration=- cluster_position=5 relative_position=1\n' >> "$out"
printf 'timestamp=00:00:04.000000000 duration=- cluster_position=9 relative_position=7\n' >> "$out"
printf 'timestamp=01:01:01.000000499 duration=- cluster_position=99 relative_position=1\n' >> "$out"
printf 'not a cue\n' >> "$out"
"#,
        );
        assert_eq!(vec![2_500_000, 4_000_000, 3_661_000_000], read(Some(&tool), "/film.mkv", 1));
    }

    #[test]
    fn a_warning_of_the_tool_still_leaves_its_cues() {
        let dir = tempfile::tempdir().unwrap();
        let tool = tool(dir.path(), "printf 'timestamp=00:00:01.000000000 duration=-\\n' > \"$out\"\nexit 1");
        assert_eq!(vec![1_000_000], read(Some(&tool), "/film.mkv", 0));
    }

    #[test]
    fn a_tool_that_fails_or_is_not_there_gives_no_cues() {
        let dir = tempfile::tempdir().unwrap();
        let failing = tool(dir.path(), "printf 'timestamp=00:00:01.000000000 duration=-\\n' > \"$out\"\nexit 2");
        assert_eq!(0, read(Some(&failing), "/film.mkv", 0).len());
        assert_eq!(0, read(Some(&dir.path().join("no-such-tool").to_string_lossy()), "/film.mkv", 0).len());
        assert_eq!(0, read(Some(" "), "/film.mkv", 0).len());
        assert_eq!(0, read(None, "/film.mkv", 0).len());
    }

    #[test]
    fn a_track_without_cues_gives_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(0, read(Some(&tool(dir.path(), ": > \"$out\"")), "/film.mkv", 0).len());
    }

    #[test]
    fn a_matroska_file_is_known_by_how_it_begins() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path.to_string_lossy().into_owned()
        };
        let matroska = write("film.mkv", &[0x1A, 0x45, 0xDF, 0xA3, 1, 2, 3]);
        let mp4 = write("film.mp4", &[0, 0, 0, 0x18, b'f', b't', b'y', b'p']);
        let tiny = write("tiny.mkv", &[0x1A, 0x45]);

        assert!(is_local_matroska(Some(&matroska)));
        assert!(!is_local_matroska(Some(&mp4)));
        assert!(!is_local_matroska(Some(&tiny)));
        assert!(!is_local_matroska(Some(&dir.path().join("gone.mkv").to_string_lossy())));
        assert!(!is_local_matroska(Some(&dir.path().to_string_lossy())), "a directory");
        assert!(!is_local_matroska(Some("https://node/mediaFile/1/download")));
        assert!(!is_local_matroska(None));
    }

    #[test]
    fn the_longest_gap_is_between_two_cues_next_to_each_other() {
        assert_eq!(0, longest_gap(&[]));
        assert_eq!(0, longest_gap(&[5]));
        assert_eq!(7, longest_gap(&[1, 3, 10, 12]));
        assert_eq!(Vec::<i64>::new(), parse(["", "timestamp=1:2:3"]));
    }
}
