//! The worker's settings: every provider's base URL and every tunable, under the keys and with
//! the defaults the deployments know.
//!
//! Each base URL is a setting so that a test environment can serve all providers from one
//! mock; the real service is the default.

use std::time::Duration;

use ister_config::{Config, Result};

#[derive(Debug, Clone, PartialEq)]
pub struct WorkerConfig {
    /// `app.ister.languages`: ISO 639-1 / BCP 47 tags, the first is the primary one.
    pub languages: Vec<String>,
    pub tmdb: TmdbConfig,
    pub musicbrainz: MusicBrainzConfig,
    pub openlibrary: OpenLibraryConfig,
    pub wikipedia: WikipediaConfig,
    pub ludusavi: LudusaviConfig,
    pub steam_artwork: SteamArtworkConfig,
    pub podcast: PodcastConfig,
    pub pretranscode: PretranscodeConfig,
    pub geocoder: GeocoderConfig,
    /// The names of `app.ister.disk.directories[n]`, for events that go to one directory's queue.
    pub directory_names: Vec<String>,
    /// `app.ister.server.tmp-dir`: where a download waits before it goes into the cache store.
    pub tmp_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TmdbConfig {
    /// `app.ister.worker.tmdb.api-base`, else `spring.cloud.openfeign.client.config.tmdb.url`
    /// (where the base URL used to live; an existing override keeps working).
    pub api_base: String,
    /// `app.ister.server.TMDB.apikey`: the API read access token, sent as a bearer token.
    pub api_key: String,
    /// `app.ister.server.TMDB.max-requests-per-second`
    pub max_requests_per_second: u32,
    /// `app.ister.worker.tmdb.image-base`
    pub image_base: String,
    /// `app.ister.worker.tmdb.certification-country`
    pub certification_country: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MusicBrainzConfig {
    pub base: String,
    pub coverart_release_base: String,
    pub coverart_release_group_base: String,
    pub commons_filepath_base: String,
    pub min_request_interval: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpenLibraryConfig {
    pub base: String,
    pub covers_base: String,
    pub author_photo_base: String,
    pub min_request_interval: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WikipediaConfig {
    /// `app.ister.worker.wikidata.entity-base`
    pub wikidata_entity_base: String,
    /// `app.ister.worker.wikidata.api-base`
    pub wikidata_api_base: String,
    /// `app.ister.worker.wikipedia.summary-template`, with a `{lang}` and a `{title}` placeholder.
    pub summary_template: String,
    pub min_request_interval: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LudusaviConfig {
    pub manifest_url: String,
    /// `refresh-hours`, at least one hour.
    pub refresh_interval: Duration,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SteamArtworkConfig {
    pub cdn_base: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PodcastConfig {
    /// A feed is not fetched again within this window, even if the cron fires.
    pub refresh_min_interval: Duration,
    /// Newest episodes downloaded automatically per feed; older ones download on demand.
    pub auto_download_count: usize,
    /// `refresh-cron`, in Spring's six-field form.
    pub refresh_cron: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PretranscodeConfig {
    /// `false` stops the 15-minute pre-transcode scheduling entirely.
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GeocoderConfig {
    /// `app.ister.photos.geocoder.url`; without it no place is ever looked up.
    pub url: Option<String>,
    pub language: Option<String>,
}

impl WorkerConfig {
    pub fn from_config(config: &Config) -> Result<Self> {
        let millis = |key: &str, default: u64| -> Result<Duration> {
            Ok(Duration::from_millis(config.parse_or(key, "number of milliseconds", default)?))
        };
        let languages = config.strings("app.ister.languages")?;
        let tmdb_api_base = match config.get("app.ister.worker.tmdb.api-base")? {
            Some(base) => base,
            None => config
                .string_or("spring.cloud.openfeign.client.config.tmdb.url", "https://api.themoviedb.org")?,
        };
        Ok(Self {
            languages: if languages.is_empty() { vec!["en".into(), "nl".into()] } else { languages },
            tmdb: TmdbConfig {
                api_base: tmdb_api_base,
                api_key: config.string_or("app.ister.server.TMDB.apikey", "")?,
                max_requests_per_second: config.parse_or(
                    "app.ister.server.TMDB.max-requests-per-second",
                    "number",
                    30,
                )?,
                image_base: config
                    .string_or("app.ister.worker.tmdb.image-base", "https://image.tmdb.org/t/p/original")?,
                certification_country: config.string_or("app.ister.worker.tmdb.certification-country", "US")?,
            },
            musicbrainz: MusicBrainzConfig {
                base: config.string_or("app.ister.worker.musicbrainz.base", "https://musicbrainz.org/ws/2")?,
                coverart_release_base: config.string_or(
                    "app.ister.worker.musicbrainz.coverart-release-base",
                    "https://coverartarchive.org/release",
                )?,
                coverart_release_group_base: config.string_or(
                    "app.ister.worker.musicbrainz.coverart-release-group-base",
                    "https://coverartarchive.org/release-group",
                )?,
                commons_filepath_base: config.string_or(
                    "app.ister.worker.musicbrainz.commons-filepath-base",
                    "https://commons.wikimedia.org/wiki/Special:FilePath/",
                )?,
                min_request_interval: millis("app.ister.worker.musicbrainz.min-request-interval-millis", 1100)?,
            },
            openlibrary: OpenLibraryConfig {
                base: config.string_or("app.ister.worker.openlibrary.base", "https://openlibrary.org")?,
                covers_base: config
                    .string_or("app.ister.worker.openlibrary.covers-base", "https://covers.openlibrary.org/b/id/")?,
                author_photo_base: config.string_or(
                    "app.ister.worker.openlibrary.author-photo-base",
                    "https://covers.openlibrary.org/a/olid/",
                )?,
                min_request_interval: millis("app.ister.worker.openlibrary.min-request-interval-millis", 1000)?,
            },
            wikipedia: WikipediaConfig {
                wikidata_entity_base: config.string_or(
                    "app.ister.worker.wikidata.entity-base",
                    "https://www.wikidata.org/wiki/Special:EntityData/",
                )?,
                wikidata_api_base: config
                    .string_or("app.ister.worker.wikidata.api-base", "https://www.wikidata.org/w/api.php")?,
                summary_template: config.string_or(
                    "app.ister.worker.wikipedia.summary-template",
                    "https://{lang}.wikipedia.org/api/rest_v1/page/summary/{title}",
                )?,
                min_request_interval: millis("app.ister.worker.wikipedia.min-request-interval-millis", 500)?,
            },
            ludusavi: LudusaviConfig {
                manifest_url: config.string_or(
                    "app.ister.worker.ludusavi.manifest-url",
                    "https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/master/data/manifest.yaml",
                )?,
                refresh_interval: Duration::from_secs(
                    3600 * config.parse_or::<i64>("app.ister.worker.ludusavi.refresh-hours", "number of hours", 168)?.max(1)
                        as u64,
                ),
                enabled: config.bool_or("app.ister.worker.ludusavi.enabled", true)?,
            },
            steam_artwork: SteamArtworkConfig {
                cdn_base: config.string_or(
                    "app.ister.worker.steam-artwork.cdn-base",
                    "https://cdn.cloudflare.steamstatic.com/steam/apps",
                )?,
                enabled: config.bool_or("app.ister.worker.steam-artwork.enabled", true)?,
            },
            podcast: PodcastConfig {
                refresh_min_interval: Duration::from_secs(
                    60 * config.parse_or::<u64>(
                        "app.ister.worker.podcast.refresh-min-interval-minutes",
                        "number of minutes",
                        30,
                    )?,
                ),
                auto_download_count: config.parse_or("app.ister.worker.podcast.auto-download-count", "number", 3)?,
                refresh_cron: config.string_or("app.ister.worker.podcast.refresh-cron", "0 10 * * * *")?,
            },
            pretranscode: PretranscodeConfig {
                enabled: config.bool_or("app.ister.worker.pretranscode.enabled", true)?,
            },
            geocoder: GeocoderConfig {
                url: config.non_empty("app.ister.photos.geocoder.url")?,
                language: config.non_empty("app.ister.photos.geocoder.language")?,
            },
            directory_names: config
                .list("app.ister.disk.directories")
                .iter()
                .filter_map(|entry| entry.non_empty("name").transpose())
                .collect::<Result<_>>()?,
            tmp_dir: config.non_empty("app.ister.server.tmp-dir")?,
        })
    }

    /// The primary (first) language tag.
    pub fn primary_language(&self) -> &str {
        self.languages.first().map_or("en", String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn the_defaults_are_the_real_services() {
        let config = WorkerConfig::from_config(&Config::with_defaults(env(&[])).unwrap()).unwrap();
        assert_eq!(config.languages, vec!["en", "nl"]);
        assert_eq!(config.primary_language(), "en");
        assert_eq!(config.tmdb.api_base, "https://api.themoviedb.org");
        assert_eq!(config.tmdb.api_key, "");
        assert_eq!(config.tmdb.max_requests_per_second, 30);
        assert_eq!(config.tmdb.image_base, "https://image.tmdb.org/t/p/original");
        assert_eq!(config.tmdb.certification_country, "US");
        assert_eq!(config.musicbrainz.base, "https://musicbrainz.org/ws/2");
        assert_eq!(config.musicbrainz.coverart_release_base, "https://coverartarchive.org/release");
        assert_eq!(config.musicbrainz.coverart_release_group_base, "https://coverartarchive.org/release-group");
        assert_eq!(config.musicbrainz.commons_filepath_base, "https://commons.wikimedia.org/wiki/Special:FilePath/");
        assert_eq!(config.musicbrainz.min_request_interval, Duration::from_millis(1100));
        assert_eq!(config.openlibrary.base, "https://openlibrary.org");
        assert_eq!(config.openlibrary.covers_base, "https://covers.openlibrary.org/b/id/");
        assert_eq!(config.openlibrary.author_photo_base, "https://covers.openlibrary.org/a/olid/");
        assert_eq!(config.openlibrary.min_request_interval, Duration::from_millis(1000));
        assert_eq!(config.wikipedia.wikidata_entity_base, "https://www.wikidata.org/wiki/Special:EntityData/");
        assert_eq!(config.wikipedia.wikidata_api_base, "https://www.wikidata.org/w/api.php");
        assert_eq!(
            config.wikipedia.summary_template,
            "https://{lang}.wikipedia.org/api/rest_v1/page/summary/{title}"
        );
        assert_eq!(config.wikipedia.min_request_interval, Duration::from_millis(500));
        assert_eq!(
            config.ludusavi.manifest_url,
            "https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/master/data/manifest.yaml"
        );
        assert_eq!(config.ludusavi.refresh_interval, Duration::from_secs(168 * 3600));
        assert!(config.ludusavi.enabled);
        assert_eq!(config.steam_artwork.cdn_base, "https://cdn.cloudflare.steamstatic.com/steam/apps");
        assert!(config.steam_artwork.enabled);
        assert_eq!(config.podcast.refresh_min_interval, Duration::from_secs(30 * 60));
        assert_eq!(config.podcast.auto_download_count, 3);
        assert_eq!(config.podcast.refresh_cron, "0 10 * * * *");
        assert!(config.pretranscode.enabled);
        assert_eq!(config.geocoder, GeocoderConfig { url: None, language: None });
    }

    /// The environment of the black-box suite and of the Helm chart.
    #[test]
    fn the_environment_points_every_provider_somewhere_else() {
        let config = WorkerConfig::from_config(
            &Config::with_defaults(env(&[
                ("ISTER_LANGUAGES", "nl,de"),
                ("APP_ISTER_SERVER_TMDB_APIKEY", "contract"),
                ("SPRING_CLOUD_OPENFEIGN_CLIENT_CONFIG_TMDB_URL", "http://stub:8000/tmdb"),
                ("APP_ISTER_WORKER_TMDB_IMAGE_BASE", "http://stub:8000/img"),
                ("APP_ISTER_WORKER_MUSICBRAINZ_BASE", "http://stub:8000/musicbrainz"),
                ("APP_ISTER_WORKER_MUSICBRAINZ_COVERART_RELEASE_GROUP_BASE", "http://stub:8000/coverart/release-group"),
                ("APP_ISTER_WORKER_MUSICBRAINZ_MIN_REQUEST_INTERVAL_MILLIS", "0"),
                ("APP_ISTER_WORKER_OPENLIBRARY_COVERS_BASE", "http://stub:8000/img/"),
                ("APP_ISTER_WORKER_WIKIDATA_ENTITY_BASE", "http://stub:8000/wikidata/entity/"),
                ("APP_ISTER_WORKER_WIKIDATA_API_BASE", "http://stub:8000/wikidata/api"),
                ("APP_ISTER_WORKER_LUDUSAVI_MANIFEST_URL", "http://stub:8000/ludusavi/manifest.yaml"),
                ("APP_ISTER_WORKER_LUDUSAVI_REFRESH_HOURS", "0"),
                ("APP_ISTER_WORKER_STEAM_ARTWORK_CDN_BASE", "http://stub:8000/steam"),
                ("APP_ISTER_WORKER_STEAM_ARTWORK_ENABLED", "false"),
                ("APP_ISTER_WORKER_PODCAST_AUTO_DOWNLOAD_COUNT", "5"),
                ("APP_ISTER_WORKER_PRETRANSCODE_ENABLED", "false"),
                ("PHOTOS_GEOCODER_URL", "http://photon:2322/"),
                ("PHOTOS_GEOCODER_LANGUAGE", "nl"),
            ]))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(config.languages, vec!["nl", "de"]);
        assert_eq!(config.tmdb.api_key, "contract");
        assert_eq!(config.tmdb.api_base, "http://stub:8000/tmdb");
        assert_eq!(config.tmdb.image_base, "http://stub:8000/img");
        assert_eq!(config.musicbrainz.base, "http://stub:8000/musicbrainz");
        assert_eq!(config.musicbrainz.coverart_release_group_base, "http://stub:8000/coverart/release-group");
        assert_eq!(config.musicbrainz.min_request_interval, Duration::ZERO);
        assert_eq!(config.openlibrary.covers_base, "http://stub:8000/img/");
        assert_eq!(config.wikipedia.wikidata_entity_base, "http://stub:8000/wikidata/entity/");
        assert_eq!(config.wikipedia.wikidata_api_base, "http://stub:8000/wikidata/api");
        assert_eq!(config.ludusavi.manifest_url, "http://stub:8000/ludusavi/manifest.yaml");
        assert_eq!(config.ludusavi.refresh_interval, Duration::from_secs(3600));
        assert_eq!(config.steam_artwork.cdn_base, "http://stub:8000/steam");
        assert!(!config.steam_artwork.enabled);
        assert_eq!(config.podcast.auto_download_count, 5);
        assert!(!config.pretranscode.enabled);
        assert_eq!(config.geocoder.url.as_deref(), Some("http://photon:2322/"));
        assert_eq!(config.geocoder.language.as_deref(), Some("nl"));
    }

    /// The newer key wins over the one the base URL used to live under.
    #[test]
    fn the_tmdb_api_base_prefers_its_own_key() {
        let config = WorkerConfig::from_config(
            &Config::with_defaults(env(&[
                ("APP_ISTER_WORKER_TMDB_API_BASE", "http://new"),
                ("SPRING_CLOUD_OPENFEIGN_CLIENT_CONFIG_TMDB_URL", "http://old"),
            ]))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(config.tmdb.api_base, "http://new");
    }
}
