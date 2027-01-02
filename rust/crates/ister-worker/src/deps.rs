//! Everything the handlers and schedules of this crate work with, built once per process.

use std::path::PathBuf;
use std::sync::Arc;

use ister_config::{Config, ConfigError};
use ister_core::messaging::MessageSender;
use ister_core::queues::DirectoryQueueNames;
use ister_db::PgPool;
use ister_storage::{CacheDirectoryResolver, FileAccess, ObjectStoreRegistry};

use crate::comic_series::{ComicSeriesMetadataProvider, WikipediaComicSeriesProvider};
use crate::config::WorkerConfig;
use crate::game::ludusavi::LudusaviManifest;
use crate::game::manifest_cache::CacheManifestStore;
use crate::game::steam::SteamArtwork;
use crate::image_download::ImageDownload;
use crate::images::ImageSaver;
use crate::musicbrainz::MusicBrainz;
use crate::openlibrary::OpenLibrary;
use crate::photoplace::PhotonReverseGeocoder;
use crate::podcast::rss::RssFeedParser;
use crate::tmdb::extras::TmdbExtras;
use crate::tmdb::{TmdbClient, TmdbImageBase, TmdbMetadata};
use crate::wikidata_book_series::WikidataBookSeries;
use crate::wikipedia::Wikipedia;

/// `app.ister.server.continue-watching.*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContinueWatchingConfig {
    pub rebuild_enabled: bool,
    pub rebuild_cron: String,
    /// How far back the list looks.
    pub history_days: i64,
}

impl ContinueWatchingConfig {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let prefix = "app.ister.server.continue-watching";
        Ok(Self {
            rebuild_enabled: config.bool_or(&format!("{prefix}.rebuild.enabled"), true)?,
            rebuild_cron: config.string_or(&format!("{prefix}.rebuild-cron"), "0 30 3 * * *")?,
            history_days: config.parse_or(&format!("{prefix}.history-days"), "number of days", 150)?,
        })
    }
}

pub struct WorkerDeps {
    pub pool: PgPool,
    pub config: WorkerConfig,
    pub continue_watching: ContinueWatchingConfig,
    pub sender: MessageSender,
    pub cache: Arc<CacheDirectoryResolver>,
    pub file_access: FileAccess,
    /// The directory-scoped queue names of this node; also knows its own directories and the
    /// name of its cache directory.
    pub queue_names: DirectoryQueueNames,
    pub node_name: String,
    /// Consumers per listener (`spring.rabbitmq.listener.simple.concurrency`).
    pub concurrency: usize,
    pub images: ImageSaver,
    pub tmdb: TmdbClient,
    pub tmdb_metadata: TmdbMetadata,
    pub tmdb_extras: TmdbExtras,
    pub tmdb_image_base: TmdbImageBase,
    pub wikipedia: Arc<Wikipedia>,
    pub musicbrainz: MusicBrainz,
    pub openlibrary: OpenLibrary,
    pub wikidata_book_series: WikidataBookSeries,
    pub comic_series: Arc<dyn ComicSeriesMetadataProvider>,
    pub rss: RssFeedParser,
    pub ludusavi: LudusaviManifest,
    pub steam: SteamArtwork,
    /// `None` when no geocoder is configured.
    pub geocoder: Option<PhotonReverseGeocoder>,
}

impl WorkerDeps {
    pub fn from_config(
        config: &Config,
        pool: PgPool,
        sender: MessageSender,
        registry: Arc<ObjectStoreRegistry>,
    ) -> anyhow::Result<Arc<Self>> {
        let worker = WorkerConfig::from_config(config)?;
        let cache = Arc::new(CacheDirectoryResolver::from_config(config, pool.clone(), registry.clone())?);
        let file_access = FileAccess::new(registry);
        // There is no `/tmp` on Windows; the system's own folder for temporary files is the nearest thing.
        let tmp_dir = match &worker.tmp_dir {
            Some(tmp_dir) => PathBuf::from(tmp_dir),
            None if cfg!(windows) => std::env::temp_dir(),
            None => PathBuf::from("/tmp"),
        };
        let tmdb = TmdbClient::new(&worker.tmdb);
        let tmdb_image_base = TmdbImageBase::new(worker.tmdb.image_base.clone());
        let wikipedia = Arc::new(Wikipedia::new(&worker.wikipedia));
        let manifest_store = Arc::new(CacheManifestStore::new(cache.clone(), file_access.clone()));
        Ok(Arc::new(Self {
            continue_watching: ContinueWatchingConfig::from_config(config)?,
            sender,
            file_access,
            queue_names: DirectoryQueueNames::from_config(config)?,
            node_name: config.string("app.ister.server.name")?,
            concurrency: config.parse_or("spring.rabbitmq.listener.simple.concurrency", "number", 3)?,
            images: ImageSaver::new(cache.clone(), ImageDownload::new(), tmp_dir),
            tmdb_metadata: TmdbMetadata::new(tmdb.clone(), worker.languages.clone(), tmdb_image_base.clone()),
            tmdb_extras: TmdbExtras::new(tmdb.clone(), worker.tmdb.certification_country.clone()),
            tmdb,
            tmdb_image_base,
            musicbrainz: MusicBrainz::new(&worker.musicbrainz, wikipedia.clone()),
            openlibrary: OpenLibrary::new(&worker.openlibrary, wikipedia.clone()),
            wikidata_book_series: WikidataBookSeries::new(wikipedia.clone()),
            comic_series: Arc::new(WikipediaComicSeriesProvider::new(wikipedia.clone())),
            wikipedia,
            rss: RssFeedParser::new(),
            ludusavi: LudusaviManifest::new(&worker.ludusavi, manifest_store),
            steam: SteamArtwork::new(&worker.steam_artwork),
            geocoder: PhotonReverseGeocoder::new(&worker.geocoder),
            cache,
            config: worker,
            pool,
        }))
    }

    /// The names of the directories this node serves; a helper node has none.
    pub fn own_directories(&self) -> &[String] {
        self.queue_names.own_directory_names()
    }

    /// Whether TMDB can be asked at all: without a key its handlers consume their events and
    /// do nothing.
    pub fn has_tmdb_key(&self) -> bool {
        !self.config.tmdb.api_key.trim().is_empty()
    }
}
