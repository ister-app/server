//! Pushes what a transcode produces (segments, playlists, done markers) to wherever another node
//! will serve it from: the cluster-shared tmp store when there is one, else the node that asked
//! for the playback or the owner of the file.
//!
//! Deciding *when* passes start is not done here; this only knows *where* the output must go,
//! and runs the watcher that ships each segment once it is whole.

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use ister_db::rows::Directory;
use ister_node::{MediaFileInputResolver, RemoteNodeClient, TransferError};
use ister_storage::StorageError;
use ister_storage::tmp::{TmpStore, TmpStoreProvider};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::pass_work_dir;
use crate::settings::TranscoderSettings;
use crate::transcode_service::playlist_state::stable_segment_or_null;
use crate::transcode_service::{DONE_MARKER_PREFIX, PassHandle};

/// How long a watcher rests between two looks into the cache directory.
const WATCH_INTERVAL: Duration = Duration::from_millis(500);

/// Why a produced file did not arrive where it had to go.
#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error(transparent)]
    Transfer(#[from] TransferError),
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Where a produced file must be published besides the local tmp dir.
#[async_trait]
pub trait UploadTarget: Send + Sync {
    /// Publishes one file of the media file's working directory, under its own name.
    async fn upload(&self, media_file_id: Uuid, file: &Path) -> Result<(), UploadError>;

    /// What the target is called: in the log, and in the record of what was shipped to it. Two
    /// targets with the same name are the same place.
    fn name(&self) -> String;
}

/// Another node: the one that asked for the playback, or the owner of the file.
struct NodeTarget {
    client: RemoteNodeClient,
    node_url: String,
}

#[async_trait]
impl UploadTarget for NodeTarget {
    async fn upload(&self, media_file_id: Uuid, file: &Path) -> Result<(), UploadError> {
        Ok(self.client.upload_file(&self.node_url, media_file_id, file).await?)
    }

    fn name(&self) -> String {
        self.node_url.clone()
    }
}

/// The cluster-shared tmp store.
struct SharedTmpTarget {
    store: Arc<dyn TmpStore>,
}

#[async_trait]
impl UploadTarget for SharedTmpTarget {
    async fn upload(&self, media_file_id: Uuid, file: &Path) -> Result<(), UploadError> {
        Ok(self.store.put(media_file_id, file).await?)
    }

    fn name(&self) -> String {
        "shared tmp store".to_string()
    }
}

/// What has been shipped per rendition, shared by every watcher on it. Several passes can work
/// on one rendition at once (each from its own starting segment); each has a watcher, and
/// without a common record every one of them would ship the whole rendition again.
#[derive(Default)]
struct Shipped {
    done: Mutex<HashSet<String>>,
    in_flight: Mutex<HashSet<String>>,
}

/// Holds a file name in the in-flight set; gives it back however the upload ends, also when
/// the watcher is dropped halfway.
struct InFlight<'a> {
    shipped: &'a Shipped,
    name: &'a str,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        locked(&self.shipped.in_flight).remove(self.name);
    }
}

/// Every set is whole after each statement that touches it, so what a panicked holder left
/// behind is as good as any.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn strip_slash(url: &str) -> &str {
    url.strip_suffix('/').unwrap_or(url)
}

/// A segment, or the initialization segment the fragmented-MP4 ones need.
fn is_shipped(name: &str) -> bool {
    pass_work_dir::is_segment(name) || pass_work_dir::is_fmp4_init(name)
}

