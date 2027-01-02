//! The daily sweep of the transcode working directories under the tmp dir that no live consumer
//! needs (orphans, or idle directories with no active FFmpeg pass).
//!
//! It runs on every node and only touches the node's own tmp dir, so the live pass state can be
//! read from the transcode service in this process. The cluster-shared tmp store, when there
//! is one, is swept by one node per run.
//!
//! Whether it is switched on is looked at on every run, not when the node is put together.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ister_storage::tmp::{TmpStore, TmpStoreProvider};
use sqlx::PgPool;
use tracing::{debug, error, info};
use uuid::{Uuid, uuid};

use crate::cleanup::{self, CleanupError};
use crate::settings::TranscoderSettings;
use crate::transcode_service::HlsTranscodeService;

/// "TMPC": the namespace of the advisory lock that lets one node per run sweep the shared tmp store.
pub const SHARED_TMP_CLEANUP_LOCK_NAMESPACE: i32 = 0x544d_5043;

/// The key of that lock: the name-based (version 3) UUID of the bytes `shared-tmp-cleanup`, the
/// same on every node of whichever implementation.
pub const SHARED_TMP_CLEANUP_LOCK_KEY: Uuid = uuid!("b5d392f2-93c7-3488-a049-d1d74d1d83f5");

/// Sweeps the tmp dir of this node, and the shared tmp store when this node gets the turn.
pub struct TmpTranscodeCleanupScheduler {
    pool: PgPool,
    transcode_service: Arc<HlsTranscodeService>,
    tmp_store_provider: Arc<TmpStoreProvider>,
    tmp_dir: PathBuf,
    enabled: bool,
    dry_run: bool,
    min_age: Duration,
    cron: String,
}

impl TmpTranscodeCleanupScheduler {
    pub fn new(
        pool: PgPool,
        transcode_service: Arc<HlsTranscodeService>,
        tmp_store_provider: Arc<TmpStoreProvider>,
        settings: &TranscoderSettings,
    ) -> Self {
        Self {
            pool,
            transcode_service,
            tmp_store_provider,
            tmp_dir: settings.tmp_dir.clone(),
            enabled: settings.cleanup_enabled,
            dry_run: settings.cleanup_dry_run,
            min_age: settings.cleanup_min_age,
            cron: settings.cleanup_cron.clone(),
        }
    }

    /// When [`run`](Self::run) is due: `app.ister.server.cache-cleanup.cron`, a six-field cron
    /// expression in the node's own time zone.
    pub fn cron(&self) -> &str {
        &self.cron
    }

    /// One sweep. A directory that cannot be read or removed ends the sweep of the tmp dir and
    /// is logged, no more: the next run tries again. An error is a database that could not be
    /// asked; nothing is removed on a guess.
    pub async fn run(&self) -> anyhow::Result<()> {
        self.run_at(Utc::now()).await
    }

    async fn run_at(&self, now: DateTime<Utc>) -> anyhow::Result<()> {
        if !self.enabled {
            debug!("Tmp cleanup disabled, skipping");
            return Ok(());
        }
        let mode = if self.dry_run { "[dry-run]" } else { "[live]" };
        let swept = cleanup::clean(
            &self.tmp_dir,
            |media_file_id| async move { media_file_exists(&self.pool, media_file_id).await.map_err(anyhow::Error::from) },
            |media_file_id| self.transcode_service.has_active_pass_for_file(media_file_id),
            now,
            self.min_age,
            self.dry_run,
        )
        .await;
        match swept {
            Ok(result) => info!(
                "Tmp cleanup {mode} for {}: {} transcode dirs ({} MB), {} kept",
                self.tmp_dir.display(),
                result.dirs_deleted,
                result.bytes_freed / (1024 * 1024),
                result.dirs_kept
            ),
            Err(CleanupError::Io(error)) => error!("Tmp cleanup failed for {}: {error}", self.tmp_dir.display()),
            Err(error @ CleanupError::Lookup { .. }) => return Err(error.into()),
        }
        if let Some(store) = self.tmp_store_provider.shared() {
            self.clean_shared(store.as_ref(), now).await?;
        }
        Ok(())
    }

    /// The cluster-shared tmp store holds no live pass state (that is local to the node that
    /// ran the pass), so its rule is simpler: a media file's published directory goes when the
    /// file is gone, or when nothing was published for it within min-age. One node per run
    /// sweeps it, decided by an advisory lock that lives as long as a transaction which does
    /// nothing else.
    async fn clean_shared(&self, store: &dyn TmpStore, now: DateTime<Utc>) -> anyhow::Result<()> {
        let mut lock = self.pool.begin().await?;
        let locked: bool = sqlx::query_scalar("select pg_try_advisory_xact_lock($1, hashtext(cast($2 as text)))")
            .bind(SHARED_TMP_CLEANUP_LOCK_NAMESPACE)
            .bind(SHARED_TMP_CLEANUP_LOCK_KEY)
            .fetch_one(&mut *lock)
            .await?;
        if !locked {
            info!("Shared tmp store is being cleaned by another node, skipping");
            return Ok(());
        }
        self.sweep_shared(store, now).await;
        lock.rollback().await?;
        Ok(())
    }

