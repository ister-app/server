//! What the transcoder reads from the configuration, once, at start.

use std::path::PathBuf;
use std::time::Duration;

use ister_config::{Config, ConfigError};

use crate::viewer_demand::DemandSettings;

/// Which passes may begin at another segment than the first (`app.ister.transcoder.hls.seek-start`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeekStart {
    All,
    Video,
    Off,
}

impl SeekStart {
    /// `all` and `off` in any case of letters; every other value lets video passes begin halfway
    /// and audio passes not.
    pub fn parse(value: &str) -> Self {
        if value.eq_ignore_ascii_case("all") {
            Self::All
        } else if value.eq_ignore_ascii_case("off") {
            Self::Off
        } else {
            Self::Video
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TranscoderSettings {
    /// `app.ister.server.name`
    pub node_name: String,
    /// `app.ister.server.url`; empty when the node has none.
    pub own_url: String,
    /// `app.ister.server.tmp-dir`: a directory per media file below it.
    pub tmp_dir: PathBuf,
    /// `app.ister.server.mkvextract`
    pub mkvextract_path: String,
    /// `app.ister.server.hls.segment-timeout-ms`
    pub segment_timeout: Duration,
    /// `app.ister.server.hls.master-playlist-timeout-ms`
    pub master_playlist_timeout: Duration,
    /// `app.ister.transcoder.hls.hwaccel`
    pub hwaccel: String,
    /// `app.ister.transcoder.hls.hwaccel-device`
    pub hwaccel_device: String,
    /// `app.ister.transcoder.hls.max-concurrent-files`
    pub max_concurrent_files: usize,
    /// `app.ister.transcoder.hls.max-concurrent-passes`
    pub max_concurrent_passes: usize,
    /// `app.ister.transcoder.hls.max-background-files`
    pub max_background_files: usize,
    /// `app.ister.transcoder.hls.max-background-passes`
    pub max_background_passes: usize,
    /// `app.ister.transcoder.hls.seek-start`
    pub seek_start: SeekStart,
    /// `app.ister.transcoder.hls.seek-wait-seconds`
    pub seek_wait: Duration,
    /// `app.ister.transcoder.hls.seek-probe-timeout-ms`
    pub seek_probe_timeout: Duration,
    /// `app.ister.transcoder.hls.pass-timeout-multiplier`
    pub pass_timeout_multiplier: f64,
    /// `app.ister.transcoder.hls.pass-timeout-min-seconds`
    pub pass_timeout_min: Duration,
    /// `app.ister.transcoder.hls.pass-stall-timeout-seconds`
    pub pass_stall_timeout: Duration,
    /// `app.ister.transcoder.hls.cache-retention-hours`
    pub cache_retention: Duration,
    /// `app.ister.transcoder.hls.upload-drain-timeout-ms`
    pub upload_drain_timeout: Duration,
    /// `max-lead-seconds`, `idle-stop-seconds` and `pause-stop-seconds` of `app.ister.transcoder.hls`.
    pub demand: DemandSettings,
    /// `app.ister.server.cache-cleanup.enabled`
    pub cleanup_enabled: bool,
    /// `app.ister.server.cache-cleanup.dry-run`
    pub cleanup_dry_run: bool,
    /// `app.ister.server.cache-cleanup.min-age`
    pub cleanup_min_age: Duration,
    /// `app.ister.server.cache-cleanup.cron`
    pub cleanup_cron: String,
}

impl TranscoderSettings {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        const HLS: &str = "app.ister.transcoder.hls";
        const SERVER: &str = "app.ister.server";
        let millis = |key: &str, default: u64| config.parse_or(key, "number of milliseconds", default).map(Duration::from_millis);
        let seconds = |key: &str, default: u64| config.parse_or(key, "number of seconds", default).map(Duration::from_secs);
        let count = |key: &str, default: usize| config.parse_or(key, "number", default);
        let defaults = DemandSettings::default();
        Ok(Self {
            node_name: config.string(&format!("{SERVER}.name"))?,
            own_url: config.string_or(&format!("{SERVER}.url"), "")?,
            tmp_dir: PathBuf::from(config.string(&format!("{SERVER}.tmp-dir"))?),
            mkvextract_path: config.string_or(&format!("{SERVER}.mkvextract"), "/usr/bin/mkvextract")?,
            segment_timeout: millis(&format!("{SERVER}.hls.segment-timeout-ms"), 60_000)?,
            master_playlist_timeout: millis(&format!("{SERVER}.hls.master-playlist-timeout-ms"), 120_000)?,
            hwaccel: config.string_or(&format!("{HLS}.hwaccel"), "none")?,
            hwaccel_device: config.string_or(&format!("{HLS}.hwaccel-device"), "/dev/dri/renderD128")?,
            max_concurrent_files: count(&format!("{HLS}.max-concurrent-files"), 2)?,
            max_concurrent_passes: count(&format!("{HLS}.max-concurrent-passes"), 4)?,
            max_background_files: count(&format!("{HLS}.max-background-files"), 1)?,
            max_background_passes: count(&format!("{HLS}.max-background-passes"), 2)?,
            seek_start: SeekStart::parse(&config.string_or(&format!("{HLS}.seek-start"), "all")?),
            seek_wait: seconds(&format!("{HLS}.seek-wait-seconds"), 8)?,
            seek_probe_timeout: millis(&format!("{HLS}.seek-probe-timeout-ms"), 30_000)?,
            pass_timeout_multiplier: config.parse_or(&format!("{HLS}.pass-timeout-multiplier"), "number", 4.0)?,
            pass_timeout_min: seconds(&format!("{HLS}.pass-timeout-min-seconds"), 1800)?,
            pass_stall_timeout: seconds(&format!("{HLS}.pass-stall-timeout-seconds"), 60)?,
            cache_retention: config
                .parse_or(&format!("{HLS}.cache-retention-hours"), "number of hours", 2u64)
                .map(|hours| Duration::from_secs(hours * 3600))?,
            upload_drain_timeout: millis(&format!("{HLS}.upload-drain-timeout-ms"), 300_000)?,
            demand: DemandSettings {
                max_lead_seconds: config.parse_or(&format!("{HLS}.max-lead-seconds"), "number of seconds", defaults.max_lead_seconds)?,
                idle_stop_seconds: config.parse_or(&format!("{HLS}.idle-stop-seconds"), "number of seconds", defaults.idle_stop_seconds)?,
                pause_stop_seconds: config.parse_or(&format!("{HLS}.pause-stop-seconds"), "number of seconds", defaults.pause_stop_seconds)?,
            },
            cleanup_enabled: config.bool_or(&format!("{SERVER}.cache-cleanup.enabled"), true)?,
            cleanup_dry_run: config.bool_or(&format!("{SERVER}.cache-cleanup.dry-run"), true)?,
            cleanup_min_age: config.duration_or(&format!("{SERVER}.cache-cleanup.min-age"), Duration::from_secs(1), Duration::from_secs(24 * 3600))?,
            cleanup_cron: config.string_or(&format!("{SERVER}.cache-cleanup.cron"), "0 30 4 * * *")?,
        })
    }

    /// The settings of a node with nothing configured but where it keeps its files: what tests start from.
    pub fn with_tmp_dir(tmp_dir: impl Into<PathBuf>) -> Self {
        Self {
            node_name: "node".to_string(),
            own_url: String::new(),
            tmp_dir: tmp_dir.into(),
            mkvextract_path: "/usr/bin/mkvextract".to_string(),
            segment_timeout: Duration::from_millis(60_000),
            master_playlist_timeout: Duration::from_millis(120_000),
            hwaccel: "none".to_string(),
            hwaccel_device: "/dev/dri/renderD128".to_string(),
            max_concurrent_files: 2,
            max_concurrent_passes: 4,
            max_background_files: 1,
            max_background_passes: 2,
            seek_start: SeekStart::All,
            seek_wait: Duration::from_secs(8),
            seek_probe_timeout: Duration::from_millis(30_000),
            pass_timeout_multiplier: 4.0,
            pass_timeout_min: Duration::from_secs(1800),
            pass_stall_timeout: Duration::from_secs(60),
            cache_retention: Duration::from_secs(2 * 3600),
            upload_drain_timeout: Duration::from_millis(300_000),
            demand: DemandSettings::default(),
            cleanup_enabled: true,
            cleanup_dry_run: true,
            cleanup_min_age: Duration::from_secs(24 * 3600),
            cleanup_cron: "0 30 4 * * *".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_those_of_the_yaml_files() {
        let config = Config::with_defaults([
            ("TMP_DIR".to_string(), "/tmp/ister".to_string()),
            ("CACHE_DIR".to_string(), "/cache".to_string()),
        ])
        .unwrap();
        let mut expected = TranscoderSettings::with_tmp_dir(&config.string("app.ister.server.tmp-dir").unwrap());
        let settings = TranscoderSettings::from_config(&config).unwrap();
        expected.node_name = settings.node_name.clone();
        expected.own_url = settings.own_url.clone();
        assert_eq!(expected, settings);
    }

    #[test]
    fn a_seek_start_that_is_neither_all_nor_off_is_video_only() {
        assert_eq!(SeekStart::Video, SeekStart::parse("Video"));
        assert_eq!(SeekStart::Off, SeekStart::parse("OFF"));
        assert_eq!(SeekStart::All, SeekStart::parse("All"));
        assert_eq!(SeekStart::Video, SeekStart::parse("whatever"));
        assert_eq!(SeekStart::Video, SeekStart::parse(" all"));
    }
}