/// The names of the files of a rendition in the cache directory that are to be shipped, sorted.
fn shippable(cache_dir: &Path, prefix: &str) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for file in std::fs::read_dir(cache_dir)? {
        let name = file?.file_name().to_string_lossy().into_owned();
        if name.starts_with(prefix) && is_shipped(&name) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// Knows where the output of a pass must go and ships it there. Used behind an [`Arc`].
pub struct SegmentUploadCoordinator {
    remote_node_client: RemoteNodeClient,
    input_resolver: Arc<MediaFileInputResolver>,
    tmp_store_provider: Arc<TmpStoreProvider>,
    /// This node's public URL, as other nodes and clients see it.
    own_url: String,
    /// After the pass completes, failed segment uploads are retried for at most this long.
    upload_drain_timeout: Duration,
    /// Where produced segments/playlists of a file must be pushed to besides the local tmp dir:
    /// the requesting node of an S3 file, or the owner of a LOCAL file this helper transcodes.
    /// Keyed by media file id, filled when a pass starts, read when a playlist is rewritten.
    upload_targets: Mutex<HashMap<Uuid, String>>,
    shipped: Mutex<HashMap<String, Arc<Shipped>>>,
}

impl SegmentUploadCoordinator {
    pub fn new(
        remote_node_client: RemoteNodeClient,
        input_resolver: Arc<MediaFileInputResolver>,
        tmp_store_provider: Arc<TmpStoreProvider>,
        settings: &TranscoderSettings,
    ) -> Self {
        Self {
            remote_node_client,
            input_resolver,
            tmp_store_provider,
            own_url: settings.own_url.clone(),
            upload_drain_timeout: settings.upload_drain_timeout,
            upload_targets: Mutex::default(),
            shipped: Mutex::default(),
        }
    }

    /// This node's public URL as configured, possibly blank.
    pub fn own_url(&self) -> &str {
        &self.own_url
    }

    /// Ships every whole segment with the given prefix to the target until the pass is done and
    /// all are uploaded, and the done marker after them. The watcher runs on a task of its own;
    /// the handle is for those who want to wait for it.
    pub fn watch(
        self: &Arc<Self>,
        cache_dir: PathBuf,
        segment_prefix: String,
        target: Arc<dyn UploadTarget>,
        media_file_id: Uuid,
        pass: PassHandle,
    ) -> JoinHandle<()> {
        let coordinator = self.clone();
        tokio::spawn(async move {
            coordinator.watch_and_upload(&cache_dir, &segment_prefix, target.as_ref(), media_file_id, &pass).await;
        })
    }

    /// A requester that is another node becomes the push target for everything this node
    /// produces for the file; a request of this node itself ends that.
    pub fn remember_upload_target(&self, media_file_id: Option<Uuid>, requesting_node_url: Option<&str>) {
        let (Some(media_file_id), Some(requesting_node_url)) = (media_file_id, requesting_node_url) else { return };
        if requesting_node_url.trim().is_empty() {
            return;
        }
        let requester = strip_slash(requesting_node_url);
        if !self.own_url.trim().is_empty() && strip_slash(&self.own_url) == requester {
            locked(&self.upload_targets).remove(&media_file_id);
        } else {
            locked(&self.upload_targets).insert(media_file_id, requester.to_string());
        }
    }

    /// The node that asked for the playback of the file, when that is another node.
    pub fn requester_of(&self, media_file_id: Uuid) -> Option<String> {
        locked(&self.upload_targets).get(&media_file_id).cloned()
    }

    /// Where the produced segments and playlists must be pushed to, if anywhere: the shared tmp
    /// store when there is one, else the node that requested playback when that is not this
    /// node (an S3 file transcoded by another attached node, or a helper), else, for a LOCAL
    /// file owned elsewhere, its owner. `None` when this node serves the file itself.
    ///
    /// `directory` is the directory of the media file.
    pub async fn upload_target(
        &self,
        directory: &Directory,
        media_file_id: Uuid,
    ) -> Result<Option<Arc<dyn UploadTarget>>, StorageError> {
        if let Some(store) = self.tmp_store_provider.shared() {
            // Everything goes to the cluster-shared store; whoever serves the playback reads
            // it through from there, so the requester and the owner no longer matter.
            return Ok(Some(Arc::new(SharedTmpTarget { store })));
        }
        if let Some(requester) = self.requester_of(media_file_id) {
            return Ok(Some(self.node_target(requester)));
        }
        Ok(self.input_resolver.remote_node(directory).await?.map(|node| self.node_target(node.url)))
    }

    fn node_target(&self, node_url: String) -> Arc<dyn UploadTarget> {
        Arc::new(NodeTarget { client: self.remote_node_client.clone(), node_url })
    }

    fn shipped_for(&self, key: String) -> Arc<Shipped> {
        locked(&self.shipped).entry(key).or_default().clone()
    }

    async fn watch_and_upload(
        &self,
        cache_dir: &Path,
        prefix: &str,
        target: &dyn UploadTarget,
        media_file_id: Uuid,
        pass: &PassHandle,
    ) {
        let uploaded = self.shipped_for(format!("{}/{prefix}->{}", cache_dir.display(), target.name()));
        let mut drain_deadline: Option<Instant> = None;
        let mut running = true;
        while running && (!pass.is_done() || !all_uploaded(cache_dir, prefix, &uploaded)) {
            if pass.is_done() {
                // Pass finished but uploads are incomplete (e.g. peer unreachable): keep
                // retrying for a bounded drain window instead of looping forever.
                let deadline = *drain_deadline.get_or_insert_with(|| Instant::now() + self.upload_drain_timeout);
                running = Instant::now() <= deadline;
                if !running {
                    warn!(
                        "Giving up uploading remaining segments for {} after {} ms",
                        cache_dir.display(),
                        self.upload_drain_timeout.as_millis()
                    );
                }
            }
            running = running && self.scan_and_upload_batch(cache_dir, prefix, target, media_file_id, &uploaded).await;
        }
        if pass.is_done() && !pass.is_completed_exceptionally() {
            upload_done_marker(cache_dir, prefix, target, media_file_id).await;
        }
    }

    /// One look into the cache directory; false when there is nothing left to watch.
    async fn scan_and_upload_batch(
        &self,
        cache_dir: &Path,
        prefix: &str,
        target: &dyn UploadTarget,
        media_file_id: Uuid,
        uploaded: &Shipped,
    ) -> bool {
        let names = match shippable(cache_dir, prefix) {
            Ok(names) => names,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                debug!("Cache dir removed, stopping watcher: {}", cache_dir.display());
                let gone = format!("{}/", cache_dir.display());
                locked(&self.shipped).retain(|key, _| !key.starts_with(&gone));
                return false;
            }
            Err(error) => {
                warn!("Watcher error in {}: {error}", cache_dir.display());
                return false;
            }
        };
        for name in names {
            if !locked(&uploaded.done).contains(&name) {
                try_upload_segment(target, media_file_id, &cache_dir.join(&name), &name, uploaded).await;
            }
        }
        tokio::time::sleep(WATCH_INTERVAL).await;
        true
    }
}

