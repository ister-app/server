//! The two consumers of the scan: a whole directory, and one file of it.

use async_trait::async_trait;
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_wire::EventType;
use ister_wire::messages::{FileScanRequestedData, NewDirectoriesScanRequestedData};

use super::{library, persist};
use crate::activity::Subject;
use crate::deps::DiskDeps;
use crate::scanner::scanners;
use crate::store;

/// "DIRS": the namespace of the advisory lock that guards the scan of a directory.
pub const SCAN_LOCK_NAMESPACE: i32 = 0x4449_5253;

pub struct NewDirectoriesScanRequestedHandler {
    deps: DiskDeps,
}

impl NewDirectoriesScanRequestedHandler {
    pub fn new(deps: DiskDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl Handler for NewDirectoriesScanRequestedHandler {
    type Message = NewDirectoriesScanRequestedData;

    fn handles(&self) -> EventType {
        EventType::NewDirectoriesScanRequest
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        tracing::debug!("handle NewDirectoriesScanRequested: {message:?}");
        let ctx = store::directory_context(&self.deps.pool, message.directory_entity_uuid).await?;
        let mut tx = self.deps.pool.begin().await?;
        // One scan per directory at a time, in the whole cluster: an S3 directory is attached to
        // several nodes, and two overlapping scans would race each other's sweep of gone files.
        // The lock goes with the transaction.
        let locked: bool = sqlx::query_scalar("select pg_try_advisory_xact_lock($1, hashtext(cast($2 as text)))")
            .bind(SCAN_LOCK_NAMESPACE)
            .bind(ctx.directory.id)
            .fetch_one(&mut *tx)
            .await?;
        if !locked {
            tracing::info!("Directory {} is already being scanned elsewhere, dropping this request", ctx.directory.name);
            return Ok(());
        }
        Subject::of_directory_job(&ctx).report();
        let events = library::scan_directory(&self.deps, &mut tx, &ctx).await?;
        tx.commit().await?;
        self.deps.publisher.publish(events).await?;
        Ok(())
    }
}

pub struct FileScanRequestedHandler {
    deps: DiskDeps,
}

impl FileScanRequestedHandler {
    pub fn new(deps: DiskDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl Handler for FileScanRequestedHandler {
    type Message = FileScanRequestedData;

    fn handles(&self) -> EventType {
        EventType::FileScanRequested
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let ctx = store::directory_context(&self.deps.pool, message.directory_entity_uuid).await?;
        Subject::of_directory_job(&ctx).report();
        let path = message.path.as_deref().ok_or_else(|| HandlerError::permanent("a scan request without a path"))?;
        let regular_file = message.regular_file.unwrap_or(false);
        for scanner in scanners::analyzable_by(&ctx.scan, path, regular_file, message.size) {
            tracing::debug!("Scanning file: {path}, with scanner: {scanner:?}");
            persist::analyze(&self.deps, &ctx, scanner, path, message.size).await?;
        }
        Ok(())
    }
}
