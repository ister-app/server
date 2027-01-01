//! Full-text search: Typesense ranks, PostgreSQL supplies what was found.

use std::collections::HashMap;

use ister_db::rows::{Album, Book, Episode, Game, Movie, Person, Podcast, Show, Track};
use ister_domain::events::Outbox;
use ister_web::Role;
use ister_wire::enums::SearchEntityType;
use serde::Serialize;
use sqlx::PgPool;
use sqlx::postgres::PgRow;
use uuid::Uuid;

use super::typed;
use crate::app::{self, App};
use crate::gql::{Call, Json, Resolvers};
use crate::{ApiError, ApiResult};

const DEFAULT_SIZE: i32 = 20;
const UNAVAILABLE: &str = "Search is not configured on this server";

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers.query("search", search).mutation("rebuildSearchIndex", rebuild);
}

async fn search(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = call.caller()?;
    if !principal.has(Role::User) {
        return Err(ApiError::Forbidden);
    }
    let app = call.state;
    if !app.search.is_enabled() {
        return Err(ApiError::bad_request(UNAVAILABLE));
    }
    let term: String = call.arg("term")?;
    let size = call.opt::<i32>("size")?.unwrap_or(DEFAULT_SIZE);
    let library_id = call.opt::<Uuid>("libraryId")?;

    let allowed = app.allowed_libraries(Some(principal)).await?;
    if allowed.as_ref().is_some_and(|libraries| libraries.is_empty()) {
        return Ok(Json::Array(Vec::new()));
    }
    if let Some(library_id) = library_id {
        let mut connection = app.pool.acquire().await?;
        let caller = app::caller(principal);
        if !app.library_access.can_access(&mut connection, Some(library_id), &caller).await? {
            return Ok(Json::Array(Vec::new()));
        }
    }
    let allowed: Option<Vec<Uuid>> = allowed.map(|libraries| libraries.into_iter().collect());
    let hits = app.search.search(&term, size, library_id, allowed.as_deref()).await.map_err(ApiError::internal)?;

    // One query per type; the order of the hits is the ranking.
    let mut ids_by_type: HashMap<SearchEntityType, Vec<Uuid>> = HashMap::new();
    for hit in &hits {
        ids_by_type.entry(hit.entity_type).or_default().push(hit.entity_id);
    }
    let mut found: HashMap<Uuid, Json> = HashMap::new();
    for (entity_type, ids) in ids_by_type {
        let pool = &app.pool;
        let rows = match entity_type {
            SearchEntityType::Movie => load::<Movie>(pool, "Movie", Movie::TABLE, Movie::COLUMNS, &ids).await?,
            SearchEntityType::Show => load::<Show>(pool, "Show", Show::TABLE, Show::COLUMNS, &ids).await?,
            SearchEntityType::Episode => load::<Episode>(pool, "Episode", Episode::TABLE, Episode::COLUMNS, &ids).await?,
            SearchEntityType::Person => load::<Person>(pool, "Person", Person::TABLE, Person::COLUMNS, &ids).await?,
            SearchEntityType::Album => load::<Album>(pool, "Album", Album::TABLE, Album::COLUMNS, &ids).await?,
            SearchEntityType::Track => load::<Track>(pool, "Track", Track::TABLE, Track::COLUMNS, &ids).await?,
            SearchEntityType::Book => load::<Book>(pool, "Book", Book::TABLE, Book::COLUMNS, &ids).await?,
            SearchEntityType::Podcast => load::<Podcast>(pool, "Podcast", Podcast::TABLE, Podcast::COLUMNS, &ids).await?,
            SearchEntityType::Game => load::<Game>(pool, "Game", Game::TABLE, Game::COLUMNS, &ids).await?,
        };
        found.extend(rows);
    }
    // The index can lag behind a delete: a hit without its row is left out.
    Ok(hits.iter().filter_map(|hit| found.remove(&hit.entity_id)).collect())
}

async fn load<T>(
    pool: &PgPool,
    type_name: &str,
    table: &str,
    columns: &str,
    ids: &[Uuid],
) -> ApiResult<Vec<(Uuid, Json)>>
where
    T: for<'r> sqlx::FromRow<'r, PgRow> + Serialize + Send + Unpin,
{
    let query = format!("select {columns} from {table} where id = any($1)");
    let rows: Vec<T> = sqlx::query_as(ister_db::sql(query)).bind(ids).fetch_all(pool).await?;
    rows.iter()
        .map(|row| {
            let json = typed(type_name, row)?;
            let id = json.get("id").and_then(Json::as_str).and_then(|id| Uuid::parse_str(id).ok());
            id.map(|id| (id, json)).ok_or_else(|| ApiError::internal(anyhow::anyhow!("a {type_name} without an id")))
        })
        .collect()
}

/// Builds the index anew from the database, into a fresh collection that replaces the old one.
async fn rebuild(call: Call<'_, App>) -> ApiResult<Json> {
    call.require_admin()?;
    let app = call.state;
    if !app.search.is_enabled() {
        return Err(ApiError::bad_request(UNAVAILABLE));
    }
    let mut outbox = Outbox::new();
    outbox.search_reindex();
    outbox.publish(&app.sender).await.map_err(ApiError::internal)?;
    Ok(Json::Bool(true))
}
