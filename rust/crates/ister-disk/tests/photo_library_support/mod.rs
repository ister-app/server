//! Rows and scripted tools for the tests of the photo handlers.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use async_trait::async_trait;
use chrono::NaiveDate;
use ister_db::rows::{Directory, PhotoAsset};
use ister_disk::photo_library::process::ProcessError;
use ister_disk::photo_library::{PhotoTools, ToolError};
use ister_disk::photos::exif::PhotoMetadata;
use ister_disk::store::{self, DirectoryContext};
use uuid::Uuid;

use crate::common::world::World;

pub const CONTENT: &[u8] = b"abc";
pub const SHA_OF_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
pub const BLUR_HASH: &str = "LEHV6nWB2yk8";

/// What the scripted preview step does.
#[derive(Debug, Clone, PartialEq)]
pub enum Preview {
    /// The tool ran and could not decode the file.
    Undecodable,
    /// The tool is not installed.
    Missing,
    /// A temp file with some bytes, in this folder.
    Made(PathBuf),
}

/// Stands in for exiftool and vipsthumbnail: answers what the test told it to and remembers
/// what it was asked.
pub struct ScriptedTools {
    pub metadata: Mutex<PhotoMetadata>,
    pub preview: Mutex<Preview>,
    /// Every call, as `metadata <file>`, `image <file>`, `video <input> <millis>`, `blur <file>`.
    pub calls: Mutex<Vec<String>>,
    /// The temp files the preview step handed out.
    pub made: Mutex<Vec<PathBuf>>,
}

impl ScriptedTools {
    pub fn new() -> Self {
        Self {
            metadata: Mutex::new(PhotoMetadata::default()),
            preview: Mutex::new(Preview::Undecodable),
            calls: Mutex::default(),
            made: Mutex::default(),
        }
    }

    pub fn answer(&self, metadata: PhotoMetadata) {
        *self.metadata.lock().unwrap() = metadata;
    }

    pub fn preview(&self, preview: Preview) {
        *self.preview.lock().unwrap() = preview;
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn make(&self) -> Result<PathBuf, ToolError> {
        match self.preview.lock().unwrap().clone() {
            Preview::Undecodable => Err(ToolError::Failed("vipsthumbnail exited with 1".to_string())),
            Preview::Missing => Err(ToolError::Process(ProcessError::NotStarted {
                program: "vipsthumbnail".to_string(),
                source: std::io::Error::from(std::io::ErrorKind::NotFound),
            })),
            Preview::Made(folder) => {
                let file = folder.join(format!("preview-{}.jpg", Uuid::new_v4()));
                std::fs::write(&file, b"jpeg").unwrap();
                self.made.lock().unwrap().push(file.clone());
                Ok(file)
            }
        }
    }
}

#[async_trait]
impl PhotoTools for ScriptedTools {
    async fn read_metadata(&self, file: &Path) -> Result<PhotoMetadata, ToolError> {
        self.calls.lock().unwrap().push(format!("metadata {}", file.display()));
        Ok(self.metadata.lock().unwrap().clone())
    }

    async fn preview_of_image(&self, file: &Path) -> Result<PathBuf, ToolError> {
        self.calls.lock().unwrap().push(format!("image {}", file.display()));
        self.make()
    }

    async fn preview_of_video(&self, ffmpeg_input: &str, at_millis: i64) -> Result<PathBuf, ToolError> {
        self.calls.lock().unwrap().push(format!("video {ffmpeg_input} {at_millis}"));
        self.make()
    }

