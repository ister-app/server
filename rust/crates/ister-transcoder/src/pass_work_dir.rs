//! The private directory one FFmpeg pass writes into, and the only door through which its
//! segments reach the cache directory players are served from.
//!
//! FFmpeg closes segment `i` before it opens `i+1`, so the moment `i+1` appears here, `i` is
//! complete and is moved — atomically, same filesystem — next to the playlists. Three things
//! follow from that:
//!
//! - a file in the cache directory is always whole: nothing has to guess from a file size that
//!   stopped growing whether FFmpeg is done with it;
//! - a pass that is stopped or crashes leaves no half segment behind: what it was writing dies
//!   with this directory;
//! - a segment that is already there is never overwritten, so two passes meeting on the same
//!   stretch of a file cannot damage each other's output.

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tracing::debug;
use uuid::Uuid;

use crate::playlist::{FMP4_INIT_SUFFIX, FMP4_LABEL};

/// Prefix of the work directories; dot-prefixed so nothing that lists segments looks inside.
pub const DIR_PREFIX: &str = ".pass-";

const SEGMENT_SUFFIX: &str = ".ts";
/// A segment of fragmented MP4; only what is copied under [`FMP4_LABEL`] is written that way.
pub const FMP4_SUFFIX: &str = ".m4s";
/// The prefix of the segments of the copied video in fragmented MP4.
pub const FMP4_PREFIX: &str = "seg_video_fmp4_";
const BOX_HEADER: u64 = 8;
const MOOF: [u8; 4] = *b"moof";

/// An `hvcC` box with nothing behind its fixed part holds no parameter sets.
const EMPTY_HVCC: i32 = 8 + 23;

/// How long [`PassWorkDir::discard`] gives a stopped FFmpeg to be gone.
const WRITER_EXIT_WAIT: Duration = Duration::from_millis(10_000);

/// What the segments of a rendition end in.
pub fn suffix_of(segment_prefix: &str) -> &'static str {
    if is_fmp4(segment_prefix) { FMP4_SUFFIX } else { SEGMENT_SUFFIX }
}

/// Whether a rendition is in fragmented MP4, by the prefix of its segments.
pub fn is_fmp4(segment_prefix: &str) -> bool {
    segment_prefix.ends_with(&format!("_{FMP4_LABEL}_"))
}

/// Whether a file in a cache directory is the initialization segment of such a rendition.
pub fn is_fmp4_init(file_name: &str) -> bool {
    file_name.ends_with(&format!("_{FMP4_LABEL}_{FMP4_INIT_SUFFIX}"))
}

/// Whether a file in a cache directory is a segment, of either kind.
pub fn is_segment(file_name: &str) -> bool {
    file_name.ends_with(SEGMENT_SUFFIX) || file_name.ends_with(FMP4_SUFFIX)
}

/// Where segment `index` of a rendition lies in its cache directory.
pub fn segment_path(cache_dir: &Path, segment_prefix: &str, index: i32) -> PathBuf {
    cache_dir.join(format!("{segment_prefix}{index:05}{}", suffix_of(segment_prefix)))
}

/// The index in `<prefix>NNNNN.ts` (or `.m4s`), or `None` when the name is not one of the
/// prefix's segments.
pub fn index_of(file_name: &str, segment_prefix: &str) -> Option<i32> {
    let number = file_name.strip_prefix(segment_prefix)?.strip_suffix(suffix_of(segment_prefix))?;
    number.parse::<i32>().ok().filter(|index| *index >= 0)
}

pub struct PassWorkDir {
    cache_dir: PathBuf,
    work_dir: PathBuf,
    segment_prefix: String,
    first_valid_index: i32,
    end_exclusive: i32,
    stop_at_existing: bool,
    claimed_elsewhere: Box<dyn Fn(i32) -> bool + Send + Sync>,

    promoted: usize,
    first_promoted: Option<i32>,
    highest_promoted: Option<i32>,
    /// FFmpeg wrote a segment at or past the end of this pass's range: the file goes on there.
    wrote_beyond_range: bool,
}

