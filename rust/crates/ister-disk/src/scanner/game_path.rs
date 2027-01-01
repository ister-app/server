//! The layout of a GAME library, relative to its root. Games are platform-first:
//!
//! ```text
//!   {root}/{platform}/                                   n64, gbc, ps3, pc, linux, steam, ...
//!   {root}/{platform}/{Title (Year)}/                    one folder per game; the year is optional
//!   {root}/n64/Super Mario 64 (1996)/Super Mario 64.z64  a ROM (entry file) [+ cover.jpg]
//!   {root}/psx/Game/Game.cue + Game.bin                  a ROM set: entry + companions
//!   {root}/pc/Game (2010)/Game.zip                       portable Windows game
//!   {root}/linux/Game/setup_game.sh | game.tar.xz        Linux installer / portable archive
//!   {root}/ps3/Game (2009)/PS3_GAME/PARAM.SFO            PS3 folder game, marked by PARAM.SFO
//!   {root}/ps3/Game (2009)/BLUS12345/PS3_GAME/PARAM.SFO  the same with a title-id wrapper folder
//!   {root}/steam/Game (2015)/appmanifest_12345.acf       Steam game, marked by its manifest ...
//!   {root}/steam/Game (2015)/{installdir}/...            ... next to the installed tree
//! ```
//!
//! Folder-form games (PS3, Steam) consist of thousands of files; only their *marker* is a
//! scannable file ([`FileType::GameMarker`]), everything else in the tree is
//! [`FileType::GameTreeFile`] and is served straight from disk. The scan walk descends into a
//! game's sub-folders only for those platforms ([`GamePathObject::descend_into_tree`]).

use std::sync::LazyLock;

use regex::Regex;

use super::comic_path::YEAR_SUFFIX;
use crate::path_strings::{self, root_prefix};
use crate::text;
use crate::types::{DirType, FileType, GameForm, GamePlatform};

static STEAM_MANIFEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u)^appmanifest_([0-9]+)\.acf$").expect("the manifest pattern is a constant and compiles")
});
const IMAGE_EXTENSIONS: [&str; 3] = ["jpg", "jpeg", "png"];
const GAME_IMAGE_NAMES: [&str; 4] = ["cover", "folder", "poster", "background"];
const PS3_MARKER: &str = "PS3_GAME/PARAM.SFO";

/// What a path in a game library is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GamePathObject {
    pub platform: Option<GamePlatform>,
    pub game_name: Option<String>,
    pub path_year: i32,
    /// The game folder's absolute path (or s3:// uri); set for everything at or below a game folder.
    pub game_root_path: Option<String>,
    /// Path of a file/folder relative to the game folder, '/'-separated; `None` at or above it.
    pub relative_in_game: Option<String>,
    pub dir_type: DirType,
    pub file_type: FileType,
    /// The form a scannable file implies; `None` for images, tree files and directories.
    pub form: Option<GameForm>,
    /// For [`FileType::Game`]: whether this is the launchable file (false for ROM-set companions).
    pub entry_file: bool,
    /// For a Steam marker: the app id from the manifest file name.
    pub steam_app_id: Option<i64>,
}

impl GamePathObject {
    /// Guesses directory-ness from the last segment (no dot = directory); prefer
    /// [`GamePathObject::parse`].
    pub fn guess(library_root: &str, current_path: &str) -> Self {
        Self::parse(library_root, current_path, !text::last_segment_has_extension(current_path))
    }

    /// `directory`: whether `current_path` itself is a directory.
    pub fn parse(library_root: &str, current_path: &str, directory: bool) -> Self {
        let mut object = Self {
            platform: None,
            game_name: None,
            path_year: 0,
            game_root_path: None,
            relative_in_game: None,
            dir_type: DirType::None,
            file_type: FileType::None,
            form: None,
            entry_file: false,
            steam_app_id: None,
        };
        let root = root_prefix(library_root);
        let Some(relative) = current_path.strip_prefix(root.as_str()) else {
            return object;
        };
        if relative.is_empty() {
            return object;
        }
        let parts: Vec<&str> = relative.split('/').collect();
        // An unknown platform folder (or a loose file in the root) is not part of the grammar.
        let Some(platform) = GamePlatform::from_folder(parts[0]) else {
            return object;
        };
        object.platform = Some(platform);
        if parts.len() == 1 {
            if directory {
                object.dir_type = DirType::GamePlatform;
            }
            return object;
        }
        if parts.len() == 2 && !directory {
            // A loose file directly under the platform folder is ignored: games live in a folder.
            return object;
        }
        object.game_name = Some(strip_year(parts[1]).to_owned());
        object.path_year = parse_year(parts[1]);
        object.game_root_path = Some(format!("{root}{}/{}", parts[0], parts[1]));
        if parts.len() == 2 {
            object.dir_type = DirType::Game;
            return object;
        }
        let relative_in_game = parts[2..].join("/");
        if directory {
            object.relative_in_game = Some(relative_in_game);
            object.dir_type = DirType::GameTree;
            return object;
        }
        let directly_in_game_folder = parts.len() == 3;
        object.dir_type = if directly_in_game_folder { DirType::Game } else { DirType::GameTree };
        object.classify_file(platform, &relative_in_game, parts[parts.len() - 1], directly_in_game_folder);
        object.relative_in_game = Some(relative_in_game);
        object
    }

