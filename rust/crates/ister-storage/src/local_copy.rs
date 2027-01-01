//! A local file for code that cannot read a stream: zip archives (epub/cbz), PDF parsers and
//! external tools. For a LOCAL directory the file's own path is handed back untouched; for S3
//! the object is downloaded once into `app.ister.s3.local-copy-dir` and kept as an LRU cache
//! (size cap `local-copy-max-bytes`), so an epub the reader keeps paging through is fetched
//! once, not per request.
//!
//! ```text
//! let handle = local_copy.of(&directory, &media_file.path).await?;
//! parse(handle.path());
//! ```
//! Dropping the handle releases the in-use pin; it never deletes the copy.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use ister_config::{Config, ConfigError};
use ister_db::rows::Directory;
use sha2::{Digest, Sha256};

use crate::config::S3Properties;
use crate::fs_util;
use crate::object_store::ObjectRef;
use crate::path_strings::is_blank;
use crate::registry::ObjectStoreRegistry;
use crate::Result;

pub struct LocalCopy {
    registry: Arc<ObjectStoreRegistry>,
    scratch_dir: PathBuf,
    max_bytes: u64,
    sweep_interval: Duration,
    in_use: Arc<InUse>,
}

/// Reference count plus the lock a concurrent download of the same object waits on.
#[derive(Default)]
struct Pin {
    count: AtomicUsize,
    download: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct InUse {
    pins: Mutex<HashMap<PathBuf, Arc<Pin>>>,
}

impl InUse {
    fn pins(&self) -> MutexGuard<'_, HashMap<PathBuf, Arc<Pin>>> {
        self.pins.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn pin(&self, target: &Path) -> Arc<Pin> {
        let mut pins = self.pins();
        let pin = pins.entry(target.to_path_buf()).or_default().clone();
        pin.count.fetch_add(1, Ordering::SeqCst);
        pin
    }

    fn release(&self, target: &Path, pin: &Arc<Pin>) {
        let mut pins = self.pins();
        if pin.count.fetch_sub(1, Ordering::SeqCst) <= 1 && pins.get(target).is_some_and(|held| Arc::ptr_eq(held, pin)) {
            pins.remove(target);
        }
    }

    fn contains(&self, target: &Path) -> bool {
        self.pins().contains_key(target)
    }
}

/// The path of a file that can be opened, and for a downloaded copy the claim that keeps the
/// sweep away from it for as long as the handle lives.
pub struct Handle {
    path: PathBuf,
    pin: Option<(Arc<InUse>, Arc<Pin>)>,
}

impl Handle {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if let Some((in_use, pin)) = &self.pin {
            in_use.release(&self.path, pin);
        }
    }
}

impl LocalCopy {
    /// `tmp_dir` (`app.ister.server.tmp-dir`) is where the scratch directory goes when
    /// `app.ister.s3.local-copy-dir` names none.
    pub fn new(registry: Arc<ObjectStoreRegistry>, properties: &S3Properties, tmp_dir: &str) -> Self {
        let scratch_dir = match properties.local_copy_dir.as_deref() {
            Some(dir) if !is_blank(dir) => PathBuf::from(dir),
            _ => Path::new(tmp_dir).join("s3-scratch"),
        };
        Self {
            registry,
            scratch_dir,
            max_bytes: properties.local_copy_max_bytes,
            sweep_interval: properties.local_copy_sweep_interval,
            in_use: Arc::default(),
        }
    }

    pub fn from_config(config: &Config, registry: Arc<ObjectStoreRegistry>) -> std::result::Result<Self, ConfigError> {
        Ok(Self::new(registry, &S3Properties::from_config(config)?, &config.string("app.ister.server.tmp-dir")?))
    }

    fn target(&self, path: &str, object: &ObjectRef) -> PathBuf {
        self.scratch_dir.join(sha256(path)).join(object.file_name())
    }