impl PassWorkDir {
    /// - `first_valid_index`: lower indexes written by the pass are throwaway (the AAC warm-up)
    /// - `end_exclusive`: the pass has no business producing this index or beyond
    /// - `stop_at_existing`: stop at the first segment that is already there; false for a pass
    ///   that can only run from start to end and fills what is missing
    /// - `claimed_elsewhere`: whether another running pass has started at the given index
    pub fn new(
        cache_dir: &Path,
        segment_prefix: &str,
        first_valid_index: i32,
        end_exclusive: i32,
        stop_at_existing: bool,
        claimed_elsewhere: impl Fn(i32) -> bool + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let work_dir = cache_dir.join(format!("{DIR_PREFIX}{}", Uuid::new_v4()));
        fs::create_dir_all(&work_dir)?;
        Ok(Self {
            cache_dir: cache_dir.to_path_buf(),
            work_dir,
            segment_prefix: segment_prefix.to_string(),
            first_valid_index,
            end_exclusive,
            stop_at_existing,
            claimed_elsewhere: Box::new(claimed_elsewhere),
            promoted: 0,
            first_promoted: None,
            highest_promoted: None,
            wrote_beyond_range: false,
        })
    }

    /// The `%05d` pattern FFmpeg writes to.
    pub fn output_pattern(&self) -> PathBuf {
        self.work_dir.join(format!("{}%05d{}", self.segment_prefix, suffix_of(&self.segment_prefix)))
    }

    pub fn dir(&self) -> &Path {
        &self.work_dir
    }

    /// True once FFmpeg has written anything at all — a pass that has not is stalled, not slow.
    pub fn has_output(&self) -> bool {
        if self.promoted > 0 {
            return true;
        }
        match fs::read_dir(&self.work_dir) {
            Ok(files) => files.flatten().any(|file| file.metadata().is_ok_and(|metadata| metadata.len() > 0)),
            Err(_) => true, // cannot tell: never reap a pass that may be healthy
        }
    }

