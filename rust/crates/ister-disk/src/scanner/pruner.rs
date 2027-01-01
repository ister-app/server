//! Decides whether a scan descends into a directory: the library root always, dot-directories
//! never, and otherwise only the levels the library type's path layout knows about (show/season,
//! artist/album, author/book, series). Shared by the filesystem walk and the S3 listing so both
//! prune identically.

use super::{BookPathObject, ComicPathObject, GamePathObject, MusicPathObject, PathObject};
use crate::path_strings;
use crate::types::{DirType, LibraryType, ScanDirectory};

pub fn should_descend(directory: &ScanDirectory, dir_path: &str) -> bool {
    let root = directory.path.as_str();
    if dir_path == root || root.strip_suffix('/') == Some(dir_path) {
        return true;
    }
    if path_strings::file_name(dir_path).starts_with('.') {
        return false;
    }
    match directory.library_type {
        Some(LibraryType::Music) => {
            matches!(MusicPathObject::parse(root, dir_path, true).dir_type, DirType::Artist | DirType::Album)
        }
        Some(LibraryType::Book) => {
            matches!(BookPathObject::parse(root, dir_path, true).dir_type, DirType::Artist | DirType::Album)
        }
        Some(LibraryType::Comic) => ComicPathObject::parse(root, dir_path, true).dir_type == DirType::Series,
        // No layout to speak of: every folder may hold photos.
        Some(LibraryType::Photo) => true,
        Some(LibraryType::Game) => {
            let game_path = GamePathObject::parse(root, dir_path, true);
            // Platform and game folders always; a game's own sub-folders only for the folder-form
            // platforms (PS3, Steam) whose marker and files live below the game folder.
            match game_path.dir_type {
                DirType::GamePlatform | DirType::Game => true,
                DirType::GameTree => game_path.descend_into_tree(),
                _ => false,
            }
        }
        _ => matches!(PathObject::parse(dir_path).dir_type, DirType::Show | DirType::Season),
    }
}
