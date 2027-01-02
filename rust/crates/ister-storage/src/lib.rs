//! Directories on disk and in S3.
//!
//! A directory row is either `LOCAL` (an absolute path on exactly one node) or `S3`
//! (`s3://bucket/prefix`, any number of attached nodes). The rows of both kinds keep their
//! address in the same `path` column, so everything here works on path strings and decides by
//! the `s3://` scheme which storage a path belongs to:
//!
//! - [`ObjectStore`] / [`ObjectStoreRegistry`]: the bytes behind an S3 directory, one store per
//!   configured connection.
//! - [`FileAccess`] and [`LocalCopy`]: reading a directory's file by its stored path, as a
//!   stream or as a real file.
//! - [`CacheStore`] / [`CacheDirectoryResolver`]: where derived files are written.
//! - [`LibraryWriteStore`] / [`LibraryWriteStoreResolver`]: writing into a library directory.
//! - [`TmpStore`] / [`TmpStoreProvider`]: the cluster-shared copy of the HLS working directories.

pub mod cache;
pub mod config;
pub mod directories;
mod error;
#[cfg(any(test, feature = "test-util"))]
pub mod fake;
pub mod file_access;
mod fs_util;
pub mod library_path;
pub mod library_write;
pub mod local_copy;
pub mod local_disk;
pub mod node;
pub mod object_store;
pub mod path_strings;
pub mod photo_upload_target;
pub mod registry;
pub mod s3;
pub mod safe_filename;
pub mod source_uris;
#[cfg(test)]
mod testing;
pub mod tmp;

pub use cache::{CacheDirectoryResolver, CacheStore, LocalCacheStore, S3CacheStore};
pub use config::{DirectoryEntry, OwnDirectoriesProperties, S3Connection, S3Properties, SharedStorageProperties};
pub use error::{Result, StorageError};
pub use file_access::FileAccess;
pub use library_write::{
    LibraryWriteStore, LibraryWriteStoreResolver, LocalLibraryWriteStore, S3LibraryWriteStore, STAGING_DIR, Staged,
};
pub use local_copy::LocalCopy;
pub use node::ThisNode;
pub use object_store::{
    Body, Listing, ObjectRef, ObjectStat, ObjectStore, RangedObject, UploadedPart, body_from_bytes, empty_body,
};
pub use photo_upload_target::PhotoUploadTarget;
pub use registry::ObjectStoreRegistry;
pub use s3::S3ObjectStore;
pub use tmp::{S3TmpStore, TmpStore, TmpStoreProvider};