    /// Moves every segment FFmpeg has finished to the cache directory.
    ///
    /// Returns false when the pass has nothing left to do: it reached the end of its range, a
    /// segment that already exists, or the start of another running pass.
    pub fn promote_closed(&mut self) -> io::Result<bool> {
        let mut written = self.list()?;
        if written.len() < 2 {
            return Ok(true);
        }
        // The highest one is the segment FFmpeg has open.
        written.pop_last();
        for (index, path) in written {
            self.promote(index, &path)?;
            if self.is_range_end(index.saturating_add(1)) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// After FFmpeg exited normally every file it left is complete, the last one included.
    pub fn promote_all(&mut self) -> io::Result<()> {
        for (index, path) in self.list()? {
            self.promote(index, &path)?;
        }
        Ok(())
    }

    /// The index after a segment this pass just finished belongs to someone else, or to nobody.
    fn is_range_end(&self, next: i32) -> bool {
        next >= self.end_exclusive
            || (self.stop_at_existing
                && next >= self.first_valid_index
                && (segment_path(&self.cache_dir, &self.segment_prefix, next).exists() || (self.claimed_elsewhere)(next)))
    }

    fn promote(&mut self, index: i32, source: &Path) -> io::Result<()> {
        let target = segment_path(&self.cache_dir, &self.segment_prefix, index);
        let size = fs::metadata(source)?.len();
        if index >= self.end_exclusive && size > 0 {
            self.wrote_beyond_range = true;
        }
        if index < self.first_valid_index || index >= self.end_exclusive || size == 0 {
            return delete_if_exists(source);
        }
        // A rename replaces what is there; the check is what keeps a segment another pass
        // finished first.
        if target.exists() {
            delete_if_exists(source)?;
        } else if is_fmp4(&self.segment_prefix) {
            fs::rename(without_header(source)?, &target)?;
        } else {
            fs::rename(source, &target)?;
        }
        self.promoted += 1;
        self.first_promoted.get_or_insert(index);
        self.highest_promoted = self.highest_promoted.max(Some(index));
        Ok(())
    }

    fn list(&self) -> io::Result<BTreeMap<i32, PathBuf>> {
        let mut written = BTreeMap::new();
        let files = match fs::read_dir(&self.work_dir) {
            Ok(files) => files,
            // discarded underneath us (cache cleanup): nothing left to promote
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(written),
            Err(e) => return Err(e),
        };
        for file in files {
            let file = file?;
            if let Some(index) = index_of(&file.file_name().to_string_lossy(), &self.segment_prefix) {
                written.insert(index, file.path());
            }
        }
        Ok(written)
    }

    /// Segments this pass delivered to the cache directory (or found already there).
    pub fn promoted_count(&self) -> usize {
        self.promoted
    }

    /// The first index delivered.
    pub fn first_promoted(&self) -> Option<i32> {
        self.first_promoted
    }

    /// The highest index delivered.
    pub fn highest_promoted(&self) -> Option<i32> {
        self.highest_promoted
    }

    /// Whether FFmpeg wrote a segment at or past the end of the range. The last segment such a
    /// pass delivered is the end of its range, not the end of the file.
    pub fn wrote_beyond_range(&self) -> bool {
        self.wrote_beyond_range
    }

    /// Removes the work directory with whatever FFmpeg was still writing.
    ///
    /// A pass that is stopped has its FFmpeg killed, but whoever stopped it hears "cancelled"
    /// at once, while the process lives a little longer. Removing the directory under it made
    /// every stopped pass log a burst of "Failed to open segment … No such file or directory"
    /// errors, so the process is waited for here, by what it writes to.
    pub fn discard(&self) {
        await_writers(&self.work_dir, WRITER_EXIT_WAIT);
        delete_recursively(&self.work_dir);
    }
}

fn delete_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// FFmpeg's segment muxer writes every fragmented-MP4 segment as a file of its own, header
/// (`ftyp` and `moov`) included. A player gets that header once, as the initialization segment,
/// and the segments have to be what follows it: this leaves the boxes from the first `moof` on.
///
/// Returns a file in the work directory holding the segment without its header.
fn without_header(source: &Path) -> io::Result<PathBuf> {
    let mut name = source.file_name().unwrap_or_default().to_os_string();
    name.push(".body");
    let stripped = source.with_file_name(name);
    {
        let input = File::open(source)?;
        let mut output = File::create(&stripped)?;
        let from = header_length(&input)?;
        let size = input.metadata()?.len();
        let mut body = io::Read::take(io::BufReader::new(Offset { file: &input, at: from }), size.saturating_sub(from));
        io::copy(&mut body, &mut output)?;
    }
    delete_if_exists(source)?;
    Ok(stripped)
}

/// A file read from a position on, without moving the position others read it at.
struct Offset<'a> {
    file: &'a File,
    at: u64,
}

impl io::Read for Offset<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = read_at(self.file, buffer, self.at)?;
        self.at += read as u64;
        Ok(read)
    }
}

#[cfg(unix)]
fn read_at(file: &File, buffer: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buffer, at)
}

/// This read does move the position of the file, which nothing here reads from.
#[cfg(windows)]
fn read_at(file: &File, buffer: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buffer, at)
}

/// A directory in the system's temp directory that only this process can get into.
pub fn scratch_directory(prefix: &str) -> io::Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!("{prefix}{}", Uuid::new_v4().simple()));
    private_directory().create(&dir)?;
    Ok(dir)
}

#[cfg(unix)]
fn private_directory() -> DirBuilder {
    let mut private = DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut private, 0o700);
    private
}

/// The temp directory is the user's own here, and a folder in it is closed to others as it
/// is made.
#[cfg(not(unix))]
fn private_directory() -> DirBuilder {
    DirBuilder::new()
}

/// What comes before the first `moof` box of an MP4 file; empty when that is nothing sensible.
pub fn header(file: &Path) -> io::Result<Vec<u8>> {
    let input = File::open(file)?;
    let length = header_length(&input)?;
    if length == 0 || length > 1 << 20 {
        return Ok(Vec::new());
    }
    let mut header = vec![0; length as usize];
    read_fully(&input, &mut header, 0)?;
    Ok(header)
}

/// Whether the `hvcC` box in the header of an MP4 file holds the parameter sets of its video.
pub fn holds_parameter_sets(header: &[u8]) -> bool {
    for i in 4..header.len().saturating_sub(3) {
        if &header[i..i + 4] == b"hvcC" {
            return i32::from_be_bytes([header[i - 4], header[i - 3], header[i - 2], header[i - 1]]) > EMPTY_HVCC;
        }
    }
    false
}