    async fn blur_hash(&self, preview: &Path) -> Option<String> {
        self.calls.lock().unwrap().push(format!("blur {}", preview.display()));
        Some(BLUR_HASH.to_string())
    }
}

/// The metadata of the Java tests: a phone's photo, with the parts a test is about filled in.
pub fn metadata(
    taken_at: Option<chrono::NaiveDateTime>,
    duration_ms: Option<i64>,
    latitude: Option<f64>,
    motion_length: Option<i64>,
    content_identifier: Option<&str>,
) -> PhotoMetadata {
    PhotoMetadata {
        taken_at,
        offset_minutes: taken_at.map(|_| 120),
        width: Some(4000),
        height: Some(3000),
        duration_ms,
        make: Some("Apple".to_string()),
        model: Some("iPhone 15".to_string()),
        lens: Some("Main camera".to_string()),
        f_number: Some(1.8),
        exposure_time: Some("1/120".to_string()),
        iso: Some(100),
        focal_length: Some(6.9),
        latitude,
        longitude: latitude.map(|_| 5.1),
        altitude: None,
        motion_length,
        content_identifier: content_identifier.map(str::to_string),
    }
}

pub fn provisional_date() -> chrono::NaiveDateTime {
    NaiveDate::from_ymd_opt(2000, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap()
}

pub async fn photo_root(world: &World, directory: &Directory, name: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into photo_root_entity (id, date_created, date_updated, directory_entity_id, name)
         values ($1, now(), now(), $2, $3)",
    )
    .bind(id)
    .bind(directory.id)
    .bind(name)
    .execute(world.pool())
    .await
    .unwrap();
    id
}

/// A registered, not yet read row for `path`; nothing is written to disk.
pub async fn asset_row(world: &World, directory: &Directory, root: Uuid, path: &str, kind: &str) -> PhotoAsset {
    let id = Uuid::new_v4();
    let file_name = path.rsplit('/').next().unwrap();
    sqlx::query(
        "insert into photo_asset_entity
           (id, date_created, date_updated, directory_entity_id, path, photo_root_entity_id, folder, file_name,
            kind, size, taken_at)
         values ($1, now(), now(), $2, $3, $4, 'anna', $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(directory.id)
    .bind(path)
    .bind(root)
    .bind(file_name)
    .bind(kind)
    .bind(CONTENT.len() as i64)
    .bind(provisional_date())
    .execute(world.pool())
    .await
    .unwrap();
    asset(world, id).await.unwrap()
}

/// A file `anna/<file_name>` on disk with its registered, not yet read row.
pub async fn asset_on_disk(world: &World, ctx: &DirectoryContext, root: Uuid, file_name: &str, kind: &str) -> PhotoAsset {
    let path = world.write(ctx, &format!("anna/{file_name}"), CONTENT);
    asset_row(world, &ctx.directory, root, &path, kind).await
}

pub async fn asset(world: &World, id: Uuid) -> Option<PhotoAsset> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select {} from photo_asset_entity where id = $1",
        PhotoAsset::COLUMNS
    )))
    .bind(id)
    .fetch_optional(world.pool())
    .await
    .unwrap()
}

/// Runs `update photo_asset_entity set <assignments> where id = <id>`.
pub async fn set(world: &World, id: Uuid, assignments: &str) {
    sqlx::query(sqlx::AssertSqlSafe(format!("update photo_asset_entity set {assignments} where id = $1")))
        .bind(id)
        .execute(world.pool())
        .await
        .unwrap();
}

/// A library directory of the same library that another node owns.
pub async fn directory_of_another_node(world: &World, ctx: &DirectoryContext, name: &str) -> Directory {
    let node = Uuid::new_v4();
    sqlx::query("insert into node_entity (id, date_created, date_updated, name, url) values ($1, now(), now(), $2, $3)")
        .bind(node)
        .bind(format!("node-of-{name}"))
        .bind("http://other-node")
        .execute(world.pool())
        .await
        .unwrap();
    let id = Uuid::new_v4();
    let path = world.tmp.path().join(name);
    std::fs::create_dir_all(&path).unwrap();
    sqlx::query(
        "insert into directory_entity
           (id, date_created, date_updated, node_entity_id, library_entity_id, name, path, directory_type, storage_kind)
         values ($1, now(), now(), $2, $3, $4, $5, 'LIBRARY', 'LOCAL')",
    )
    .bind(id)
    .bind(node)
    .bind(ctx.directory.library_entity_id)
    .bind(name)
    .bind(path.to_str().unwrap())
    .execute(world.pool())
    .await
    .unwrap();
    store::find_directory(world.pool(), id).await.unwrap().unwrap()
}

pub async fn user(world: &World, name: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into user_entity (id, date_created, date_updated, external_id, name, admin)
         values ($1, now(), now(), $2, $2, false)",
    )
    .bind(id)
    .bind(name)
    .execute(world.pool())
    .await
    .unwrap();
    id
}
