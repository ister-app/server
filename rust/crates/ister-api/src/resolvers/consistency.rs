//! What in the library is incomplete, and what the maintenance jobs last made of each directory.

use ister_domain::consistency::{self, Check};
use ister_domain::maintenance;
use serde_json::json;
use uuid::Uuid;

use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::time::instant;
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers.query("consistencyReport", report).query("maintenanceRuns", runs);
}

const CHECKS: &[(&str, Check)] = &[
    ("ITEMS_WITHOUT_METADATA", Check::ItemsWithoutMetadata),
    ("ITEMS_WITHOUT_ARTWORK", Check::ItemsWithoutArtwork),
    ("MEDIA_FILES_WITHOUT_STREAMS", Check::MediaFilesWithoutStreams),
    ("DUPLICATE_TMDB_IDS", Check::DuplicateTmdbIds),
];

async fn report(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let name: String = call.arg("check")?;
    let (name, check) = CHECKS
        .iter()
        .find(|(known, _)| *known == name)
        .ok_or_else(|| ApiError::BadRequest(format!("Unknown check {name}")))?;
    let library_id = call.opt::<Uuid>("libraryId")?;
    let limit = call.opt::<i64>("limit")?;
    let mut connection = call.state.pool.acquire().await?;
    let report = consistency::report(&mut connection, *check, library_id, limit).await?;
    Ok(json!({
        "check": name,
        "total": report.total,
        "items": report
            .items
            .iter()
            .map(|item| json!({"type": item.r#type, "id": item.id, "title": item.title, "detail": item.detail}))
            .collect::<Vec<_>>(),
    }))
}

async fn runs(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let runs = maintenance::runs(&call.state.pool).await?;
    let small = |count: i64| count.min(i64::from(i32::MAX));
    Ok(runs
        .iter()
        .map(|run| {
            json!({
                "job": run.job,
                "directoryName": run.directory_name,
                "nodeName": run.node_name,
                "ranAt": instant(run.ran_at),
                "dryRun": run.dry_run,
                "affected": small(run.affected),
                // A Float: Int is 32-bit and a cache is not.
                "bytes": run.bytes as f64,
                "kept": small(run.kept),
                "examples": run.examples.as_deref().map(lines).unwrap_or_default(),
                "error": run.error,
            })
        })
        .collect())
}

/// The lines of a text, without the empty ones it ends on.
fn lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    while lines.len() > 1 && lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines
}