async fn try_upload_segment(target: &dyn UploadTarget, media_file_id: Uuid, file: &Path, name: &str, uploaded: &Shipped) {
    if !locked(&uploaded.in_flight).insert(name.to_string()) {
        return; // another watcher on this rendition is shipping it right now
    }
    let _in_flight = InFlight { shipped: uploaded, name };
    if locked(&uploaded.done).contains(name) {
        return;
    }
    let shipped = match stable_segment_or_null(file) {
        Ok(None) => return,
        Ok(Some(_)) => target.upload(media_file_id, file).await,
        Err(error) => Err(UploadError::Io(error)),
    };
    match shipped {
        Ok(()) => {
            locked(&uploaded.done).insert(name.to_string());
        }
        Err(error) => warn!("Segment upload failed: {}: {error}", file.display()),
    }
}

/// The done marker goes last: a reader that sees it may serve every segment without waiting for
/// it to arrive, so it must never be there before the segments themselves.
async fn upload_done_marker(cache_dir: &Path, prefix: &str, target: &dyn UploadTarget, media_file_id: Uuid) {
    let marker = cache_dir.join(format!("{DONE_MARKER_PREFIX}{prefix}"));
    if !marker.exists() {
        return;
    }
    if let Err(error) = target.upload(media_file_id, &marker).await {
        warn!("Done marker upload failed for {}: {error}", marker.display());
    }
}

