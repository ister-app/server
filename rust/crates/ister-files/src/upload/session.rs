//! The life of an upload: plan it, take its chunks, put each finished file in place and hand it
//! to the scanner, and clean up when it is cancelled.
//!
//! Transactions are short. The bytes of a chunk stream in for as long as the client's uplink
//! takes, and nothing may hold a database transaction open across that: every step is "read
//! what we know", then the work on the storage, then "write what changed".

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use chrono::Utc;
use ister_db::rows::{Directory, UploadFile, UploadSession};
use ister_disk::Events;
use ister_disk::store::DirectoryContext;
use ister_disk::upload::{PlanRequest, PreviewEntry, PreviewResponse, will_upload};
use ister_storage::directories::{self, is_s3};
use ister_storage::{Body, LibraryWriteStore, Staged, StorageError, UploadedPart};
use sqlx::PgPool;
use tokio::io::AsyncReadExt;
use tokio::sync::{OwnedMutexGuard, Semaphore};
use uuid::Uuid;

use super::dto::{ChunkResponse, FileState, SessionResponse};
use super::error::{UploadError, UploadResult};
use super::preview::{self, FILE_ACTIVE};
use super::properties::UploadProperties;
use super::publisher::{self, Replaced};
use crate::{FilesDeps, FilesError};

pub const SESSION_ACTIVE: &str = "ACTIVE";
pub const SESSION_COMPLETED: &str = "COMPLETED";
pub const SESSION_ABORTED: &str = "ABORTED";
pub const FILE_PENDING: &str = "PENDING";
pub const FILE_UPLOADING: &str = "UPLOADING";
pub const FILE_COMPLETED: &str = "COMPLETED";
pub const FILE_SKIPPED: &str = "SKIPPED";
pub const FILE_FAILED: &str = "FAILED";

/// How many upload files go into one insert.
const INSERT_BATCH: usize = 5_000;

fn is_active(file_status: &str) -> bool {
    FILE_ACTIVE.contains(&file_status)
}

type Store = Box<dyn LibraryWriteStore>;

/// What a chunk needs to know about its file.
struct ChunkContext {
    store: Store,
    staged: Staged,
    s3: bool,
    size: i64,
    chunk_size: i64,
    received_bytes: i64,
}

pub struct UploadSessions {
    deps: Arc<FilesDeps>,
    properties: UploadProperties,
    chunk_slots: Arc<Semaphore>,
    /// One writer per file: a local part file is appended to, two appenders would interleave.
    file_locks: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
}

impl UploadSessions {
    pub fn new(deps: Arc<FilesDeps>, properties: UploadProperties) -> Self {
        let chunk_slots = Arc::new(Semaphore::new(properties.max_concurrent_chunks.max(1)));
        Self { deps, properties, chunk_slots, file_locks: Mutex::default() }
    }

    pub fn deps(&self) -> &Arc<FilesDeps> {
        &self.deps
    }

    fn pool(&self) -> &PgPool {
        self.deps.pool()
    }

    // ---- planning ---------------------------------------------------------------------------

    pub async fn preview(&self, request: &PlanRequest) -> UploadResult<PreviewResponse> {
        self.require_enabled()?;
        let ctx = self.directory(request.directory_id).await?;
        preview::preview(&self.deps, &ctx, request).await
    }

