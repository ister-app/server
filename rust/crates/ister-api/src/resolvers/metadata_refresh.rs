//! Fetching metadata again: for a whole library, or for one item.

use ister_db::rows::Directory;
use ister_wire::EventType;
use ister_wire::messages::{AnalyzeData, MetadataBackfillRequestedData, UpdateImagesRequestedData};
use uuid::Uuid;

use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .mutation("refreshMetadata", refresh_metadata)
        .mutation("refreshEpisode", refresh_episode)
        .mutation("refreshMovie", refresh_movie)
        .mutation("refreshShow", refresh_show)
        .mutation("refreshPerson", refresh_person)
        .mutation("refreshAlbum", refresh_album)
        .mutation("refreshTrack", refresh_track);
}

async fn analyze(app: &App, data: AnalyzeData) -> ApiResult<Json> {
    let data = AnalyzeData { event_type: Some(EventType::AnalyzeData), ..data };
    app.sender.send(EventType::AnalyzeData, &data).await.map_err(ApiError::internal)?;
    Ok(Json::Bool(true))
}

/// `FORCE` throws away what a library has and fetches it anew; anything else fills in what
/// is missing: the blur hashes of the images and the metadata nobody fetched yet.
async fn refresh_metadata(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let app = call.state;
    let mode = call.opt::<String>("mode")?;
    let library_id = call.opt::<Uuid>("libraryId")?;
    if mode.as_deref() == Some("FORCE") {
        let Some(library_id) = library_id else {
            return Err(ApiError::bad_request(
                "FORCE requires libraryId: a full-cluster wipe must be requested per library",
            ));
        };
        return analyze(app, AnalyzeData { library_id: Some(library_id), ..Default::default() }).await;
    }
    // Every directory when no library is named (the cache directories included: downloaded
    // artwork lives there and makes up the bulk of the images), else the library's own.
    let query = format!(
        "select {} from {} where $1::uuid is null or (directory_type = 'LIBRARY' and library_entity_id = $1)",
        Directory::COLUMNS,
        Directory::TABLE
    );
    let directories: Vec<Directory> =
        sqlx::query_as(ister_db::sql(query)).bind(library_id).fetch_all(&app.pool).await?;
    for directory in directories {
        let request = UpdateImagesRequestedData {
            event_type: Some(EventType::UpdateImagesRequested),
            directory_entity_id: Some(directory.id),
            directory_name: Some(directory.name.clone()),
            ..Default::default()
        };
        app.sender
            .send_scoped(EventType::UpdateImagesRequested, &directory.name, &request)
            .await
            .map_err(ApiError::internal)?;
    }
    let backfill = MetadataBackfillRequestedData {
        event_type: Some(EventType::MetadataBackfillRequested),
        library_id,
        ..Default::default()
    };
    app.sender.send(EventType::MetadataBackfillRequested, &backfill).await.map_err(ApiError::internal)?;
    Ok(Json::Bool(true))
}

async fn refresh_episode(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    analyze(call.state, AnalyzeData { episode_id: call.opt("episodeId")?, ..Default::default() }).await
}

async fn refresh_movie(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    analyze(call.state, AnalyzeData { movie_id: call.opt("movieId")?, ..Default::default() }).await
}

async fn refresh_show(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    analyze(call.state, AnalyzeData { show_id: call.opt("showId")?, ..Default::default() }).await
}

async fn refresh_person(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    analyze(call.state, AnalyzeData { person_id: call.opt("personId")?, ..Default::default() }).await
}

async fn refresh_album(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    analyze(call.state, AnalyzeData { album_id: call.opt("albumId")?, ..Default::default() }).await
}

async fn refresh_track(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    analyze(call.state, AnalyzeData { track_id: call.opt("trackId")?, ..Default::default() }).await
}
