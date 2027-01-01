//! The vocabulary of the path grammar: what kind of library a directory belongs to, which level
//! of the layout a path sits at, and what a file is.
//!
//! The enums that are stored in a column carry the stored spelling (`as_str`/`FromStr`), the
//! same one every other node reads and writes.

use std::fmt;
use std::str::FromStr;

use ister_db::rows;

/// A value of an enum column that this version does not know.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown {kind} '{value}'")]
pub struct UnknownValue {
    pub kind: &'static str,
    pub value: String,
}

macro_rules! stored_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$vmeta])* $variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The spelling in the database and in the API.
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let value = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
                value.parse().map_err(serde::de::Error::custom)
            }
        }

        impl FromStr for $name {
            type Err = UnknownValue;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                match value {
                    $($text => Ok($name::$variant),)+
                    _ => Err(UnknownValue { kind: stringify!($name), value: value.to_owned() }),
                }
            }
        }
    };
}

stored_enum! {
    /// `library_entity.library_type`.
    LibraryType {
        Movie => "MOVIE",
        Show => "SHOW",
        Music => "MUSIC",
        Book => "BOOK",
        Podcast => "PODCAST",
        /// Comics (pdf/cbz/epub); series-first layout: one directory per series.
        Comic => "COMIC",
        /// Emulator ROMs, PS3 folders, PC and Steam games; played on the client.
        Game => "GAME",
        /// Personal photos and videos; owned per user.
        Photo => "PHOTO",
    }
}

stored_enum! {
    /// The level of a library's layout a path sits at.
    DirType {
        None => "NONE",
        Movie => "MOVIE",
        Show => "SHOW",
        Season => "SEASON",
        Episode => "EPISODE",
        Artist => "ARTIST",
        Album => "ALBUM",
        /// A comic series directory (COMIC libraries are series-first).
        Series => "SERIES",
        /// A platform folder directly under a GAME library root (n64, ps3, steam, ...).
        GamePlatform => "GAME_PLATFORM",
        /// A game folder ("Title (Year)") under a platform folder.
        Game => "GAME",
        /// A folder inside a game folder; only walked for folder-form platforms (PS3, Steam).
        GameTree => "GAME_TREE",
    }
}

stored_enum! {
    /// What a file is to the scanners.
    FileType {
        None => "NONE",
        Media => "MEDIA",
        Image => "IMAGE",
        Nfo => "NFO",
        Subtitle => "SUBTITLE",
        Audio => "AUDIO",
        Epub => "EPUB",
        /// A comic volume file (cbz, pdf or epub); the comic scanner picks the follow-up event.
        Comic => "COMIC",
        /// A game file in a game folder: the ROM / archive / installer, or a companion of a ROM set.
        Game => "GAME",
        /// The marker of a folder-form game: PS3_GAME/PARAM.SFO or appmanifest_<appid>.acf.
        GameMarker => "GAME_MARKER",
        /// Any other file inside a folder-form game: served from the tree, never scanned on its own.
        GameTreeFile => "GAME_TREE_FILE",
    }
}

stored_enum! {
    /// `image_entity.type`.
    ImageType {
        Cover => "COVER",
        Background => "BACKGROUND",
        /// A small square icon: achievement/trophy artwork.
        Icon => "ICON",
        Unknown => "UNKNOWN",
    }
}

stored_enum! {
    /// `other_path_file_entity.path_file_type`.
    PathFileType {
        Nfo => "NFO",
        Subtitle => "SUBTITLE",
    }
}

stored_enum! {
    /// `photo_asset_entity.kind`: a still, a video, or a still with a short motion clip.
    PhotoKind {
        Image => "IMAGE",
        Video => "VIDEO",
        Live => "LIVE",
    }
}

stored_enum! {
    /// `game_entity.form`: what a game's files look like on disk, which decides how the client
    /// installs and launches it.
    GameForm {
        /// One ROM file (plus companions like the .bin tracks of a .cue).
        Rom => "ROM",
        /// A PS3 game folder (`PS3_GAME/USRDIR/EBOOT.BIN`).
        Ps3Folder => "PS3_FOLDER",
        /// A zip of a ready-to-run Windows game folder.
        PcPortableZip => "PC_PORTABLE_ZIP",
        /// A GOG-style Linux installer (`.sh`).
        PcLinuxInstaller => "PC_LINUX_INSTALLER",
        /// A tar(.gz/.xz) of a ready-to-run Linux game folder.
        PcLinuxPortable => "PC_LINUX_PORTABLE",
        /// An installed Steam game: the install tree plus its `appmanifest_<appid>.acf`.
        Steam => "STEAM",
    }
}

impl GameForm {
    /// Folder forms have no per-file rows; their files are listed live from the game's root path.
    pub fn is_folder(self) -> bool {
        matches!(self, GameForm::Ps3Folder | GameForm::Steam)
    }
}