    /// Turns a plan into a session. The preview is run again here: what the client saw is a
    /// courtesy, what gets written is decided by the server, at the moment it commits to it.
    pub async fn create(&self, request: &PlanRequest, user_id: Option<Uuid>) -> UploadResult<SessionResponse> {
        self.require_enabled()?;
        let entries = request.entries.as_ref().map_or(0, Vec::len);
        if entries == 0 {
            return Err(UploadError::bad_request("Nothing to upload"));
        }
        let max_files = self.properties.max_files_per_session;
        if entries > max_files {
            return Err(UploadError::bad_request(format!(
                "Too many files in one upload (max {max_files}); split it up"
            )));
        }
        let ctx = self.directory(request.directory_id).await?;
        let directory = &ctx.directory;
        let store = self.store_for(directory).await?;
        if !store.writable().await {
            return Err(UploadError::conflict(format!("Directory {} is mounted read-only", directory.name)));
        }
        let active: i64 = sqlx::query_scalar("select count(*) from upload_session where status = $1")
            .bind(SESSION_ACTIVE)
            .fetch_one(self.pool())
            .await?;
        if active >= self.properties.max_active_sessions {
            return Err(UploadError::too_many("Too many uploads are running; finish or cancel one first"));
        }
        let preview = preview::preview(&self.deps, &ctx, request).await?;
        if preview.upload_files == 0 {
            return Err(UploadError::bad_request("Nothing to upload: no file would be picked up by the library"));
        }
        self.require_space(directory, store.as_ref(), preview.upload_bytes).await?;
        let (uploads, skipped): (Vec<PreviewEntry>, Vec<PreviewEntry>) =
            preview.entries.into_iter().partition(|entry| will_upload(entry.status, request.overwrite));
        let targets: Vec<String> = uploads.iter().filter_map(|entry| entry.target_path.clone()).collect();
        store.require_writable(&targets).await.map_err(|error| match error {
            StorageError::AccessDenied { path, .. } => UploadError::not_writable(&path),
            other => UploadError::unavailable("Cannot check the target folders", &other),
        })?;

        let session_id = Uuid::new_v4();
        let files: Vec<FileState> = uploads
            .into_iter()
            .map(|entry| FileState {
                file_id: Uuid::new_v4(),
                relative_path: entry.relative_path.unwrap_or_default(),
                target_path: entry.target_path.unwrap_or_default(),
                size: entry.size,
                chunk_size: self.properties.chunk_size_for(entry.size),
                received_bytes: 0,
                status: FILE_PENDING.to_string(),
                completed_parts: None,
            })
            .collect();
        match self.insert_session(session_id, directory.id, user_id, request, &files).await {
            Ok(()) => {}
            // Lost the race for a target path against a session that was created meanwhile.
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(UploadError::conflict("Another upload just claimed one of these files; preview again"));
            }
            Err(error) => return Err(error.into()),
        }
        tracing::info!(
            "Upload session {session_id} by {}: {} files ({} bytes) into {}",
            user_id.map_or_else(|| "?".to_string(), |id| id.to_string()),
            files.len(),
            preview.upload_bytes,
            directory.name
        );
        Ok(SessionResponse {
            session_id,
            status: SESSION_ACTIVE.to_string(),
            directory_id: directory.id,
            overwrite: request.overwrite,
            files,
            skipped,
        })
    }

    async fn insert_session(
        &self,
        session_id: Uuid,
        directory_id: Uuid,
        user_id: Option<Uuid>,
        request: &PlanRequest,
        files: &[FileState],
    ) -> sqlx::Result<()> {
        let now = Utc::now();
        let target_parent = request.target_parent.as_deref().map(str::trim).unwrap_or_default();
        let root_name = request.root_name.as_deref().map(str::trim).filter(|name| !name.is_empty());
        let mut tx = self.pool().begin().await?;
        sqlx::query(
            "insert into upload_session (id, date_created, date_updated, directory_entity_id, user_entity_id,
                                         target_parent, root_name, overwrite, status, last_activity_at)
             values ($1, $2, $2, $3, $4, $5, $6, $7, $8, $2)",
        )
        .bind(session_id)
        .bind(now)
        .bind(directory_id)
        .bind(user_id)
        .bind(target_parent)
        .bind(root_name)
        .bind(request.overwrite)
        .bind(SESSION_ACTIVE)
        .execute(&mut *tx)
        .await?;
        for batch in files.chunks(INSERT_BATCH) {
            let ids: Vec<Uuid> = batch.iter().map(|file| file.file_id).collect();
            let relative_paths: Vec<&str> = batch.iter().map(|file| file.relative_path.as_str()).collect();
            let target_paths: Vec<&str> = batch.iter().map(|file| file.target_path.as_str()).collect();
            let sizes: Vec<i64> = batch.iter().map(|file| file.size).collect();
            let chunk_sizes: Vec<i64> = batch.iter().map(|file| file.chunk_size).collect();
            sqlx::query(
                "insert into upload_file (id, date_created, date_updated, upload_session_id, relative_path,
                                          target_path, size, chunk_size, received_bytes, status, version)
                 select f.id, $1, $1, $2, f.relative_path, f.target_path, f.size, f.chunk_size, 0, $3, 0
                 from unnest($4::uuid[], $5::text[], $6::text[], $7::bigint[], $8::bigint[])
                      as f(id, relative_path, target_path, size, chunk_size)",
            )
            .bind(now)
            .bind(session_id)
            .bind(FILE_PENDING)
            .bind(&ids)
            .bind(&relative_paths)
            .bind(&target_paths)
            .bind(&sizes)
            .bind(&chunk_sizes)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await
    }

    /// A local directory keeps `min-free-space` free, also counting what the running uploads
    /// into it were promised.
    async fn require_space(
        &self,
        directory: &Directory,
        store: &dyn LibraryWriteStore,
        upload_bytes: i64,
    ) -> UploadResult<()> {
        let Some(usable) = store.usable_space().await else { return Ok(()) };
        let promised: i64 = sqlx::query_scalar(
            "select coalesce(sum(f.size - f.received_bytes), 0)::bigint
             from upload_file f join upload_session s on s.id = f.upload_session_id
             where s.directory_entity_id = $1 and s.status = $2 and f.status = any($3)",
        )
        .bind(directory.id)
        .bind(SESSION_ACTIVE)
        .bind(&FILE_ACTIVE[..])
        .fetch_one(self.pool())
        .await?;
        let usable = i64::try_from(usable).unwrap_or(i64::MAX);
        let available = usable.saturating_sub(promised).saturating_sub(self.properties.min_free_space);
        if upload_bytes > available {
            return Err(UploadError::refused(
                StatusCode::INSUFFICIENT_STORAGE,
                format!(
                    "Not enough space on {}: {upload_bytes} bytes needed, {} available",
                    directory.name,
                    available.max(0)
                ),
            ));
        }
        Ok(())
    }

    // ---- state ------------------------------------------------------------------------------

    /// The state a client resumes from: per file the bytes received, for a bucket the parts stored.
    pub async fn get(&self, session_id: Uuid) -> UploadResult<SessionResponse> {
        let session = self.session(session_id).await?;
        let directory = self.directory_of(&session).await?;
        let store = self.store_for(&directory).await?;
        let files: Vec<UploadFile> = sqlx::query_as(ister_db::sql(format!(
            "select {} from upload_file where upload_session_id = $1 order by target_path",
            UploadFile::COLUMNS
        )))
        .bind(session_id)
        .fetch_all(self.pool())
        .await?;
        let mut parts: HashMap<Uuid, Vec<i32>> = HashMap::new();
        if is_s3(&directory) {
            let rows: Vec<(Uuid, i32)> = sqlx::query_as(
                "select p.upload_file_id, p.part_number from upload_part p
                 join upload_file f on f.id = p.upload_file_id
                 where f.upload_session_id = $1 and f.s3_upload_id is not null
                 order by p.upload_file_id, p.part_number",
            )
            .bind(session_id)
            .fetch_all(self.pool())
            .await?;
            for (file_id, part_number) in rows {
                parts.entry(file_id).or_default().push(part_number);
            }
        }
        let mut states = Vec::with_capacity(files.len());
        for file in files {
            let file = self.reconcile_staged(file, &directory, store.as_ref()).await?;
            states.push(FileState {
                completed_parts: parts.remove(&file.id).filter(|numbers| !numbers.is_empty()),
                file_id: file.id,
                relative_path: file.relative_path,
                target_path: file.target_path,
                size: file.size,
                chunk_size: file.chunk_size,
                received_bytes: file.received_bytes,
                status: file.status,
            });
        }
        Ok(SessionResponse {
            session_id: session.id,
            status: session.status,
            directory_id: directory.id,
            overwrite: session.overwrite,
            files: states,
            skipped: Vec::new(),
        })
    }

    // ---- chunks -----------------------------------------------------------------------------

    /// Takes `length` bytes of `body` that belong at `offset` of the file.
    pub async fn chunk(
        &self,
        session_id: Uuid,
        file_id: Uuid,
        offset: i64,
        length: i64,
        body: Body,
    ) -> UploadResult<ChunkResponse> {
        self.require_enabled()?;
        let Ok(_slot) = self.chunk_slots.clone().try_acquire_owned() else {
            return Err(UploadError::too_many("Too many chunks in flight; retry shortly"));
        };
        // Usually the previous attempt of the same chunk, which the client gave up on and the
        // server is still reading: not a conflict to resolve but a moment to wait out.
        let Some(_writer) = self.try_lock(file_id) else {
            return Err(UploadError::too_many("Another chunk of this file is being written"));
        };
        let context = self.chunk_context(session_id, file_id).await?;
        validate(&context, file_id, offset, length)?;
        if !context.s3 && offset + length <= context.received_bytes {
            // A replay: the response to this chunk got lost, the bytes did not.
            drain(body).await;
            return Ok(ChunkResponse {
                file_id,
                received_bytes: context.received_bytes,
                status: FILE_UPLOADING.to_string(),
            });
        }
        let part_number = i32::try_from(offset / context.chunk_size).unwrap_or(i32::MAX - 1) + 1;
        let etag = context
            .store
            .write_chunk(&context.staged, offset as u64, part_number, body, length as u64)
            .await
            .map_err(|error| UploadError::storage(error, &context.staged.target_path))?;
        self.record_chunk(session_id, file_id, offset, length, part_number, etag).await
    }

    async fn chunk_context(&self, session_id: Uuid, file_id: Uuid) -> UploadResult<ChunkContext> {
        let mut file = self.file(session_id, file_id).await?;
        let session = self.session(session_id).await?;
        if session.status != SESSION_ACTIVE || !is_active(&file.status) {
            return Err(UploadError::conflict(format!(
                "This file no longer takes chunks ({}/{})",
                session.status, file.status
            )));
        }
        let directory = self.directory_of(&session).await?;
        let store = self.store_for(&directory).await?;
        let mut staged = staged_of(&file);
        if file.status == FILE_PENDING {
            staged = store.begin(session_id, file_id, &file.target_path, file.size.max(0) as u64).await.map_err(
                |error| match error {
                    StorageError::AccessDenied { path, .. } => UploadError::not_writable(&path),
                    other => UploadError::unavailable(&format!("Cannot stage {}", file.target_path), &other),
                },
            )?;
            sqlx::query(
                "update upload_file set s3_upload_id = $2, status = $3, date_updated = $4, version = version + 1
                 where id = $1",
            )
            .bind(file_id)
            .bind(&staged.upload_id)
            .bind(FILE_UPLOADING)
            .bind(Utc::now())
            .execute(self.pool())
            .await?;
            file.s3_upload_id = staged.upload_id.clone();
            file.status = FILE_UPLOADING.to_string();
        }
        let file = self.reconcile_staged(file, &directory, store.as_ref()).await?;
        Ok(ChunkContext {
            store,
            staged,
            s3: is_s3(&directory),
            size: file.size,
            chunk_size: file.chunk_size,
            received_bytes: file.received_bytes,
        })
    }

    /// Makes the staged bytes the truth for a local file. Chunks are not synced to disk one by
    /// one, so after a power loss the part file can be shorter than `received_bytes` says; the
    /// row is then lowered to the last whole chunk on disk and the usual 409 sends the client
    /// back there. (The client resumes on the chunk grid, so anything off-grid would 409 for
    /// ever.) Nothing to do for a bucket and for files without bytes yet.
    async fn reconcile_staged(
        &self,
        mut file: UploadFile,
        directory: &Directory,
        store: &dyn LibraryWriteStore,
    ) -> UploadResult<UploadFile> {
        if file.status != FILE_UPLOADING
            || file.s3_upload_id.is_some()
            || is_s3(directory)
            || file.received_bytes == 0
        {
            return Ok(file);
        }
        let mut staged = staged_of(&file);
        staged.upload_id = None;
        let on_disk = store
            .staged_bytes(&staged)
            .await
            .map_err(|error| {
                UploadError::unavailable(&format!("Cannot read staging of {}", file.target_path), &error)
            })?;
        let Some(on_disk) = on_disk.map(|bytes| i64::try_from(bytes).unwrap_or(i64::MAX)) else {
            return Ok(file);
        };
        if on_disk >= file.received_bytes {
            return Ok(file);
        }
        let resume_at = on_disk - on_disk % file.chunk_size.max(1);
        tracing::warn!(
            "Staged bytes of {} are short: {on_disk} on disk, {} recorded; resuming at {resume_at}",
            file.target_path,
            file.received_bytes
        );
        sqlx::query(
            "update upload_file set received_bytes = $2, date_updated = $3, version = version + 1 where id = $1",
        )
        .bind(file.id)
        .bind(resume_at)
        .bind(Utc::now())
        .execute(self.pool())
        .await?;
        file.received_bytes = resume_at;
        Ok(file)
    }

    async fn record_chunk(
        &self,
        session_id: Uuid,
        file_id: Uuid,
        offset: i64,
        length: i64,
        part_number: i32,
        etag: Option<String>,
    ) -> UploadResult<ChunkResponse> {
        let now = Utc::now();
        let mut tx = self.pool().begin().await?;
        let received_bytes: i64 = match etag {
            Some(etag) => {
                // An upsert: a client retrying a part whose answer got lost stores it again.
                sqlx::query(
                    "insert into upload_part (id, date_created, date_updated, upload_file_id, part_number, etag, size)
                     values ($1, $2, $2, $3, $4, $5, $6)
                     on conflict (upload_file_id, part_number) do update set
                         date_updated = excluded.date_updated, etag = excluded.etag, size = excluded.size",
                )
                .bind(Uuid::new_v4())
                .bind(now)
                .bind(file_id)
                .bind(part_number)
                .bind(etag)
                .bind(length)
                .execute(&mut *tx)
                .await?;
                sqlx::query_scalar("select coalesce(sum(size), 0)::bigint from upload_part where upload_file_id = $1")
                    .bind(file_id)
                    .fetch_one(&mut *tx)
                    .await?
            }
            None => offset + length,
        };
        let status: Option<String> = sqlx::query_scalar(
            "update upload_file set received_bytes = $3, date_updated = $4, version = version + 1
             where id = $1 and upload_session_id = $2 returning status",
        )
        .bind(file_id)
        .bind(session_id)
        .bind(received_bytes)
        .bind(now)
        .fetch_optional(&mut *tx)
        .await?;
        let status = status.ok_or(FilesError::NotFound)?;
        sqlx::query("update upload_session set last_activity_at = $2, date_updated = $2 where id = $1")
            .bind(session_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(ChunkResponse { file_id, received_bytes, status })
    }

    // ---- completion -------------------------------------------------------------------------

    /// Puts a file that has all its bytes in place and hands it to the scanner. A file that is
    /// no longer being uploaded answers with its state, so a repeated call is harmless.
    pub async fn complete(&self, session_id: Uuid, file_id: Uuid) -> UploadResult<ChunkResponse> {
        self.require_enabled()?;
        let Some(writer) = self.try_lock(file_id) else {
            return Err(UploadError::too_many("A chunk of this file is still being written"));
        };
        let completed = self.complete_locked(session_id, file_id).await;
        drop(writer);
        self.forget_lock(file_id);
        completed
    }

    async fn complete_locked(&self, session_id: Uuid, file_id: Uuid) -> UploadResult<ChunkResponse> {
        let file = self.file(session_id, file_id).await?;
        let session = self.session(session_id).await?;
        if !is_active(&file.status) {
            return Ok(ChunkResponse { file_id, received_bytes: file.received_bytes, status: file.status });
        }
        if session.status != SESSION_ACTIVE {
            return Err(UploadError::conflict(format!("Session is {}", session.status)));
        }
        let ctx = self.context(self.directory_of(&session).await?).await?;
        let store = self.store_for(&ctx.directory).await?;
        let file = self.reconcile_staged(file, &ctx.directory, store.as_ref()).await?;
        if file.received_bytes != file.size {
            return Err(UploadError::Resync(
                StatusCode::CONFLICT,
                ChunkResponse { file_id, received_bytes: file.received_bytes, status: file.status },
            ));
        }
        let target = file.target_path.as_str();
        let size = file.size.max(0) as u64;
        let mut staged = staged_of(&file);
        if file.status == FILE_PENDING {
            // An empty file: there never was a chunk to begin it with.
            staged = store
                .begin(session_id, file_id, target, size)
                .await
                .map_err(|error| UploadError::storage(error, target))?;
        }
        let parts: Vec<(i32, String)> =
            sqlx::query_as("select part_number, etag from upload_part where upload_file_id = $1 order by part_number")
                .bind(file_id)
                .fetch_all(self.pool())
                .await?;
        let parts: Vec<UploadedPart> =
            parts.into_iter().map(|(part_number, etag)| UploadedPart::new(part_number, etag)).collect();
        // The storage first, with no transaction open. Completing is safe to repeat: a call
        // whose commit below fails is retried by the client and finds the file in place.
        let status = match store.complete(&staged, &parts, size, session.overwrite).await {
            Ok(()) => FILE_COMPLETED,
            Err(StorageError::AlreadyExists(_)) => {
                // Appeared since the preview: either way the library has a file at this path
                // and the next scan knows about it.
                tracing::info!("Upload target {target} exists, skipping");
                store.abort(&staged).await.map_err(|error| UploadError::storage(error, target))?;
                FILE_SKIPPED
            }
            Err(error) => return Err(UploadError::storage(error, target)),
        };

        let now = Utc::now();
        let mut events = Events::new();
        let mut tx = self.pool().begin().await?;
        sqlx::query("update upload_file set status = $2, date_updated = $3, version = version + 1 where id = $1")
            .bind(file_id)
            .bind(status)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        let mut replaced: Option<Replaced> = None;
        if status == FILE_COMPLETED {
            replaced = publisher::published(&mut tx, &ctx, target, file.size, &mut events).await?;
        }
        let open: bool = sqlx::query_scalar(
            "select exists (select 1 from upload_file where upload_session_id = $1 and status = any($2))",
        )
        .bind(session_id)
        .bind(&FILE_ACTIVE[..])
        .fetch_one(&mut *tx)
        .await?;
        if !open {
            self.finish_session(&mut tx, &ctx, session_id, &mut events).await?;
        }
        // Only an active session is completed: one that was cancelled meanwhile stays cancelled.
        sqlx::query(
            "update upload_session
             set status = case when $2 and status = $3 then $4 else status end, last_activity_at = $5, date_updated = $5
             where id = $1",
        )
        .bind(session_id)
        .bind(!open)
        .bind(SESSION_ACTIVE)
        .bind(SESSION_COMPLETED)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        if let Some(replaced) = &replaced {
            publisher::drop_derived_state(&self.deps, replaced).await;
        }
        if !open {
            if let Err(error) = store.abort_session(session_id).await {
                tracing::warn!("Could not remove the staging folder of session {session_id}: {error}");
            }
            tracing::info!("Upload session {session_id} completed");
        }
        if let Err(error) = self.deps.disk.publisher.publish(events).await {
            tracing::error!("Could not publish the events of uploaded file {target}: {error:#}");
        }
        Ok(ChunkResponse { file_id, received_bytes: file.received_bytes, status: status.to_string() })
    }

    /// The events that waited for the whole session.
    async fn finish_session(
        &self,
        conn: &mut sqlx::PgConnection,
        ctx: &DirectoryContext,
        session_id: Uuid,
        events: &mut Events,
    ) -> sqlx::Result<()> {
        // Folder-form games are scanned through their marker once the whole tree is there.
        let completed: Vec<String> = sqlx::query_scalar(
            "select target_path from upload_file where upload_session_id = $1 and status = $2 order by target_path",
        )
        .bind(session_id)
        .bind(FILE_COMPLETED)
        .fetch_all(&mut *conn)
        .await?;
        let markers: Vec<String> =
            completed.into_iter().filter(|path| publisher::is_deferred_game_marker(ctx, path)).collect();
        publisher::game_markers(ctx, &markers, events);
        // Segment detection waited for the whole season (the analysis of an episode skips it
        // while the session is active): one event per season that has an analyzed episode by
        // now. A file still being analyzed is not in this list; its own analysis fires once it
        // sees the session is gone.
        let seasons: Vec<Uuid> = sqlx::query_scalar(
            "select e.season_entity_id from upload_file f
             join media_file_entity m on m.directory_entity_id = $2 and m.path = f.target_path
             join episode_entity e on e.id = m.episode_entity_id
             where f.upload_session_id = $1 and f.status = $3
             order by f.target_path",
        )
        .bind(session_id)
        .bind(ctx.directory.id)
        .bind(FILE_COMPLETED)
        .fetch_all(&mut *conn)
        .await?;
        publisher::segment_detection(ctx, &seasons, events);
        Ok(())
    }

    // ---- ending a session early -------------------------------------------------------------

    pub async fn abort(&self, session_id: Uuid) -> UploadResult<SessionResponse> {
        let session = self.session(session_id).await?;
        self.end(&session, SESSION_ABORTED).await?;
        self.get(session_id).await
    }

    /// Ends a session and removes what it staged. Only on a node that can reach the storage;
    /// the cleanup of the node that can will take a session this one cannot. Whether the
    /// session was ended here.
    async fn end(&self, session: &UploadSession, end_status: &str) -> UploadResult<bool> {
        if session.status != SESSION_ACTIVE {
            return Ok(false);
        }
        let directory = self.directory_of(session).await?;
        let write_stores = &self.deps.disk.write_stores;
        if !write_stores.can_write(&directory).await.map_err(FilesError::internal)? {
            return Ok(false);
        }
        let store = write_stores.store_for(&directory).await.map_err(FilesError::internal)?;
        let files: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
            "select id, target_path, s3_upload_id from upload_file
             where upload_session_id = $1 and status = any($2) order by target_path",
        )
        .bind(session.id)
        .bind(&FILE_ACTIVE[..])
        .fetch_all(self.pool())
        .await?;
        // The storage first, with no transaction open; the rows say so afterwards.
        let mut discarded = Vec::with_capacity(files.len());
        for (file_id, target_path, upload_id) in files {
            let staged = Staged { session_id: session.id, file_id, target_path, upload_id };
            if let Err(error) = store.abort(&staged).await {
                tracing::warn!("Could not discard staged bytes of {}: {error}", staged.target_path);
            }
            self.forget_lock(file_id);
            discarded.push(file_id);
        }
        if let Err(error) = store.abort_session(session.id).await {
            tracing::warn!("Could not remove the staging folder of session {}: {error}", session.id);
        }
        let now = Utc::now();
        let mut tx = self.pool().begin().await?;
        sqlx::query(
            "update upload_file set status = $1, date_updated = $2, version = version + 1
             where id = any($3) and status = any($4)",
        )
        .bind(FILE_FAILED)
        .bind(now)
        .bind(&discarded)
        .bind(&FILE_ACTIVE[..])
        .execute(&mut *tx)
        .await?;
        const END: &str = "update upload_session set status = $1, date_updated = $2 where id = $3 and status = $4";
        let ended = sqlx::query(END)
            .bind(end_status)
            .bind(now)
            .bind(session.id)
            .bind(SESSION_ACTIVE)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        tracing::info!("Upload session {} {end_status}", session.id);
        Ok(ended > 0)
    }

    // ---- lookups ----------------------------------------------------------------------------

    fn require_enabled(&self) -> UploadResult<()> {
        if self.properties.enabled {
            return Ok(());
        }
        Err(UploadError::refused(StatusCode::SERVICE_UNAVAILABLE, "Uploads are disabled on this server"))
    }

    async fn directory(&self, directory_id: Option<Uuid>) -> UploadResult<DirectoryContext> {
        let directory_id = directory_id.ok_or_else(|| UploadError::bad_request("directoryId is required"))?;
        let directory = directories::find_by_id(self.pool(), directory_id)
            .await
            .map_err(FilesError::internal)?
            .ok_or(FilesError::NotFound)?;
        self.context(directory).await
    }

    async fn context(&self, directory: Directory) -> UploadResult<DirectoryContext> {
        Ok(super::directory_context(self.pool(), directory).await?)
    }

    async fn directory_of(&self, session: &UploadSession) -> UploadResult<Directory> {
        Ok(directories::find_by_id(self.pool(), session.directory_entity_id)
            .await
            .map_err(FilesError::internal)?
            .ok_or(FilesError::NotFound)?)
    }

    async fn session(&self, session_id: Uuid) -> UploadResult<UploadSession> {
        let session: Option<UploadSession> = sqlx::query_as(ister_db::sql(format!(
            "select {} from upload_session where id = $1",
            UploadSession::COLUMNS
        )))
        .bind(session_id)
        .fetch_optional(self.pool())
        .await?;
        Ok(session.ok_or(FilesError::NotFound)?)
    }

    async fn file(&self, session_id: Uuid, file_id: Uuid) -> UploadResult<UploadFile> {
        let file: Option<UploadFile> = sqlx::query_as(ister_db::sql(format!(
            "select {} from upload_file where id = $1 and upload_session_id = $2",
            UploadFile::COLUMNS
        )))
        .bind(file_id)
        .bind(session_id)
        .fetch_optional(self.pool())
        .await?;
        Ok(file.ok_or(FilesError::NotFound)?)
    }

    /// A request that reached a node that cannot write the directory is told so (421): the
    /// client has to go to its serving node.
    async fn store_for(&self, directory: &Directory) -> UploadResult<Store> {
        let store = self.deps.disk.write_stores.store_for(directory).await;
        store.map_err(|error| UploadError::storage(error, &directory.path))
    }

    fn locks(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>> {
        self.file_locks.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The right to write the file, unless somebody has it.
    fn try_lock(&self, file_id: Uuid) -> Option<OwnedMutexGuard<()>> {
        let lock = self.locks().entry(file_id).or_default().clone();
        lock.try_lock_owned().ok()
    }

    fn forget_lock(&self, file_id: Uuid) {
        self.locks().remove(&file_id);
    }
}

fn staged_of(file: &UploadFile) -> Staged {
    Staged {
        session_id: file.upload_session_id,
        file_id: file.id,
        target_path: file.target_path.clone(),
        upload_id: file.s3_upload_id.clone(),
    }
}

fn validate(context: &ChunkContext, file_id: Uuid, offset: i64, length: i64) -> UploadResult<()> {
    let (size, chunk_size) = (context.size, context.chunk_size);
    let end = offset.checked_add(length);
    if offset < 0 || length <= 0 || length > chunk_size || end.is_none_or(|end| end > size) {
        return Err(UploadError::bad_request(format!(
            "Chunk {offset}+{length} does not fit a file of {size} bytes in chunks of {chunk_size}"
        )));
    }
    if context.s3 {
        // Parts are addressed by number, so they may arrive in any order, but only on the grid.
        let last = offset + length == size;
        if offset % chunk_size != 0 || (!last && length != chunk_size) {
            return Err(UploadError::bad_request(format!(
                "Chunks of this file must be {chunk_size} bytes at multiples of that"
            )));
        }
        return Ok(());
    }
    let replay = offset + length <= context.received_bytes;
    if offset != context.received_bytes && !replay {
        return Err(UploadError::Resync(
            StatusCode::CONFLICT,
            ChunkResponse { file_id, received_bytes: context.received_bytes, status: FILE_UPLOADING.to_string() },
        ));
    }
    Ok(())
}

/// Reads a body to its end and throws it away.
async fn drain(mut body: Body) {
    let mut buffer = vec![0u8; 64 * 1024];
    while let Ok(read) = body.read(&mut buffer).await {
        if read == 0 {
            break;
        }
    }
}