fn all_uploaded(cache_dir: &Path, prefix: &str, uploaded: &Shipped) -> bool {
    let Ok(all) = shippable(cache_dir, prefix) else { return false };
    let done = locked(&uploaded.done);
    !all.is_empty() && all.iter().all(|name| done.contains(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_db::testing::TestDb;
    use ister_node::NodeTokenManager;
    use ister_storage::fake::FakeObjectStore;
    use ister_storage::{ObjectStoreRegistry, S3Properties, S3TmpStore};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::TempDir;

    use crate::transcode_service::PassError;

    const PREFIX: &str = "seg_video_720p_";

    /// A target that remembers the names it was given, and fails as often as it was told to.
    #[derive(Default)]
    struct Recorded {
        uploads: Mutex<Vec<String>>,
        attempts: AtomicUsize,
        failures_left: AtomicUsize,
    }

    impl Recorded {
        fn failing(times: usize) -> Arc<Self> {
            let target = Self::default();
            target.failures_left.store(times, Ordering::SeqCst);
            Arc::new(target)
        }

        fn uploads(&self) -> Vec<String> {
            self.uploads.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl UploadTarget for Recorded {
        async fn upload(&self, _media_file_id: Uuid, file: &Path) -> Result<(), UploadError> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            // Another watcher gets its turn while this upload is on its way.
            tokio::task::yield_now().await;
            if self.failures_left.try_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1)).is_ok() {
                return Err(UploadError::Io(std::io::Error::other("upload failed")));
            }
            self.uploads.lock().unwrap().push(file.file_name().unwrap().to_string_lossy().into_owned());
            Ok(())
        }

        fn name(&self) -> String {
            "http://remote:8080".to_string()
        }
    }

    /// A coordinator that has no database to ask: enough for everything but [`upload_target`]
    /// of a file nobody asked for.
    fn coordinator(settings: &TranscoderSettings, shared: Option<Arc<dyn TmpStore>>) -> Arc<SegmentUploadCoordinator> {
        let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
        coordinator_on(pool, settings, shared)
    }

    fn coordinator_on(
        pool: sqlx::PgPool,
        settings: &TranscoderSettings,
        shared: Option<Arc<dyn TmpStore>>,
    ) -> Arc<SegmentUploadCoordinator> {
        let tokens = Arc::new(NodeTokenManager::fixed(pool.clone(), "down", "up"));
        let stores = Arc::new(ObjectStoreRegistry::of([]).unwrap());
        let resolver = Arc::new(MediaFileInputResolver::new(
            pool,
            tokens.clone(),
            stores,
            S3Properties::default(),
            "test-node",
            "http://127.0.0.1:8080",
        ));
        Arc::new(SegmentUploadCoordinator::new(
            RemoteNodeClient::new(tokens),
            resolver,
            Arc::new(TmpStoreProvider::of(shared)),
            settings,
        ))
    }

    fn settings(tmp: &TempDir) -> TranscoderSettings {
        let mut settings = TranscoderSettings::with_tmp_dir(tmp.path());
        settings.upload_drain_timeout = Duration::from_millis(5000);
        settings
    }

    fn cache_dir(tmp: &TempDir, media_file_id: Uuid) -> PathBuf {
        let dir = tmp.path().join(media_file_id.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test(start_paused = true)]
    async fn the_watcher_of_a_pass_without_a_cache_dir_ends_without_uploading() {
        let tmp = TempDir::new().unwrap();
        let id = Uuid::new_v4();
        let target = Arc::new(Recorded::default());

        coordinator(&settings(&tmp), None)
            .watch(tmp.path().join(id.to_string()), PREFIX.to_string(), target.clone(), id, PassHandle::completed())
            .await
            .unwrap();

        assert_eq!(0, target.attempts.load(Ordering::SeqCst));
    }

    #[tokio::test(start_paused = true)]
    async fn the_watcher_uploads_whole_segments() {
        let tmp = TempDir::new().unwrap();
        let id = Uuid::new_v4();
        let dir = cache_dir(&tmp, id);
        std::fs::write(dir.join("seg_video_720p_00000.ts"), "ts-data").unwrap();
        let target = Arc::new(Recorded::default());

        coordinator(&settings(&tmp), None)
            .watch(dir, PREFIX.to_string(), target.clone(), id, PassHandle::completed())
            .await
            .unwrap();

        assert_eq!(vec!["seg_video_720p_00000.ts"], target.uploads());
    }

    #[tokio::test(start_paused = true)]
    async fn an_upload_that_failed_is_tried_again() {
        let tmp = TempDir::new().unwrap();
        let id = Uuid::new_v4();
        let dir = cache_dir(&tmp, id);
        std::fs::write(dir.join("seg_video_720p_00000.ts"), "ts-data").unwrap();
        // The first upload fails, the second succeeds: the watcher ends after its second look.
        let target = Recorded::failing(1);

        coordinator(&settings(&tmp), None)
            .watch(dir, PREFIX.to_string(), target.clone(), id, PassHandle::completed())
            .await
            .unwrap();

        assert_eq!(2, target.attempts.load(Ordering::SeqCst));
        assert_eq!(vec!["seg_video_720p_00000.ts"], target.uploads());
    }

    #[tokio::test(start_paused = true)]
    async fn the_done_marker_goes_last_and_other_renditions_stay() {
        let tmp = TempDir::new().unwrap();
        let id = Uuid::new_v4();
        let dir = cache_dir(&tmp, id);
        for name in [
            "done_seg_video_720p_",
            "seg_video_720p_00001.ts",
            "seg_video_720p_00000.ts",
            "seg_video_480p_00000.ts",
            "stream_video_720p.m3u8",
        ] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        // Not whole yet: a file that is there but empty is left for a later look.
        std::fs::write(dir.join("seg_audio_1_192k_00000.ts"), "").unwrap();
        let target = Arc::new(Recorded::default());

        coordinator(&settings(&tmp), None)
            .watch(dir, PREFIX.to_string(), target.clone(), id, PassHandle::completed())
            .await
            .unwrap();

        assert_eq!(vec!["seg_video_720p_00000.ts", "seg_video_720p_00001.ts", "done_seg_video_720p_"], target.uploads());
    }

    #[tokio::test(start_paused = true)]
    async fn the_initialization_segment_of_fragmented_mp4_is_shipped_with_its_segments() {
        let tmp = TempDir::new().unwrap();
        let id = Uuid::new_v4();
        let dir = cache_dir(&tmp, id);
        let prefix = "seg_video_fmp4_";
        let first = pass_work_dir::segment_path(&dir, prefix, 0);
        std::fs::write(&first, "x").unwrap();
        std::fs::write(dir.join("seg_video_fmp4_init.mp4"), "x").unwrap();
        assert!(is_shipped("seg_video_fmp4_init.mp4"), "the name of an initialization segment");
        let target = Arc::new(Recorded::default());

        coordinator(&settings(&tmp), None)
            .watch(dir, prefix.to_string(), target.clone(), id, PassHandle::completed())
            .await
            .unwrap();

        let mut uploads = target.uploads();
        uploads.sort();
        assert_eq!(vec![first.file_name().unwrap().to_string_lossy().into_owned(), "seg_video_fmp4_init.mp4".to_string()], uploads);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_pass_ships_its_segments_but_no_done_marker() {
        let tmp = TempDir::new().unwrap();
        let id = Uuid::new_v4();
        let dir = cache_dir(&tmp, id);
        std::fs::write(dir.join("seg_video_720p_00000.ts"), "x").unwrap();
        std::fs::write(dir.join("done_seg_video_720p_"), "").unwrap();
        let target = Arc::new(Recorded::default());

        coordinator(&settings(&tmp), None)
            .watch(dir, PREFIX.to_string(), target.clone(), id, PassHandle::failed(PassError::Failed("ffmpeg".to_string())))
            .await
            .unwrap();

        assert_eq!(vec!["seg_video_720p_00000.ts"], target.uploads());
    }

    #[tokio::test(start_paused = true)]
    async fn a_running_pass_is_followed_until_it_is_over() {
        let tmp = TempDir::new().unwrap();
        let id = Uuid::new_v4();
        let dir = cache_dir(&tmp, id);
        std::fs::write(dir.join("seg_video_720p_00000.ts"), "x").unwrap();
        let target = Arc::new(Recorded::default());
        let pass = PassHandle::pending();

        let watcher = coordinator(&settings(&tmp), None).watch(dir.clone(), PREFIX.to_string(), target.clone(), id, pass.clone());
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(vec!["seg_video_720p_00000.ts"], target.uploads());
        assert!(!watcher.is_finished(), "everything there is shipped, but the pass is still writing");

        std::fs::write(dir.join("seg_video_720p_00001.ts"), "x").unwrap();
        std::fs::write(dir.join("done_seg_video_720p_"), "").unwrap();
        pass.complete(Ok(()));
        watcher.await.unwrap();

        assert_eq!(vec!["seg_video_720p_00000.ts", "seg_video_720p_00001.ts", "done_seg_video_720p_"], target.uploads());
    }

    #[tokio::test(start_paused = true)]
    async fn uploads_that_keep_failing_are_given_up_after_the_drain_timeout() {
        let tmp = TempDir::new().unwrap();
        let id = Uuid::new_v4();
        let dir = cache_dir(&tmp, id);
        std::fs::write(dir.join("seg_video_720p_00000.ts"), "x").unwrap();
        std::fs::write(dir.join("done_seg_video_720p_"), "").unwrap();
        let target = Recorded::failing(usize::MAX);
        let started = Instant::now();

        coordinator(&settings(&tmp), None)
            .watch(dir, PREFIX.to_string(), target.clone(), id, PassHandle::completed())
            .await
            .unwrap();

        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(5000) && waited < Duration::from_millis(6500), "{waited:?}");
        // One attempt per look for the segment, and the marker is tried once at the end.
        let attempts = target.attempts.load(Ordering::SeqCst);
        assert!((11..=13).contains(&attempts), "{attempts}");
        assert!(target.uploads().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn two_watchers_on_one_rendition_ship_every_segment_once() {
        let tmp = TempDir::new().unwrap();
        let id = Uuid::new_v4();
        let dir = cache_dir(&tmp, id);
        for index in 0..20 {
            std::fs::write(pass_work_dir::segment_path(&dir, PREFIX, index), "x").unwrap();
        }
        let target = Arc::new(Recorded::default());
        let coordinator = coordinator(&settings(&tmp), None);

        let first = coordinator.watch(dir.clone(), PREFIX.to_string(), target.clone(), id, PassHandle::completed());
        let second = coordinator.watch(dir.clone(), PREFIX.to_string(), target.clone(), id, PassHandle::completed());
        first.await.unwrap();
        second.await.unwrap();

        let mut uploads = target.uploads();
        uploads.sort();
        assert_eq!(20, uploads.len(), "{uploads:?}");
        uploads.dedup();
        assert_eq!(20, uploads.len());

        // A later pass on the rendition has nothing left to ship.
        coordinator.watch(dir, PREFIX.to_string(), target.clone(), id, PassHandle::completed()).await.unwrap();
        assert_eq!(20, target.uploads().len());
    }

    #[tokio::test(start_paused = true)]
    async fn a_cache_dir_that_went_is_forgotten_so_its_next_life_is_shipped_again() {
        let tmp = TempDir::new().unwrap();
        let id = Uuid::new_v4();
        let dir = cache_dir(&tmp, id);
        std::fs::write(dir.join("seg_video_720p_00000.ts"), "x").unwrap();
        let target = Arc::new(Recorded::default());
        let coordinator = coordinator(&settings(&tmp), None);
        coordinator.watch(dir.clone(), PREFIX.to_string(), target.clone(), id, PassHandle::completed()).await.unwrap();

        std::fs::remove_dir_all(&dir).unwrap();
        coordinator.watch(dir.clone(), PREFIX.to_string(), target.clone(), id, PassHandle::completed()).await.unwrap();
        assert!(coordinator.shipped.lock().unwrap().is_empty());

        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("seg_video_720p_00000.ts"), "x").unwrap();
        coordinator.watch(dir, PREFIX.to_string(), target.clone(), id, PassHandle::completed()).await.unwrap();
        assert_eq!(2, target.uploads().len());
    }

    #[tokio::test]
    async fn a_requester_that_is_another_node_is_remembered_without_its_trailing_slash() {
        let tmp = TempDir::new().unwrap();
        let mut settings = settings(&tmp);
        settings.own_url = "http://self:8080/".to_string();
        let coordinator = coordinator(&settings, None);
        let id = Uuid::new_v4();
        assert_eq!("http://self:8080/", coordinator.own_url());

        coordinator.remember_upload_target(Some(id), None);
        coordinator.remember_upload_target(Some(id), Some("  "));
        coordinator.remember_upload_target(None, Some("http://other:8080"));
        assert_eq!(None, coordinator.requester_of(id));

        coordinator.remember_upload_target(Some(id), Some("http://other:8080/"));
        assert_eq!(Some("http://other:8080".to_string()), coordinator.requester_of(id));

        // The node itself asking ends the pushing to the other one.
        coordinator.remember_upload_target(Some(id), Some("http://self:8080"));
        assert_eq!(None, coordinator.requester_of(id));
    }

    #[tokio::test]
    async fn without_a_url_of_its_own_every_requester_counts_as_another_node() {
        let tmp = TempDir::new().unwrap();
        let coordinator = coordinator(&settings(&tmp), None);
        let id = Uuid::new_v4();

        coordinator.remember_upload_target(Some(id), Some("http://other:8080"));

        assert_eq!(Some("http://other:8080".to_string()), coordinator.requester_of(id));
    }

    async fn directory_of(db: &TestDb, node_name: &str, node_url: &str) -> Directory {
        let (node, directory) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("insert into node_entity (id, date_created, date_updated, name, url) values ($1, now(), now(), $2, $3)")
            .bind(node)
            .bind(node_name)
            .bind(node_url)
            .execute(&db.pool)
            .await
            .unwrap();
        sqlx::query(
            "insert into directory_entity (id, date_created, date_updated, node_entity_id, name, path, directory_type)
             values ($1, now(), now(), $2, $3, '/test', 'LIBRARY')",
        )
        .bind(directory)
        .bind(node)
        .bind(format!("dir-{node_name}"))
        .execute(&db.pool)
        .await
        .unwrap();
        ister_storage::directories::find_by_id(&db.pool, directory).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn output_goes_to_the_shared_store_else_the_requester_else_the_owner() {
        let Some(db) = TestDb::create().await else { return };
        let tmp = TempDir::new().unwrap();
        let own = directory_of(&db, "test-node", "http://localhost:8080").await;
        let remote = directory_of(&db, "remote", "http://remote:8080").await;
        let id = Uuid::new_v4();
        let coordinator = coordinator_on(db.pool.clone(), &settings(&tmp), None);
        let name_of = |target: Option<Arc<dyn UploadTarget>>| target.map(|target| target.name());

        // A file of this node that nobody else asked for is served from here.
        assert_eq!(None, name_of(coordinator.upload_target(&own, id).await.unwrap()));
        // A file owned elsewhere goes to its owner.
        assert_eq!(Some("http://remote:8080".to_string()), name_of(coordinator.upload_target(&remote, id).await.unwrap()));
        // The node that asked for the playback goes before the owner.
        coordinator.remember_upload_target(Some(id), Some("http://asked:8080/"));
        assert_eq!(Some("http://asked:8080".to_string()), name_of(coordinator.upload_target(&remote, id).await.unwrap()));
        assert_eq!(Some("http://asked:8080".to_string()), name_of(coordinator.upload_target(&own, id).await.unwrap()));

        // With a shared tmp store neither matters.
        let bucket = Arc::new(FakeObjectStore::new("tmp"));
        let store: Arc<dyn TmpStore> = Arc::new(S3TmpStore::new(bucket.clone(), "hls"));
        let sharing = coordinator_on(db.pool.clone(), &settings(&tmp), Some(store));
        sharing.remember_upload_target(Some(id), Some("http://asked:8080"));
        let target = sharing.upload_target(&remote, id).await.unwrap().unwrap();
        assert_eq!("shared tmp store", target.name());
        let dir = cache_dir(&tmp, id);
        std::fs::write(dir.join("seg_video_720p_00000.ts"), "ts-data").unwrap();
        target.upload(id, &dir.join("seg_video_720p_00000.ts")).await.unwrap();
        assert_eq!(Some(b"ts-data".to_vec()), bucket.content(&format!("hls/{id}/seg_video_720p_00000.ts")));

        db.close().await;
    }
}