    async fn sweep_shared(&self, store: &dyn TmpStore, now: DateTime<Utc>) {
        let mode = if self.dry_run { "[dry-run]" } else { "[live]" };
        let cutoff = chrono::Duration::from_std(self.min_age).ok().and_then(|age| now.checked_sub_signed(age));
        let (mut deleted, mut kept) = (0u64, 0u64);
        let swept: anyhow::Result<()> = async {
            for media_file_id in store.media_file_ids().await? {
                if self.sweep_shared_dir(store, media_file_id, cutoff).await? {
                    deleted += 1;
                } else {
                    kept += 1;
                }
            }
            Ok(())
        }
        .await;
        match swept {
            Ok(()) => info!("Shared tmp cleanup {mode}: {deleted} transcode dirs removed, {kept} kept"),
            Err(error) => error!("Shared tmp cleanup failed: {error:#}"),
        }
    }

    /// Whether the directory was (or, in a dry run, would have been) deleted. `cutoff` is
    /// `None` for a min-age that reaches back before time: nothing is that old.
    async fn sweep_shared_dir(
        &self,
        store: &dyn TmpStore,
        media_file_id: Uuid,
        cutoff: Option<DateTime<Utc>>,
    ) -> anyhow::Result<bool> {
        let orphan = !media_file_exists(&self.pool, media_file_id).await?;
        let idle = match store.last_activity(media_file_id).await? {
            Some(last) => cutoff.is_some_and(|cutoff| last <= cutoff),
            None => true,
        };
        if !orphan && !idle {
            return Ok(false);
        }
        if self.dry_run {
            let why = if orphan { "orphan" } else { "idle" };
            info!("Tmp cleanup [dry-run] would delete {why} shared transcode dir {media_file_id}");
        } else {
            store.delete_all(media_file_id).await?;
        }
        Ok(true)
    }
}

