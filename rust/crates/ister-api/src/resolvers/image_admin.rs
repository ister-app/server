//! The admin's say over artwork: list what an item's cover or background could be and pick one
//! (a stored image, an alternative of the metadata provider, a frame from the video), or undo
//! the choice. An upload is the REST twin, `POST /artwork/upload`. The work is done by
//! `ister_files::artwork`, on a server that has the files of a node.

use ister_files::FilesDeps;
use ister_files::artwork::{self, ArtworkError, ImageTarget, ImageTargetIds, RemoteImageCandidate};
use ister_wire::enums::ImageType;
use serde_json::json;
use uuid::Uuid;

use super::{entities, entity};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("imageCandidates", image_candidates)
        .mutation("selectImage", select_image)
        .mutation("selectRemoteImage", select_remote_image)
        .mutation("selectVideoFrame", select_video_frame)
        .mutation("clearSelectedImage", clear_selected_image)
        .mutation("deleteImage", delete_image);
}

fn files<'a>(call: &Call<'a, App>) -> ApiResult<&'a FilesDeps> {
    call.state
        .files
        .as_deref()
        .ok_or_else(|| ApiError::internal(anyhow::anyhow!("this server has no files to keep artwork in")))
}

/// A failed download or frame grab says nothing of its cause to the client.
fn refused(error: ArtworkError) -> ApiError {
    match error {
        ArtworkError::NotFound(_) => ApiError::NotFound,
        ArtworkError::BadRequest(message) => ApiError::BadRequest(message),
        ArtworkError::Io(message) => ApiError::internal(anyhow::anyhow!(message)),
        ArtworkError::Internal(error) => ApiError::Internal(error),
    }
}

/// The `target` argument: exactly one id set.
fn target(call: &Call<'_, App>) -> ApiResult<ImageTarget> {
    call.arg::<ImageTargetIds>("target")?.target().map_err(refused)
}

fn candidate(candidate: &RemoteImageCandidate) -> Json {
    json!({
        "previewUrl": candidate.preview_url,
        "sourceUri": candidate.source_uri,
        "source": candidate.source.as_str(),
        "width": candidate.width,
        "height": candidate.height,
        "language": candidate.language,
        "score": candidate.score,
    })
}

async fn image_candidates(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let (target, image_type) = (target(&call)?, call.arg::<ImageType>("type")?);
    let found = artwork::candidates(files(&call)?, target, image_type).await.map_err(refused)?;
    Ok(json!({
        "current": entities(&found.current)?,
        "remote": found.remote.iter().map(candidate).collect::<Vec<_>>(),
    }))
}

async fn select_image(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let image_id: Uuid = call.arg("imageId")?;
    entity(&artwork::select(files(&call)?, image_id).await.map_err(refused)?)
}

async fn select_remote_image(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let (target, image_type) = (target(&call)?, call.arg::<ImageType>("type")?);
    let source_uri: String = call.arg("sourceUri")?;
    entity(&artwork::select_remote(files(&call)?, target, image_type, &source_uri).await.map_err(refused)?)
}

async fn select_video_frame(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let (target, image_type) = (target(&call)?, call.arg::<ImageType>("type")?);
    let media_file_id: Uuid = call.arg("mediaFileId")?;
    let position_ms: i64 = call.arg("positionMs")?;
    let image = artwork::select_video_frame(files(&call)?, target, image_type, media_file_id, position_ms).await;
    entity(&image.map_err(refused)?)
}

async fn clear_selected_image(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let (target, image_type) = (target(&call)?, call.arg::<ImageType>("type")?);
    Ok(Json::Bool(artwork::clear_selected(files(&call)?, target, image_type).await.map_err(refused)?))
}

async fn delete_image(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let image_id: Uuid = call.arg("imageId")?;
    Ok(Json::Bool(artwork::delete_user_image(files(&call)?, image_id).await.map_err(refused)?))
}
