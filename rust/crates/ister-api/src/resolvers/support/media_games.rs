//! What is known of a game platform, the save locations of a game as its row stores them, and
//! the version a client compares its installed copy with.

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::gql::Json;

/// A system a game library knows: the folders under the library root it answers to, the
/// extensions that make a file the one to start, the extensions of files that travel with it,
/// and how a client starts its games.
pub struct Platform {
    pub name: &'static str,
    pub folder_names: &'static [&'static str],
    pub entry_extensions: &'static [&'static str],
    pub companion_extensions: &'static [&'static str],
    pub launcher: &'static str,
    /// The libretro core, for what RetroArch runs.
    pub retro_arch_core: Option<&'static str>,
}

const fn retro_arch(
    name: &'static str,
    folder_names: &'static [&'static str],
    entry_extensions: &'static [&'static str],
    companion_extensions: &'static [&'static str],
    core: &'static str,
) -> Platform {
    Platform { name, folder_names, entry_extensions, companion_extensions, launcher: "RETROARCH", retro_arch_core: Some(core) }
}

const fn native(
    name: &'static str,
    folder_names: &'static [&'static str],
    entry_extensions: &'static [&'static str],
    launcher: &'static str,
) -> Platform {
    Platform { name, folder_names, entry_extensions, companion_extensions: &[], launcher, retro_arch_core: None }
}

pub const PLATFORMS: &[Platform] = &[
    retro_arch("NES", &["nes"], &["nes", "fds"], &[], "mesen"),
    retro_arch("SNES", &["snes", "sfc"], &["sfc", "smc"], &[], "snes9x"),
    retro_arch("N64", &["n64"], &["z64", "n64", "v64"], &[], "mupen64plus_next"),
    retro_arch("GB", &["gb"], &["gb"], &[], "gambatte"),
    retro_arch("GBC", &["gbc"], &["gbc"], &[], "gambatte"),
    retro_arch("GBA", &["gba"], &["gba"], &[], "mgba"),
    retro_arch("NDS", &["nds"], &["nds"], &[], "melonds"),
    retro_arch("PSX", &["psx", "ps1"], &["cue", "chd", "pbp"], &["bin", "sub", "img", "ccd"], "swanstation"),
    retro_arch("PS2", &["ps2"], &["iso", "chd"], &[], "pcsx2"),
    retro_arch("GC", &["gc", "gamecube"], &["iso", "gcm", "rvz"], &[], "dolphin"),
    retro_arch("WII", &["wii"], &["iso", "rvz", "wbfs"], &[], "dolphin"),
    native("PS3", &["ps3"], &[], "RPCS3"),
    native("PC", &["pc", "windows"], &["zip"], "NATIVE_WINDOWS"),
    native("LINUX", &["linux"], &["sh", "tar", "tgz", "tar.gz", "tar.xz"], "NATIVE_LINUX"),
    native("STEAM", &["steam"], &[], "STEAM"),
];

pub fn platform(name: &str) -> Option<&'static Platform> {
    PLATFORMS.iter().find(|platform| platform.name == name)
}

impl Platform {
    /// How a client starts a game of this platform.
    pub fn launcher_hint(&self) -> Json {
        json!({"kind": self.launcher, "retroArchCore": self.retro_arch_core})
    }

    pub fn info(&self) -> Json {
        json!({
            "platform": self.name,
            "folderNames": self.folder_names,
            "entryExtensions": self.entry_extensions,
            "companionExtensions": self.companion_extensions,
            "launcher": self.launcher_hint(),
        })
    }
}

/// One save location: a path with the placeholders of the Ludusavi manifest, which the client
/// fills in on its own machine, and the system it is for (`windows`, `linux`, `mac`) or none
/// for any.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavePath {
    pub path: String,
    #[serde(default)]
    pub os: Option<String>,
}

impl SavePath {
    pub fn json(&self) -> Json {
        json!({"path": self.path, "os": self.os})
    }
}

/// Reads a `save_paths` or `manifest_save_paths` column. Nothing, blank or unreadable text is
/// an empty list: a damaged column must not fail a request that only wanted to show the game.
pub fn save_paths(column: Option<&str>) -> Vec<SavePath> {
    let Some(text) = column.filter(|text| !text.trim().is_empty()) else { return Vec::new() };
    serde_json::from_str::<Option<Vec<SavePath>>>(text).ok().flatten().unwrap_or_default()
}

