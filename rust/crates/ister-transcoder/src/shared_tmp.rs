//! The request side of a cluster-shared HLS tmp store (`app.ister.server.tmp-s3-connection`):
//! playlists, segments and done markers a pass on another node published are read through into
//! the local tmp dir on a miss, and the wait for a master playlist polls both.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ister_storage::tmp::TmpStoreProvider;
use uuid::Uuid;

use crate::settings::TranscoderSettings;

/// What the marker of a finished rendition is called: `done_<segment prefix>`.
const DONE_MARKER_PREFIX: &str = "done_";

/// How long a wait for the master playlist sleeps between two looks.
const MASTER_PLAYLIST_POLL: Duration = Duration::from_millis(200);

/// Why a wait for a master playlist ended without one.
#[derive(Debug, thiserror::Error)]
pub enum MasterPlaylistError {
    #[error("Timeout waiting for master playlist: {}", .0.display())]
    Timeout(PathBuf),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Reads through from the shared tmp store into the local tmp dir.
pub struct SharedTmpReadThrough {
    tmp_store_provider: Arc<TmpStoreProvider>,
    tmp_dir: PathBuf,
}

impl SharedTmpReadThrough {
    pub fn new(tmp_store_provider: Arc<TmpStoreProvider>, settings: &TranscoderSettings) -> Self {
        Self { tmp_store_provider, tmp_dir: settings.tmp_dir.clone() }
    }

    /// Pulls a playlist, marker or segment of the media file from the shared tmp store into the
    /// local tmp dir when it is not there yet; whether the file is there afterwards. Local
    /// first: the node that ran the pass never round-trips. Without a shared store, a file that
    /// is not published (yet) and a store that cannot be read are all the same miss.
    pub async fn sync_from_shared(&self, media_file_id: Uuid, local_file: &Path) -> bool {
        if local_file.exists() {
            return true;
        }
        let Some(shared) = self.tmp_store_provider.shared() else {
            return false;
        };
        let Some(file_name) = local_file.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        // Downloaded beside the target and moved into place, so that whoever finds the file
        // under its own name finds all of it, whatever the store does while it downloads. The
        // name is hidden and unique: two requests for one segment never share a download.
        let download = local_file.with_file_name(format!(".{file_name}.{}.part", Uuid::new_v4().simple()));
        let fetched = match shared.copy_to_local(media_file_id, file_name, &download).await {
            Ok(true) => tokio::fs::rename(&download, local_file).await.map_err(|error| error.to_string()),
            Ok(false) => return false,
            Err(error) => Err(error.to_string()),
        };
        match fetched {
            Ok(()) => true,
            Err(error) => {
                tracing::debug!("Could not read {file_name} from the shared tmp store: {error}");
                let _ = tokio::fs::remove_file(&download).await;
                false
            }
        }
    }

    /// Empties the shared copy of a media file's working directory. For a playlist that was
    /// just synced from it and turns out to be of an older generation: everything stored there
    /// is.
    pub async fn retire(&self, media_file_id: Uuid) {
        if let Some(store) = self.tmp_store_provider.shared()
            && let Err(error) = store.delete_all(media_file_id).await
        {
            tracing::warn!("Could not clear the shared tmp copy of {media_file_id}: {error}");
        }
    }

    /// A segment plus, when the pass finished elsewhere, its done marker, so that the local fast
    /// path applies. The marker is asked for first.
    pub async fn sync_segment_from_shared(&self, media_file_id: Uuid, segment_file: &Path, segment_prefix: &str) {
        if self.tmp_store_provider.shared().is_none() {
            return;
        }
        let marker = self.cache_dir(media_file_id).join(format!("{DONE_MARKER_PREFIX}{segment_prefix}"));
        self.sync_from_shared(media_file_id, &marker).await;
        self.sync_from_shared(media_file_id, segment_file).await;
    }

