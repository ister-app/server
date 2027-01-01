//! The bodies of the upload endpoints that are not part of the preview.

use ister_disk::upload::PreviewEntry;
use serde::Serialize;
use uuid::Uuid;

/// A directory an upload can go to, with what the admin needs to choose between them.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryOption {
    pub id: Uuid,
    pub name: String,
    pub library_id: Uuid,
    pub library_name: String,
    pub library_type: String,
    pub storage_kind: String,
    pub path: String,
    /// The node every call but the first two must go to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<i64>,
    pub writable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileState {
    pub file_id: Uuid,
    pub relative_path: String,
    pub target_path: String,
    pub size: i64,
    pub chunk_size: i64,
    pub received_bytes: i64,
    pub status: String,
    /// The parts a bucket has of the file; left out for a local directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_parts: Option<Vec<i32>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionResponse {
    pub session_id: Uuid,
    pub status: String,
    pub directory_id: Uuid,
    pub overwrite: bool,
    pub files: Vec<FileState>,
    /// The entries of the plan that are not uploaded; only the answer to the creation has them.
    pub skipped: Vec<PreviewEntry>,
}

/// Answer to a chunk: where the file continues. Also the body of a 409 on an offset mismatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkResponse {
    pub file_id: Uuid,
    pub received_bytes: i64,
    pub status: String,
}