/// The column value of a list of save locations: `[{"path":"…","os":null}]`, with nothing
/// escaped that does not have to be, so that every node writes the same bytes.
pub fn save_paths_column(paths: &[SavePath]) -> String {
    let mut column = String::from("[");
    for (index, save_path) in paths.iter().enumerate() {
        if index > 0 {
            column.push(',');
        }
        column.push_str("{\"path\":");
        write_string(&mut column, &save_path.path);
        column.push_str(",\"os\":");
        match &save_path.os {
            Some(os) => write_string(&mut column, os),
            None => column.push_str("null"),
        }
        column.push('}');
    }
    column.push(']');
    column
}

fn write_string(json: &mut String, value: &str) {
    json.push('"');
    for c in value.chars() {
        match c {
            '"' => json.push_str("\\\""),
            '\\' => json.push_str("\\\\"),
            '\u{08}' => json.push_str("\\b"),
            '\t' => json.push_str("\\t"),
            '\n' => json.push_str("\\n"),
            '\u{0C}' => json.push_str("\\f"),
            '\r' => json.push_str("\\r"),
            c if c < ' ' => json.push_str(&format!("\\u{:04X}", c as u32)),
            c => json.push(c),
        }
    }
    json.push('"');
}

/// What changes when the files of a game changed on the server: Steam's build number when
/// there is one, otherwise a digest of size, file count and the moment the row last changed.
/// The manifest of the game carries the same value.
pub fn version(steam_build_id: Option<i64>, size_bytes: i64, file_count: i32, updated: DateTime<Utc>) -> String {
    if let Some(build) = steam_build_id {
        return build.to_string();
    }
    let material = format!("{size_bytes}|{file_count}|{}", updated.timestamp_millis());
    Sha256::digest(material.as_bytes())[..8].iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn every_platform_says_how_it_is_started() {
        assert_eq!(PLATFORMS.len(), 15);
        let psx = platform("PSX").unwrap();
        assert_eq!(
            psx.info(),
            json!({
                "platform": "PSX", "folderNames": ["psx", "ps1"], "entryExtensions": ["cue", "chd", "pbp"],
                "companionExtensions": ["bin", "sub", "img", "ccd"],
                "launcher": {"kind": "RETROARCH", "retroArchCore": "swanstation"}
            })
        );
        assert_eq!(platform("PS3").unwrap().launcher_hint(), json!({"kind": "RPCS3", "retroArchCore": null}));
        assert!(platform("ATARI").is_none());
    }

    #[test]
    fn save_paths_read_back_and_a_damaged_column_is_empty() {
        let paths = vec![
            SavePath { path: "<winAppData>/Game/\"Saves\"".into(), os: Some("windows".into()) },
            SavePath { path: "<base>/saves".into(), os: None },
        ];
        let column = save_paths_column(&paths);
        assert_eq!(column, r#"[{"path":"<winAppData>/Game/\"Saves\"","os":"windows"},{"path":"<base>/saves","os":null}]"#);
        assert_eq!(save_paths(Some(&column)), paths);
        assert_eq!(save_paths_column(&[]), "[]");
        for damaged in [None, Some("  "), Some("{"), Some("null"), Some(r#"[{"path":"a","extra":1}]"#)] {
            assert!(save_paths(damaged).is_empty(), "{damaged:?}");
        }
    }

    #[test]
    fn the_version_is_the_build_or_a_digest() {
        let updated = Utc.timestamp_millis_opt(1_700_000_000_123).unwrap();
        assert_eq!(version(Some(987), 1, 1, updated), "987");
        let digest = version(None, 1024, 3, updated);
        assert_eq!(digest.len(), 16);
        assert_eq!(digest, version(None, 1024, 3, updated));
        assert_ne!(digest, version(None, 1025, 3, updated));
        // sha256("0|0|0"), its first sixteen digits.
        assert_eq!(version(None, 0, 0, Utc.timestamp_millis_opt(0).unwrap()), EPOCH_DIGEST);
    }

    const EPOCH_DIGEST: &str = "39d456ec24236014";
}