    fn classify_file(&mut self, platform: GamePlatform, relative_in_game: &str, file_name: &str, directly_in_game_folder: bool) {
        match platform {
            GamePlatform::Ps3 => {
                if relative_in_game.ends_with(PS3_MARKER) && is_ps3_marker_placement(relative_in_game) {
                    self.file_type = FileType::GameMarker;
                    self.form = Some(GameForm::Ps3Folder);
                } else {
                    self.classify_tree_file(file_name, directly_in_game_folder);
                }
            }
            GamePlatform::Steam => {
                let manifest = if directly_in_game_folder { STEAM_MANIFEST.captures(file_name) } else { None };
                // An app id that does not fit is no app id; the manifest's own "appid" decides then.
                match manifest {
                    Some(captures) => {
                        self.file_type = FileType::GameMarker;
                        self.form = Some(GameForm::Steam);
                        self.steam_app_id = captures[1].parse().ok();
                    }
                    None => self.classify_tree_file(file_name, directly_in_game_folder),
                }
            }
            // nothing below the game folder is part of the grammar
            _ if directly_in_game_folder => self.classify_single_file(platform, file_name),
            _ => {}
        }
    }

    /// Folder forms: an image next to the marker is a cover, everything else belongs to the tree.
    fn classify_tree_file(&mut self, file_name: &str, directly_in_game_folder: bool) {
        self.file_type = if directly_in_game_folder && is_game_image(&file_name.to_lowercase()) {
            FileType::Image
        } else {
            FileType::GameTreeFile
        };
    }

    fn classify_single_file(&mut self, platform: GamePlatform, file_name: &str) {
        let lower = file_name.to_lowercase();
        if platform.is_entry_file(file_name) {
            self.file_type = FileType::Game;
            self.entry_file = true;
            self.form = Some(form_of(platform, &lower));
        } else if platform.is_companion_file(file_name) {
            self.file_type = FileType::Game;
            self.entry_file = false;
            self.form = Some(GameForm::Rom);
        } else if is_game_image(&lower) {
            self.file_type = FileType::Image;
        }
    }

    /// Whether the walk should enter sub-folders of a game of this platform.
    pub fn descend_into_tree(&self) -> bool {
        matches!(self.platform, Some(GamePlatform::Ps3 | GamePlatform::Steam))
    }

    /// For a PS3 marker: the launch file relative to the game folder (keeps a wrapper folder).
    pub fn ps3_entry_path(&self) -> Option<String> {
        if self.form != Some(GameForm::Ps3Folder) {
            return None;
        }
        let prefix = self.relative_in_game.as_deref()?.strip_suffix(PS3_MARKER)?;
        Some(format!("{prefix}PS3_GAME/USRDIR/EBOOT.BIN"))
    }

    /// The game folder's own name (last path segment), for display and the upload preview.
    pub fn game_folder_name(&self) -> Option<&str> {
        self.game_root_path.as_deref().map(path_strings::file_name)
    }
}

/// PARAM.SFO directly in the game folder's PS3_GAME, or one wrapper folder deeper (BLUS12345/PS3_GAME).
fn is_ps3_marker_placement(relative_in_game: &str) -> bool {
    let depth = relative_in_game.split('/').count();
    depth == 2 || depth == 3
}

fn form_of(platform: GamePlatform, lower_file_name: &str) -> GameForm {
    match platform {
        GamePlatform::Pc => GameForm::PcPortableZip,
        GamePlatform::Linux if lower_file_name.ends_with(".sh") => GameForm::PcLinuxInstaller,
        GamePlatform::Linux => GameForm::PcLinuxPortable,
        _ => GameForm::Rom,
    }
}

fn is_game_image(lower_file_name: &str) -> bool {
    let Some(dot) = lower_file_name.rfind('.') else {
        return false;
    };
    let (base, ext) = (&lower_file_name[..dot], &lower_file_name[dot + 1..]);
    IMAGE_EXTENSIONS.contains(&ext) && GAME_IMAGE_NAMES.iter().any(|n| base.contains(n))
}

fn strip_year(name: &str) -> &str {
    text::strip(YEAR_SUFFIX.find(name).map_or(name, |year| &name[..year.start()]))
}

fn parse_year(name: &str) -> i32 {
    YEAR_SUFFIX.captures(name).and_then(|c| c[1].parse().ok()).unwrap_or(0)
}
