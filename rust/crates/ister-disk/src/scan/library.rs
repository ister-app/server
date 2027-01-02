//! The scan of one directory: walk it, ask for every file the database does not know yet, then
//! drop the rows of files that are gone.

use ister_core::HandlerError;
use ister_domain::orphans;
use ister_storage::{ObjectRef, ObjectStore};
use ister_wire::EventType;
use ister_wire::messages::FileScanRequestedData;
use sqlx::PgConnection;

use super::cache::ScannedCache;
use super::{album_folder_names, unfinished};
use crate::deps::DiskDeps;
use crate::events::Events;
use crate::scanner::scanners::{self, ScannerKind};
use crate::scanner::{ScanEntry, should_descend, walk_local};
use crate::store::DirectoryContext;

/// Scans the directory on `conn`, the transaction of the scan. What the end of the scan has to
/// say (deleted tracks, files whose analysis is asked for again) is returned and goes out after
/// the commit; the files the walk finds are asked for while it walks.
pub async fn scan_directory(
    deps: &DiskDeps,
    conn: &mut PgConnection,
    ctx: &DirectoryContext,
) -> Result<Events, HandlerError> {
    album_folder_names::correct(deps, ctx).await?;
    let mut cache = ScannedCache::load(&mut *conn, ctx.directory.id).await?;
    if ctx.is_s3() {
        tracing::debug!("Scanning S3 directory {} ({})", ctx.directory.name, ctx.directory.path);
        scan_s3(deps, ctx, &mut cache).await?;
    } else {
        scan_local(deps, ctx, &mut cache).await?;
    }
    let mut events = Events::new();
    cache.remove_not_scanned(&mut *conn).await?;
    orphans::clean_up(&mut *conn, events.domain(), ctx.library.as_ref()).await?;
    unfinished::request_again(deps, conn, ctx, &mut events).await?;
    Ok(events)
}

async fn scan_local(deps: &DiskDeps, ctx: &DirectoryContext, cache: &mut ScannedCache) -> Result<(), HandlerError> {
    // The walk blocks on the filesystem; its entries come over to be dispatched as they are found.
    let (sender, mut receiver) = tokio::sync::mpsc::channel::<ScanEntry>(1024);
    let directory = ctx.scan.clone();
    let walk = tokio::task::spawn_blocking(move || {
        walk_local(&directory, |entry| {
            // The receiver only goes away when the scan failed; the walk then runs out unheard.
            let _ = sender.blocking_send(entry);
        })
    });
    while let Some(entry) = receiver.recv().await {
        dispatch(deps, ctx, cache, &entry).await?;
    }
    walk.await.map_err(|error| anyhow::anyhow!("the walk of {} stopped: {error}", ctx.directory.path))?.map_err(
        |error| HandlerError::Other(anyhow::Error::new(error).context(format!("Failed to scan directory: {}", ctx.directory.path))),
    )
}

/// One level at a time: one request per "folder", the shape of a filesystem walk, so that the
/// pruning skips whole subtrees without listing them.
async fn scan_s3(deps: &DiskDeps, ctx: &DirectoryContext, cache: &mut ScannedCache) -> Result<(), HandlerError> {
    let store = deps.registry.for_directory(&ctx.directory).map_err(anyhow::Error::new)?;
    let root = ObjectRef::parse(&ctx.directory.path).map_err(anyhow::Error::new)?;
    if root.bucket != store.bucket() {
        return Err(HandlerError::permanent(format!(
            "Directory {} is on bucket {} but connection {} serves {}",
            ctx.directory.name,
            root.bucket,
            ctx.directory.s3_connection.as_deref().unwrap_or(""),
            store.bucket()
        )));
    }
    let mut prefixes = vec![if root.key.is_empty() { String::new() } else { format!("{}/", root.key) }];
    while let Some(prefix) = prefixes.pop() {
        let listing = store.list_shallow(&prefix).await.map_err(anyhow::Error::new)?;
        for object in &listing.objects {
            let entry = ScanEntry {
                path: store.uri(&object.key),
                regular_file: true,
                size: i64::try_from(object.size).unwrap_or(i64::MAX),
                last_modified: object.last_modified,
            };
            dispatch(deps, ctx, cache, &entry).await?;
        }
        // Reversed, so that the stack hands them out in the order they were listed.
        for child in listing.child_prefixes.iter().rev() {
            let child_uri = store.uri(child);
            if should_descend(&ctx.scan, &child_uri) {
                prefixes.push(format!("{child}/"));
            } else {
                tracing::trace!("Skipping {child_uri}");
            }
        }
    }
    Ok(())
}