/// Where the first `moof` box of an MP4 file begins; 0 when it has none.
pub fn header_length(file: &File) -> io::Result<u64> {
    let mut header = [0u8; (BOX_HEADER * 2) as usize];
    let mut at: u64 = 0;
    let size = file.metadata()?.len();
    while at + BOX_HEADER <= size {
        let read = read_fully(file, &mut header, at)? as u64;
        if read < BOX_HEADER {
            return Ok(0);
        }
        let mut length = u64::from(u32::from_be_bytes([header[0], header[1], header[2], header[3]]));
        if header[4..8] == MOOF {
            return Ok(at);
        }
        if length == 1 && read >= BOX_HEADER * 2 {
            // The length a box that is larger than four bytes can say has eight of its own.
            let large = i64::from_be_bytes([
                header[8], header[9], header[10], header[11], header[12], header[13], header[14], header[15],
            ]);
            if large < BOX_HEADER as i64 {
                return Ok(0);
            }
            length = large as u64;
        }
        if length < BOX_HEADER {
            return Ok(0);
        }
        at = match at.checked_add(length) {
            Some(next) => next,
            None => return Ok(0),
        };
    }
    Ok(0)
}

/// Reads until `buffer` is full or the file ends; returns how much was read.
fn read_fully(file: &File, buffer: &mut [u8], at: u64) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match read_at(file, &mut buffer[filled..], at + filled as u64) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// Waits until no process started by this server has `dir` in its command line, or until
/// `timeout` has passed. Where the system does not tell which processes there are, it does not
/// wait.
pub fn await_writers(dir: &Path, timeout: Duration) {
    let needle = dir.to_string_lossy().into_owned();
    let deadline = Instant::now() + timeout;
    for process in processes::writers_below(std::process::id(), &needle) {
        while processes::is_running(process) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Which processes there are, read from `/proc`.
#[cfg(target_os = "linux")]
mod processes {
    use std::collections::HashMap;
    use std::fs;

    /// The processes started by `of`, directly or not, that have `needle` in an argument.
    pub fn writers_below(of: u32, needle: &str) -> Vec<u32> {
        descendants(of).into_iter().filter(|process| writes_into(*process, needle)).collect()
    }

    /// The parent of a process and whether it still runs, as `/proc/<pid>/stat` tells it.
    fn stat_of(process: u32) -> Option<(u32, bool)> {
        let stat = fs::read_to_string(format!("/proc/{process}/stat")).ok()?;
        // The name of the program is in brackets and may hold anything, brackets too.
        let mut fields = stat.get(stat.rfind(')')? + 1..)?.split_whitespace();
        let state = fields.next()?;
        let parent = fields.next()?.parse().ok()?;
        // A process that ended and was not collected by its parent yet is gone for our purpose.
        Some((parent, !matches!(state, "Z" | "X")))
    }

    pub fn is_running(process: u32) -> bool {
        stat_of(process).is_some_and(|(_, running)| running)
    }

    fn descendants(of: u32) -> Vec<u32> {
        let Ok(entries) = fs::read_dir("/proc") else { return Vec::new() };
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for process in entries.flatten().filter_map(|entry| entry.file_name().to_string_lossy().parse::<u32>().ok()) {
            if let Some((parent, true)) = stat_of(process) {
                children.entry(parent).or_default().push(process);
            }
        }
        let mut found = Vec::new();
        let mut pending = vec![of];
        while let Some(parent) = pending.pop() {
            for child in children.remove(&parent).unwrap_or_default() {
                found.push(child);
                pending.push(child);
            }
        }
        found
    }

    fn writes_into(process: u32, needle: &str) -> bool {
        fs::read(format!("/proc/{process}/cmdline")).is_ok_and(|command_line| {
            command_line.split(|byte| *byte == 0).any(|argument| String::from_utf8_lossy(argument).contains(needle))
        })
    }
}

/// Which processes there are, asked of the system through `sysinfo`: there is no `/proc` to
/// read here. A process whose command line the system keeps to itself is not waited for.
#[cfg(not(target_os = "linux"))]
mod processes {
    use std::collections::HashMap;

    use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

    /// The processes started by `of`, directly or not, that have `needle` in an argument.
    pub fn writers_below(of: u32, needle: &str) -> Vec<u32> {
        let Ok(mut system) = System::new() else { return Vec::new() };
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
        let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
        for (id, process) in system.processes() {
            if let Some(parent) = process.parent()
                && runs(process.status())
            {
                children.entry(parent).or_default().push(*id);
            }
        }
        let mut found = Vec::new();
        let mut pending = vec![Pid::from_u32(of)];
        while let Some(parent) = pending.pop() {
            for child in children.remove(&parent).unwrap_or_default() {
                found.push(child);
                pending.push(child);
            }
        }
        // The command lines are the dear part, so they are only asked of our own processes.
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&found),
            true,
            ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
        );
        found
            .into_iter()
            .filter(|id| {
                system
                    .process(*id)
                    .is_some_and(|process| process.cmd().iter().any(|argument| argument.to_string_lossy().contains(needle)))
            })
            .map(Pid::as_u32)
            .collect()
    }

    pub fn is_running(process: u32) -> bool {
        let id = Pid::from_u32(process);
        let Ok(mut system) = System::new() else { return false };
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&[id]), true, ProcessRefreshKind::nothing());
        system.process(id).is_some_and(|process| runs(process.status()))
    }

    /// A process that ended and was not collected by its parent yet is gone for our purpose.
    fn runs(status: ProcessStatus) -> bool {
        !matches!(status, ProcessStatus::Zombie | ProcessStatus::Dead)
    }
}

