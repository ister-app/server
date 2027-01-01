//! The preview of an upload against this server: the plan the path grammar makes, completed
//! with what the database and the storage know is already there or on its way.
//!
//! Any node can answer it from the rows; the node that can also see the storage adds a look at
//! the storage itself.

use std::collections::HashSet;
use std::path::Path;

use ister_disk::store::DirectoryContext;
use ister_disk::upload::{self, IN_CLAUSE_BATCH, PlanRequest, PreviewResponse, UploadDirectory};
use ister_storage::directories::TYPE_LIBRARY;
use sqlx::PgPool;
use uuid::Uuid;

use super::error::{UploadError, UploadResult};
use crate::{FilesDeps, FilesError};

/// The states in which an upload file claims its target path.
pub const FILE_ACTIVE: [&str; 2] = ["PENDING", "UPLOADING"];

/// Where each file of the request would land in the directory and what a scan would make of it
/// there. A directory that takes no uploads, or a `targetParent`/`rootName` that cannot be
/// stored, is a bad request.
pub async fn preview(
    deps: &FilesDeps,
    ctx: &DirectoryContext,
    request: &PlanRequest,
) -> UploadResult<PreviewResponse> {
    let directory = UploadDirectory {
        id: ctx.directory.id,
        name: ctx.directory.name.clone(),
        library_directory: ctx.directory.directory_type == TYPE_LIBRARY,
        scan: ctx.scan.clone(),
    };
    // A game is up to 100k paths through the parsers: not on a thread that serves requests.
    let planned = {
        let request = request.clone();
        tokio::task::spawn_blocking(move || upload::plan(&directory, &request)).await.map_err(FilesError::internal)?
    };
    let plan = planned.map_err(|error| UploadError::bad_request(error.to_string()))?;

    let pool = deps.pool();
    let mut existing: HashSet<String> = HashSet::new();
    let mut busy: HashSet<String> = HashSet::new();
    for batch in plan.wanted().chunks(IN_CLAUSE_BATCH) {
        existing.extend(existing_rows(pool, ctx.directory.id, batch).await?);
        busy.extend(active_targets(pool, batch).await?);
    }
    // The rows only know what was scanned. The node that holds the storage can see the rest.
    let here = deps.disk.write_stores.can_write(&ctx.directory).await.map_err(FilesError::internal)?;
    let mut existing_folders = HashSet::new();
    if here {
        let store = deps.disk.write_stores.store_for(&ctx.directory).await.map_err(FilesError::internal)?;
        for target in plan.wanted() {
            if existing.contains(target) {
                continue;
            }
            match store.exists(target).await {
                Ok(true) => {
                    existing.insert(target.clone());
                }
                Ok(false) => {}
                Err(error) => tracing::warn!("Could not look for {target} on the storage: {error}"),
            }
        }
        if !ctx.is_s3() {
            for folder in plan.root_folders() {
                if tokio::fs::metadata(Path::new(folder)).await.is_ok_and(|metadata| metadata.is_dir()) {
                    existing_folders.insert(folder.to_string());
                }
            }
        }
    }
    Ok(plan.finish(&existing, &busy, &existing_folders))
}

/// The paths that have a media file, image, NFO or subtitle row in the directory.
async fn existing_rows(pool: &PgPool, directory_id: Uuid, paths: &[String]) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "select path from media_file_entity where directory_entity_id = $1 and path = any($2)
         union select path from image_entity where directory_entity_id = $1 and path = any($2)
         union select path from other_path_file_entity where directory_entity_id = $1 and path = any($2)",
    )
    .bind(directory_id)
    .bind(paths)
    .fetch_all(pool)
    .await
}

/// The targets another active upload is already assembling.
async fn active_targets(pool: &PgPool, paths: &[String]) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("select target_path from upload_file where target_path = any($1) and status = any($2)")
        .bind(paths)
        .bind(&FILE_ACTIVE[..])
        .fetch_all(pool)
        .await
}