/// Asks each scanner of the library type whether it wants the file, skips what the cache
/// already knows, and asks for a scan of the rest on the directory's queue.
async fn dispatch(
    deps: &DiskDeps,
    ctx: &DirectoryContext,
    cache: &mut ScannedCache,
    entry: &ScanEntry,
) -> Result<(), HandlerError> {
    let directory_scoped = scanners::directory_scoped(ctx.library_type());
    for scanner in scanners::analyzable_by(&ctx.scan, &entry.path, entry.regular_file, entry.size) {
        let already_scanned = match scanner {
            ScannerKind::Audio if directory_scoped => cache.found_music_audio_path(&entry.path),
            ScannerKind::MediaFile => cache.found_media_file_path(&entry.path),
            ScannerKind::Photo => cache.found_photo_path(&entry.path),
            _ => cache.found_path(&entry.path),
        };
        if already_scanned {
            continue;
        }
        tracing::debug!("Found file: {}, for scanner: {scanner:?}", entry.path);
        let data = FileScanRequestedData {
            event_type: Some(EventType::FileScanRequested),
            path: Some(entry.path.clone()),
            regular_file: Some(entry.regular_file),
            size: entry.size,
            last_modified: entry.last_modified,
            directory_entity_uuid: Some(ctx.directory.id),
            ..Default::default()
        };
        deps.publisher.send_scoped(EventType::FileScanRequested, &ctx.directory.name, &data).await?;
    }
    Ok(())
}

/// What sits directly in one folder of a library directory, on local disk or S3 alike: on S3
/// only objects, on local disk folders too (not regular files). Empty when the folder is not
/// there or cannot be listed.
pub async fn list_shallow(deps: &DiskDeps, ctx: &DirectoryContext, folder_path: &str) -> Vec<ScanEntry> {
    if ctx.is_s3() {
        let listed = async {
            let store = deps.registry.for_directory(&ctx.directory)?;
            let listing = store.list_shallow(&format!("{}/", ObjectRef::parse(folder_path)?.key)).await?;
            Ok::<_, ister_storage::StorageError>(entries_of(store.as_ref(), &listing.objects))
        };
        return listed.await.unwrap_or_else(|error| {
            tracing::warn!("Could not list prefix {folder_path}: {error}");
            Vec::new()
        });
    }
    let mut entries = Vec::new();
    let Ok(mut files) = tokio::fs::read_dir(folder_path).await else {
        return entries;
    };
    while let Ok(Some(file)) = files.next_entry().await {
        let path = file.path();
        match (path.to_str(), tokio::fs::metadata(&path).await) {
            (Some(path), Ok(metadata)) => entries.push(ScanEntry {
                path: ister_storage::path_strings::portable(path).into_owned(),
                regular_file: metadata.is_file(),
                size: i64::try_from(metadata.len()).unwrap_or(i64::MAX),
                last_modified: metadata.modified().ok().map(Into::into),
            }),
            _ => tracing::warn!("Could not read {}", path.display()),
        }
    }
    entries
}

fn entries_of(store: &dyn ObjectStore, objects: &[ister_storage::ObjectStat]) -> Vec<ScanEntry> {
    objects
        .iter()
        .map(|object| ScanEntry {
            path: store.uri(&object.key),
            regular_file: true,
            size: i64::try_from(object.size).unwrap_or(i64::MAX),
            last_modified: object.last_modified,
        })
        .collect()
}