/// Removes a directory and everything in it; what cannot be removed is left and logged.
pub fn delete_recursively(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return }; // already gone
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            delete_recursively(&path);
        } else if let Err(e) = delete_if_exists(&path) {
            debug!("Could not delete {}: {e}", path.display());
        }
    }
    match fs::remove_dir(dir) {
        Err(e) if e.kind() != ErrorKind::NotFound => debug!("Could not delete {}: {e}", dir.display()),
        _ => {}
    }
}

/// Removes work directories a crashed or restarted server left in a cache directory.
pub fn discard_leftovers(cache_dir: &Path) {
    let Ok(entries) = fs::read_dir(cache_dir) else { return }; // no cache dir yet
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(DIR_PREFIX) && entry.path().is_dir() {
            delete_recursively(&entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    use std::process::{Command, Stdio};
    use tempfile::TempDir;

    const PREFIX: &str = "seg_video_720p_";

    fn open(cache_dir: &TempDir, first_valid: i32, end: i32, stop_at_existing: bool) -> PassWorkDir {
        PassWorkDir::new(cache_dir.path(), PREFIX, first_valid, end, stop_at_existing, |_| false).unwrap()
    }

    fn write(work: &PassWorkDir, index: i32, content: &str) {
        fs::write(work.dir().join(format!("{PREFIX}{index:05}.ts")), content).unwrap();
    }

    fn delivered(cache_dir: &TempDir, index: i32) -> PathBuf {
        segment_path(cache_dir.path(), PREFIX, index)
    }

    fn text(path: PathBuf) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn the_segment_ffmpeg_is_still_writing_stays_in_the_work_dir() {
        let cache_dir = TempDir::new().unwrap();
        let mut work = open(&cache_dir, 0, i32::MAX, true);
        write(&work, 0, "whole");
        write(&work, 1, "half wri");

        assert!(work.promote_closed().unwrap());
        assert_eq!("whole", text(delivered(&cache_dir, 0)));
        assert!(!delivered(&cache_dir, 1).exists(), "a segment is only delivered once the next one was opened");
        assert_eq!(Some(0), work.first_promoted());
    }

    #[test]
    fn a_single_file_is_never_delivered_while_the_pass_runs() {
        let cache_dir = TempDir::new().unwrap();
        let mut work = open(&cache_dir, 0, i32::MAX, true);
        write(&work, 0, "growing");

        assert!(work.promote_closed().unwrap());
        assert!(!delivered(&cache_dir, 0).exists());
        assert!(work.has_output(), "but it does show the pass is alive");
    }

    #[test]
    fn a_pass_that_wrote_nothing_yet_has_no_output() {
        let cache_dir = TempDir::new().unwrap();
        let work = open(&cache_dir, 0, i32::MAX, true);
        assert!(!work.has_output());
        write(&work, 0, "");
        assert!(!work.has_output());
        assert_eq!(None, work.first_promoted());
        assert_eq!(None, work.highest_promoted());
        assert_eq!(0, work.promoted_count());
        let pattern = work.output_pattern();
        assert_eq!(work.dir(), pattern.parent().unwrap());
        assert_eq!("seg_video_720p_%05d.ts", pattern.file_name().unwrap().to_string_lossy());
        assert!(work.dir().file_name().unwrap().to_string_lossy().starts_with(".pass-"));
    }

    #[test]
    fn after_ffmpeg_exited_the_last_segment_is_delivered_too() {
        let cache_dir = TempDir::new().unwrap();
        let mut work = open(&cache_dir, 0, i32::MAX, true);
        write(&work, 0, "a");
        write(&work, 1, "b");

        work.promote_all().unwrap();
        assert!(delivered(&cache_dir, 0).exists());
        assert!(delivered(&cache_dir, 1).exists());
        assert_eq!(Some(1), work.highest_promoted());
    }

    #[test]
    fn an_existing_segment_is_never_overwritten() {
        let cache_dir = TempDir::new().unwrap();
        fs::write(delivered(&cache_dir, 3), "first").unwrap();
        let mut work = open(&cache_dir, 0, i32::MAX, false);
        write(&work, 3, "second");

        work.promote_all().unwrap();
        assert_eq!("first", text(delivered(&cache_dir, 3)));
    }

    #[test]
    fn a_pass_stops_at_a_segment_that_is_already_there() {
        let cache_dir = TempDir::new().unwrap();
        fs::write(delivered(&cache_dir, 6), "from another pass").unwrap();
        let mut work = open(&cache_dir, 4, i32::MAX, true);
        write(&work, 4, "a");
        write(&work, 5, "b");
        write(&work, 6, "being written");

        assert!(!work.promote_closed().unwrap(), "segment 6 exists: nothing left for this pass to do");
        assert!(delivered(&cache_dir, 5).exists());
        assert_eq!("from another pass", text(delivered(&cache_dir, 6)));
    }

    #[test]
    fn a_pass_that_can_only_run_from_start_to_end_goes_on_through_what_exists() {
        let cache_dir = TempDir::new().unwrap();
        fs::write(delivered(&cache_dir, 1), "already there").unwrap();
        let mut work = open(&cache_dir, 0, i32::MAX, false);
        write(&work, 0, "a");
        write(&work, 1, "b");
        write(&work, 2, "c");

        assert!(work.promote_closed().unwrap());
        assert_eq!("already there", text(delivered(&cache_dir, 1)));
    }

    #[test]
    fn a_pass_stops_where_another_running_pass_began() {
        let cache_dir = TempDir::new().unwrap();
        let mut work = PassWorkDir::new(cache_dir.path(), PREFIX, 0, i32::MAX, true, |index| index == 2).unwrap();
        write(&work, 0, "a");
        write(&work, 1, "b");
        write(&work, 2, "c");

        assert!(!work.promote_closed().unwrap());
        assert!(!delivered(&cache_dir, 2).exists(), "that one is the other pass's to write");
    }

    #[test]
    fn a_pass_stops_at_the_end_of_its_range() {
        let cache_dir = TempDir::new().unwrap();
        let mut work = open(&cache_dir, 0, 2, true);
        write(&work, 0, "a");
        write(&work, 1, "b");
        write(&work, 2, "c");

        assert!(!work.promote_closed().unwrap());
        assert!(delivered(&cache_dir, 1).exists());
        assert!(!delivered(&cache_dir, 2).exists());
    }

    #[test]
    fn the_warm_up_segment_before_the_first_valid_index_is_thrown_away() {
        let cache_dir = TempDir::new().unwrap();
        let mut work = open(&cache_dir, 5, i32::MAX, true);
        write(&work, 4, "priming and warm-up frames");
        write(&work, 5, "real");
        write(&work, 6, "open");

        assert!(work.promote_closed().unwrap());
        assert!(!delivered(&cache_dir, 4).exists());
        assert!(delivered(&cache_dir, 5).exists());
        assert_eq!(Some(5), work.first_promoted());
    }

    #[test]
    fn empty_files_are_not_delivered() {
        let cache_dir = TempDir::new().unwrap();
        let mut work = open(&cache_dir, 0, i32::MAX, true);
        write(&work, 0, "");
        write(&work, 1, "x");

        work.promote_all().unwrap();
        assert!(!delivered(&cache_dir, 0).exists());
    }

    #[test]
    fn discarding_removes_what_was_still_being_written() {
        let cache_dir = TempDir::new().unwrap();
        let work = open(&cache_dir, 0, i32::MAX, true);
        write(&work, 0, "half");

        work.discard();
        assert!(!work.dir().exists());
        assert!(!delivered(&cache_dir, 0).exists(), "a stopped pass leaves no partial segment behind");
    }

    #[test]
    fn leftovers_of_a_crashed_server_are_removed() {
        let cache_dir = TempDir::new().unwrap();
        let crashed = open(&cache_dir, 0, i32::MAX, true);
        write(&crashed, 0, "half");
        fs::write(delivered(&cache_dir, 7), "kept").unwrap();

        discard_leftovers(cache_dir.path());
        assert!(!crashed.dir().exists());
        assert!(delivered(&cache_dir, 7).exists());
    }

    #[test]
    fn indexes_are_read_from_segment_names_of_the_prefix_only() {
        assert_eq!(Some(42), index_of("seg_video_720p_00042.ts", PREFIX));
        assert_eq!(None, index_of("seg_video_480p_00042.ts", PREFIX));
        assert_eq!(None, index_of("seg_video_720p_00042.ts.tmp", PREFIX));
        assert_eq!(None, index_of("seg_video_720p_abc.ts", PREFIX));
    }

    fn mp4_box(kind: &str, length: usize) -> Vec<u8> {
        let mut bytes = vec![0; length];
        bytes[..4].copy_from_slice(&(length as u32).to_be_bytes());
        bytes[4..8].copy_from_slice(kind.as_bytes());
        bytes
    }

    fn mp4_file() -> Vec<u8> {
        [mp4_box("ftyp", 24), mp4_box("moov", 700), mp4_box("moof", 100), mp4_box("mdat", 4000)].concat()
    }

    #[test]
    fn a_segment_of_fragmented_mp4_is_delivered_without_its_header() {
        let cache_dir = TempDir::new().unwrap();
        let mut work = PassWorkDir::new(cache_dir.path(), FMP4_PREFIX, 0, i32::MAX, true, |_| false).unwrap();
        fs::write(work.dir().join("seg_video_fmp4_00000.m4s"), mp4_file()).unwrap();
        fs::write(work.dir().join("seg_video_fmp4_00001.m4s"), mp4_file()).unwrap();

        work.promote_all().unwrap();
        let delivered = segment_path(cache_dir.path(), FMP4_PREFIX, 0);
        assert_eq!("seg_video_fmp4_00000.m4s", delivered.file_name().unwrap().to_string_lossy());
        let body = fs::read(delivered).unwrap();
        assert_eq!(4100, body.len());
        assert_eq!(b"moof", &body[4..8]);
        assert_eq!(Some(1), index_of("seg_video_fmp4_00001.m4s", FMP4_PREFIX));
        assert_eq!(None, index_of("seg_video_fmp4_init.mp4", FMP4_PREFIX));
        assert_eq!(None, index_of("seg_video_fmp4_00001.ts", FMP4_PREFIX));
    }

    #[test]
    fn the_header_of_an_mp4_file_is_what_comes_before_its_first_fragment() {
        let cache_dir = TempDir::new().unwrap();
        let with_header = cache_dir.path().join("init_00000.m4s");
        fs::write(&with_header, mp4_file()).unwrap();
        let fragment_only = cache_dir.path().join("no-header.m4s");
        fs::write(&fragment_only, mp4_box("moof", 100)).unwrap();
        let no_fragment = cache_dir.path().join("no-fragment.mp4");
        fs::write(&no_fragment, mp4_box("ftyp", 24)).unwrap();

        let found = header(&with_header).unwrap();
        assert_eq!(724, found.len());
        assert_eq!(b"ftyp", &found[4..8]);
        assert_eq!(0, header(&fragment_only).unwrap().len());
        assert_eq!(0, header(&no_fragment).unwrap().len());
    }

    #[test]
    fn a_box_too_large_for_four_bytes_tells_its_length_in_eight() {
        let cache_dir = TempDir::new().unwrap();
        let mut large = mp4_box("free", 40);
        large[..4].copy_from_slice(&1u32.to_be_bytes());
        large[8..16].copy_from_slice(&40u64.to_be_bytes());
        let file = cache_dir.path().join("large.mp4");
        fs::write(&file, [large, mp4_box("moof", 100)].concat()).unwrap();
        assert_eq!(40, header(&file).unwrap().len());

        let broken = cache_dir.path().join("broken.mp4");
        let mut short = mp4_box("free", 8);
        short[..4].copy_from_slice(&4u32.to_be_bytes());
        fs::write(&broken, [short, mp4_box("moof", 100)].concat()).unwrap();
        assert_eq!(0, header(&broken).unwrap().len(), "a box shorter than its own header");
    }

    #[test]
    fn an_hvcc_box_with_nothing_behind_its_fixed_part_holds_no_parameter_sets() {
        assert!(!holds_parameter_sets(&mp4_box("hvcC", 31)));
        assert!(holds_parameter_sets(&mp4_box("hvcC", 120)));
        assert!(!holds_parameter_sets(&mp4_box("avcC", 120)), "no hvcC box at all");
        assert!(!holds_parameter_sets(&[0; 3]));
    }

    #[test]
    fn the_names_of_fragmented_mp4_are_told_from_those_of_mpeg_ts() {
        assert!(is_fmp4("seg_audio_3_fmp4_") && is_fmp4(FMP4_PREFIX) && !is_fmp4(PREFIX));
        assert_eq!(".m4s", suffix_of(FMP4_PREFIX));
        assert_eq!(".ts", suffix_of(PREFIX));
        assert!(is_fmp4_init("seg_audio_3_fmp4_init.mp4") && is_fmp4_init(crate::playlist::FMP4_INIT));
        assert!(!is_fmp4_init("seg_video_fmp4_00000.m4s"));
        assert!(is_segment("seg_video_fmp4_00000.m4s") && is_segment("seg_video_720p_00000.ts"));
        assert!(!is_segment("stream_video_720p.m3u8") && !is_segment("seg_video_fmp4_init.mp4"));
        assert_eq!(Some(1), index_of("seg_audio_3_fmp4_00001.m4s", "seg_audio_3_fmp4_"));
    }

    #[cfg(unix)]
    #[test]
    fn a_scratch_directory_is_for_this_process_alone() {
        let scratch = scratch_directory("ister-test").unwrap();
        let mode = fs::metadata(&scratch).unwrap().permissions().mode();
        fs::remove_dir(&scratch).unwrap();
        assert_eq!(0o700, mode & 0o777);
    }

    #[cfg(unix)]
    /// A stopped pass's FFmpeg lives a moment longer than whoever stopped it is told; the
    /// directory must not go from under it.
    #[test]
    fn waits_for_a_process_that_still_writes_into_the_directory() {
        let dir = TempDir::new().unwrap();
        let mut writer = Command::new("sh")
            .args(["-c", "sleep 1; true", "writer"])
            .arg(dir.path().join("seg_%05d.ts"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        await_writers(dir.path(), Duration::from_millis(10_000));
        let alive = writer.try_wait().unwrap().is_none();
        let _ = writer.kill();
        let _ = writer.wait();
        assert!(!alive, "the directory was given up while its writer was alive");
    }

    #[cfg(unix)]
    #[test]
    fn gives_up_on_a_writer_that_does_not_stop() {
        let dir = TempDir::new().unwrap();
        // The `sleep` outlives its shell; with this process's output in hand it would keep
        // whoever reads that output waiting for it.
        let mut writer = Command::new("sh")
            .args(["-c", "sleep 30; true", "writer"])
            .arg(dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let begun = Instant::now();
        await_writers(dir.path(), Duration::from_millis(200));
        let waited = begun.elapsed();
        let alive = writer.try_wait().unwrap().is_none();
        let _ = writer.kill();
        let _ = writer.wait();
        assert!(waited >= Duration::from_millis(200), "it did not wait for its writer at all");
        assert!(waited < Duration::from_millis(5_000));
        assert!(alive);
    }
}