    /// The local path of a file for request handlers that read it right away and cannot hold a
    /// handle across a streamed response: for LOCAL the path itself, for S3 the cached copy
    /// (downloaded now if needed); `None` when the object does not exist. The copy is not
    /// pinned: it was just touched, so the LRU sweep takes it last.
    pub async fn local_path(&self, directory: &Directory, path: &str) -> Result<Option<PathBuf>> {
        match self.of(directory, path).await {
            Ok(handle) => Ok(Some(handle.path().to_path_buf())),
            Err(error) if error.is_not_found() => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn of(&self, directory: &Directory, path: &str) -> Result<Handle> {
        if !ObjectRef::is_s3_uri(path) {
            return Ok(Handle { path: PathBuf::from(path), pin: None });
        }
        let object = ObjectRef::parse(path)?;
        let target = self.target(path, &object);
        let pin = self.in_use.pin(&target);
        // From here on the handle holds the pin: whatever fails below releases it on the way out.
        let handle = Handle { path: target, pin: Some((self.in_use.clone(), pin.clone())) };
        let target = handle.path();
        if fs_util::is_regular_file(target).await {
            touch(target).await?;
        } else {
            let _downloading = pin.download.lock().await;
            if !fs_util::is_regular_file(target).await {
                tracing::debug!("Downloading {path} to {}", target.display());
                self.registry.for_directory(directory)?.copy_to_local(&object.key, target).await?;
            }
        }
        Ok(handle)
    }

    /// Forgets the copy of one object, because the object was replaced: copies are keyed on
    /// the path alone, so the next reader would otherwise get the old bytes. A copy somebody
    /// is reading right now stays until the sweep takes it; that reader opened the old file
    /// and finishes on it.
    pub fn evict(&self, path: &str) {
        let Ok(object) = ObjectRef::parse(path) else { return };
        let target = self.target(path, &object);
        if self.in_use.contains(&target) {
            return;
        }
        if let Err(error) = remove_copy(&target) {
            tracing::debug!("Cannot evict {}: {error}", target.display());
        }
    }

    /// Drops the least recently used copies until the scratch dir fits the cap. Pinned files
    /// stay. Reads and deletes on the calling thread: from a task, go through
    /// [`LocalCopy::run_sweeps`] or a blocking section.
    pub fn sweep(&self) {
        sweep(&self.scratch_dir, self.max_bytes, &self.in_use);
    }

    /// Sweeps now and then again after every `app.ister.s3.local-copy-sweep-interval`, for as
    /// long as the task it runs in lives.
    pub async fn run_sweeps(&self) {
        loop {
            let (scratch_dir, max_bytes, in_use) = (self.scratch_dir.clone(), self.max_bytes, self.in_use.clone());
            if let Err(error) = tokio::task::spawn_blocking(move || sweep(&scratch_dir, max_bytes, &in_use)).await {
                tracing::warn!("The sweep of {} broke off: {error}", self.scratch_dir.display());
            }
            tokio::time::sleep(self.sweep_interval).await;
        }
    }
}

async fn touch(target: &Path) -> Result<()> {
    let target = target.to_path_buf();
    let touched = tokio::task::spawn_blocking(move || {
        std::fs::OpenOptions::new().write(true).open(&target)?.set_modified(SystemTime::now())
    })
    .await;
    match touched {
        Ok(result) => Ok(result?),
        Err(error) => Err(std::io::Error::other(error).into()),
    }
}

fn delete_if_exists(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The copy and the folder of its own it sits in.
fn remove_copy(file: &Path) -> std::io::Result<()> {
    delete_if_exists(file)?;
    if let Some(parent) = file.parent() {
        match std::fs::remove_dir(parent) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

fn sweep(scratch_dir: &Path, max_bytes: u64, in_use: &InUse) {
    if !scratch_dir.is_dir() {
        return;
    }
    let mut files: Vec<(PathBuf, SystemTime, u64)> = Vec::new();
    let walked = fs_util::walk_files(scratch_dir, &mut |path| {
        let metadata = std::fs::metadata(&path).ok();
        let modified = metadata.as_ref().and_then(|m| m.modified().ok()).unwrap_or(SystemTime::UNIX_EPOCH);
        files.push((path, modified, metadata.map_or(0, |m| m.len())));
        true
    });
    if let Err(error) = walked {
        tracing::warn!("Cannot sweep {}: {error}", scratch_dir.display());
        return;
    }
    files.sort_by_key(|(_, modified, _)| *modified);
    let mut total: u64 = files.iter().map(|(_, _, size)| size).sum();
    for (file, _, size) in &files {
        if total <= max_bytes {
            break;
        }
        if in_use.contains(file) || file.as_os_str().as_encoded_bytes().ends_with(b".part") {
            continue;
        }
        match remove_copy(file) {
            Ok(()) => total -= size,
            Err(error) => tracing::debug!("Cannot delete {}: {error}", file.display()),
        }
    }
}

pub(crate) fn sha256(value: &str) -> String {
    Sha256::digest(value.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StorageError;
    use crate::testing::{ScriptedStore, local_directory, registry_of, s3_directory};
    use tempfile::TempDir;

    const URI: &str = "s3://bucket/library/Author/Book.epub";
    const KEY: &str = "library/Author/Book.epub";

    struct Fixture {
        tmp: TempDir,
        scratch_dir: PathBuf,
        store: Arc<ScriptedStore>,
        directory: Directory,
        subject: LocalCopy,
    }

    fn properties(dir: Option<&Path>, max_bytes: u64) -> S3Properties {
        S3Properties {
            local_copy_dir: dir.map(|dir| dir.to_str().unwrap().to_string()),
            local_copy_max_bytes: max_bytes,
            ..S3Properties::default()
        }
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let scratch_dir = tmp.path().join("scratch");
        let store = ScriptedStore::new();
        let subject = LocalCopy::new(
            registry_of("main", store.clone()),
            &properties(Some(&scratch_dir), 100),
            tmp.path().join("unused-tmp").to_str().unwrap(),
        );
        let directory = s3_directory("s3-books", "s3://bucket/library", "main");
        Fixture { tmp, scratch_dir, store, directory, subject }
    }

    impl Fixture {
        fn expected_target(&self, uri: &str) -> PathBuf {
            self.scratch_dir.join(sha256(uri)).join(ObjectRef::parse(uri).unwrap().file_name())
        }

        async fn read_through(&self) -> PathBuf {
            self.subject.of(&self.directory, URI).await.unwrap().path().to_path_buf()
        }

        fn downloads(&self) -> Vec<String> {
            self.store.calls_of("copy_to_local")
        }

        /// A copy that was not downloaded through the subject, of a given age.
        fn file(&self, name: &str, size: usize, last_modified: &str) -> PathBuf {
            let dir = self.scratch_dir.join(sha256(name));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join(name);
            std::fs::write(&file, vec![0u8; size]).unwrap();
            set_modified(&file, last_modified);
            file
        }
    }

    fn set_modified(file: &Path, time: &str) {
        let time: chrono::DateTime<chrono::Utc> = time.parse().unwrap();
        std::fs::OpenOptions::new().write(true).open(file).unwrap().set_modified(time.into()).unwrap();
    }

    fn modified(file: &Path) -> chrono::DateTime<chrono::Utc> {
        std::fs::metadata(file).unwrap().modified().unwrap().into()
    }

    fn missing() -> impl Fn(String, PathBuf) -> futures_util::future::BoxFuture<'static, Result<()>> + Send + Sync {
        |key, _| Box::pin(async move { Err(StorageError::NotFound(key)) })
    }

    #[tokio::test]
    async fn local_copy_dir_falls_back_to_tmp_dir_when_unset() {
        let t = fixture();
        let fallback = LocalCopy::new(registry_of("main", t.store.clone()), &properties(None, 100), t.tmp.path().to_str().unwrap());
        t.store.downloads_write(Some("x"));

        let handle = fallback.of(&t.directory, URI).await.unwrap();
        assert!(handle.path().starts_with(t.tmp.path().join("s3-scratch")));
    }

    #[tokio::test]
    async fn the_scratch_directory_and_its_cap_come_from_the_s3_keys() {
        let env = |pairs: &[(&str, &str)]| {
            Config::with_defaults(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string()))).unwrap()
        };
        let registry = || Arc::new(ObjectStoreRegistry::default());

        let shipped = LocalCopy::from_config(&env(&[("TMP_DIR", "/var/tmp/ister/")]), registry()).unwrap();
        assert_eq!(shipped.scratch_dir, PathBuf::from("/var/tmp/ister/s3-scratch/"));
        assert_eq!(shipped.max_bytes, 2 * 1024 * 1024 * 1024);
        assert_eq!(shipped.sweep_interval, Duration::from_secs(600));

        let set = LocalCopy::from_config(
            &env(&[("S3_LOCAL_COPY_DIR", "/scratch"), ("S3_LOCAL_COPY_MAX_BYTES", "1000")]),
            registry(),
        )
        .unwrap();
        assert_eq!(set.scratch_dir, PathBuf::from("/scratch"));
        assert_eq!(set.max_bytes, 1000);

        let blank = LocalCopy::from_config(&env(&[("S3_LOCAL_COPY_DIR", ""), ("TMP_DIR", "/var/tmp/ister/")]), registry()).unwrap();
        assert_eq!(blank.scratch_dir, PathBuf::from("/var/tmp/ister/s3-scratch"));
    }

    #[tokio::test]
    async fn local_path_is_handed_back_untouched() {
        let t = fixture();
        let local = local_directory("local", "/media");
        let handle = t.subject.of(&local, "/media/Movies/film.mkv").await.unwrap();
        assert_eq!(handle.path(), Path::new("/media/Movies/film.mkv"));
        assert!(t.store.calls().is_empty());
    }

    #[tokio::test]
    async fn cache_miss_downloads_into_hashed_scratch_dir() {
        let t = fixture();
        t.store.downloads_write(Some("epub bytes"));

        let handle = t.subject.of(&t.directory, URI).await.unwrap();
        assert_eq!(handle.path(), t.expected_target(URI));
        assert_eq!(std::fs::read_to_string(handle.path()).unwrap(), "epub bytes");
        assert_eq!(t.downloads(), [format!("copy_to_local {KEY} | {}", t.expected_target(URI).display())]);
    }

    #[tokio::test]
    async fn cache_hit_does_not_download_again_and_touches_the_file() {
        let t = fixture();
        t.store.downloads_write(Some("epub bytes"));
        let target = t.read_through().await;
        set_modified(&target, "2000-01-01T00:00:00Z");

        assert_eq!(t.read_through().await, target);

        assert_eq!(t.downloads().len(), 1);
        assert!(modified(&target) > "2001-01-01T00:00:00Z".parse::<chrono::DateTime<chrono::Utc>>().unwrap());
    }

    #[tokio::test]
    async fn closing_the_handle_keeps_the_copy() {
        let t = fixture();
        t.store.downloads_write(Some("epub bytes"));
        let target = t.read_through().await;
        assert!(target.is_file());
    }

    #[tokio::test]
    async fn different_objects_get_different_scratch_dirs_even_with_the_same_file_name() {
        let t = fixture();
        let other = "s3://bucket/library/Other/Book.epub";
        t.store.downloads_write(None);

        let first = t.subject.of(&t.directory, URI).await.unwrap();
        let second = t.subject.of(&t.directory, other).await.unwrap();
        assert_ne!(first.path(), second.path());
        assert_eq!(first.path().file_name().unwrap(), "Book.epub");
        assert_eq!(second.path().file_name().unwrap(), "Book.epub");
        assert_eq!(std::fs::read_to_string(first.path()).unwrap(), KEY);
        assert_eq!(std::fs::read_to_string(second.path()).unwrap(), "library/Other/Book.epub");
    }

    #[tokio::test]
    async fn store_failure_is_propagated_and_releases_the_pin() {
        let t = fixture();
        t.store.on_copy_to_local(missing());

        assert!(matches!(t.subject.of(&t.directory, URI).await, Err(StorageError::NotFound(_))));

        // the pin was released: evict is allowed to clean up the (absent) copy, i.e. nothing is in use
        assert!(!t.expected_target(URI).exists());
        assert!(!t.subject.in_use.contains(&t.expected_target(URI)));
        t.subject.evict(URI);
        assert!(!t.expected_target(URI).parent().unwrap().exists());
    }

    #[tokio::test]
    async fn a_directory_without_its_connection_here_is_an_error_that_releases_the_pin() {
        let t = fixture();
        let elsewhere = s3_directory("s3-books", "s3://bucket/library", "offsite");
        assert!(matches!(t.subject.of(&elsewhere, URI).await, Err(StorageError::State(_))));
        assert!(!t.subject.in_use.contains(&t.expected_target(URI)));
    }

    #[tokio::test]
    async fn local_path_is_none_when_the_object_does_not_exist() {
        let t = fixture();
        t.store.on_copy_to_local(missing());
        assert_eq!(t.subject.local_path(&t.directory, URI).await.unwrap(), None);
    }

    #[tokio::test]
    async fn local_path_is_the_cached_copy() {
        let t = fixture();
        t.store.downloads_write(Some("epub bytes"));

        let path = t.subject.local_path(&t.directory, URI).await.unwrap().unwrap();

        assert_eq!(path, t.expected_target(URI));
        assert!(path.is_file());
        // not pinned once it is handed out
        assert!(!t.subject.in_use.contains(&path));
    }

    #[tokio::test]
    async fn local_path_for_a_local_file_is_the_path_itself() {
        let t = fixture();
        let local = local_directory("local", "/media");
        assert_eq!(
            t.subject.local_path(&local, "/media/Books/a.epub").await.unwrap(),
            Some(PathBuf::from("/media/Books/a.epub"))
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_readers_download_once() {
        let t = Arc::new(fixture());
        let downloads = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(tokio::sync::Semaphore::new(0));
        let others_started = Arc::new(tokio::sync::Semaphore::new(0));
        {
            let (downloads, started, others_started) = (downloads.clone(), started.clone(), others_started.clone());
            t.store.on_copy_to_local(move |_, target| {
                let (downloads, started, others_started) = (downloads.clone(), started.clone(), others_started.clone());
                Box::pin(async move {
                    downloads.fetch_add(1, Ordering::SeqCst);
                    started.add_permits(3);
                    // keep the download in flight until the other readers are on their way to the same file
                    let all = tokio::time::timeout(Duration::from_secs(10), others_started.acquire_many(3)).await;
                    assert!(all.is_ok(), "the other readers never came");
                    tokio::fs::create_dir_all(target.parent().unwrap()).await?;
                    tokio::fs::write(&target, "epub bytes").await?;
                    Ok(())
                })
            });
        }

        let mut readers = vec![tokio::spawn({
            let t = t.clone();
            async move { t.read_through().await }
        })];
        for _ in 0..3 {
            let (t, started, others_started) = (t.clone(), started.clone(), others_started.clone());
            readers.push(tokio::spawn(async move {
                started.acquire().await.unwrap().forget();
                others_started.add_permits(1);
                t.read_through().await
            }));
        }
        for reader in readers {
            let path = tokio::time::timeout(Duration::from_secs(10), reader).await.unwrap().unwrap();
            assert_eq!(path, t.expected_target(URI));
        }

        assert_eq!(downloads.load(Ordering::SeqCst), 1);
        assert_eq!(std::fs::read_to_string(t.expected_target(URI)).unwrap(), "epub bytes");
        assert!(!t.subject.in_use.contains(&t.expected_target(URI)));
    }

    #[tokio::test]
    async fn evict_ignores_local_paths() {
        let t = fixture();
        t.subject.evict("/media/Books/a.epub");
        assert!(!t.scratch_dir.exists());
    }

    #[tokio::test]
    async fn evict_deletes_the_copy_and_its_directory() {
        let t = fixture();
        t.store.downloads_write(Some("old bytes"));
        let target = t.read_through().await;

        t.subject.evict(URI);

        assert!(!target.exists());
        assert!(!target.parent().unwrap().exists());
    }

    #[tokio::test]
    async fn evict_leaves_a_pinned_copy_alone() {
        let t = fixture();
        t.store.downloads_write(Some("old bytes"));
        let handle = t.subject.of(&t.directory, URI).await.unwrap();
        t.subject.evict(URI);
        assert!(handle.path().is_file());
    }

    #[tokio::test]
    async fn evict_of_an_unknown_object_is_a_no_op() {
        let t = fixture();
        std::fs::create_dir_all(&t.scratch_dir).unwrap();
        t.subject.evict("s3://bucket/library/never/downloaded.epub");
        assert!(t.scratch_dir.is_dir());
    }

    #[tokio::test]
    async fn evicted_copy_is_downloaded_again_on_the_next_read() {
        let t = fixture();
        t.store.downloads_write(Some("bytes"));
        t.read_through().await;
        t.subject.evict(URI);

        assert!(t.read_through().await.is_file());

        assert_eq!(t.downloads().len(), 2);
    }

    #[tokio::test]
    async fn sweep_without_scratch_dir_is_a_no_op() {
        let t = fixture();
        t.subject.sweep();
        assert!(!t.scratch_dir.exists());
    }

    #[tokio::test]
    async fn sweep_keeps_everything_under_the_cap() {
        let t = fixture();
        let a = t.file("a", 40, "2020-01-01T00:00:00Z");
        let b = t.file("b", 40, "2020-01-02T00:00:00Z");

        t.subject.sweep();

        assert!(a.exists());
        assert!(b.exists());
    }

    #[tokio::test]
    async fn sweep_drops_least_recently_used_first_until_under_the_cap() {
        let t = fixture();
        let oldest = t.file("oldest", 60, "2020-01-01T00:00:00Z");
        let middle = t.file("middle", 60, "2020-01-02T00:00:00Z");
        let newest = t.file("newest", 60, "2020-01-03T00:00:00Z");

        t.subject.sweep();

        assert!(!oldest.exists());
        assert!(!oldest.parent().unwrap().exists());
        assert!(!middle.exists());
        assert!(newest.exists());
    }

    #[tokio::test]
    async fn sweep_skips_pinned_copies_and_partial_downloads() {
        let t = fixture();
        t.store.downloads_write(Some(&"x".repeat(90)));
        let part = t.file("partial.epub.part", 90, "2020-01-01T00:00:00Z");
        let unpinned = t.file("unpinned", 90, "2020-01-02T00:00:00Z");

        let pinned = t.subject.of(&t.directory, URI).await.unwrap();
        set_modified(pinned.path(), "2019-01-01T00:00:00Z");

        t.subject.sweep();

        assert!(pinned.path().exists(), "a pinned copy is never swept");
        assert!(part.exists(), "an in-flight download is never swept");
        assert!(!unpinned.exists());
    }

    #[tokio::test]
    async fn sweep_takes_an_unpinned_copy_after_its_handle_closed() {
        let t = fixture();
        t.store.downloads_write(Some(&"x".repeat(90)));
        let target = t.read_through().await;
        set_modified(&target, "2019-01-01T00:00:00Z");
        t.file("newer", 90, "2020-01-01T00:00:00Z");

        t.subject.sweep();

        assert!(!target.exists());
        assert!(!target.parent().unwrap().exists());
    }

    #[tokio::test(start_paused = true)]
    async fn the_sweeps_come_back_after_every_interval() {
        let t = Arc::new(fixture());
        let first = t.file("first", 150, "2020-01-01T00:00:00Z");
        let sweeping = tokio::spawn({
            let t = t.clone();
            async move { t.subject.run_sweeps().await }
        });
        while first.exists() {
            tokio::task::yield_now().await;
        }
        let second = t.file("second", 150, "2020-01-02T00:00:00Z");
        // the paused clock jumps to the next sweep as soon as everything waits for it
        while second.exists() {
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        sweeping.abort();
    }

    #[test]
    fn sha256_is_stable_hex() {
        assert_eq!(sha256(""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256(URI), sha256(URI));
        assert_ne!(sha256(URI), sha256(&format!("{URI}x")));
    }
}
