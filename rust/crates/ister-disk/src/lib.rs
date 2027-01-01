//! The library directories of a node: what a path or a file in one is, the scan that turns a
//! directory into rows, the handlers that read each kind of file, and the upkeep of the cache.
//!
//! The grammar ([`scanner`], the parsers) answers from the path string, the file's bytes or the
//! filesystem alone. [`scan`] and the handlers write the rows and send the events, with
//! [`DiskDeps`] in hand; [`listeners`] and [`schedule`] are all the server binary calls.

pub mod activity;
mod archive;
pub mod blurhash;
pub mod comic;
pub mod deps;
pub mod epub;
pub mod events;
pub mod ffprobe;
pub mod games;
pub mod library_path;
pub mod nfo;
pub mod path_strings;
pub mod photos;
pub mod scan;
pub mod scanner;
pub mod store;
pub mod subtitle_path;
mod text;
pub mod types;
pub mod upload;
mod wiring;

pub mod audio;
pub mod found;
pub mod media;
pub mod photo_library;
pub mod segments;
pub mod subtitle_extract;
pub mod upkeep;

pub use types::{
    DirType, FileType, GameForm, GamePlatform, ImageType, LibraryType, PathFileType, PhotoKind, ScanDirectory,
};
pub use deps::DiskDeps;
pub use events::{Events, Publisher, Sent};
pub use wiring::{listeners, schedule};
