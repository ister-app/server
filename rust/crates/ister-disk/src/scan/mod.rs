//! The scan: from a directory to the rows of what is in it, and the events that have each file read.

pub mod album_folder_names;
pub mod cache;
pub mod handlers;
pub mod library;
pub mod persist;
pub mod unfinished;

pub use cache::ScannedCache;
pub use handlers::{FileScanRequestedHandler, NewDirectoriesScanRequestedHandler};
pub use persist::{SEGMENT_DETECTOR_VERSION, register_photo};