async fn media_file_exists(pool: &PgPool, media_file_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar("select exists(select 1 from media_file_entity where id = $1)")
        .bind(media_file_id)
        .fetch_one(pool)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_db::testing::TestDb;
    use ister_storage::S3TmpStore;
    use ister_storage::fake::FakeObjectStore;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    use std::path::Path;
    use std::time::SystemTime;
    use tempfile::TempDir;

    use crate::transcode_service::test_support::{FakeFfmpeg, FakeProbes};

    const DAY: Duration = Duration::from_secs(24 * 3600);

    struct Fixture {
        db: TestDb,
        tmp: TempDir,
        settings: TranscoderSettings,
        transcode_service: Arc<HlsTranscodeService>,
        directory: Uuid,
        bucket: Arc<FakeObjectStore>,
    }

    impl Fixture {
        /// A node with the defaults: switched on, dry run, a day of min-age.
        async fn create() -> Option<Self> {
            let db = TestDb::create().await?;
            let tmp = TempDir::new().unwrap();
            let settings = TranscoderSettings::with_tmp_dir(tmp.path());
            let transcode_service =
                HlsTranscodeService::new(Arc::new(FakeFfmpeg::new()), Arc::new(FakeProbes::default()), settings.clone());
            let (node, directory) = (Uuid::new_v4(), Uuid::new_v4());
            sqlx::query("insert into node_entity (id, date_created, date_updated, name, url) values ($1, now(), now(), 'node', 'http://node')")
                .bind(node)
                .execute(&db.pool)
                .await
                .unwrap();
            sqlx::query(
                "insert into directory_entity (id, date_created, date_updated, node_entity_id, name, path, directory_type)
                 values ($1, now(), now(), $2, 'movies', '/media/movies', 'LIBRARY')",
            )
            .bind(directory)
            .bind(node)
            .execute(&db.pool)
            .await
            .unwrap();
            Some(Self { db, tmp, settings, transcode_service, directory, bucket: Arc::new(FakeObjectStore::new("tmp")) })
        }

        fn subject(&self) -> TmpTranscodeCleanupScheduler {
            self.subject_with(Arc::new(TmpStoreProvider::of(None)))
        }

        fn sharing(&self) -> TmpTranscodeCleanupScheduler {
            let store: Arc<dyn TmpStore> = Arc::new(S3TmpStore::new(self.bucket.clone(), "hls"));
            self.subject_with(Arc::new(TmpStoreProvider::of(Some(store))))
        }

        fn subject_with(&self, provider: Arc<TmpStoreProvider>) -> TmpTranscodeCleanupScheduler {
            TmpTranscodeCleanupScheduler::new(self.db.pool.clone(), self.transcode_service.clone(), provider, &self.settings)
        }

        async fn media_file(&self) -> Uuid {
            let id = Uuid::new_v4();
            sqlx::query(
                "insert into media_file_entity (id, date_created, date_updated, directory_entity_id, path, size)
                 values ($1, now(), now(), $2, $3, 1)",
            )
            .bind(id)
            .bind(self.directory)
            .bind(format!("/media/movies/{id}.mkv"))
            .execute(&self.db.pool)
            .await
            .unwrap();
            id
        }

        /// A transcode dir of the media file, last written `age` ago.
        fn transcode_dir(&self, media_file_id: Uuid, age: Duration) -> PathBuf {
            let dir = self.tmp.path().join(media_file_id.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            let segment = dir.join("seg_video_720p_00000.ts");
            std::fs::write(&segment, vec![0u8; 2048]).unwrap();
            let written = SystemTime::now() - age;
            for path in [&segment, &dir] {
                std::fs::File::open(path).unwrap().set_modified(written).unwrap();
            }
            dir
        }

        /// A published file of the media file in the shared store, written `age` ago.
        fn published(&self, media_file_id: Uuid, age: Duration) -> String {
            let key = format!("hls/{media_file_id}/seg_video_720p_00000.ts");
            self.bucket.insert_at(&key, "ts", Utc::now() - chrono::Duration::from_std(age).unwrap());
            key
        }
    }

    #[tokio::test]
    async fn run_does_nothing_when_disabled() {
        let tmp = TempDir::new().unwrap();
        let mut settings = TranscoderSettings::with_tmp_dir(tmp.path());
        settings.cleanup_enabled = false;
        settings.cleanup_dry_run = false;
        let orphan = tmp.path().join(Uuid::new_v4().to_string());
        std::fs::create_dir_all(&orphan).unwrap();
        // A database that cannot be reached, and a shared store that fails when it is touched:
        // neither is.
        let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
        let bucket = Arc::new(FakeObjectStore::new("tmp"));
        bucket.insert(&format!("hls/{}/seg_video_720p_00000.ts", Uuid::new_v4()), "ts");
        let store: Arc<dyn TmpStore> = Arc::new(S3TmpStore::new(bucket.clone(), "hls"));
        let transcode_service =
            HlsTranscodeService::new(Arc::new(FakeFfmpeg::new()), Arc::new(FakeProbes::default()), settings.clone());
        let subject =
            TmpTranscodeCleanupScheduler::new(pool, transcode_service, Arc::new(TmpStoreProvider::of(Some(store))), &settings);

        subject.run().await.unwrap();

        assert!(orphan.exists());
        assert_eq!(1, bucket.keys().len());
    }

    #[tokio::test]
    async fn run_sweeps_in_dry_run_and_removes_nothing() {
        let Some(fixture) = Fixture::create().await else { return };
        let orphan = fixture.transcode_dir(Uuid::new_v4(), 2 * DAY);
        let idle = fixture.transcode_dir(fixture.media_file().await, 2 * DAY);
        assert_eq!("0 30 4 * * *", fixture.subject().cron());

        fixture.subject().run().await.unwrap();

        assert!(orphan.exists());
        assert!(idle.exists());
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn run_removes_when_dry_run_is_off() {
        let Some(mut fixture) = Fixture::create().await else { return };
        fixture.settings.cleanup_dry_run = false;
        let orphan = fixture.transcode_dir(Uuid::new_v4(), Duration::ZERO);
        let idle = fixture.transcode_dir(fixture.media_file().await, 2 * DAY);
        let fresh = fixture.transcode_dir(fixture.media_file().await, DAY / 2);
        let not_ours = fixture.tmp.path().join("ffmpeg-bg");
        std::fs::create_dir_all(&not_ours).unwrap();

        fixture.subject().run().await.unwrap();

        assert!(!orphan.exists(), "its media file is gone");
        assert!(!idle.exists(), "nothing was written in it for longer than min-age");
        assert!(fresh.exists());
        assert!(not_ours.exists());
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn run_asks_the_database_and_the_pass_state() {
        let Some(mut fixture) = Fixture::create().await else { return };
        fixture.settings.cleanup_dry_run = false;
        let (encoding, idle) = (fixture.media_file().await, fixture.media_file().await);
        let encoding_dir = fixture.transcode_dir(encoding, 2 * DAY);
        let idle_dir = fixture.transcode_dir(idle, 2 * DAY);
        // A pass of the file that is queued or running for as long as the test takes.
        fixture.transcode_service.ensure_pass_started(&format!("{encoding}_video_720p"), std::future::pending(), false);
        assert!(fixture.transcode_service.has_active_pass_for_file(encoding));
        assert!(!fixture.transcode_service.has_active_pass_for_file(idle));

        fixture.subject().run().await.unwrap();

        assert!(encoding_dir.exists(), "a pass is working in it");
        assert!(!idle_dir.exists());
        fixture.transcode_service.shut_down(Duration::ZERO).await;
        fixture.db.close().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_swallows_an_io_error_and_goes_on_to_the_shared_store() {
        let Some(mut fixture) = Fixture::create().await else { return };
        fixture.settings.cleanup_dry_run = false;
        let orphan = fixture.published(Uuid::new_v4(), Duration::ZERO);
        // A tmp dir that cannot be listed (for anybody but root, who is not stopped by it).
        fixture.transcode_dir(Uuid::new_v4(), 2 * DAY);
        set_mode(fixture.tmp.path(), 0o000);

        let outcome = fixture.sharing().run().await;

        set_mode(fixture.tmp.path(), 0o755);
        outcome.unwrap();
        assert!(!fixture.bucket.contains(&orphan));
        fixture.db.close().await;
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[tokio::test]
    async fn a_database_that_cannot_be_asked_is_an_error_and_removes_nothing() {
        let Some(mut fixture) = Fixture::create().await else { return };
        fixture.settings.cleanup_dry_run = false;
        let dir = fixture.transcode_dir(Uuid::new_v4(), 2 * DAY);
        let published = fixture.published(Uuid::new_v4(), 2 * DAY);
        let subject = fixture.sharing();
        fixture.db.pool.close().await;

        let failed = subject.run().await.unwrap_err();

        assert!(failed.to_string().starts_with("could not look up media file "), "{failed}");
        assert!(dir.exists());
        assert!(fixture.bucket.contains(&published));
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn the_shared_store_loses_orphans_and_what_nobody_published_to_lately() {
        let Some(mut fixture) = Fixture::create().await else { return };
        fixture.settings.cleanup_dry_run = false;
        let orphan = fixture.published(Uuid::new_v4(), Duration::ZERO);
        let idle = fixture.published(fixture.media_file().await, 2 * DAY);
        let in_use = fixture.published(fixture.media_file().await, DAY / 2);
        let elsewhere = "other/file";
        fixture.bucket.insert(elsewhere, "x");

        fixture.sharing().run().await.unwrap();

        assert!(!fixture.bucket.contains(&orphan));
        assert!(!fixture.bucket.contains(&idle));
        assert!(fixture.bucket.contains(&in_use));
        assert!(fixture.bucket.contains(elsewhere));
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn a_dry_run_leaves_the_shared_store_as_it_is() {
        let Some(fixture) = Fixture::create().await else { return };
        let orphan = fixture.published(Uuid::new_v4(), 2 * DAY);

        fixture.sharing().run().await.unwrap();

        assert!(fixture.bucket.contains(&orphan));
        fixture.db.close().await;
    }

    #[tokio::test]
    async fn the_shared_store_is_left_to_the_node_that_is_sweeping_it() {
        let Some(mut fixture) = Fixture::create().await else { return };
        fixture.settings.cleanup_dry_run = false;
        let orphan = fixture.published(Uuid::new_v4(), 2 * DAY);
        let mut other_node = fixture.db.pool.begin().await.unwrap();
        let locked: bool = sqlx::query_scalar("select pg_try_advisory_xact_lock($1, hashtext(cast($2 as text)))")
            .bind(SHARED_TMP_CLEANUP_LOCK_NAMESPACE)
            .bind(SHARED_TMP_CLEANUP_LOCK_KEY)
            .fetch_one(&mut *other_node)
            .await
            .unwrap();
        assert!(locked);

        fixture.sharing().run().await.unwrap();
        assert!(fixture.bucket.contains(&orphan), "the other node has the turn");

        other_node.rollback().await.unwrap();
        fixture.sharing().run().await.unwrap();
        assert!(!fixture.bucket.contains(&orphan), "the lock went with the other node's transaction");
        fixture.db.close().await;
    }

    #[test]
    fn the_lock_is_the_one_every_node_takes() {
        assert_eq!(i32::from_be_bytes(*b"TMPC"), SHARED_TMP_CLEANUP_LOCK_NAMESPACE);
        assert_eq!(3, SHARED_TMP_CLEANUP_LOCK_KEY.get_version_num());
        assert_eq!("b5d392f2-93c7-3488-a049-d1d74d1d83f5", SHARED_TMP_CLEANUP_LOCK_KEY.to_string());
    }
}
