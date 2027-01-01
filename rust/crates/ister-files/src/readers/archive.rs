//! One entry of a zip container (an epub, a cbz) on this machine: what it is, and its bytes.

use std::fs::File;
use std::io::{BufReader, Read, SeekFrom};
use std::path::{Path, PathBuf};

use axum::body::{Body, Bytes};
use tokio::io::AsyncSeekExt;
use tokio::sync::mpsc;
use zip::{CompressionMethod, ZipArchive};

use crate::range::{self, ByteRange};

/// An entry as the directory of the archive describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    index: usize,
    pub(super) crc32: u32,
    /// The size of what the entry unpacks to.
    pub(super) size: u64,
    /// Where the bytes of the entry begin in the archive, when they lie there as they are.
    stored_at: Option<u64>,
}

impl Entry {
    /// What the bytes of the entry are known by: it changes when they do.
    pub(super) fn identity(&self) -> String {
        format!("{:x}-{}", self.crc32, self.size)
    }
}

fn open(path: &Path) -> std::io::Result<ZipArchive<BufReader<File>>> {
    Ok(ZipArchive::new(BufReader::new(File::open(path)?))?)
}

/// The entry of that name; `None` when there is none, or it is a folder. Blocking.
pub(super) fn find(path: &Path, name: &str) -> std::io::Result<Option<Entry>> {
    let mut archive = open(path)?;
    let Some(index) = index_of(&mut archive, name) else { return Ok(None) };
    let entry = archive.by_index(index)?;
    if entry.is_dir() {
        return Ok(None);
    }
    let stored = entry.compression() == CompressionMethod::Stored && !entry.encrypted();
    Ok(Some(Entry { index, crc32: entry.crc32(), size: entry.size(), stored_at: stored.then(|| entry.data_start()) }))
}

/// Names are UTF-8 whatever the flag of an entry says, so a name the archive does not know as
/// it declares its names is looked for by its bytes.
fn index_of(archive: &mut ZipArchive<BufReader<File>>, name: &str) -> Option<usize> {
    if let Some(index) = archive.index_for_name(name) {
        return Some(index);
    }
    if name.is_ascii() {
        return None;
    }
    (0..archive.len()).find(|index| archive.by_index_raw(*index).is_ok_and(|entry| entry.name_raw() == name.as_bytes()))
}

/// All of an entry. Blocking; for what is small (a page of a comic).
pub(super) fn read(path: &Path, entry: &Entry) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(entry.size.min(64 * 1024 * 1024) as usize);
    open(path)?.by_index(entry.index)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The bytes of an entry, or a range of them, as a body that is read while it is sent.
///
/// An entry that lies in the archive as it is (the usual way for the audio of a read-aloud
/// book) is read straight from the file, at the place asked for. A packed one is unpacked
/// from its start, and what comes before the range is thrown away.
pub(super) async fn body(path: &Path, entry: &Entry, range: Option<ByteRange>) -> std::io::Result<Body> {
    let (start, length) = range.map_or((0, entry.size), |range| (range.start, range.length()));
    if let Some(stored_at) = entry.stored_at {
        let mut file = tokio::fs::File::open(path).await?;
        file.seek(SeekFrom::Start(stored_at + start)).await?;
        return Ok(range::body_of(file, length));
    }
    let (chunks, received) = mpsc::channel::<std::io::Result<Bytes>>(4);
    let (path, index) = (path.to_path_buf(), entry.index);
    tokio::task::spawn_blocking(move || unpack(path, index, start, length, chunks));
    Ok(Body::from_stream(futures_util::stream::unfold(received, |mut received| async {
        received.recv().await.map(|chunk| (chunk, received))
    })))
}

/// Unpacks `length` bytes of an entry from `start` into the channel, until they are all sent
/// or nobody listens any more.
fn unpack(path: PathBuf, index: usize, start: u64, length: u64, chunks: mpsc::Sender<std::io::Result<Bytes>>) {
    let send = || -> std::io::Result<()> {
        let mut archive = open(&path)?;
        let mut entry = archive.by_index(index)?;
        std::io::copy(&mut entry.by_ref().take(start), &mut std::io::sink())?;
        let mut wanted = entry.take(length);
        loop {
            let mut chunk = vec![0; 64 * 1024];
            let read = wanted.read(&mut chunk)?;
            chunk.truncate(read);
            if read == 0 || chunks.blocking_send(Ok(chunk.into())).is_err() {
                return Ok(());
            }
        }
    };
    if let Err(error) = send() {
        let _ = chunks.blocking_send(Err(error));
    }
}
