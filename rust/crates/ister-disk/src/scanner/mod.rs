//! The path grammar of every library type, and the scanners built on it.

pub mod artist_tag;
mod book_path;
pub mod comic_file_name;
mod comic_path;
mod game_path;
mod music_path;
mod path_object;
pub mod pruner;
pub mod scanners;
pub mod vdf;
mod walk;

pub use book_path::BookPathObject;
pub use comic_path::ComicPathObject;
pub use game_path::GamePathObject;
pub use music_path::MusicPathObject;
pub use path_object::PathObject;
pub use pruner::should_descend;
pub use scanners::{Found, ScannerKind};
pub use walk::{ScanEntry, walk_local};