    /// The text of the master playlist as soon as it is there, locally or in the shared store.
    pub async fn wait_for_master_playlist(
        &self,
        media_file_id: Uuid,
        cache_file: &Path,
        timeout: Duration,
    ) -> Result<String, MasterPlaylistError> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            self.sync_from_shared(media_file_id, cache_file).await;
            if cache_file.exists() {
                let content = tokio::fs::read_to_string(cache_file).await?;
                // A playlist that is created and then written is empty for a moment.
                if !content.trim().is_empty() {
                    return Ok(content);
                }
            }
            tokio::time::sleep(MASTER_PLAYLIST_POLL).await;
        }
        Err(MasterPlaylistError::Timeout(cache_file.to_path_buf()))
    }

    fn cache_dir(&self, media_file_id: Uuid) -> PathBuf {
        self.tmp_dir.join(media_file_id.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use chrono::{DateTime, Utc};
    use ister_storage::fake::FakeObjectStore;
    use ister_storage::tmp::{S3TmpStore, TmpStore};
    use ister_storage::{ObjectStat, StorageError};
    use std::sync::Mutex;

    const MEDIA_FILE: Uuid = Uuid::from_u128(0x6f1e2d3c_0000_4000_8000_000000000001);

    struct Fixture {
        tmp: tempfile::TempDir,
        objects: Arc<FakeObjectStore>,
        read_through: SharedTmpReadThrough,
    }

    impl Fixture {
        fn shared() -> Self {
            let objects = Arc::new(FakeObjectStore::new("ister"));
            let store: Arc<dyn TmpStore> = Arc::new(S3TmpStore::new(objects.clone(), "tmp"));
            Self::of(Some(store), objects)
        }

        fn local_only() -> Self {
            Self::of(None, Arc::new(FakeObjectStore::new("unused")))
        }

        fn of(store: Option<Arc<dyn TmpStore>>, objects: Arc<FakeObjectStore>) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let settings = TranscoderSettings::with_tmp_dir(tmp.path());
            let read_through = SharedTmpReadThrough::new(Arc::new(TmpStoreProvider::of(store)), &settings);
            Self { tmp, objects, read_through }
        }

        fn local(&self, name: &str) -> PathBuf {
            self.tmp.path().join(MEDIA_FILE.to_string()).join(name)
        }

        fn publish(&self, name: &str, content: &str) {
            self.objects.insert(&format!("tmp/{MEDIA_FILE}/{name}"), content);
        }

        fn local_names(&self) -> Vec<String> {
            let Ok(entries) = std::fs::read_dir(self.tmp.path().join(MEDIA_FILE.to_string())) else {
                return Vec::new();
            };
            let mut names: Vec<String> =
                entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        }
    }

    /// A store that fails halfway a download, or says it downloaded nothing.
    struct BrokenStore {
        outcome: fn() -> ister_storage::Result<bool>,
        asked: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl TmpStore for BrokenStore {
        async fn stat(&self, _: Uuid, _: &str) -> ister_storage::Result<Option<ObjectStat>> {
            Ok(None)
        }

        async fn copy_to_local(&self, _: Uuid, file_name: &str, target: &Path) -> ister_storage::Result<bool> {
            self.asked.lock().unwrap().push(file_name.to_string());
            std::fs::create_dir_all(target.parent().unwrap())?;
            std::fs::write(target, "half a seg")?;
            (self.outcome)()
        }

        async fn put(&self, _: Uuid, _: &Path) -> ister_storage::Result<()> {
            Ok(())
        }

        async fn list(&self, _: Uuid) -> ister_storage::Result<Vec<ObjectStat>> {
            Ok(Vec::new())
        }

        async fn media_file_ids(&self) -> ister_storage::Result<Vec<Uuid>> {
            Ok(Vec::new())
        }

        async fn last_activity(&self, _: Uuid) -> ister_storage::Result<Option<DateTime<Utc>>> {
            Ok(None)
        }

        async fn delete_all(&self, _: Uuid) -> ister_storage::Result<()> {
            Err(StorageError::Failed("bucket unreachable".to_string()))
        }
    }

    fn broken(outcome: fn() -> ister_storage::Result<bool>) -> (Fixture, Arc<BrokenStore>) {
        let store = Arc::new(BrokenStore { outcome, asked: Mutex::new(Vec::new()) });
        (Fixture::of(Some(store.clone()), Arc::new(FakeObjectStore::new("unused"))), store)
    }

    #[tokio::test]
    async fn a_published_file_is_read_through_into_the_local_tmp_dir() {
        let fixture = Fixture::shared();
        fixture.publish("stream_video_720p.m3u8", "#EXTM3U\n");
        let local = fixture.local("stream_video_720p.m3u8");

        assert!(fixture.read_through.sync_from_shared(MEDIA_FILE, &local).await);

        assert_eq!(std::fs::read_to_string(&local).unwrap(), "#EXTM3U\n");
        // nothing of the download is left beside it
        assert_eq!(fixture.local_names(), ["stream_video_720p.m3u8"]);
    }

    #[tokio::test]
    async fn a_file_that_is_there_locally_is_never_fetched() {
        let fixture = Fixture::shared();
        fixture.publish("master.m3u8", "shared");
        let local = fixture.local("master.m3u8");
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        std::fs::write(&local, "local").unwrap();

        assert!(fixture.read_through.sync_from_shared(MEDIA_FILE, &local).await);

        assert_eq!(std::fs::read_to_string(&local).unwrap(), "local");
    }

    #[tokio::test]
    async fn a_file_that_is_not_published_is_a_miss() {
        let fixture = Fixture::shared();
        let local = fixture.local("seg_video_720p_00004.ts");

        assert!(!fixture.read_through.sync_from_shared(MEDIA_FILE, &local).await);

        assert!(!local.exists());
        assert!(fixture.local_names().is_empty());
    }

    #[tokio::test]
    async fn without_a_shared_store_only_the_local_file_counts() {
        let fixture = Fixture::local_only();
        let local = fixture.local("master.m3u8");

        assert!(!fixture.read_through.sync_from_shared(MEDIA_FILE, &local).await);

        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        std::fs::write(&local, "#EXTM3U\n").unwrap();
        assert!(fixture.read_through.sync_from_shared(MEDIA_FILE, &local).await);
    }

    #[tokio::test]
    async fn a_download_that_fails_halfway_leaves_no_file_behind() {
        let (fixture, _) = broken(|| Err(StorageError::Failed("connection reset".to_string())));
        let local = fixture.local("seg_video_720p_00004.ts");

        assert!(!fixture.read_through.sync_from_shared(MEDIA_FILE, &local).await);

        assert!(!local.exists(), "a partial segment under its own name would be served as a whole one");
        assert!(fixture.local_names().is_empty());
    }

    #[tokio::test]
    async fn a_segment_brings_its_done_marker_along() {
        let fixture = Fixture::shared();
        fixture.publish("done_seg_video_720p", "");
        fixture.publish("seg_video_720p_00004.ts", "segment");
        let segment = fixture.local("seg_video_720p_00004.ts");

        fixture.read_through.sync_segment_from_shared(MEDIA_FILE, &segment, "seg_video_720p").await;

        assert_eq!(fixture.local_names(), ["done_seg_video_720p", "seg_video_720p_00004.ts"]);
        assert_eq!(std::fs::read_to_string(&segment).unwrap(), "segment");
    }

    #[tokio::test]
    async fn a_segment_of_a_pass_that_still_runs_comes_without_a_marker() {
        let fixture = Fixture::shared();
        fixture.publish("seg_video_720p_00004.ts", "segment");
        let segment = fixture.local("seg_video_720p_00004.ts");

        fixture.read_through.sync_segment_from_shared(MEDIA_FILE, &segment, "seg_video_720p").await;

        assert_eq!(fixture.local_names(), ["seg_video_720p_00004.ts"]);
    }

    #[tokio::test]
    async fn the_marker_is_asked_for_before_the_segment() {
        let (fixture, store) = broken(|| Ok(false));
        let segment = fixture.local("seg_audio_1_192k_00000.ts");

        fixture.read_through.sync_segment_from_shared(MEDIA_FILE, &segment, "seg_audio_1_192k").await;

        assert_eq!(*store.asked.lock().unwrap(), ["done_seg_audio_1_192k", "seg_audio_1_192k_00000.ts"]);
    }

    #[tokio::test]
    async fn without_a_shared_store_a_segment_sync_does_nothing() {
        let fixture = Fixture::local_only();
        let segment = fixture.local("seg_video_720p_00004.ts");

        fixture.read_through.sync_segment_from_shared(MEDIA_FILE, &segment, "seg_video_720p").await;

        assert!(!fixture.tmp.path().join(MEDIA_FILE.to_string()).exists());
    }

    #[tokio::test]
    async fn retire_empties_the_shared_copy_of_the_media_file_only() {
        let fixture = Fixture::shared();
        let other = Uuid::from_u128(2);
        fixture.publish("master.m3u8", "old");
        fixture.publish("seg_video_720p_00000.ts", "old");
        fixture.objects.insert(&format!("tmp/{other}/master.m3u8"), "other");

        fixture.read_through.retire(MEDIA_FILE).await;

        assert_eq!(fixture.objects.keys(), [format!("tmp/{other}/master.m3u8")]);
    }

    #[tokio::test]
    async fn retire_survives_a_store_that_cannot_be_reached_and_a_node_without_one() {
        let (fixture, _) = broken(|| Ok(false));
        fixture.read_through.retire(MEDIA_FILE).await;
        Fixture::local_only().read_through.retire(MEDIA_FILE).await;
    }

    #[tokio::test]
    async fn the_master_playlist_is_returned_when_it_is_there_locally() {
        let fixture = Fixture::local_only();
        let master = fixture.local("master.m3u8");
        std::fs::create_dir_all(master.parent().unwrap()).unwrap();
        std::fs::write(&master, "#EXTM3U\n").unwrap();

        let content = fixture.read_through.wait_for_master_playlist(MEDIA_FILE, &master, Duration::from_secs(5)).await;

        assert_eq!(content.unwrap(), "#EXTM3U\n");
    }

    #[tokio::test]
    async fn the_master_playlist_of_another_node_comes_from_the_shared_store() {
        let fixture = Fixture::shared();
        fixture.publish("master.m3u8", "#EXTM3U\n#EXT-X-VERSION:6\n");
        let master = fixture.local("master.m3u8");

        let content = fixture.read_through.wait_for_master_playlist(MEDIA_FILE, &master, Duration::from_secs(5)).await;

        assert_eq!(content.unwrap(), "#EXTM3U\n#EXT-X-VERSION:6\n");
        assert!(master.exists());
    }

    #[tokio::test]
    async fn the_wait_goes_on_past_an_empty_playlist_until_it_is_written() {
        let fixture = Fixture::local_only();
        let master = fixture.local("master.m3u8");
        std::fs::create_dir_all(master.parent().unwrap()).unwrap();
        std::fs::write(&master, " \n").unwrap();
        let writer = {
            let master = master.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                std::fs::write(&master, "#EXTM3U\n").unwrap();
            })
        };

        let content = fixture.read_through.wait_for_master_playlist(MEDIA_FILE, &master, Duration::from_secs(10)).await;

        assert_eq!(content.unwrap(), "#EXTM3U\n");
        writer.await.unwrap();
    }

    #[tokio::test]
    async fn the_wait_ends_with_a_timeout_that_names_the_playlist() {
        let fixture = Fixture::local_only();
        let master = fixture.local("master.m3u8");

        let error = fixture
            .read_through
            .wait_for_master_playlist(MEDIA_FILE, &master, Duration::from_millis(250))
            .await
            .unwrap_err();

        assert!(matches!(error, MasterPlaylistError::Timeout(_)));
        assert_eq!(error.to_string(), format!("Timeout waiting for master playlist: {}", master.display()));
    }
}
