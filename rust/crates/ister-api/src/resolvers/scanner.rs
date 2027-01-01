use ister_db::rows::Directory;
use ister_wire::EventType;
use ister_wire::messages::NewDirectoriesScanRequestedData;
use uuid::Uuid;

use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers.mutation("scanLibraries", scan_libraries);
}

/// Scans for newly added files, optionally limited to one library's directories: one request
/// per directory, on the queue of that directory.
async fn scan_libraries(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let app = call.state;
    let library_id = call.opt::<Uuid>("libraryId")?;
    if let Some(library_id) = library_id {
        let known: bool = sqlx::query_scalar("select exists(select 1 from library_entity where id = $1)")
            .bind(library_id)
            .fetch_one(&app.pool)
            .await?;
        if !known {
            return Err(ApiError::NotFound);
        }
    }
    let query = format!(
        "select {} from {} where directory_type = 'LIBRARY' and ($1::uuid is null or library_entity_id = $1)",
        Directory::COLUMNS,
        Directory::TABLE
    );
    let directories: Vec<Directory> =
        sqlx::query_as(ister_db::sql(query)).bind(library_id).fetch_all(&app.pool).await?;
    for directory in directories {
        let request = NewDirectoriesScanRequestedData {
            event_type: Some(EventType::NewDirectoriesScanRequest),
            directory_entity_uuid: Some(directory.id),
            ..Default::default()
        };
        app.sender
            .send_scoped(EventType::NewDirectoriesScanRequest, &directory.name, &request)
            .await
            .map_err(ApiError::internal)?;
    }
    Ok(Json::Bool(true))
}