stored_enum! {
    /// `game_entity.platform`.
    GamePlatform {
        Nes => "NES",
        Snes => "SNES",
        N64 => "N64",
        Gb => "GB",
        Gbc => "GBC",
        Gba => "GBA",
        Nds => "NDS",
        Psx => "PSX",
        Ps2 => "PS2",
        Gc => "GC",
        Wii => "WII",
        /// Folder games: a `PS3_GAME/PARAM.SFO` marks the game, no ROM extensions.
        Ps3 => "PS3",
        /// Windows games as a portable zip.
        Pc => "PC",
        /// Linux-native games: a GOG-style .sh installer or a portable tar archive.
        Linux => "LINUX",
        /// Folder games marked by `appmanifest_<appid>.acf`.
        Steam => "STEAM",
    }
}

impl GamePlatform {
    /// The folder names (lowercase) this platform answers to under the library root.
    pub fn folder_names(self) -> &'static [&'static str] {
        match self {
            GamePlatform::Nes => &["nes"],
            GamePlatform::Snes => &["snes", "sfc"],
            GamePlatform::N64 => &["n64"],
            GamePlatform::Gb => &["gb"],
            GamePlatform::Gbc => &["gbc"],
            GamePlatform::Gba => &["gba"],
            GamePlatform::Nds => &["nds"],
            GamePlatform::Psx => &["psx", "ps1"],
            GamePlatform::Ps2 => &["ps2"],
            GamePlatform::Gc => &["gc", "gamecube"],
            GamePlatform::Wii => &["wii"],
            GamePlatform::Ps3 => &["ps3"],
            GamePlatform::Pc => &["pc", "windows"],
            GamePlatform::Linux => &["linux"],
            GamePlatform::Steam => &["steam"],
        }
    }

    /// Extensions (lowercase, without dot; may be compound like `tar.gz`) of a launchable file.
    pub fn entry_extensions(self) -> &'static [&'static str] {
        match self {
            GamePlatform::Nes => &["nes", "fds"],
            GamePlatform::Snes => &["sfc", "smc"],
            GamePlatform::N64 => &["z64", "n64", "v64"],
            GamePlatform::Gb => &["gb"],
            GamePlatform::Gbc => &["gbc"],
            GamePlatform::Gba => &["gba"],
            GamePlatform::Nds => &["nds"],
            GamePlatform::Psx => &["cue", "chd", "pbp"],
            GamePlatform::Ps2 => &["iso", "chd"],
            GamePlatform::Gc => &["iso", "gcm", "rvz"],
            GamePlatform::Wii => &["iso", "rvz", "wbfs"],
            GamePlatform::Ps3 | GamePlatform::Steam => &[],
            GamePlatform::Pc => &["zip"],
            GamePlatform::Linux => &["sh", "tar", "tgz", "tar.gz", "tar.xz"],
        }
    }

    /// Extensions of files that belong to a ROM set but are never launched themselves.
    pub fn companion_extensions(self) -> &'static [&'static str] {
        match self {
            GamePlatform::Psx => &["bin", "sub", "img", "ccd"],
            _ => &[],
        }
    }

    /// The platform of a folder name under the library root, case-insensitive.
    pub fn from_folder(folder_name: &str) -> Option<GamePlatform> {
        let lower = crate::text::strip(folder_name).to_lowercase();
        Self::ALL.iter().copied().find(|platform| platform.folder_names().contains(&lower.as_str()))
    }

    /// Whether `file_name` (any case) ends in one of this platform's entry extensions.
    pub fn is_entry_file(self, file_name: &str) -> bool {
        ends_in_one_of(file_name, self.entry_extensions())
    }

    pub fn is_companion_file(self, file_name: &str) -> bool {
        ends_in_one_of(file_name, self.companion_extensions())
    }
}

fn ends_in_one_of(file_name: &str, extensions: &[&str]) -> bool {
    let lower = file_name.to_lowercase();
    extensions.iter().any(|ext| lower.strip_suffix(ext).is_some_and(|stem| stem.ends_with('.')))
}

/// The part of a directory row (and of its library) the path grammar needs: where the root is
/// and which layout applies below it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanDirectory {
    /// The root: an absolute local path or an `s3://bucket/prefix` uri.
    pub path: String,
    /// `None` for a directory without a library (a cache directory).
    pub library_type: Option<LibraryType>,
}

impl ScanDirectory {
    pub fn new(path: impl Into<String>, library_type: Option<LibraryType>) -> Self {
        Self { path: path.into(), library_type }
    }

    /// From the rows as they are stored.
    pub fn from_rows(directory: &rows::Directory, library: Option<&rows::Library>) -> Result<Self, UnknownValue> {
        let library_type = library.map(|l| l.library_type.parse()).transpose()?;
        Ok(Self { path: directory.path.clone(), library_type })
    }
}
